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
        settings.setFixedPrefsFor(doc->path, comic);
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
    d.shadow(panel, 12, 1.8f);
    d.fill(panel, c.popup, 12);
    d.border(panel, c.border, 12);

    float cx = panel.l + 16.f;
    float cw = pw - 32.f;
    float cy = panel.t + 12.f;

    d.text(L"阅读版式与裁边", box(cx, cy, cw - 32.f, 28), 14.5f, c.ink, 700);
    control(box(panel.r - 36.f, cy + 1.f, 26.f, 26.f), Icon::Close, Action::Cancel, L"关闭  Esc", false, true, 0, 15.f);
    cy += 34.f;
    d.fill(box(cx, cy, cw, 1), c.border);
    cy += 10.f;

    // 1. Page Mode segmented control
    d.text(L"阅读模式", box(cx, cy, 80, 20), 11.5f, c.muted, 600);
    d.text(L"P / D / V", box(cx + cw - 70, cy, 70, 20), 10.5f, c.hint, 400, Align::Right);
    cy += 24.f;
    const wchar_t *modeLabels[] = {L"连续", L"单页", L"双页", L"条漫"};
    const float segGap = 4.f;
    const float segW = (cw - segGap * 3.f) * .25f;
    for (int i = 0; i < 4; ++i) {
        Rect r = box(cx + i * (segW + segGap), cy, segW, 30.f);
        bool on = (int(comic.mode) == i);
        d.fill(r, on ? c.focus : (highlight(r) ? c.hover : c.side), 7);
        d.border(r, on ? c.accent : c.border, 7, on ? 1.3f : 1.f);
        d.text(modeLabels[i], r, 12.5f, on ? c.accent : c.ink, on ? 650 : 500, Align::Center);
        addHit(r, Action::ComicModeSet, wstring(modeLabels[i]) + L"模式", i);
    }
    cy += 40.f;

    // 2. Reading Direction
    d.text(L"翻页方向", box(cx, cy, 80, 20), 11.5f, c.muted, 600);
    d.text(L"Shift + D", box(cx + cw - 70, cy, 70, 20), 10.5f, c.hint, 400, Align::Right);
    cy += 24.f;
    const float halfW = (cw - 6.f) * .5f;
    for (int i = 0; i < 2; ++i) {
        Rect r = box(cx + i * (halfW + 6.f), cy, halfW, 30.f);
        bool on = (int(comic.dir) == i);
        d.fill(r, on ? c.focus : (highlight(r) ? c.hover : c.side), 7);
        d.border(r, on ? c.accent : c.border, 7, on ? 1.3f : 1.f);
        d.symbol(i == 0 ? Icon::DirectionLTR : Icon::DirectionRTL, r.l + 18.f, r.cy(), 15.f, on ? c.accent : c.muted);
        d.text(i == 0 ? L"左→右 (LTR)" : L"右→左 (RTL)", box(r.l + 30.f, r.t, r.width() - 36.f, r.height()),
               12.f, on ? c.accent : c.ink, on ? 650 : 500, Align::Center);
        addHit(r, Action::ComicDirSet, i == 0 ? L"左到右翻页" : L"右到左翻页（日漫）", i);
    }
    cy += 38.f;

    // 3. First cover alone (for Dual spread)
    auto toggleRow = [&](const wstring &label, const wstring &hint, bool on, Action act, bool enabled = true) {
        Rect r = box(cx, cy, cw, 30.f);
        if (enabled && highlight(r)) d.fill(r, c.hover, 6);
        d.text(label, box(r.l + 2, r.t, cw - 92, r.height()), 12.5f, enabled ? c.ink : c.hint, 500);
        if (!hint.empty()) d.text(hint, box(r.r - 102, r.t, 54, r.height()), 10.5f, c.hint, 400, Align::Right);
        Rect pill = box(r.r - 40.f, r.cy() - 9.5f, 36.f, 19.f);
        d.fill(pill, on && enabled ? c.brand : (enabled ? c.border : c.hover), 9.5f);
        d.dot(on && enabled ? pill.r - 9.5f : pill.l + 9.5f, pill.cy(), 7.f, 0xffffff);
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
    d.fill(minusBtn, safetyOn && highlight(minusBtn) ? c.hover : c.side, 6);
    d.border(minusBtn, c.border, 6);
    d.symbol(Icon::Minus, minusBtn.cx(), minusBtn.cy(), 13.f, safetyOn && comic.cropSafety > 0.001f ? c.ink : c.rail);
    addHit(minusBtn, Action::ComicCropSafety, L"减小安全边距", -1, safetyOn && comic.cropSafety > 0.001f);

    d.text(fmtPct(comic.cropSafety), valBox, 12.f, safetyOn ? c.ink : c.hint, 600, Align::Center);

    d.fill(plusBtn, safetyOn && highlight(plusBtn) ? c.hover : c.side, 6);
    d.border(plusBtn, c.border, 6);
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
    d.fill(statusBox, c.side, 6);
    d.text(cropStatus, statusBox.pad(8, 0), 11.2f, comic.autoCrop ? c.accent : c.muted, 500, Align::Center);
    cy += 34.f;

    // 5. Quick fit/rotate/reset row
    const float qGap = 5.f;
    const float qW = (cw - qGap * 2.f) / 3.f;
    auto qBtn = [&](int idx, const wstring &label, Icon ic, Action a) {
        Rect r = box(cx + idx * (qW + qGap), cy, qW, 28.f);
        d.fill(r, highlight(r) ? c.hover : c.side, 6);
        d.border(r, c.border, 6);
        d.symbol(ic, r.l + 15.f, r.cy(), 13.f, c.ink);
        d.text(label, box(r.l + 24.f, r.t, r.width() - 28.f, r.height()), 11.5f, c.ink, 500, Align::Center);
        addHit(r, a, label);
    };
    qBtn(0, L"适页", Icon::Fit, Action::FitPage);
    qBtn(1, L"适宽", Icon::Width, Action::FitWidth);
    qBtn(2, L"旋转", Icon::Rotate, Action::Rotate);
    cy += 36.f;

    Rect resetBtn = box(cx, cy, cw, 28.f);
    d.fill(resetBtn, highlight(resetBtn) ? c.hover : c.panel, 6);
    d.border(resetBtn, c.border, 6);
    d.text(L"恢复本书默认版式", resetBtn, 11.8f, c.muted, 500, Align::Center);
    addHit(resetBtn, Action::ComicReset, L"恢复本书默认阅读版式");
}

} // namespace desk
