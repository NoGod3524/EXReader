// SPDX-License-Identifier: MIT
#include "app.h"
#include <cstdio>

namespace desk {
namespace {
wstring fmtPct(float frac) {
    wchar_t buf[32];
    std::swprintf(buf, 32, L"%.1f%%", double(frac * 100.f));
    return buf;
}
} // namespace

void App::applyFixedPrefs(const FixedPrefs &next, bool savePref) {
    if (!fixedDoc()) return;
    FixedPrefs clean = next;
    clean.normalize();
    auto a = anchor(center());
    int anchorPage = (a.page >= 0 && a.page < doc->total()) ? a.page : current;
    bool modeChanged = (clean.mode != comic.mode || clean.coverAlone != comic.coverAlone);
    bool cropChanged = (clean.effectiveCrop() != comic.effectiveCrop() ||
                        std::fabs(clean.cropSafety - comic.cropSafety) > 0.0005f);
    comic = clean;
    if (savePref) {
        storeFixedPrefs();
        queueSave();
    }
    if (modeChanged) {
        current = anchorPage;
        recompute();
        jump(anchorPage, false);
        if (cropChanged) forgetImages();
    } else if (cropChanged) {
        recompute();
        reflow(center(), a);
    } else {
        recompute();
        reflow(center(), a);
    }
    sideFocus();
    buildWindowTitle();
    redraw();
}

void App::stepSpread(int dir) {
    if (!doc || dir == 0) return;
    if (flowDoc()) {
        // A search or a bookmark can put the anchor on either side.
        // An adjacent spread always opens at its first logical page.
        const int next = facingFlow() ? flowFirst() + 2 * dir : current + dir;
        if (next >= 0 && next < doc->total()) jump(next, false);
        return;
    }
    if (!fixedPaged() || spreads.empty()) {
        jump(clamp(current + dir, 0, doc->total() - 1), false);
        return;
    }
    int si = clamp(activeSpread() + dir, 0, int(spreads.size()) - 1);
    int target = spreads[si].pages.front();
    if (target != current || si != activeSpread()) {
        jump(target, false);
    }
}

void App::toggleSingleMode() {
    if (!fixedDoc()) return;
    FixedPrefs next = comic;
    next.mode = (comic.mode == PageMode::Single) ? PageMode::Continuous : PageMode::Single;
    applyFixedPrefs(next);
    notice(wstring(L"已切换为") + pageModeName(next.mode) + L"模式", 1400);
}

void App::toggleDualMode() {
    if (!fixedDoc()) return;
    FixedPrefs next = comic;
    next.mode = (comic.mode == PageMode::Dual) ? PageMode::Single : PageMode::Dual;
    applyFixedPrefs(next);
    notice(next.mode == PageMode::Dual ? L"已切换为双页跨页模式" : L"已切换为单页模式", 1400);
}

void App::toggleWebtoonMode() {
    if (!fixedDoc()) return;
    FixedPrefs next = comic;
    next.mode = (comic.mode == PageMode::Webtoon) ? PageMode::Continuous : PageMode::Webtoon;
    applyFixedPrefs(next);
    notice(next.mode == PageMode::Webtoon ? L"已切换为条漫连续模式" : L"已切换为连续滚动模式", 1400);
}

void App::toggleReadDir() {
    if (!fixedDoc()) return;
    FixedPrefs next = comic;
    next.dir = (comic.dir == ReadDir::RTL) ? ReadDir::LTR : ReadDir::RTL;
    applyFixedPrefs(next);
    notice(next.dir == ReadDir::RTL ? L"翻页方向：右→左（日漫）" : L"翻页方向：左→右", 1500);
}

void App::toggleAutoCrop() {
    if (!fixedDoc()) return;
    FixedPrefs next = comic;
    next.autoCrop = !comic.autoCrop;
    if (next.autoCrop) next.showOriginal = false;
    applyFixedPrefs(next);
    notice(next.autoCrop ? L"已开启自动裁边（保守去白边/黑边）" : L"已关闭自动裁边", 1600);
}

void App::toggleOriginalCrop() {
    if (!fixedDoc()) return;
    if (!comic.autoCrop) {
        notice(L"请先开启自动裁边（C）", 1500);
        return;
    }
    FixedPrefs next = comic;
    next.showOriginal = !comic.showOriginal;
    applyFixedPrefs(next);
    notice(next.showOriginal ? L"原图对照：显示未裁边原图" : L"已恢复裁边视图", 1400);
}

void App::stepCropSafety(float delta) {
    if (!fixedDoc()) return;
    FixedPrefs next = comic;
    next.cropSafety = clamp(comic.cropSafety + delta, 0.f, 0.08f);
    applyFixedPrefs(next);
}

bool App::handleComicAction(Action act, int arg) {
    if (!fixedDoc() && act != Action::ComicMenuOpen) return false;
    switch (act) {
    case Action::ComicMenuOpen:
        if (!fixedDoc()) return false;
        popupAt = {clamp(popupAt.x > 0 ? popupAt.x : W - 260.f, 12.f, W - 320.f), 53.f};
        setPopup(Popup::ComicMenu);
        return true;
    case Action::ComicModeSet: {
        FixedPrefs next = comic;
        next.mode = PageMode(clamp(arg, 0, 3));
        applyFixedPrefs(next);
        return true;
    }
    case Action::ComicDirSet: {
        FixedPrefs next = comic;
        next.dir = ReadDir(clamp(arg, 0, 1));
        applyFixedPrefs(next);
        return true;
    }
    case Action::ComicCoverAlone: {
        FixedPrefs next = comic;
        next.coverAlone = !comic.coverAlone;
        applyFixedPrefs(next);
        return true;
    }
    case Action::ComicAutoCrop:
        toggleAutoCrop();
        return true;
    case Action::ComicOriginalToggle:
        toggleOriginalCrop();
        return true;
    case Action::ComicCropSafety:
        stepCropSafety(arg > 0 ? 0.005f : -0.005f);
        return true;
    case Action::ComicReset:
        setReadMode(ReadMode::Standard);
        settings.resetFixedPrefsFor(doc->path);
        applyFixedPrefs(settings.fixedPrefsFor(doc->path, doc->kind), false);
        queueSave();
        notice(L"已恢复默认版式设置", 1500);
        return true;
    default:
        return false;
    }
}

bool App::comicKey(UINT vk, bool ctrl, bool shift, bool alt, int edit) {
    if (!fixedDoc() || edit != -1 || alt) return false;
    if (ctrl && shift && vk == 'M') {
        popupAt = {W - 340.f, 53.f};
        setPopup(Popup::ComicMenu);
        return true;
    }
    if (ctrl) return false;
    if (shift && vk == 'D') {
        toggleReadDir();
        return true;
    }
    if (shift) return false;
    switch (vk) {
    case 'P': toggleSingleMode(); return true;
    case 'D': toggleDualMode(); return true;
    case 'V': toggleWebtoonMode(); return true;
    case 'C': toggleAutoCrop(); return true;
    case 'O': toggleOriginalCrop(); return true;
    default: return false;
    }
}

void App::paintComicMenuPopup() {
    auto &c = colors;
    hits.clear();
    const float pw = 312.f, ph = 424.f;
    const float x = clamp(popupAt.x - pw * .5f, 10.f, W - pw - 10.f);
    const float y = clamp(54.f, 8.f, H - ph - 8.f);
    Rect panel = box(x, y, pw, ph);
    popupRect = panel;
    panelSurface(panel);

    float cx = panel.l + 16.f;
    float cw = pw - 32.f;
    float cy = panel.t + 12.f;

    d.text(L"阅读版式与裁边", box(cx, cy, cw - 32.f, 28), 16, c.ink, ui::strong);
    control(box(panel.r - 36.f, cy + 1.f, 26.f, 26.f), Icon::Close, Action::Cancel, L"关闭  Esc", false, true, 0, 15.f);
    cy += 34.f;
    d.fill(box(cx, cy, cw, 1), c.border);
    cy += 10.f;

    // 1. Page Mode segmented control
    d.text(L"阅读模式", box(cx, cy, 80, 20), ui::caption, c.muted, 600);
    d.text(L"P / D / V", box(cx + cw - 70, cy, 70, 20), 10.5f, c.hint, 400, Align::Right);
    cy += 24.f;
    const wchar_t *modeLabels[] = {L"连续", L"单页", L"双页", L"条漫"};
    const float segGap = 4.f;
    const float segW = (cw - segGap * 3.f) * .25f;
    for (int i = 0; i < 4; ++i) {
        Rect r = box(cx + i * (segW + segGap), cy, segW, 30.f);
        bool on = (int(comic.mode) == i);
        d.fill(r, on ? c.focus : (highlight(r) ? c.hover : c.side), ui::controlRadius);
        d.border(r, on ? c.accent : c.border, ui::controlRadius, on ? 1.3f : 1.f);
        d.text(modeLabels[i], r, 12.5f, on ? c.accent : c.ink, on ? 650 : 500, Align::Center);
        addHit(r, Action::ComicModeSet, wstring(modeLabels[i]) + L"模式", i);
    }
    cy += 40.f;

    // 2. Reading Direction
    d.text(L"翻页方向", box(cx, cy, 80, 20), ui::caption, c.muted, 600);
    d.text(L"Shift + D", box(cx + cw - 70, cy, 70, 20), 10.5f, c.hint, 400, Align::Right);
    cy += 24.f;
    const float halfW = (cw - 6.f) * .5f;
    for (int i = 0; i < 2; ++i) {
        Rect r = box(cx + i * (halfW + 6.f), cy, halfW, 30.f);
        bool on = (int(comic.dir) == i);
        d.fill(r, on ? c.focus : (highlight(r) ? c.hover : c.side), ui::controlRadius);
        d.border(r, on ? c.accent : c.border, ui::controlRadius, on ? 1.3f : 1.f);
        d.symbol(i == 0 ? Icon::DirectionLTR : Icon::DirectionRTL, r.l + 18.f, r.cy(), 15.f, on ? c.accent : c.muted);
        d.text(i == 0 ? L"左→右 (LTR)" : L"右→左 (RTL)", box(r.l + 30.f, r.t, r.width() - 36.f, r.height()),
               12.f, on ? c.accent : c.ink, on ? 650 : 500, Align::Center);
        addHit(r, Action::ComicDirSet, i == 0 ? L"左到右翻页" : L"右到左翻页（日漫）", i);
    }
    cy += 38.f;

    // 3. First cover alone (for Dual spread)
    auto toggleRow = [&](const wstring &label, const wstring &hint, bool on, Action act, bool enabled = true) {
        Rect r = box(cx, cy, cw, 30.f);
        if (enabled && highlight(r)) d.fill(r, c.hover, ui::controlRadius);
        d.text(label, box(r.l + 2, r.t, cw - 92, r.height()), 12.5f, enabled ? c.ink : c.hint, 500);
        if (!hint.empty()) d.text(hint, box(r.r - 102, r.t, 54, r.height()), 10.5f, c.hint, 400, Align::Right);
        Rect pill = box(r.r - 40.f, r.cy() - 9.5f, 36.f, 19.f);
        d.fill(pill, on && enabled ? c.brand : (enabled ? c.border : c.hover), 9.5f);
        d.dot(on && enabled ? pill.r - 9.5f : pill.l + 9.5f, pill.cy(), 7.f, on && enabled ? c.onBrand : c.panel);
        addHit(r, act, label, 0, enabled);
        cy += 33.f;
    };
    toggleRow(L"首页单独显示（双页）", L"", comic.coverAlone, Action::ComicCoverAlone, comic.mode == PageMode::Dual);

    d.fill(box(cx, cy + 2, cw, 1), c.border);
    cy += 10.f;

    // 4. Auto crop + original toggle + safety gutter
    toggleRow(L"自动裁边（去白/黑边）", L"C", comic.autoCrop, Action::ComicAutoCrop, true);
    toggleRow(L"原图对照（临时恢复）", L"O", comic.showOriginal, Action::ComicOriginalToggle, comic.autoCrop);

    Rect safetyRow = box(cx, cy, cw, 30.f);
    bool safetyOn = comic.autoCrop;
    d.text(L"安全边距", box(safetyRow.l + 2, safetyRow.t, 100, 30), 12.5f, safetyOn ? c.ink : c.hint, 500);
    Rect minusBtn = box(safetyRow.r - 116.f, safetyRow.t + 2.f, 28.f, 26.f);
    Rect valBox = box(safetyRow.r - 84.f, safetyRow.t + 2.f, 52.f, 26.f);
    Rect plusBtn = box(safetyRow.r - 28.f, safetyRow.t + 2.f, 28.f, 26.f);
    d.fill(minusBtn, safetyOn && highlight(minusBtn) ? c.hover : c.side, ui::controlRadius);
    d.border(minusBtn, c.border, ui::controlRadius);
    d.symbol(Icon::Minus, minusBtn.cx(), minusBtn.cy(), 13.f, safetyOn && comic.cropSafety > 0.001f ? c.ink : c.rail);
    addHit(minusBtn, Action::ComicCropSafety, L"减小安全边距", -1, safetyOn && comic.cropSafety > 0.001f);

    d.text(fmtPct(comic.cropSafety), valBox, 12.f, safetyOn ? c.ink : c.hint, 600, Align::Center);

    d.fill(plusBtn, safetyOn && highlight(plusBtn) ? c.hover : c.side, ui::controlRadius);
    d.border(plusBtn, c.border, ui::controlRadius);
    d.symbol(Icon::Plus, plusBtn.cx(), plusBtn.cy(), 13.f, safetyOn && comic.cropSafety < 0.079f ? c.ink : c.rail);
    addHit(plusBtn, Action::ComicCropSafety, L"增大安全边距", 1, safetyOn && comic.cropSafety < 0.079f);
    cy += 34.f;

    // Live crop analysis status badge
    wstring cropStatus = L"裁边未开启";
    if (comic.autoCrop) {
        if (comic.showOriginal) cropStatus = L"当前显示未裁边原图";
        else {
            auto it = crops.find(current);
            if (it == crops.end()) cropStatus = L"正在分析当前页边距…";
            else if (it->second.blank) cropStatus = L"空白页：已保留原尺寸";
            else if (!it->second.trimmed) cropStatus = L"满版/近边内容：已保留原图";
            else {
                auto eff = effectiveCrop(current);
                cropStatus = it->second.darkBorder ? L"已裁深色边 · " : L"已裁浅色边 · ";
                cropStatus += to_wstring(int(eff.width() * 100 + .5f)) + L"%×" +
                              to_wstring(int(eff.height() * 100 + .5f)) + L"%";
            }
        }
    }
    Rect statusBox = box(cx, cy, cw, 26.f);
    d.fill(statusBox, c.side, ui::overlayRadius);
    d.text(cropStatus, statusBox.pad(8, 0), 11.2f, comic.autoCrop ? c.accent : c.muted, 500, Align::Center);
    cy += 34.f;

    // 5. Quick fit/rotate/reset row
    const float qGap = 5.f;
    const float qW = (cw - qGap * 2.f) / 3.f;
    auto qBtn = [&](int idx, const wstring &label, Icon ic, Action a) {
        Rect r = box(cx + idx * (qW + qGap), cy, qW, 28.f);
        d.fill(r, highlight(r) ? c.hover : c.side, ui::controlRadius);
        d.border(r, c.border, ui::controlRadius);
        d.symbol(ic, r.l + 15.f, r.cy(), 13.f, c.ink);
        d.text(label, box(r.l + 24.f, r.t, r.width() - 28.f, r.height()), ui::caption, c.ink, 500, Align::Center);
        addHit(r, a, label);
    };
    qBtn(0, L"适页", Icon::Fit, Action::FitPage);
    qBtn(1, L"适宽", Icon::Width, Action::FitWidth);
    qBtn(2, L"旋转", Icon::Rotate, Action::Rotate);
    cy += 36.f;

    Rect resetBtn = box(cx, cy, cw, 28.f);
    d.fill(resetBtn, highlight(resetBtn) ? c.hover : c.panel, ui::controlRadius);
    d.border(resetBtn, c.border, ui::controlRadius);
    d.text(L"恢复本书默认版式", resetBtn, ui::caption, c.muted, 500, Align::Center);
    addHit(resetBtn, Action::ComicReset, L"恢复本书默认阅读版式");
}

// ---------------------------------------------------------------------------
// Reading view: turning direction and reading modes, remembered per book
// ---------------------------------------------------------------------------
const wchar_t *readModeName(ReadMode m) {
    switch (m) {
    case ReadMode::Novel: return L"小说";
    case ReadMode::Comic: return L"漫画";
    default: return L"标准";
    }
}

bool App::modeAvailable(ReadMode m) const {
    if (!doc) return false;
    if (m == ReadMode::Novel) return doc->kind != EXR_CBZ;
    if (m == ReadMode::Comic) return fixedDoc();
    return true;
}

// Long vertical strips read best as one seamless column.
bool App::stripComic() const {
    const int n = min(doc->total(), 24);
    int tall = 0;
    for (int i = 0; i < n; ++i)
        if (doc->pages[i].height > doc->pages[i].width * 2.2) ++tall;
    return tall * 2 > n;
}

PageMode App::presetPages(ReadMode m, bool across) const {
    if (m != ReadMode::Comic) return across ? PageMode::Single : PageMode::Continuous;
    if (!across) return PageMode::Webtoon;
    // Facing pages only when the window can show two portrait pages at full height.
    const auto &p = doc->pages[current];
    const float pair = 2.f * p.w(record.rotation) / max(1.f, p.h(record.rotation));
    return pair < 2.f && pair <= 1.05f * W / max(1.f, H - 60.f) ? PageMode::Dual : PageMode::Single;
}

// A reading mode only borrows the page layout. Reading order and cropping are shared.
void App::storeFixedPrefs() {
    FixedPrefs manual = comic;
    if (bookView.page >= 0) {
        bookView.page = int(comic.mode);
        manual.mode = settings.fixedPrefsFor(doc->path, doc->kind).mode;
    }
    settings.setFixedPrefsFor(doc->path, manual);
}

void App::setReadMode(ReadMode m) {
    if (!doc || busy || m == bookView.mode || !modeAvailable(m)) return;
    const bool across = horizontalView();
    focusSide = false;
    if (flowDoc()) {
        const TextPos here = currentTextPos();
        bookView.mode = m;
        bookView.novelFlow = -1;
        activeFlow = activeStyle();
        recompute();
        jump(current, false);
        pinnedTextPos = here;
        scheduleRelayout(false, true);
    } else {
        const auto a = anchor(center());
        const int page = current;
        FixedPrefs next = comic;
        if (bookView.page < 0) {
            bookView.zoom = record.zoom;
            bookView.ratio = record.ratio;
        }
        bookView.mode = m;
        if (m == ReadMode::Standard) {
            bookView.page = -1;
            next.mode = settings.fixedPrefsFor(doc->path, doc->kind).mode;
            record.zoom = bookView.zoom;
            record.ratio = bookView.ratio;
        } else {
            const bool turn = across && !(m == ReadMode::Comic && stripComic());
            next.mode = presetPages(m, turn);
            bookView.page = int(next.mode);
            record.zoom = turn ? Zoom::Page : Zoom::Width;
        }
        applyFixedPrefs(next);
        if (across || fixedPaged() || a.page < 0) jump(page, false);
        else reflow(center(), a);
    }
    queueSave();
    notice(m == ReadMode::Standard ? wstring(L"已返回标准模式，恢复原有设置")
                                   : wstring(readModeName(m)) + L"模式 · 按 Esc 返回标准", 2000);
}

void App::setAcross(bool across) {
    if (!doc || busy) return;
    bookView.picked = true;
    if (flowDoc()) {
        if (!novelFlow() && bookView.flow < 0) bookView.flow = int(activeFlow.mode);
        FlowStyle next = activeFlow;
        next.mode = across ? FlowMode::Paged : FlowMode::Scroll;
        applyFlowStyle(next, true, true);
    } else if (fixedPaged() != across) {
        FixedPrefs next = comic;
        if (bookView.page >= 0) {
            next.mode = presetPages(bookView.mode, across);
            record.zoom = across ? Zoom::Page : Zoom::Width;
        } else {
            (across ? bookView.down : bookView.across) = comic.mode;
            next.mode = across ? bookView.across : bookView.down;
        }
        applyFixedPrefs(next);
    }
    queueSave();
    notice(across ? L"横向 · 左右翻页" : L"纵向 · 上下连续阅读", 1400);
}

// Several small wheel events, as sent by touchpads, add up to a single page turn.
int App::wheelTurn(float steps) {
    if (steps * wheelRest < 0) wheelRest = 0;
    wheelRest += steps;
    if (std::fabs(wheelRest) < .999f) return 0;
    const int turn = wheelRest > 0 ? 1 : -1;
    wheelRest = 0;
    return turn;
}

// -1 / 1 for the left / right margin that turns a page. Text, links, highlights and
// enlarged pages keep their usual click behavior.
int App::turnZone(Point p) const {
    if (!doc || busy || popup != Popup::None || panMode || !viewport.has(p) || !horizontalView() ||
        !(bookView.picked || focusView())) return 0;
    if (fixedDoc() && (record.zoom == Zoom::Free || spreadOverflows())) return 0;
    const float edge = min(viewport.width() * .24f, 260.f);
    const int side = p.x < viewport.l + edge ? -1 : p.x >= viewport.r - edge ? 1 : 0;
    if (!side || hitLink(p) || hitText(p, true).valid() || !findNoteAt(p).empty()) return 0;
    return side;
}

bool App::handleViewAction(Action act, int arg) {
    switch (act) {
    case Action::ViewOpen:
        if (doc) setPopup(Popup::View);
        return true;
    case Action::ViewMode:
        setReadMode(ReadMode(clamp(arg, 0, 2)));
        return true;
    case Action::ViewTurn:
        setAcross(arg == 0);
        return true;
    default:
        return false;
    }
}

bool App::viewKey(UINT vk, bool ctrl, bool shift, bool alt, int edit) {
    if (!doc || alt || edit != -1) return false;
    const bool open = popup == Popup::View;
    if (open && (vk == VK_CONTROL || vk == VK_SHIFT)) return true;
    if (ctrl && shift && vk == 'V') {
        if (open) setPopup(Popup::None);
        else doAction(Action::ViewOpen);
        return true;
    }
    if (ctrl && shift && vk == 'H') {
        doAction(Action::ViewTurn, horizontalView() ? 1 : 0);
        return true;
    }
    if (!open || ctrl) return false;
    switch (vk) {
    case 'H': doAction(Action::ViewTurn, 0); return true;
    case 'V': doAction(Action::ViewTurn, 1); return true;
    case '1': case '2': case '3': doAction(Action::ViewMode, int(vk - '1')); return true;
    case 'D':
        if (fixedDoc()) doAction(Action::ComicDirSet, comic.dir == ReadDir::RTL ? 0 : 1);
        return true;
    case VK_RETURN: setPopup(Popup::None); return true;
    default: return false;
    }
}

void App::viewButton(Rect r, bool label) {
    auto &c = colors;
    const bool across = horizontalView(), open = popup == Popup::View;
    viewX = r.cx();
    const wstring tip = wstring(L"阅读方式：") + readModeName(bookView.mode) +
        (across ? L" · 横向左右翻页" : L" · 纵向连续阅读") + L"  Ctrl + Shift + V";
    if (!label) {
        control(r, Icon::Book, Action::ViewOpen, tip, open);
        return;
    }
    d.fill(r, open ? c.focus : highlight(r) ? c.hover : c.side, ui::controlRadius);
    d.border(r, open ? c.accent : c.border, ui::controlRadius);
    d.symbol(across ? Icon::PagedMode : Icon::ScrollMode, r.l + 17.f, r.cy(), 15.f, c.accent);
    wstring text = across ? L"横向" : L"纵向";
    if (focusView()) text = wstring(readModeName(bookView.mode)) + L" · " + text;
    d.text(text, {r.l + 30.f, r.t, r.r - 18.f, r.b}, 12.5f, c.ink, 600);
    d.symbol(Icon::Down, r.r - 11.f, r.cy(), ui::caption, c.muted);
    addHit(r, Action::ViewOpen, tip);
}

// Novel and comic modes keep only what reading needs. Esc or 标准 brings the full bar back.
void App::toolbarFocus() {
    auto &c = colors;
    d.fill(box(0, 0, W, ui::toolbar), c.panel);
    d.fill(box(0, ui::toolbar-1, W, 1), c.border);
    auto button = [&](float x, Icon icon, Action a, const wstring &tip, bool selected = false, bool enabled = true) {
        control(box(x, 10, 36, 36), icon, a, tip, selected, enabled);
    };
    Rect brand = box(14, 13, 30, 30);
    d.logo(brand);
    addHit(brand.pad(-3, -3), Action::Home, L"返回首页  Ctrl + W");
    button(54, Icon::Sidebar, Action::Sidebar, L"切换侧栏  F4", visibleSidebar);

    const float right = W - 344.f, groupW = 219.f;
    const float start = clamp((W - groupW) * .5f, 104.f, max(104.f, right - groupW - 10.f));
    if (start > 180.f) {
        Rect title = box(104, 7, start - 116.f, 42);
        d.text(shortTitle(doc->path), title, 13, c.ink, 600);
        addHit(title, Action::Properties, doc->path.filename().wstring());
    }
    const int step = facingFlow() ? 2 : 1;
    const int at = fixedPaged() ? activeSpread() : current / step;
    const int last = fixedPaged() ? int(spreads.size()) - 1 : (doc->total() - 1) / step;
    const bool rtl = isRTL();
    d.fill(box(start, 10, 219, 36), c.side, ui::controlRadius);
    float x = start;
    button(x, Icon::Prev, Action::Prev, rtl ? L"下一页  ←" : L"上一页  ←", false, rtl ? at < last : at > 0);
    x += 42;
    pageEdit = box(x, 12, 48, 32);
    fieldSurface(pageEdit,editSelection==0);
    if (testing || editSelection != 0) d.text(to_wstring(current + 1), pageEdit, ui::body, c.ink, ui::strong, Align::Center);
    addHit(pageEdit, Action::Page, L"跳转页码  Ctrl + G");
    x += 53;
    d.text(L"/  " + to_wstring(doc->total()), box(x, 10, 82, 36), 13, c.muted);
    x += 88;
    button(x, Icon::Next, Action::Next, rtl ? L"上一页  →" : L"下一页  →", false, rtl ? at > 0 : at < last);

    x = right;
    viewButton(box(x, 12, 122, 32), true);
    x += 128;
    Rect back = box(x, 12, 58, 32);
    d.fill(back, highlight(back) ? c.hover : c.side, ui::controlRadius);
    d.border(back, c.outline, ui::controlRadius);
    d.text(L"标准", back, 12.5f, c.ink, 600, Align::Center);
    addHit(back, Action::ViewMode, L"返回标准模式  Esc", int(ReadMode::Standard));
    x += 64;
    const bool marked = record.marks.contains(current);
    button(x, marked ? Icon::Marked : Icon::Bookmark, Action::Bookmark,
           marked ? L"移除书签  Ctrl + B" : L"添加书签  Ctrl + B", marked);
    x += 39;
    button(x, fullscreen ? Icon::ExitFull : Icon::Full, Action::Fullscreen, L"切换全屏  F11", fullscreen);
    button(W - 48, Icon::More, Action::More, L"更多选项", popup == Popup::More);
}

void App::paintViewPopup() {
    auto &c = colors;
    hits.clear();
    const bool across = horizontalView();
    const float pw = min(372.f, W - 20.f), ph = 342.f;
    Rect panel = popupRect = box(clamp((viewX > 0 ? viewX : W) - pw * .5f, 10.f, W - pw - 10.f),
                                 clamp(54.f, 8.f, max(8.f, H - ph - 8.f)), pw, ph);
    panelSurface(panel);

    const float lx = panel.l + 16.f, cw = pw - 32.f;
    d.text(L"阅读方式", box(lx + 1, panel.t + 8, 100, 32), 16, c.ink, ui::strong);
    d.text(L"Ctrl + Shift + V", box(panel.r - 176, panel.t + 8, 128, 32), ui::caption, c.hint, 400, Align::Right);
    control(box(panel.r - 40, panel.t + 10, 28, 28), Icon::Close, Action::Cancel, L"关闭  Esc", false, true, 0, 16);
    d.fill(box(panel.l + 12, panel.t + 45, pw - 24, 1), c.border);

    float y = panel.t + 54.f;
    auto section = [&](const wstring &name, const wstring &keys) {
        d.text(name, box(lx, y, 120, 20), ui::caption, c.muted, 600);
        d.text(keys, box(lx + cw - 120, y, 120, 20), 10.5f, c.hint, 400, Align::Right);
        y += 24.f;
    };
    auto card = [&](Rect r, bool on, Action act, int arg, const wstring &tip, bool enabled = true) {
        d.fill(r, on ? c.focus : enabled && highlight(r) ? c.hover : c.side, ui::overlayRadius);
        d.border(r, on ? c.accent : c.border, ui::overlayRadius, on ? 1.5f : 1.f);
        if (on) {
            d.dot(r.r - 14.f, r.t + 14.f, 7.f, c.brand);
            d.symbol(Icon::Check, r.r - 14.f, r.t + 14.f, 9.f, c.onBrand);
        }
        addHit(r, act, tip, arg, enabled);
    };

    section(L"翻页方向", L"H / V");
    const float half = (cw - 8.f) * .5f;
    for (int i = 0; i < 2; ++i) {
        Rect r = box(lx + i * (half + 8.f), y, half, 72.f);
        const bool on = (i == 0) == across;
        card(r, on, Action::ViewTurn, i, i == 0 ? L"横向 · 左右翻页" : L"纵向 · 上下连续阅读");
        const Color fg = on ? c.accent : c.muted;
        if (i == 0) {
            d.border(box(r.l + 13, r.cy() - 14, 19, 28), fg, 2.5f, 1.4f);
            d.border(box(r.l + 35, r.cy() - 14, 19, 28), fg, 2.5f, 1.4f);
            d.symbol(Icon::Prev, r.l + 22.f, r.cy(), 10.f, fg);
            d.symbol(Icon::Next, r.l + 45.f, r.cy(), 10.f, fg);
        } else {
            d.border(box(r.l + 18, r.cy() - 20, 30, 18), fg, 2.5f, 1.4f);
            d.border(box(r.l + 18, r.cy() + 2, 30, 18), fg, 2.5f, 1.4f);
            d.symbol(Icon::Down, r.l + 33.f, r.cy() + 11.f, 10.f, fg);
        }
        d.text(i == 0 ? L"横向" : L"纵向", box(r.l + 64, r.t + 13, 60, 24), 15.f, on ? c.accent : c.ink, 650);
        d.text(i == 0 ? L"左右翻页" : L"上下连续阅读", {r.l + 64, r.t + 37, r.r - 6, r.t + 57}, ui::caption, c.muted);
    }
    y += 82.f;

    section(L"阅读模式", L"1 / 2 / 3");
    const float third = (cw - 16.f) / 3.f;
    const Icon icons[] = {Icon::Typography, Icon::Book, Icon::DualPage};
    const wchar_t *notes3[] = {L"完整工具栏", L"舒适排版", L"适页 · 条漫"};
    const wchar_t *tips[] = {L"标准模式：恢复本书原有设置", L"小说模式：专注阅读，按窗口调整字号、行距与边距",
                             L"漫画模式：专注阅读，适合整页、双页与无缝条漫"};
    for (int i = 0; i < 3; ++i) {
        const auto mode = ReadMode(i);
        const bool on = bookView.mode == mode, enabled = modeAvailable(mode);
        Rect r = box(lx + i * (third + 8.f), y, third, 78.f);
        card(r, on, Action::ViewMode, i,
             enabled ? tips[i] : i == 1 ? L"图片漫画请使用漫画模式" : L"漫画模式适用于 PDF、CBZ 等固定页面",
             enabled);
        d.symbol(icons[i], r.cx(), r.t + 21.f, 19.f, !enabled ? c.rail : on ? c.accent : c.muted);
        d.text(readModeName(mode), box(r.l, r.t + 35, r.width(), 22), 13.5f, !enabled ? c.hint : on ? c.accent : c.ink,
               650, Align::Center);
        d.text(notes3[i], box(r.l + 2, r.t + 55, r.width() - 4, 18), 10.8f, enabled ? c.muted : c.hint, 400, Align::Center);
    }
    y += 88.f;

    if (fixedDoc()) {
        d.text(L"翻页顺序", box(lx, y, 70, 30), 12.f, c.ink, 500);
        const float segW = (cw - 80.f) * .5f;
        for (int i = 0; i < 2; ++i) {
            Rect r = box(lx + 76.f + i * (segW + 4.f), y, segW, 30.f);
            const bool on = int(comic.dir) == i;
            d.fill(r, on ? c.focus : highlight(r) ? c.hover : c.side, ui::controlRadius);
            d.border(r, on ? c.accent : c.border, ui::controlRadius, on ? 1.3f : 1.f);
            d.text(i == 0 ? L"左 → 右" : L"右 → 左（日漫）", r, 12.f, on ? c.accent : c.ink, on ? 650 : 500, Align::Center);
            addHit(r, Action::ComicDirSet, i == 0 ? L"从左到右翻页" : L"从右到左翻页", i);
        }
    } else {
        // Writing direction is typography and stays independent of the turning direction.
        d.text(wstring(L"文字书写：") + (activeFlow.verticalRL ? L"竖排" : L"横排 / 原书") + L"，不受翻页方向影响",
               box(lx, y, cw - 86.f, 30), ui::caption, c.muted);
        Rect r = box(lx + cw - 80.f, y, 80.f, 30.f);
        d.fill(r, highlight(r) ? c.hover : c.side, ui::controlRadius);
        d.border(r, c.border, ui::controlRadius);
        d.text(L"排版设置", r, 12.f, c.ink, 500, Align::Center);
        addHit(r, Action::TypoOpen, L"字号、主题与竖排  Ctrl + T");
    }
    y += 38.f;
    d.text(!settings.remember ? L"阅读记录已关闭，仅本次打开有效" :
           focusView() ? L"自动记住本书的选择 · 阅读时按 Esc 返回标准" : L"自动记住本书的选择，不影响其他书籍",
           box(lx, y, cw, 20), ui::caption, c.hint);
}

} // namespace desk
