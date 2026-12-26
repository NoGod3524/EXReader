// SPDX-License-Identifier: MIT
#include "app.h"
#include <cstdio>

namespace desk {
namespace {
wstring fmt1(float v) {
    wchar_t buf[32];
    std::swprintf(buf, 32, L"%.1f", double(v));
    return buf;
}
wstring fmt2(float v) {
    wchar_t buf[32];
    std::swprintf(buf, 32, L"%.2f", double(v));
    return buf;
}
} // namespace

void App::toolbarFlow() {
    auto &c = colors;
    d.fill(box(0, 0, W, 56), c.panel);
    d.fill(box(0, 55, W, 1), c.border);
    auto button = [&](float x, Icon icon, Action a, const wstring &tip, bool selected = false, bool enabled = true) {
        control(box(x, 10, 36, 36), icon, a, tip, selected, enabled);
    };
    auto divider = [&](float x) { d.fill(box(x, 17, 1, 22), c.border); };
    Rect brand = box(14, 13, 30, 30);
    d.logo(brand);
    addHit(brand.pad(-3, -3), Action::Home, L"返回首页  Ctrl + W");
    button(54, Icon::Sidebar, Action::Sidebar, L"切换侧栏  F4", visibleSidebar);
    button(94, Icon::Open, Action::Open, L"打开文件  Ctrl + O");

    bool showMode = W >= 862;
    bool themeButton = W >= 900;
    bool notesButton = W >= 940;
    bool statsButton = W >= 1000;
    bool syncButton = W >= 1060;
    bool speechButton = W >= 1120;
    bool translateButton = W >= 1190;
    // Narrow windows give the hand button's place to the reading view, More still has both.
    bool handButton = W >= 800, viewLabel = W >= 1290;
    float right = 54.f + 78.f + 39.f + 40.f; // view, search, bookmark, fullscreen
    if (handButton) right += 39.f;
    if (viewLabel) right += 48.f;
    if (notesButton) right += 39.f;
    if (statsButton) right += 39.f;
    if (syncButton) right += 39.f;
    if (speechButton) right += 39.f;
    if (translateButton) right += 39.f;
    if (themeButton) right += 40.f;
    float centerW = showMode ? 430.f : 386.f;
    float start = clamp((W - centerW) * .5f, 137.f, max(137.f, W - right - centerW - 17.f));
    if (start > 267.f) {
        divider(140);
        auto title = shortTitle(doc->path);
        d.text(title, box(154, 7, start - 171, 42), 13, c.ink, 600);
        addHit(box(150, 7, start - 165, 42), Action::Properties, doc->path.filename().wstring());
    }
    float x = start;
    button(x, Icon::Prev, Action::Prev, doc->rtl ? L"下一页  ←" : L"上一页  ←", false,
           doc->rtl ? (current + 1 < doc->total()) : (current > 0));
    x += 36;
    button(x, Icon::Next, Action::Next, doc->rtl ? L"上一页  →" : L"下一页  →", false,
           doc->rtl ? (current > 0) : (current + 1 < doc->total()));
    x += 42;
    pageEdit = box(x, 13, 48, 30);
    d.fill(pageEdit, c.side, 6);
    d.border(pageEdit, editSelection == 0 ? c.accent : c.border, 6);
    if (testing || editSelection != 0) d.text(to_wstring(current + 1), pageEdit, 13, c.ink, 600, Align::Center);
    addHit(pageEdit, Action::Page, L"跳转页码  Ctrl + G");
    x += 53;
    d.text(L"/  " + to_wstring(doc->total()), box(x, 10, 56, 36), 13, c.muted);
    x += 53;
    divider(x);
    x += 9;
    button(x, Icon::Minus, Action::TypoFontSize, L"减小字号  Ctrl + −", false, activeFlow.fontSize > 12.1f);
    // Distinguish decrement vs increment via arg (-1 / +1).
    hits.back().arg = -1;
    x += 37;
    Rect sizeBadge = box(x, 12, 52, 32);
    if (highlight(sizeBadge) || popup == Popup::Typography) d.fill(sizeBadge, c.focus, 6);
    d.text(to_wstring(int(activeFlow.fontSize + .5f)), sizeBadge, 13, popup == Popup::Typography ? c.accent : c.ink, 600, Align::Center);
    addHit(sizeBadge, Action::TypoOpen, L"字号与排版  Ctrl + T");
    x += 53;
    button(x, Icon::Plus, Action::TypoFontSize, L"增大字号  Ctrl + +", false, activeFlow.fontSize < 33.9f);
    hits.back().arg = 1;
    x += 41;
    divider(x);
    x += 8;
    button(x, Icon::Typography, Action::TypoOpen, L"排版与主题  Ctrl + T", popup == Popup::Typography);
    x += 39;
    if (showMode) {
        bool paged = activeFlow.mode == FlowMode::Paged;
        button(x, paged ? Icon::PagedMode : Icon::ScrollMode, Action::TypoMode,
               paged ? L"切换为滚动阅读  Ctrl + M" : L"切换为翻页阅读  Ctrl + M", paged);
    }

    x = W - right;
    viewButton(viewLabel ? box(x, 12, 82, 32) : box(x, 10, 36, 36), viewLabel);
    x += viewLabel ? 87.f : 39.f;
    button(x, Icon::Search, Action::Search, L"搜索全文  Ctrl + F", tab == Tab::Search);
    x += 39;
    bool marked = record.marks.contains(current);
    button(x, marked ? Icon::Marked : Icon::Bookmark, Action::Bookmark,
           marked ? L"移除书签  Ctrl + B" : L"添加书签  Ctrl + B", marked);
    x += 39;
    if (notesButton) {
        button(x, Icon::Note, Action::NotePanel, L"批注与笔记  Ctrl + Shift + N", tab == Tab::Notes);
        x += 39;
    }
    if (statsButton) {
        button(x, Icon::Stats, Action::StatsOpen, L"阅读统计  Ctrl + Shift + S", popup == Popup::Stats);
        x += 39;
    }
    if (syncButton) {
        button(x, Icon::Sync, Action::SyncOpen, L"WebDAV / NAS 同步  Ctrl + Shift + Y", popup == Popup::Sync || popup == Popup::SyncDisconnect);
        x += 39;
    }
    if (speechButton) {
        bool active = speechPhase == SpeechPhase::Speaking || speechPhase == SpeechPhase::Paused;
        button(x, Icon::Speaker, Action::SpeechOpen, L"朗读  Ctrl+Shift+R", popup == Popup::Speech || active);
        x += 39;
    }
    if (translateButton) {
        button(x, Icon::Translate, Action::TranslateOpen, L"选区与整页翻译  Ctrl+Shift+T", popup == Popup::Translate || popup == Popup::TranslateConfirm);
        x += 39;
    }
    if (handButton) {
        button(x, panMode ? Icon::Select : Icon::Hand, Action::Hand,
               panMode ? L"切换文字选择" : L"拖动阅读", panMode);
        x += 39;
    }
    button(x, fullscreen ? Icon::ExitFull : Icon::Full, Action::Fullscreen, L"切换全屏  F11", fullscreen);
    x += 40;
    if (themeButton) {
        button(x, settings.dark ? Icon::Sun : Icon::Moon, Action::SwitchTheme,
               settings.dark ? L"浅色外观" : L"深色外观");
        x += 40;
    }
    divider(x + 1);
    button(W - 48, Icon::More, Action::More, L"更多选项", popup == Popup::More);
}

void App::commitCustomColors() {
    wstring bgText = getEntry(Edit::CustomBg);
    wstring inkText = getEntry(Edit::CustomInk);
    unsigned bg = 0, ink = 0;
    if (!parseHexColor(bgText, bg)) {
        customColorError = L"背景色格式应为 #RRGGBB";
        redraw();
        return;
    }
    if (!parseHexColor(inkText, ink)) {
        customColorError = L"文字色格式应为 #RRGGBB";
        redraw();
        return;
    }
    customColorError.clear();
    FlowStyle next = activeFlow;
    next.theme = ReaderTheme::Custom;
    next.customBg = bg;
    next.customInk = ink;
    double ratio = contrastRatio(bg, ink);
    applyFlowStyle(next, true, true);
    if (ratio < 3.0) {
        customColorError = L"对比度较低，建议调整颜色以保护视力";
    } else if (ratio < 4.5) {
        customColorError = L"对比度一般，可适当加深或提亮";
    }
    setEntry(Edit::CustomBg, formatHexColor(bg));
    setEntry(Edit::CustomInk, formatHexColor(ink));
    redraw();
}

void App::paintTypographyPopup() {
    auto &c = colors;
    hits.clear();
    customBgEdit = {};
    customInkEdit = {};

    const float panelW = min(358.f, W - 24.f);
    const float maxPanelH = max(260.f, H - 70.f);
    const bool isCustom = activeFlow.theme == ReaderTheme::Custom;
    const float estContentH = isCustom ? 704.f : 632.f;
    const float panelH = min(maxPanelH, estContentH + 92.f);
    const float px = clamp(W - panelW - 14.f, 12.f, W - panelW - 12.f);
    const float py = 56.f;
    Rect panel = popupRect = box(px, py, panelW, panelH);

    d.shadow(panel, 13, 1.8f);
    d.fill(panel, c.popup, 13);
    d.border(panel, c.border, 13);

    // Header: Title + Scope toggle (全局 / 本书) + Close
    d.text(L"阅读排版", box(panel.l + 18, panel.t + 8, 96, 32), 15.5f, c.ink, 650);
    Rect scopeTrack = box(panel.r - 156, panel.t + 10, 108, 28);
    d.fill(scopeTrack, c.hover, 7);
    for (int i = 0; i < 2; ++i) {
        Rect seg = box(scopeTrack.l + 2 + i * 52, scopeTrack.t + 2, 52, 24);
        bool on = (i == 1) == typoScopeBook;
        if (on) d.fill(seg, c.panel, 5);
        d.text(i == 0 ? L"全局" : L"本书", seg, 12, on ? c.accent : c.muted, on ? 650 : 500, Align::Center);
        addHit(seg, Action::TypoScope, i == 0 ? L"修改全局默认排版" : L"仅为当前书籍保存独立排版", i);
    }
    control(box(panel.r - 40, panel.t + 10, 28, 28), Icon::Close, Action::Cancel, L"关闭  Esc", false, true, 0, 16);
    d.fill(box(panel.l + 12, panel.t + 44, panel.width() - 24, 1), c.border);

    // Scrollable body
    Rect body = typoBody = {panel.l + 1, panel.t + 45, panel.r - 1, panel.b - 46};
    typoContentH = estContentH;
    typoScrollY = clamp(typoScrollY, 0., max(0., typoContentH - body.height()));
    d.clip(body);

    const float pad = 16.f;
    const float cw = body.width() - pad * 2.f - (typoContentH > body.height() ? 8.f : 0.f);
    const float lx = body.l + pad;
    float y = body.t + 8.f - float(typoScrollY);

    auto sectionLabel = [&](const wstring &label) {
        d.text(label, box(lx, y, cw, 18), 11.f, c.muted, 600);
        y += 20.f;
    };

    auto clipHit = [&](Rect r) -> Rect {
        return {r.l, max(r.t, body.t), r.r, min(r.b, body.b)};
    };

    // 1. Reading mode (滚动 / 翻页)
    sectionLabel(L"阅读模式");
    {
        float segW = (cw - 6.f) * .5f;
        for (int i = 0; i < 2; ++i) {
            Rect r = box(lx + i * (segW + 6.f), y, segW, 30);
            bool on = (i == 0 && activeFlow.mode == FlowMode::Scroll) ||
                      (i == 1 && activeFlow.mode == FlowMode::Paged);
            d.fill(r, on ? c.focus : c.side, 7);
            d.border(r, on ? c.accent : c.border, 7, on ? 1.2f : 1.f);
            d.symbol(i == 0 ? Icon::ScrollMode : Icon::PagedMode, r.l + 24, r.cy(), 14.5f, on ? c.accent : c.muted);
            d.text(i == 0 ? L"滚动阅读" : L"翻页阅读", box(r.l + 40, r.t, r.width() - 48, r.height()),
                   12.f, on ? c.accent : c.ink, on ? 650 : 500, Align::Center);
            if (r.intersects(body)) addHit(clipHit(r), Action::TypoMode, L"", i);
        }
        y += 38.f;
    }

    // 2. Theme swatches
    sectionLabel(L"主题配色");
    {
        const ReaderTheme list[] = {
            ReaderTheme::Paper, ReaderTheme::Day, ReaderTheme::Sepia, ReaderTheme::Dark, ReaderTheme::Custom
        };
        float gap = 6.f;
        float swW = (cw - gap * 4.f) / 5.f;
        for (int i = 0; i < 5; ++i) {
            auto t = list[i];
            auto tc = themePalette(t, activeFlow.customBg, activeFlow.customInk);
            Rect card = box(lx + i * (swW + gap), y, swW, 44);
            bool on = activeFlow.theme == t;
            d.fill(card, tc.bg, 8);
            d.border(card, on ? c.accent : c.border, 8, on ? 2.f : 1.f);
            d.text(L"Aa", box(card.l, card.t + 4, card.width(), 20), 13.5f, tc.ink, 700, Align::Center);
            d.text(tc.name, box(card.l, card.t + 23, card.width(), 17), 10.5f, tc.muted, 500, Align::Center);
            if (card.intersects(body)) addHit(clipHit(card), Action::TypoTheme, tc.name, int(t));
        }
        y += 52.f;
    }

    // Custom hex color Win32 EDIT controls
    if (isCustom) {
        Rect boxRow = box(lx, y, cw, 62);
        d.fill(boxRow, c.side, 8);
        d.border(boxRow, c.border, 8);
        float half = (cw - 84.f) * .5f;
        d.text(L"背景", box(lx + 8, y + 6, 36, 28), 12, c.muted);
        Rect bgChip = box(lx + 40, y + 12, 14, 14);
        d.fill(bgChip, activeFlow.customBg, 3);
        d.border(bgChip, c.border, 3);
        customBgEdit = box(lx + 58, y + 7, max(62.f, half - 22.f), 26);
        d.fill(customBgEdit, c.panel, 5);
        d.border(customBgEdit, editSelection == int(Edit::CustomBg) ? c.accent : c.border, 5);
        if (testing) d.text(formatHexColor(activeFlow.customBg), customBgEdit.pad(4, 0), 11.5f, c.ink);
        if (customBgEdit.intersects(body)) addHit(clipHit(customBgEdit), Action::TypoCustomBg, L"输入背景色 #RRGGBB");

        float ix = lx + cw * .5f + 2.f;
        d.text(L"文字", box(ix, y + 6, 36, 28), 12, c.muted);
        Rect inkChip = box(ix + 32, y + 12, 14, 14);
        d.fill(inkChip, activeFlow.customInk, 3);
        d.border(inkChip, c.border, 3);
        customInkEdit = box(ix + 50, y + 7, max(62.f, half - 22.f), 26);
        d.fill(customInkEdit, c.panel, 5);
        d.border(customInkEdit, editSelection == int(Edit::CustomInk) ? c.accent : c.border, 5);
        if (testing) d.text(formatHexColor(activeFlow.customInk), customInkEdit.pad(4, 0), 11.5f, c.ink);
        if (customInkEdit.intersects(body)) addHit(clipHit(customInkEdit), Action::TypoCustomInk, L"输入文字色 #RRGGBB");

        double ratio = contrastRatio(activeFlow.customBg, activeFlow.customInk);
        wchar_t rbuf[64];
        std::swprintf(rbuf, 64, L"对比度 %.1f : 1", ratio);
        wstring hint = customColorError.empty() ? wstring(rbuf) : customColorError;
        d.text(hint, box(lx + 10, y + 36, cw - 78, 22), 11.f,
               ratio < 4.5 || !customColorError.empty() ? c.accent : c.muted);
        Rect applyBtn = box(lx + cw - 62, y + 36, 54, 21);
        d.fill(applyBtn, highlight(applyBtn) ? c.focus : c.panel, 5);
        d.border(applyBtn, c.border, 5);
        d.text(L"应用", applyBtn, 11.5f, c.accent, 600, Align::Center);
        if (applyBtn.intersects(body)) addHit(clipHit(applyBtn), Action::TypoApplyCustom, L"应用自定义颜色");
        y += 70.f;
    }

    // 3. Fonts (CJK & Latin)
    sectionLabel(L"字体选择（自动回退补齐缺字）");
    auto fontRow = [&](const wstring &label, const wstring &value, int which) {
        Rect r = box(lx, y, cw, 30);
        d.fill(r, highlight(r) ? c.hover : c.side, 7);
        d.border(r, c.border, 7);
        d.text(label, box(r.l + 11, r.t, 64, r.height()), 12.f, c.muted);
        d.text(value, box(r.l + 76, r.t, r.width() - 104, r.height()), 12.f, c.ink, 500, Align::Right);
        d.symbol(Icon::Down, r.r - 16, r.cy(), 12, c.muted);
        if (r.intersects(body)) addHit(clipHit(r), Action::TypoFontMenu, label, which);
        y += 35.f;
    };
    fontRow(L"中文字体", findCjkFont(activeFlow.cjkFont).label, 0);
    fontRow(L"西文字体", findLatinFont(activeFlow.latinFont).label, 1);
    y += 4.f;

    // 4. Typography Steppers
    sectionLabel(L"版式参数");
    auto stepperRow = [&](const wstring &label, const wstring &val, Action a, bool canDec, bool canInc) {
        Rect r = box(lx, y, cw, 28);
        d.text(label, box(r.l, r.t, 92, r.height()), 12.f, c.ink);
        Rect dec = box(r.r - 130, r.t + 1, 32, 26);
        Rect mid = box(r.r - 94, r.t + 1, 58, 26);
        Rect inc = box(r.r - 32, r.t + 1, 32, 26);
        d.fill(dec, highlight(dec) && canDec ? c.hover : c.side, 6);
        d.border(dec, c.border, 6);
        d.symbol(Icon::Minus, dec.cx(), dec.cy(), 13, canDec ? c.ink : c.rail);
        d.fill(mid, c.side, 6);
        d.text(val, mid, 12.f, c.ink, 600, Align::Center);
        d.fill(inc, highlight(inc) && canInc ? c.hover : c.side, 6);
        d.border(inc, c.border, 6);
        d.symbol(Icon::Plus, inc.cx(), inc.cy(), 13, canInc ? c.ink : c.rail);
        if (r.intersects(body)) {
            addHit(clipHit(dec), a, L"减小", -1, canDec);
            addHit(clipHit(inc), a, L"增大", 1, canInc);
        }
        y += 32.f;
    };
    stepperRow(L"字号", to_wstring(int(activeFlow.fontSize + .5f)) + L" px", Action::TypoFontSize,
               activeFlow.fontSize > 12.1f, activeFlow.fontSize < 33.9f);
    stepperRow(L"行距", fmt2(activeFlow.lineHeight), Action::TypoLineHeight,
               activeFlow.lineHeight > 1.21f, activeFlow.lineHeight < 2.39f);
    stepperRow(L"段距", fmt1(activeFlow.paraSpacing) + L" em", Action::TypoParaSpace,
               activeFlow.paraSpacing > 0.01f, activeFlow.paraSpacing < 1.99f);
    stepperRow(L"左右边距", to_wstring(int(activeFlow.marginH + .5f)) + L" px", Action::TypoMarginH,
               activeFlow.marginH > 12.1f, activeFlow.marginH < 119.9f);
    stepperRow(L"上下边距", to_wstring(int(activeFlow.marginV + .5f)) + L" px", Action::TypoMarginV,
               activeFlow.marginV > 12.1f, activeFlow.marginV < 99.9f);
    y += 6.f;

    // 5. Alignment & First-line Indent
    auto chipRow = [&](const wstring &label, std::initializer_list<std::pair<const wchar_t*, int>> items,
                       int activeArg, Action a) {
        d.text(label, box(lx, y, 72, 26), 12.f, c.ink);
        float rx = lx + 74.f;
        float rw = cw - 74.f;
        float gap = 4.f;
        float iw = (rw - gap * float(items.size() - 1)) / float(items.size());
        int idx = 0;
        for (const auto &it : items) {
            Rect chip = box(rx + idx * (iw + gap), y, iw, 26);
            bool on = it.second == activeArg;
            d.fill(chip, on ? c.focus : (highlight(chip) ? c.hover : c.side), 6);
            d.border(chip, on ? c.accent : c.border, 6);
            d.text(it.first, chip, 11.5f, on ? c.accent : c.ink, on ? 650 : 500, Align::Center);
            if (chip.intersects(body)) addHit(clipHit(chip), a, it.first, it.second);
            ++idx;
        }
        y += 32.f;
    };
    chipRow(L"段落对齐", {{L"原书", 0}, {L"左对齐", 1}, {L"两端对齐", 2}}, int(activeFlow.align), Action::TypoAlign);
    chipRow(L"首行缩进", {{L"原书", -1}, {L"无", 0}, {L"1 字", 1}, {L"2 字", 2}}, activeFlow.indent, Action::TypoIndent);
    y += 4.f;

    auto toggleRow = [&](const wstring &label, const wstring &hint, bool on, Action a) {
        Rect r = box(lx, y, cw, 32);
        if (highlight(r)) d.fill(r, c.hover, 7);
        d.text(label, box(r.l + 2, r.t + 1, cw - 62, 17), 12.f, c.ink, 500);
        d.text(hint, box(r.l + 2, r.t + 17, cw - 62, 14), 10.2f, c.muted);
        Rect sw = box(r.r - 40, r.cy() - 9, 36, 18);
        d.fill(sw, on ? c.brand : c.rail, 9);
        d.dot(on ? sw.r - 9 : sw.l + 9, sw.cy(), 6.8f, 0xffffffu);
        if (r.intersects(body)) addHit(clipHit(r), a, label);
        y += 36.f;
    };
    toggleRow(L"竖排阅读", L"从右向左分栏，西文侧排", activeFlow.verticalRL, Action::TypoVertical);
    toggleRow(L"保留原书样式", L"尊重出版商 CSS，关闭后统一版式", activeFlow.publisherCss, Action::TypoPublisherCss);
    toggleRow(L"使用内嵌字体", L"加载电子书自带 @font-face 字体", activeFlow.embeddedFonts, Action::TypoEmbeddedFonts);

    d.releaseClip();
    scrollBar(1, {panel.r - 10, body.t + 4, panel.r - 2, body.b - 4}, typoScrollY, typoContentH, body.height());

    // Footer: Reset + Status
    d.fill(box(panel.l + 12, panel.b - 45, panel.width() - 24, 1), c.border);
    wstring status = reflowing ? L"正在重新排版…" :
        novelFlow() ? L"小说模式：版式仅本书生效" :
        (typoScopeBook ? L"当前：仅本书生效" : L"当前：全局默认");
    d.text(status, box(panel.l + 16, panel.b - 38, 180, 28), 11.5f, reflowing ? c.accent : c.muted);
    Rect rst = box(panel.r - 108, panel.b - 37, 92, 27);
    d.fill(rst, highlight(rst) ? c.hover : c.side, 6);
    d.border(rst, c.border, 6);
    d.symbol(Icon::Reset, rst.l + 16, rst.cy(), 13.f, c.ink);
    d.text(L"恢复默认", box(rst.l + 28, rst.t, rst.width() - 32, rst.height()), 11.5f, c.ink, 500, Align::Center);
    addHit(rst, Action::TypoReset, typoScopeBook ? L"清除本书独立设置并跟随全局" : L"恢复全局默认排版");
}

void App::paintFontMenuPopup() {
    auto &c = colors;
    hits.clear();
    const bool isCjk = fontMenuKind == 0;
    const size_t count = isCjk ? cjkFontOptionCount : latinFontOptionCount;
    const int activeId = isCjk ? activeFlow.cjkFont : activeFlow.latinFont;

    vector<const FontOption *> items;
    for (size_t i = 0; i < count; ++i) {
        const auto &opt = isCjk ? cjkFontOptions[i] : latinFontOptions[i];
        if (fontOptionAvailable(opt, assetsFontsDir, sysFontsDir)) items.push_back(&opt);
    }

    float rowH = 34.f;
    float w = 236.f;
    float h = min(H - 80.f, float(items.size()) * rowH + 44.f);
    float x = clamp(W - w - 26.f, 12.f, W - w - 12.f);
    float y = clamp(240.f, 64.f, max(64.f, H - h - 16.f));
    Rect panel = popupRect = box(x, y, w, h);
    d.shadow(panel, 11, 1.8f);
    d.fill(panel, c.popup, 11);
    d.border(panel, c.border, 11);
    d.text(isCjk ? L"选择中文字体" : L"选择西文字体", box(panel.l + 14, panel.t + 6, w - 50, 26), 13, c.ink, 650);
    control(box(panel.r - 32, panel.t + 6, 24, 24), Icon::Prev, Action::TypoOpen, L"返回排版", false, true, 0, 14);
    d.fill(box(panel.l + 10, panel.t + 34, w - 20, 1), c.border);
    float ry = panel.t + 38.f;
    for (const auto *opt : items) {
        if (ry + rowH > panel.b - 4.f) break;
        Rect r = box(panel.l + 6, ry, w - 12, rowH);
        bool on = opt->id == activeId;
        if (on || highlight(r)) d.fill(r, on ? c.focus : c.hover, 6);
        if (on) d.symbol(Icon::Check, r.l + 18, r.cy(), 14, c.accent);
        d.text(opt->label, box(r.l + 36, r.t, r.width() - 44, r.height()), 12.5f, on ? c.accent : c.ink, on ? 650 : 400);
        addHit(r, Action::TypoFontPick, opt->label, opt->id);
        ry += rowH;
    }
}

bool App::handleFlowAction(Action act, int arg) {
    switch (act) {
    case Action::TypoOpen:
        typoScrollY = 0;
        if (popup == Popup::Typography) setPopup(Popup::None);
        else setPopup(Popup::Typography);
        return true;
    case Action::TypoScope:
        if (!doc) return true;
        typoScopeBook = (arg == 1);
        storeFlowStyle(activeFlow);
        queueSave();
        notice(typoScopeBook ? L"后续调整仅对本书生效" : L"已设为全局默认排版", 1500);
        return true;
    case Action::TypoTheme: {
        FlowStyle next = activeFlow;
        next.theme = ReaderTheme(clamp(arg, 0, 4));
        applyFlowStyle(next, true, true);
        if (next.theme == ReaderTheme::Custom) {
            setEntry(Edit::CustomBg, formatHexColor(next.customBg));
            setEntry(Edit::CustomInk, formatHexColor(next.customInk));
        }
        return true;
    }
    case Action::TypoMode: {
        FlowStyle next = activeFlow;
        if (popup == Popup::Typography)
            next.mode = (arg == 1) ? FlowMode::Paged : FlowMode::Scroll;
        else
            next.mode = activeFlow.mode == FlowMode::Scroll ? FlowMode::Paged : FlowMode::Scroll;
        applyFlowStyle(next, true, true);
        return true;
    }
    case Action::TypoFontMenu:
        fontMenuKind = arg;
        setPopup(Popup::FontMenu);
        return true;
    case Action::TypoFontPick: {
        FlowStyle next = activeFlow;
        if (fontMenuKind == 0) next.cjkFont = arg;
        else next.latinFont = arg;
        setPopup(Popup::Typography);
        applyFlowStyle(next, true, true);
        return true;
    }
    case Action::TypoFontSize: {
        FlowStyle next = activeFlow;
        next.fontSize = clamp(next.fontSize + float(arg), 12.f, 34.f);
        applyFlowStyle(next, true, false);
        return true;
    }
    case Action::TypoLineHeight: {
        FlowStyle next = activeFlow;
        next.lineHeight = clamp(std::round((next.lineHeight + 0.1f * float(arg)) * 100.f) / 100.f, 1.2f, 2.4f);
        applyFlowStyle(next, true, false);
        return true;
    }
    case Action::TypoParaSpace: {
        FlowStyle next = activeFlow;
        next.paraSpacing = clamp(std::round((next.paraSpacing + 0.1f * float(arg)) * 10.f) / 10.f, 0.f, 2.f);
        applyFlowStyle(next, true, false);
        return true;
    }
    case Action::TypoMarginH: {
        FlowStyle next = activeFlow;
        next.marginH = clamp(next.marginH + 4.f * float(arg), 12.f, 120.f);
        applyFlowStyle(next, true, false);
        return true;
    }
    case Action::TypoMarginV: {
        FlowStyle next = activeFlow;
        next.marginV = clamp(next.marginV + 4.f * float(arg), 12.f, 100.f);
        applyFlowStyle(next, true, false);
        return true;
    }
    case Action::TypoIndent: {
        FlowStyle next = activeFlow;
        next.indent = clamp(arg, -1, 2);
        applyFlowStyle(next, true, true);
        return true;
    }
    case Action::TypoAlign: {
        FlowStyle next = activeFlow;
        next.align = TextAlignMode(clamp(arg, 0, 2));
        applyFlowStyle(next, true, true);
        return true;
    }
    case Action::TypoVertical: {
        FlowStyle next = activeFlow;
        next.verticalRL = !next.verticalRL;
        applyFlowStyle(next, true, true);
        return true;
    }
    case Action::TypoPublisherCss: {
        FlowStyle next = activeFlow;
        next.publisherCss = !next.publisherCss;
        applyFlowStyle(next, true, true);
        return true;
    }
    case Action::TypoEmbeddedFonts: {
        FlowStyle next = activeFlow;
        next.embeddedFonts = !next.embeddedFonts;
        applyFlowStyle(next, true, true);
        return true;
    }
    case Action::TypoReset:
        resetFlowStyle();
        if (popup == Popup::Typography) {
            setEntry(Edit::CustomBg, formatHexColor(activeFlow.customBg));
            setEntry(Edit::CustomInk, formatHexColor(activeFlow.customInk));
        }
        return true;
    case Action::TypoCustomBg:
        requestEdit(Edit::CustomBg);
        return true;
    case Action::TypoCustomInk:
        requestEdit(Edit::CustomInk);
        return true;
    case Action::TypoApplyCustom:
        commitCustomColors();
        return true;
    default:
        return false;
    }
}

bool App::flowKey(UINT vk, bool ctrl, bool shift, bool alt, int edit) {
    (void)alt;
    if (edit != -1 && !(ctrl && (vk == 'T' || vk == 'M'))) return false;
    if (ctrl) {
        switch (vk) {
        case 'T':
            doAction(Action::TypoOpen);
            return true;
        case 'M':
            toggleFlowMode();
            return true;
        case VK_OEM_PLUS:
        case VK_ADD:
            stepFlowFontSize(1);
            return true;
        case VK_OEM_MINUS:
        case VK_SUBTRACT:
            stepFlowFontSize(-1);
            return true;
        case '0':
        case VK_NUMPAD0: {
            FlowStyle next = activeFlow;
            next.fontSize = 18.f;
            applyFlowStyle(next, true, true);
            return true;
        }
        default:
            return false;
        }
    }
    if (doc && doc->rtl && (vk == VK_LEFT || vk == VK_RIGHT)) {
        jump(current + (vk == VK_LEFT ? 1 : -1), false);
        return true;
    }
    if (flowPaged()) {
        switch (vk) {
        case VK_LEFT:
            jump(current - 1, false);
            return true;
        case VK_RIGHT:
            jump(current + 1, false);
            return true;
        case VK_NEXT:
        case VK_DOWN:
            jump(current + 1, false);
            return true;
        case VK_PRIOR:
        case VK_UP:
            jump(current - 1, false);
            return true;
        case VK_SPACE:
            jump(current + (shift ? -1 : 1), false);
            return true;
        default:
            break;
        }
    }
    return false;
}
} // namespace desk
