// SPDX-License-Identifier: MIT
#include "app.h"

namespace desk {
namespace {
const wchar_t *formatName(opds::Kind k) {
    switch (k) {
    case opds::Kind::Epub: return L"EPUB";
    case opds::Kind::Pdf: return L"PDF";
    case opds::Kind::Cbz: return L"CBZ";
    case opds::Kind::Feed: return L"目录";
    default: return L"不可获取";
    }
}
}

void App::resetOpds(bool close) {
    auto &s = catalog;
    s.worker.cancel();
    s.discard = true;
    s.login.reset();
    s.page = {};
    s.trail.clear(); s.filtered.clear(); s.selected=-1;
    s.filter.clear();
    s.status.clear();
    s.offset = 0;
    s.failed = false;
    for (auto field : {Edit::OpdsUrl,Edit::OpdsUser,Edit::OpdsPass,Edit::OpdsQuery}) {
        setEntry(field,L"");
        if (hwnd) SendMessageW(edits[int(field)], EM_EMPTYUNDOBUFFER, 0, 0);
    }
    clearFocus();
    if (!close) requestEdit(Edit::OpdsUrl);
}

bool App::handleOpds(Action a, int arg) {
    using opds::Kind;
    auto &s = catalog;
    if (a == Action::OpdsOpen) {
        setPopup(Popup::Opds);
        resetOpds(false);
        return true;
    }
    if (popup != Popup::Opds || a == Action::Cancel) return false;
    if (a == Action::OpdsStop) {
        s.worker.cancel();
        s.status = L"正在取消…";
        return true;
    }
    if (s.worker.busy()) return true;
    auto fail = [&](const wchar_t *message) { s.status = message; s.failed = true; return true; };
    opds::Entry request;
    request.kind = Kind::Feed;
    s.back = false;
    switch (a) {
    case Action::OpdsInput: requestEdit(Edit(arg)); return true;
    case Action::OpdsChange: resetOpds(false); return true;
    case Action::OpdsScroll: s.selected=-1; s.offset = max(0, s.offset + arg); return true;
    case Action::OpdsLoad: {
        auto login = make_shared<opds::Login>();
        login->root = utf8(trimSpace(getEntry(Edit::OpdsUrl)));
        if (!sourcePolicy().parse(login->root)) return fail(L"请输入完整的 HTTPS 目录地址，地址中不能包含账号、密码或片段。");
        login->user = utf8(trimSpace(getEntry(Edit::OpdsUser)));
        auto password = getEntry(Edit::OpdsPass);
        login->password = utf8(password);
        syncWipeWString(password);
        setEntry(Edit::OpdsPass,L"");
        if (hwnd) SendMessageW(edits[int(Edit::OpdsPass)], EM_EMPTYUNDOBUFFER, 0, 0);
        request.url = login->root;
        s.login = std::move(login);
        break;
    }
    case Action::OpdsBack:
        if (s.trail.empty()) return true;
        s.back = true;
        request.url = s.trail.back();
        break;
    case Action::OpdsNext: request.url = s.page.next; break;
    case Action::OpdsSearch:
        request.url = opds::queryUrl(sourcePolicy(), s.page, utf8(trimSpace(getEntry(Edit::OpdsQuery))));
        if (request.url.empty()) return fail(L"请输入要发送给此书源的关键词。");
        break;
    case Action::OpdsPick:
        if (arg < 0 || size_t(arg) >= s.page.rows.size()) return true;
        request = s.page.rows[size_t(arg)];
        if (request.kind == Kind::Blocked) return true;
        if (request.kind != Kind::Feed && library.items.size() >= maxLibraryItems)
            return fail(L"本地书库已满，请先移除部分书目。");
        break;
    default: return true;
    }
    if (request.url.empty() || !s.login) return true;
    clearFocus();
    s.status = request.kind == Kind::Feed ? L"正在读取目录…" : L"正在下载并验证图书…";
    s.failed = s.discard = false;
    try {
        s.worker.start(hwnd, s.login, std::move(request), stateDir, sourcePolicy());
    } catch (...) {
        s.login.reset();
        resetOpds(false);
        return fail(L"无法启动书源任务，请稍后再试。");
    }
    return true;
}

void App::collectOpds() {
    auto &s = catalog;
    opds::Result result;
    if (!s.worker.take(result)) return;
    if (s.discard || popup != Popup::Opds) { redraw(); return; }
    if (!result.error.empty()) {
        if (s.page.url.empty()) s.login.reset();
        s.failed = true;
        s.status = result.error;
    } else if (result.pending) {
        fs::path file;
        if (library.items.size() >= maxLibraryItems || !result.publish(file)) {
            s.failed = true;
            s.status = result.error.empty() ? L"本地书库已满。" : result.error;
        } else {
            auto id = library.addOrFind(file);
            if (id && library.updateMetadata(id,result.entry.title,result.entry.author,L"",0,L"",false)) {
                homeView = HomeView::Library;
                focusedBookId = id;
                refreshLibraryView(true);
                queueLibSave();
                openBookItem(id);
            } else {
                s.failed = true;
                s.status = L"图书已保存到 data\\books，但无法加入书库。";
            }
        }
    } else {
        if (s.back && !s.trail.empty()) s.trail.pop_back();
        else if (!s.page.url.empty() && s.page.url != result.page.url) {
            if (s.trail.size() >= 24) s.trail.erase(s.trail.begin());
            s.trail.push_back(s.page.url);
        }
        s.page = std::move(result.page); s.selected=-1; s.filtered.clear();
        s.filter.clear();
        setEntry(Edit::OpdsQuery,L"");
        s.status.clear();
        s.offset = 0;
        s.failed = false;
    }
    redraw();
}

bool App::opdsKey(UINT vk,bool ctrl,bool shift,bool alt,int edit) {
    auto &s = catalog;
    if (s.worker.busy()) return true;
    if (s.page.url.empty()) {
        if (vk==VK_TAB) {
            int field = edit < int(Edit::OpdsUrl) ? 0 : (edit-int(Edit::OpdsUrl)+(shift?2:1))%3;
            requestEdit(Edit(int(Edit::OpdsUrl)+field));
        } else if (vk==VK_RETURN) doAction(Action::OpdsLoad);
        else return edit < 0;
        return true;
    }
    if (alt && vk==VK_LEFT) doAction(Action::OpdsBack);
    else if (alt && vk==VK_RIGHT) doAction(Action::OpdsNext);
    else if (ctrl && vk=='F') requestEdit(Edit::OpdsQuery);
    else if (ctrl && vk==VK_RETURN && !s.page.search.empty()) doAction(Action::OpdsSearch);
    else if (vk==VK_TAB) {
        if (edit==int(Edit::OpdsQuery)) { clearFocus(); s.selected=s.offset; }
        else requestEdit(Edit::OpdsQuery);
    } else if (vk==VK_UP || vk==VK_DOWN || vk==VK_PRIOR || vk==VK_NEXT) {
        clearFocus();
        if (!s.filtered.empty()) {
            int delta = (vk==VK_PRIOR || vk==VK_NEXT ? s.visible : 1)*(vk==VK_PRIOR || vk==VK_UP ? -1 : 1);
            s.selected = clamp(s.selected<0 ? s.offset : s.selected+delta,0,int(s.filtered.size())-1);
            s.offset = clamp(s.offset,s.selected-s.visible+1,s.selected);
        }
    } else if (vk==VK_RETURN) {
        if (edit==int(Edit::OpdsQuery)) { clearFocus(); s.selected=s.offset; }
        else if (s.selected>=0 && size_t(s.selected)<s.filtered.size()) doAction(Action::OpdsPick,s.filtered[s.selected]);
    } else return edit < 0;
    redraw();
    return true;
}

void App::paintOpds() {
    const auto &c = colors;
    auto &s = catalog;
    bool browse = !s.page.url.empty(), waiting = s.worker.busy();
    s.urlBox = s.userBox = s.passwordBox = s.queryBox = {};
    hits.clear();
    dimBackground();
    float w = min(browse ? 756.f : 596.f, W-28), h = min(browse ? 662.f : 406.f, H-28);
    Rect p = box((W-w)/2,(H-h)/2,w,h);
    popupRect = p;
    panelSurface(p,true);
    float x = p.l+24, y = p.t+19, inner = w-48, right = p.r-24;
    d.symbol(Icon::Globe,x+11,y+15,21,c.accent);
    d.text(browse ? s.page.title : L"添加在线书源",box(x+32,y,inner-202,30),ui::subtitle,c.ink,ui::strong);
    if (browse && !waiting) action(box(right-145,y,106,32),L"切换书源",Icon::None,Action::OpdsChange);
    control(box(right-32,y,32,32),Icon::Close,Action::Cancel,L"关闭并清除本次登录  Esc");
    auto field = [&](Rect r, Edit e, Rect &target, const wstring &hint) {
        fieldSurface(r,editSelection==int(e));
        if (!waiting) target = r.pad(12,6);
        if (!interactive() || waiting) d.text(hint,r.pad(12,5),13,c.hint);
        if (!waiting) addHit(r,Action::OpdsInput,L"",int(e));
    };
    if (!browse) {
        d.text(L"连接 OPDS 1 / 2 目录，浏览后选择要下载的图书。",box(x,y+36,inner,24),13,c.muted);
        y += 78;
        d.text(L"目录地址",box(x,y,inner,22),13,c.ink,600);
        field(box(x,y+26,inner,40),Edit::OpdsUrl,s.urlBox,L"https://books.example.org/opds");
        y += 82;
        float half = (inner-14)/2;
        d.text(L"用户名（可选）",box(x,y,half,22),13,c.ink,600);
        d.text(L"密码（可选）",box(x+half+14,y,half,22),13,c.ink,600);
        field(box(x,y+26,half,40),Edit::OpdsUser,s.userBox,L"公开目录可留空");
        field(box(x+half+14,y+26,half,40),Edit::OpdsPass,s.passwordBox,L"仅本次使用");
        y += 86;
        d.fill(box(x,y,inner,43),c.side,ui::overlayRadius);
        d.symbol(Icon::Lock,x+20,y+21,16,c.muted);
        d.text(L"仅在操作时访问同一 HTTPS 书源。关闭面板即清除登录信息。",box(x+38,y,inner-50,43),12,c.muted);
        if (!waiting) action(box(right-126,p.b-60,126,37),L"浏览目录",Icon::Go,Action::OpdsLoad,true);
    } else {
        auto endpoint = sourcePolicy().parse(s.page.url);
        string host = endpoint ? endpoint->host : "";
        if (endpoint && endpoint->port != 443) host += ":" + std::to_string(endpoint->port);
        d.text(fromUTF8(host.c_str()),box(x+32,y+30,inner-48,20),12,c.muted);
        y += 64;
        if (!s.trail.empty() && !waiting) action(box(x,y,88,36),L"返回",Icon::Prev,Action::OpdsBack);
        float start = s.trail.empty() ? x : x+98;
        float end = right-(s.page.search.empty()?0:120);
        field(box(start,y,end-start,36),Edit::OpdsQuery,s.queryBox,s.filter.empty()?L"按书名或作者筛选本页":s.filter);
        if (!s.page.search.empty() && !waiting)
            action(box(right-110,y,110,36),L"书源搜索",Icon::Search,Action::OpdsSearch);
        y += 50;
        auto &rows=s.filtered;
        rows.clear();
        for (size_t i=0; i<s.page.rows.size(); ++i) {
            auto &row = s.page.rows[i];
            if (s.filter.empty() || folded(row.title).find(s.filter)!=wstring::npos ||
                folded(row.author).find(s.filter)!=wstring::npos) rows.push_back(int(i));
        }
        s.visible = max(1,int((p.b-94-y)/60));
        s.offset = clamp(s.offset,0,max(0,int(rows.size())-s.visible));
        if (rows.empty()) {
            float cy = (p.b-94+y)/2;
            d.symbol(Icon::Book,p.cx(),cy-22,32,c.hint);
            d.text(s.filter.empty()?L"此目录暂无书目":L"本页没有匹配结果，请修改筛选词。",box(x,cy+6,inner,30),14,c.muted,500,Align::Center);
        }
        for (int i=s.offset; i<min(int(rows.size()),s.offset+s.visible); ++i) {
            auto &row = s.page.rows[rows[i]];
            bool nav = row.kind==opds::Kind::Feed, blocked = row.kind==opds::Kind::Blocked;
            if (i==s.selected) {
                d.fill(box(x-8,y,inner+16,60),c.focus,ui::controlRadius);
                d.fill(box(x-8,y+14,3,32),c.accent,1.5f);
            }
            d.fill(box(x,y,inner,1),c.border);
            d.fill(box(x+1,y+10,40,40),nav?c.focus:c.hover,ui::controlRadius);
            d.symbol(nav?Icon::Folder:Icon::Book,x+21,y+30,20,nav?c.accent:c.muted);
            d.text(row.title,box(x+54,y+6,inner-206,25),14,c.ink,600);
            wstring detail = formatName(row.kind);
            if (!row.author.empty()) detail += L"  ·  " + row.author;
            d.text(detail,box(x+54,y+30,inner-206,22),12,c.muted);
            if (blocked) d.text(L"受限或不支持",box(right-136,y,136,60),12,c.hint,500,Align::Center);
            else if (!waiting) action(box(right-132,y+13,132,34),nav?L"浏览目录":L"加入书库并打开",
                                      nav?Icon::Next:Icon::None,Action::OpdsPick,false,rows[i]);
            y += 60;
        }
        if (!waiting) {
            float fy = p.b-85;
            d.text(rows.empty()?L"0 项":to_wstring(s.offset+1)+L" – "+to_wstring(min(int(rows.size()),s.offset+s.visible))+
                   L"  /  "+to_wstring(rows.size())+L" 项",box(x,fy,164,32),12,c.muted);
            control(box(x+168,fy,32,32),Icon::Up,Action::OpdsScroll,L"向上翻页",false,s.offset>0,-s.visible);
            control(box(x+204,fy,32,32),Icon::Down,Action::OpdsScroll,L"向下翻页",false,s.offset+s.visible<int(rows.size()),s.visible);
            if (!s.page.next.empty()) action(box(right-134,fy,134,34),L"加载下一页",Icon::Next,Action::OpdsNext);
        }
    }
    if (waiting) action(box(right-102,p.b-59,102,36),L"取消",Icon::Stop,Action::OpdsStop);
    wstring message = s.status;
    if (browse && message.empty()) message = L"仅获取同源、公开或直接授权的 EPUB、PDF 和 CBZ，保存至 data\\books。";
    d.text(message,box(x,p.b-(browse?44:62),inner-(waiting||!browse?142:0),36),12,
           s.failed ? c.danger : c.muted);
}
} // namespace desk
