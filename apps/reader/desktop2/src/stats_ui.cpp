// SPDX-License-Identifier: MIT
#include "app.h"
#include <shobjidl.h>
#include <cstdio>

namespace desk {
namespace {
constexpr Color white = 0xffffff;

const wchar_t *weekdayShort(int w) {
    static constexpr const wchar_t *names[7] = {L"一", L"二", L"三", L"四", L"五", L"六", L"日"};
    return names[clamp(w, 0, 6)];
}

const wchar_t *weekdayFull(int w) {
    static constexpr const wchar_t *names[7] = {
        L"星期一", L"星期二", L"星期三", L"星期四", L"星期五", L"星期六", L"星期日"};
    return names[clamp(w, 0, 6)];
}

// Consistent 5-step color scale used identically by both heatmap cells and legend.
Color statsHeatColor(int level, bool dark) {
    static constexpr Color light[5] = {0xf0efee, 0xfbe6de, 0xf4ae96, 0xbd4028, 0x8c2c1b};
    static constexpr Color darkP[5] = {0x343940, 0x4b302b, 0x713526, 0x983622, 0xbd4028};
    int idx = clamp(level, 0, 4);
    return dark ? darkP[idx] : light[idx];
}

Color statsHeatTextColor(int level, bool dark, const Palette &c) {
    if (level >= 3) return white;
    if (dark && level >= 2) return white;
    return c.ink;
}

LocalDate shiftMonth(LocalDate d, int deltaMonths) {
    int total = d.year * 12 + (d.month - 1) + deltaMonths;
    int y = total / 12;
    int m = total % 12;
    if (m < 0) { m += 12; --y; }
    y = clamp(y, 1970, 9999);
    int day = min(d.day, LocalDate::daysInMonth(y, m + 1));
    return {y, m + 1, max(1, day)};
}

} // namespace

void App::ensureStatsDates() {
    LocalDate today = todayLocalDate();
    if (!statsMonth.valid()) statsMonth = {today.year, today.month, 1};
    if (!statsSelected.valid()) statsSelected = today;
}

void App::queueStatsSave() {
    statsSavePending = true;
    if (hwnd) SetTimer(hwnd, 12, 650, nullptr);
}

void App::saveStats() {
    if (hwnd) KillTimer(hwnd, 12);
    if ((statsSavePending || stats.isDirty()) && !stats.save()) {
        if (!stats.wasCorruptOnLoad())
            notice(L"阅读统计未保存，请检查本地数据目录写入权限。", 3600);
    }
    statsSavePending = false;
}

void App::syncStatsTimer() {
    if (!hwnd || testing) return;
    if (tracker.shouldRunTimer(GetTickCount64())) {
        SetTimer(hwnd, 11, statsHeartbeatIntervalMs, nullptr);
    } else {
        KillTimer(hwnd, 11);
    }
}

void App::statsHeartbeatTick() {
    if (!doc || !tracker.isTrackingEligible()) {
        syncStatsTimer();
        return;
    }
    auto now = ReadingTracker::systemNow();
    u64 credited = tracker.onTick(now);
    if (credited > 0) queueStatsSave();
    syncStatsTimer();
}

void App::openStatsView() {
    ensureStatsDates();
    statsScrollY = 0;
    if (doc) {
        setPopup(Popup::Stats);
    } else {
        homeView = HomeView::Stats;
        clearFocus();
        redraw();
    }
}

void App::exportStatsDialog(ExportFormat fmt) {
    if (busy) return;
    fs::path dest;
    if (testing || quietNative) {
        dest = testSaveChoice;
        testSaveChoice.clear();
    } else if (hwnd) {
        ComPtr<IFileSaveDialog> dialog;
        if (FAILED(CoCreateInstance(CLSID_FileSaveDialog, nullptr, CLSCTX_INPROC_SERVER,
                                    IID_PPV_ARGS(dialog.GetAddressOf())))) {
            notice(L"无法打开保存对话框。");
            return;
        }
        bool isMd = (fmt == ExportFormat::Markdown);
        COMDLG_FILTERSPEC spec[] = {
            {isMd ? L"Markdown 文档 (*.md)" : L"JSON 文件 (*.json)",
             isMd ? L"*.md" : L"*.json"}};
        dialog->SetTitle(L"导出阅读统计");
        dialog->SetFileTypes(1, spec);
        dialog->SetDefaultExtension(isMd ? L"md" : L"json");
        LocalDate today = todayLocalDate();
        wstring name = L"EXReader-阅读统计-" + today.toWKey() + (isMd ? L".md" : L".json");
        dialog->SetFileName(name.c_str());
        FILEOPENDIALOGOPTIONS opts{};
        dialog->GetOptions(&opts);
        dialog->SetOptions(opts | FOS_OVERWRITEPROMPT | FOS_FORCEFILESYSTEM |
                           FOS_PATHMUSTEXIST | FOS_DONTADDTORECENT);
        if (FAILED(dialog->Show(hwnd))) return;
        ComPtr<IShellItem> item;
        if (FAILED(dialog->GetResult(item.GetAddressOf()))) return;
        PWSTR path = nullptr;
        if (SUCCEEDED(item->GetDisplayName(SIGDN_FILESYSPATH, &path))) {
            dest = fs::path(path);
            CoTaskMemFree(path);
        }
    }
    if (dest.empty()) return;
    fs::path guard = doc ? doc->path : fs::path{};
    LocalDate today = todayLocalDate();
    bool ok = (fmt == ExportFormat::Markdown)
        ? stats.exportMarkdown(dest, today, guard)
        : stats.exportJson(dest, guard);
    if (ok) notice(L"已导出阅读统计：" + dest.filename().wstring(), 3200);
    else notice(L"导出失败，请检查目标路径或避免覆盖当前文档。", 3600);
}

void App::selectStatsDate(const LocalDate &d) {
    if (!d.valid()) return;
    statsSelected = d;
    statsMonth = {d.year, d.month, 1};
    redraw();
}

bool App::handleStatsAction(Action act, int arg) {
    ensureStatsDates();
    LocalDate today = todayLocalDate();
    switch (act) {
    case Action::StatsOpen:
        openStatsView();
        return true;
    case Action::StatsClose:
        if (popup == Popup::Stats) setPopup(Popup::None);
        else if (!doc && homeView == HomeView::Stats) {
            homeView = library.items.empty() ? HomeView::Overview : HomeView::Library;
            redraw();
        }
        return true;
    case Action::StatsCalPrev:
        statsMonth = shiftMonth(statsMonth, -1);
        statsMonth.day = 1;
        return true;
    case Action::StatsCalNext:
        statsMonth = shiftMonth(statsMonth, 1);
        statsMonth.day = 1;
        return true;
    case Action::StatsCalToday:
        selectStatsDate(today);
        return true;
    case Action::StatsPickDate:
        selectStatsDate(LocalDate::fromDayIndex(int64_t(arg)));
        return true;
    case Action::StatsGoalStep: {
        int next = clamp(stats.dailyGoalMinutes() + arg, minDailyGoalMinutes, maxDailyGoalMinutes);
        stats.setDailyGoalMinutes(next);
        queueStatsSave();
        notice(L"每日阅读目标已设为 " + to_wstring(next) + L" 分钟", 1600);
        return true;
    }
    case Action::StatsExportMenu:
        setPopup(Popup::ExportStats);
        return true;
    case Action::StatsExportFormat:
        setPopup(doc ? Popup::Stats : Popup::None);
        exportStatsDialog(arg == 1 ? ExportFormat::Json : ExportFormat::Markdown);
        return true;
    case Action::StatsResetAsk:
        setPopup(Popup::ResetStats);
        return true;
    case Action::StatsResetConfirm:
        stats.reset();
        saveStats();
        setPopup(doc ? Popup::Stats : Popup::None);
        notice(L"已清空全部阅读统计数据。", 2400);
        return true;
    case Action::StatsToggleHistory:
        if (!settings.remember) {
            settings.remember = true;
            tracker.onHistoryEnabledChanged(true, ReadingTracker::systemNow());
            if (doc) remember();
            queueSave();
            syncStatsTimer();
            notice(L"已开启阅读记录，开始统计本机阅读时长。", 2200);
        }
        return true;
    case Action::StatsBookOpen: {
        auto list = stats.sortedBooks();
        if (arg >= 0 && size_t(arg) < list.size()) {
            fs::path p(list[arg]->bookKey);
            std::error_code ec;
            if (!fs::exists(p, ec) || ec) {
                notice(L"未找到原始文件，可能已被移动或删除。", 2600);
                return true;
            }
            if (popup == Popup::Stats) setPopup(Popup::None);
            open(p);
        }
        return true;
    }
    case Action::StatsDayBookOpen: {
        auto list = stats.sortedDayBooks(statsSelected);
        if (arg >= 0 && size_t(arg) < list.size()) {
            fs::path p(list[arg].first);
            std::error_code ec;
            if (!fs::exists(p, ec) || ec) {
                notice(L"未找到原始文件，可能已被移动或删除。", 2600);
                return true;
            }
            if (popup == Popup::Stats) setPopup(Popup::None);
            open(p);
        }
        return true;
    }
    default:
        return false;
    }
}

bool App::statsKey(UINT vk, bool ctrl, bool shift, bool /*alt*/, int /*edit*/) {
    if (ctrl && shift && vk == 'S') {
        if (popup == Popup::Stats) setPopup(Popup::None);
        else openStatsView();
        return true;
    }
    bool active = (popup == Popup::Stats) || (!doc && homeView == HomeView::Stats);
    if (!active) return false;
    ensureStatsDates();
    switch (vk) {
    case VK_LEFT:
        selectStatsDate(statsSelected.addDays(-1));
        return true;
    case VK_RIGHT:
        selectStatsDate(statsSelected.addDays(1));
        return true;
    case VK_UP:
        selectStatsDate(statsSelected.addDays(-7));
        return true;
    case VK_DOWN:
        selectStatsDate(statsSelected.addDays(7));
        return true;
    case VK_PRIOR:
        statsMonth = shiftMonth(statsMonth, -1);
        statsMonth.day = 1;
        redraw();
        return true;
    case VK_NEXT:
        statsMonth = shiftMonth(statsMonth, 1);
        statsMonth.day = 1;
        redraw();
        return true;
    case 'T':
        selectStatsDate(todayLocalDate());
        return true;
    case VK_ESCAPE:
        if (popup == Popup::Stats) setPopup(Popup::None);
        else if (!doc && homeView == HomeView::Stats) {
            homeView = library.items.empty() ? HomeView::Overview : HomeView::Library;
            redraw();
        }
        return true;
    default:
        return false;
    }
}

void App::statsHomeView() {
    homeHeader();
    Rect area{0, ui::header, W, H};
    paintStatsDashboard(area, false);
}

void App::paintStatsPopup() {
    const auto &c = colors;
    dimBackground();
    float marginX = W >= 960 ? 44.f : 18.f;
    float marginY = H >= 660 ? 34.f : 18.f;
    float pw = clamp(W - marginX * 2, min(W - 16.f, 680.f), 1080.f);
    float ph = clamp(H - marginY * 2, min(H - 16.f, 440.f), 760.f);
    Rect panel = box((W - pw) * .5f, (H - ph) * .5f, pw, ph);
    popupRect = panel;
    hits.clear();
    d.shadow(panel, ui::overlayRadius, 2.2f);
    d.fill(panel, c.background, ui::overlayRadius);
    d.clip(panel.pad(2, 2));
    paintStatsDashboard(panel, true);
    d.releaseClip();
    d.border(panel, c.border, ui::overlayRadius);
}

void App::paintStatsResetPopup() {
    const auto &c = colors;
    dimBackground();
    float pw = min(430.f, W - 32.f), ph = 212.f;
    Rect r = popupRect = box((W - pw) * .5f, (H - ph) * .5f, pw, ph);
    hits.clear();
    panelSurface(r,true);
    float x = r.l + 26, y = r.t + 22;
    d.text(L"清空阅读统计？", box(x, y - 3, pw - 78, 32), ui::subtitle, c.ink, ui::strong);
    d.text(L"将删除所有每日时长、翻页次数、日历与热力图记录。",
           box(x, y + 38, pw - 52, 26), 13, c.ink);
    d.text(L"书库、批注与原始文档都会保留，建议先导出备份。",
           box(x, y + 68, pw - 52, 24), 12.5f, c.muted);
    control(box(r.r - 48, r.t + 14, 33, 33), Icon::Close, Action::Cancel, L"取消  Esc", false, true, 0, 18);
    action(box(r.r - 224, r.b - 58, 90, 36), L"取消", Icon::None, Action::Cancel);
    action(box(r.r - 122, r.b - 58, 96, 36), L"确认清空", Icon::Trash, Action::StatsResetConfirm, true);
}

void App::paintStatsExportPopup() {
    const auto &c = colors;
    dimBackground();
    float pw = min(420.f, W - 32.f), ph = 228.f;
    Rect r = popupRect = box((W - pw) * .5f, (H - ph) * .5f, pw, ph);
    hits.clear();
    panelSurface(r,true);
    float x = r.l + 26, y = r.t + 22;
    d.text(L"导出阅读统计", box(x, y - 3, pw - 78, 32), ui::subtitle, c.ink, ui::strong);
    d.text(L"导出内容仅包含聚合时长、翻页与书名，不含文档正文。",
           box(x, y + 34, pw - 52, 24), 12.5f, c.muted);
    control(box(r.r - 48, r.t + 14, 33, 33), Icon::Close, Action::Cancel, L"关闭  Esc", false, true, 0, 18);
    auto rowCard = [&](float ry, const wstring &title, const wstring &desc, int fmtArg) {
        Rect cr = box(x, ry, pw - 52, 54);
        d.fill(cr, highlight(cr) ? c.focus : c.side, ui::overlayRadius);
        d.border(cr, highlight(cr) ? c.accent : c.border, ui::overlayRadius);
        d.symbol(Icon::Export, cr.l + 24, cr.cy(), 18, c.accent);
        d.text(title, box(cr.l + 46, cr.t + 7, cr.width() - 58, 22), 13.5f, c.ink, 600);
        d.text(desc, box(cr.l + 46, cr.t + 29, cr.width() - 58, 18), ui::caption, c.muted);
        addHit(cr, Action::StatsExportFormat, title, fmtArg);
    };
    rowCard(y + 68, L"Markdown 报告（.md）", L"适合归档、打印或笔记软件阅读", 0);
    rowCard(y + 132, L"JSON 数据（.json）", L"结构化备份，包含每日与单书明细", 1);
}

void App::paintStatsDashboard(Rect area, bool modal) {
    ensureStatsDates();
    const auto &c = colors;
    const LocalDate today = todayLocalDate();
    const StatsSummary sum = stats.summary(today);
    const int goalMin = stats.dailyGoalMinutes();
    const u64 goalSec = u64(goalMin) * 60ull;

    float padX = area.width() < ui::shelf::large ? ui::lg : ui::xl;
    float innerW = min(ui::contentMax, area.width() - padX * 2 - 12.f);
    float left = area.cx() - innerW * .5f;
    float headerH = 72.f;
    Rect hdr = box(area.l, area.t, area.width(), headerH);
    if (modal) {
        d.fill(hdr.pad(1, 1), c.panel, ui::overlayRadius);
        d.fill(box(hdr.l + 1, hdr.t + 20, hdr.width() - 2, hdr.height() - 20), c.panel);
        d.fill(box(hdr.l, hdr.b - 1, hdr.width(), 1), c.border);
    }

    // Header title + action buttons
    float titleRight = left + innerW - (modal ? 44.f : 0.f);
    bool compactHdr = innerW < 760.f;
    d.symbol(Icon::Stats, left + 12, hdr.t + 27, 22, c.accent);
    d.text(L"阅读统计", box(left + 32, hdr.t + 11, 140, 30), ui::subtitle, c.ink, ui::strong);
    if (!compactHdr) {
        d.text(L"仅记录本机有效前台阅读，不含文档正文",
               box(left + 32, hdr.t + 39, 300, 18), ui::caption, c.muted);
    } else {
        d.text(L"本机有效阅读统计", box(left + 32, hdr.t + 39, 200, 18), ui::caption, c.muted);
    }

    float bx = titleRight;
    auto hdrBtn = [&](float w, const wstring &label, Icon icon, Action act, const wstring &tip, bool danger = false) {
        bx -= w;
        Rect r = box(bx, hdr.t + 18, w, 32);
        bool over = highlight(r);
        d.fill(r, over ? (danger ? c.dangerBg : c.hover) : c.panel, ui::controlRadius);
        d.border(r, over ? (danger ? c.accent : c.hint) : c.border, ui::controlRadius);
        Color fg = danger && over ? c.accent : c.ink;
        float tw = d.measure(label, 12.2f, 500);
        float lx = r.cx() - (tw + (icon != Icon::None ? 20.f : 0.f)) * .5f;
        if (icon != Icon::None) d.symbol(icon, lx + 7, r.cy(), 14.5f, danger ? c.accent : c.muted);
        d.text(label, box(lx + (icon != Icon::None ? 20.f : 0.f), r.t, tw + 4, r.height()), 12.2f, fg, 500);
        addHit(r, act, tip);
        bx -= 8.f;
    };
    if (modal) {
        control(box(left + innerW - 32, hdr.t + 18, 32, 32), Icon::Close, Action::StatsClose,
                L"关闭统计  Esc", false, true, 0, 18);
    }
    hdrBtn(compactHdr ? 66.f : 74.f, L"重置", Icon::Trash, Action::StatsResetAsk, L"清空阅读统计（需确认）", true);
    hdrBtn(compactHdr ? 66.f : 74.f, L"导出", Icon::Export, Action::StatsExportMenu, L"导出统计为 Markdown 或 JSON");

    // Daily goal stepper pill
    float goalW = compactHdr ? 132.f : 156.f;
    bx -= goalW;
    Rect goalPill = box(bx, hdr.t + 18, goalW, 32);
    d.fill(goalPill, c.panel, ui::controlRadius);
    d.border(goalPill, c.border, ui::controlRadius);
    control(box(goalPill.l, goalPill.t, 32, 32), Icon::Minus, Action::StatsGoalStep,
            L"每日目标减少 5 分钟", false, goalMin > minDailyGoalMinutes, -5, 13);
    d.text((compactHdr ? L"目标 " : L"每日 ") + to_wstring(goalMin) + L"分",
           box(goalPill.l + 30, goalPill.t, goalW - 60, 32), 12.f, c.ink, 600, Align::Center);
    control(box(goalPill.r - 32, goalPill.t, 32, 32), Icon::Plus, Action::StatsGoalStep,
            L"每日目标增加 5 分钟", false, goalMin < maxDailyGoalMinutes, 5, 13);

    // Scrollable body
    Rect body{area.l, hdr.b, area.r, area.b - (modal ? 10.f : 6.f)};
    statsBody = body;

    auto drawContent = [&](bool measureOnly) -> double {
        float y = body.t + 12.f - float(measureOnly ? 0.0 : statsScrollY);
        auto hitSafe = [&](Rect r, Action act, const wstring &tip = {}, int arg = 0, bool en = true) {
            if (measureOnly) return;
            Rect vis{max(r.l, body.l), max(r.t, body.t), min(r.r, body.r), min(r.b, body.b)};
            if (vis.height() > 1 && vis.width() > 1) addHit(vis, act, tip, arg, en);
        };

        // Privacy / opt-out notice banner
        if (!settings.remember) {
            Rect banner = box(left, y, innerW, 42);
            if (!measureOnly && banner.intersects(body)) {
                d.fill(banner, c.focus, ui::overlayRadius);
                d.border(banner, c.accent, ui::overlayRadius, 1, .6f);
                d.symbol(Icon::Lock, banner.l + 19, banner.cy(), 16, c.accent);
                d.text(L"已关闭“保存阅读记录”，暂停统计新的时长与翻页（已有数据保持不变）。",
                       box(banner.l + 36, banner.t, banner.width() - 134, banner.height()), ui::caption, c.ink, 500);
                Rect enableBtn = box(banner.r - 92, banner.t + 7, 82, 28);
                d.fill(enableBtn, c.button(primaryDown(enableBtn),highlight(enableBtn),true), ui::controlRadius);
                d.text(L"开启记录", enableBtn, ui::caption, c.onBrand, 600, Align::Center);
                hitSafe(enableBtn, Action::StatsToggleHistory, L"重新开启本地阅读记录");
            }
            y += 54.f;
        }
        if (stats.wasCorruptOnLoad()) {
            Rect banner = box(left, y, innerW, 38);
            if (!measureOnly && banner.intersects(body)) {
                d.fill(banner, settings.dark ? 0x3a3220 : 0xfff8e1, ui::overlayRadius);
                d.border(banner, settings.dark ? 0x806a30 : 0xe6c875, ui::overlayRadius);
                d.symbol(Icon::Warning, banner.l + 19, banner.cy(), 16, settings.dark ? 0xffcb6b : 0xa67000);
                d.text(L"原统计文件格式异常，已安全保留未被覆盖；点击“重置”可重新开始。",
                       box(banner.l + 36, banner.t, banner.width() - 48, banner.height()), 12.f, c.ink, 500);
            }
            y += 50.f;
        }

        // Row 1: KPI summary cards (4 columns on wide, 2x2 on narrow)
        int kpiCols = innerW >= 740.f ? 4 : 2;
        float kpiGap = ui::md;
        float kpiW = (innerW - kpiGap * (kpiCols - 1)) / kpiCols;
        float kpiH = 100.f;
        struct KpiItem { wstring label, value, sub; Icon icon; float progress; Color tint; };
        float todayPct = clamp(float(sum.todaySeconds) / float(max<u64>(60, goalSec)), 0.f, 1.f);
        KpiItem kpis[4] = {
            {L"今日阅读", formatDurationShort(sum.todaySeconds),
             L"目标 " + to_wstring(goalMin) + L" 分 · " + to_wstring(int(todayPct * 100.f + .5f)) + L"%",
             Icon::Clock, todayPct, c.accent},
            {L"累计阅读", formatDurationShort(sum.totalSeconds),
             kpiW < 210.f ? (L"7天 " + formatDurationShort(sum.weekSeconds))
                          : (L"近7天 " + formatDurationShort(sum.weekSeconds) + L" · 本月 " + formatDurationShort(sum.monthSeconds)),
             Icon::Stats, -1.f, c.muted},
            {L"连续阅读", to_wstring(sum.currentStreak) + L" 天",
             L"最长 " + to_wstring(sum.longestStreak) + L" 天 · 达标连读 " + to_wstring(sum.goalStreak) + L" 天",
             Icon::Flame, -1.f, c.brand},
            {L"阅读规模", to_wstring(sum.totalBooks) + L" 本",
             L"翻页 " + to_wstring(sum.totalPageTurns) + L" · 活跃 " + to_wstring(sum.activeDays) + L" 天",
             Icon::Book, -1.f, c.muted},
        };
        for (int i = 0; i < 4; ++i) {
            int col = i % kpiCols, row = i / kpiCols;
            Rect card = box(left + col * (kpiW + kpiGap), y + row * (kpiH + kpiGap), kpiW, kpiH);
            if (!measureOnly && card.intersects(body)) {
                d.fill(card, i==0 ? c.focus : c.panel, ui::overlayRadius);
                d.border(card, c.border, ui::overlayRadius);
                d.symbol(kpis[i].icon, card.r - 24, card.t + 24, 17, kpis[i].tint);
                d.text(kpis[i].label, box(card.l + 16, card.t + 12, card.width() - 50, 20), 12.f, c.muted, 500);
                d.text(kpis[i].value, box(card.l + 16, card.t + 34, card.width() - 28, 30), 22.f, i==0 ? c.accent : c.ink, ui::strong);
                if (kpis[i].progress >= 0.f) {
                    Rect track = box(card.l + 16, card.b - 13, card.width() - 32, 4);
                    d.fill(track, c.border, 2);
                    if (kpis[i].progress > 0.001f)
                        d.fill(box(track.l, track.t, max(4.f, track.width() * kpis[i].progress), 4), c.brand, 2);
                    d.text(kpis[i].sub, box(card.l + 16, card.t + 63, card.width() - 32, 16), ui::caption, c.muted);
                } else {
                    d.text(kpis[i].sub, box(card.l + 16, card.t + 66, card.width() - 28, 17), ui::caption, c.muted);
                }
            }
        }
        int kpiRows = (4 + kpiCols - 1) / kpiCols;
        y += kpiRows * kpiH + (kpiRows - 1) * kpiGap + ui::lg;

        // Row 2: Calendar (left) + Selected date detail (right), or stacked on narrow
        bool sideBySide = innerW >= 780.f;
        float calW = sideBySide ? clamp(innerW * .48f, 320.f, 470.f) : innerW;
        float detailW = sideBySide ? (innerW - calW - ui::lg) : innerW;
        float cellGap = 4.f;
        float cellW = (calW - 32.f - cellGap * 6.f) / 7.f;
        float cellH = clamp(cellW * .78f, 30.f, 42.f);
        int dim = LocalDate::daysInMonth(statsMonth.year, statsMonth.month);
        int lead = LocalDate{statsMonth.year, statsMonth.month, 1}.weekday();
        int calRows = (lead + dim + 6) / 7;
        float calCardH = 74.f + calRows * (cellH + cellGap) + 12.f;

        Rect calCard = box(left, y, calW, calCardH);
        if (!measureOnly && calCard.intersects(body)) {
            d.fill(calCard, c.panel, ui::overlayRadius);
            d.border(calCard, c.border, ui::overlayRadius);
            d.symbol(Icon::Calendar, calCard.l + 24, calCard.t + 26, 17, c.accent);
            wstring mLabel = to_wstring(statsMonth.year) + L" 年 " + to_wstring(statsMonth.month) + L" 月";
            d.text(mLabel, box(calCard.l + 38, calCard.t + 12, 160, 28), 14.5f, c.ink, 650);

            // Prev / Today / Next buttons
            control(box(calCard.r - 122, calCard.t + 12, 28, 28), Icon::Prev, Action::StatsCalPrev,
                    L"上个月  PgUp", false, true, 0, 14);
            Rect todayBtn = box(calCard.r - 90, calCard.t + 12, 46, 28);
            bool atTodayMonth = (statsMonth.year == today.year && statsMonth.month == today.month &&
                                 statsSelected == today);
            d.fill(todayBtn, highlight(todayBtn) ? c.hover : (atTodayMonth ? c.focus : c.side), ui::controlRadius);
            d.border(todayBtn, atTodayMonth ? c.accent : c.border, ui::controlRadius, 1, atTodayMonth ? .6f : 1.f);
            d.text(L"今天", todayBtn, 11.8f, atTodayMonth ? c.accent : c.ink, 500, Align::Center);
            hitSafe(todayBtn, Action::StatsCalToday, L"跳到今天  T");
            control(box(calCard.r - 40, calCard.t + 12, 28, 28), Icon::Next, Action::StatsCalNext,
                    L"下个月  PgDn", false, true, 0, 14);

            // Weekday header
            float wy = calCard.t + 46.f;
            for (int w = 0; w < 7; ++w) {
                float cx = calCard.l + 16.f + w * (cellW + cellGap);
                d.text(weekdayShort(w), box(cx, wy, cellW, 20), ui::caption, c.muted, 600, Align::Center);
            }
            float gy = wy + 24.f;
            for (int day = 1; day <= dim; ++day) {
                int slot = lead + day - 1;
                int rIdx = slot / 7, cIdx = slot % 7;
                LocalDate ld{statsMonth.year, statsMonth.month, day};
                Rect cell = box(calCard.l + 16.f + cIdx * (cellW + cellGap),
                                gy + rIdx * (cellH + cellGap), cellW, cellH);
                const DayStat *ds = stats.findDay(ld);
                int lv = ds ? stats.levelFor(ds->seconds) : 0;
                bool isToday = (ld == today);
                bool isSel = (ld == statsSelected);
                bool over = highlight(cell);
                Color bg = lv > 0 ? statsHeatColor(lv, settings.dark)
                                  : (over ? c.hover : c.side);
                d.fill(cell, bg, 6);
                if (isSel) d.border(cell.pad(-.5f, -.5f), c.accent, 6.5f, 2.f);
                else if (isToday) d.border(cell, c.brand, ui::controlRadius, 1.3f);
                else if (over) d.border(cell, c.hint, ui::controlRadius, 1.f);
                Color fg = statsHeatTextColor(lv, settings.dark, c);
                d.text(to_wstring(day), box(cell.l, cell.t + 2, cell.width(), cell.height() - (ds && ds->seconds >= 60 ? 9 : 4)),
                       12.f, fg, (isToday || isSel) ? 700 : 500, Align::Center);
                if (ds && ds->seconds >= goalSec) {
                    d.dot(cell.cx(), cell.b - 5.5f, 2.3f, lv >= 3 ? white : c.brand);
                } else if (ds && (ds->seconds > 0 || ds->pageTurns > 0)) {
                    d.dot(cell.cx(), cell.b - 5.5f, 1.8f, lv >= 3 ? white : c.accent, .85f);
                }
                wstring tip = ld.toWLabel();
                if (ds) tip += L" · " + formatDurationShort(ds->seconds) + L" · " + to_wstring(ds->pageTurns) + L" 页";
                else tip += L" · 无阅读记录";
                hitSafe(cell, Action::StatsPickDate, tip, int(ld.dayIndex()));
            }
        }

        // Selected date detail card
        float detailX = sideBySide ? (left + calW + ui::lg) : left;
        float detailY = sideBySide ? y : (y + calCardH + ui::lg);
        auto dayBooks = stats.sortedDayBooks(statsSelected);
        float detailCardH = sideBySide ? calCardH : clamp(148.f + float(min<size_t>(dayBooks.size(), 5)) * 44.f, 180.f, 360.f);
        Rect detCard = box(detailX, detailY, detailW, detailCardH);
        if (!measureOnly && detCard.intersects(body)) {
            d.fill(detCard, c.panel, ui::overlayRadius);
            d.border(detCard, c.border, ui::overlayRadius);
            const DayStat *ds = stats.findDay(statsSelected);
            wstring heading = statsSelected.toWLabel() + L" · " + weekdayFull(statsSelected.weekday());
            d.text(heading, box(detCard.l + 18, detCard.t + 14, detCard.width() - 90, 26), 14.5f, c.ink, 650);
            if (statsSelected == today) {
                Rect tag = box(detCard.r - 62, detCard.t + 16, 44, 22);
                d.fill(tag, c.focus, 5);
                d.text(L"今天", tag, ui::caption, c.accent, 600, Align::Center);
            }
            u64 sec = ds ? ds->seconds : 0;
            int turns = ds ? ds->pageTurns : 0;
            int bCount = ds ? int(ds->books.size()) : 0;
            int pct = int(clamp(float(sec) / float(max<u64>(60, goalSec)), 0.f, 1.f) * 100.f + .5f);

            // Mini metrics strip
            float my = detCard.t + 48.f;
            float mw = (detCard.width() - 36.f - 12.f) / 3.f;
            auto miniMetric = [&](int idx, const wstring &k, const wstring &v) {
                Rect mr = box(detCard.l + 18.f + idx * (mw + 6.f), my, mw, 44);
                d.fill(mr, c.side, 8);
                d.text(v, box(mr.l + 10, mr.t + 5, mr.width() - 16, 20), 14.f, c.ink, 700);
                d.text(k, box(mr.l + 10, mr.t + 25, mr.width() - 16, 15), ui::caption, c.muted);
            };
            miniMetric(0, L"有效时长", formatDurationShort(sec));
            miniMetric(1, L"翻页次数", to_wstring(turns) + L" 页");
            miniMetric(2, sec >= goalSec ? L"已达标" : L"目标达成 " + to_wstring(pct) + L"%", to_wstring(bCount) + L" 本书");

            float ly = my + 56.f;
            d.fill(box(detCard.l + 18, ly - 4, detCard.width() - 36, 1), c.border);
            if (dayBooks.empty()) {
                d.symbol(Icon::Book, detCard.cx(), ly + (detCard.b - ly) * .4f - 10, 24, c.rail);
                d.text(L"这一天没有阅读记录", box(detCard.l + 16, ly + (detCard.b - ly) * .4f + 12,
                       detCard.width() - 32, 22), 12.8f, c.muted, 500, Align::Center);
            } else {
                d.clip(box(detCard.l + 12, ly, detCard.width() - 24, detCard.b - ly - 10));
                float ry = ly + 4.f;
                for (size_t i = 0; i < dayBooks.size(); ++i) {
                    if (ry + 38.f > detCard.b - 6.f) {
                        d.text(L"还有 " + to_wstring(dayBooks.size() - i) + L" 本书籍…",
                               box(detCard.l + 18, ry, detCard.width() - 36, 20), ui::caption, c.muted);
                        break;
                    }
                    const auto &[bKey, dbs] = dayBooks[i];
                    const BookStat *bs = stats.findBook(bKey);
                    wstring title = bs ? (bs->title.empty() ? bs->fileName : bs->title) : bKey;
                    Rect row = box(detCard.l + 14, ry, detCard.width() - 28, 38);
                    if (highlight(row)) d.fill(row, c.hover, ui::controlRadius);
                    d.fileIcon(fs::path(bKey), row.l + 16, row.cy(), 22, c.accent);
                    d.text(title, box(row.l + 32, row.t, row.width() - 156, 38), 12.6f, c.ink, 500);
                    wstring rightStat = formatDurationShort(dbs.seconds);
                    if (dbs.pageTurns > 0) rightStat += L" · " + to_wstring(dbs.pageTurns) + L"页";
                    d.text(rightStat, box(row.r - 122, row.t, 114, 38), ui::caption, c.muted, 500, Align::Right);
                    hitSafe(row, Action::StatsDayBookOpen, title, int(i));
                    ry += 42.f;
                }
                d.releaseClip();
            }
        }
        y += sideBySide ? (calCardH + ui::lg) : (calCardH + ui::lg + detailCardH + ui::lg);

        // Row 3: Year Activity Heatmap
        float hmLabelW = 24.f;
        float hmInnerW = innerW - 32.f - hmLabelW;
        // Choose crisp cell size; show up to 53 weeks (full year), reducing weeks on very narrow panes.
        float hmGap = 2.5f;
        int weeks = 53;
        float hmCell = floorf((hmInnerW - hmGap * (weeks - 1)) / weeks);
        if (hmCell < 7.f) {
            hmCell = 8.f;
            hmGap = 2.f;
            weeks = clamp(int((hmInnerW + hmGap) / (hmCell + hmGap)), 12, 53);
        } else {
            hmCell = min(hmCell, 15.f);
            hmGap = clamp((hmInnerW - hmCell * weeks) / max(1, weeks - 1), 2.f, 4.f);
        }
        float hmCardH = 74.f + 7.f * (hmCell + hmGap) + 22.f;
        Rect hmCard = box(left, y, innerW, hmCardH);
        if (!measureOnly && hmCard.intersects(body)) {
            d.fill(hmCard, c.panel, ui::overlayRadius);
            d.border(hmCard, c.border, ui::overlayRadius);
            wstring hmTitle = weeks >= 52 ? L"年度阅读热力图" : (L"近 " + to_wstring(weeks) + L" 周热力图");
            d.text(hmTitle, box(hmCard.l + 18, hmCard.t + 12, 160, 26), 14.5f, c.ink, 650);
            wstring hmSub = L"近一年 " + formatDurationShort(sum.yearSeconds) + L" · 活跃 " + to_wstring(sum.activeDays) + L" 天";
            if (innerW >= 620.f)
                d.text(hmSub, box(hmCard.l + 148, hmCard.t + 14, innerW - 330, 22), ui::caption, c.muted);

            // Consistent color scale legend ("少" -> level 0..4 -> "多")
            float legX = hmCard.r - 18.f;
            d.text(L"多", box(legX - 18, hmCard.t + 14, 18, 20), ui::caption, c.muted, 400, Align::Right);
            legX -= 22.f;
            for (int lv = 4; lv >= 0; --lv) {
                legX -= 13.f;
                Rect sq = box(legX, hmCard.t + 19, 11, 11);
                d.fill(sq, statsHeatColor(lv, settings.dark), 2.5f);
                legX -= 2.f;
            }
            d.text(L"少", box(legX - 20, hmCard.t + 14, 18, 20), ui::caption, c.muted, 400, Align::Right);

            // Align end week to Sunday of today's week so rows are consistently Mon..Sun
            int64_t endWeekStart = today.dayIndex() - today.weekday();
            int64_t startIdx = endWeekStart - int64_t(weeks - 1) * 7;
            float gridW = weeks * hmCell + (weeks - 1) * hmGap;
            float gridX = hmCard.l + 16.f + hmLabelW + max(0.f, (hmInnerW - gridW) * .5f);
            float gridY = hmCard.t + 62.f;

            // Weekday labels (一, 三, 五)
            for (int r : {0, 2, 4}) {
                float ry = gridY + r * (hmCell + hmGap);
                d.text(weekdayShort(r), box(gridX - 22.f, ry - 1, 16, hmCell + 2), 10.f, c.muted, 400, Align::Right);
            }

            int lastMonth = -1;
            for (int w = 0; w < weeks; ++w) {
                float wx = gridX + w * (hmCell + hmGap);
                LocalDate weekStart = LocalDate::fromDayIndex(startIdx + int64_t(w) * 7);
                if (weekStart.month != lastMonth) {
                    lastMonth = weekStart.month;
                    if (w > 0 || weekStart.day <= 7) {
                        d.text(to_wstring(weekStart.month) + L"月",
                               box(wx, gridY - 18.f, 34, 15), 10.f, c.muted);
                    }
                }
                for (int r = 0; r < 7; ++r) {
                    LocalDate ld = LocalDate::fromDayIndex(startIdx + int64_t(w) * 7 + r);
                    if (ld > today) continue;
                    const DayStat *ds = stats.findDay(ld);
                    int lv = ds ? stats.levelFor(ds->seconds) : 0;
                    Rect sq = box(wx, gridY + r * (hmCell + hmGap), hmCell, hmCell);
                    d.fill(sq, statsHeatColor(lv, settings.dark), 2.5f);
                    if (ld == statsSelected) d.border(sq.pad(-.6f, -.6f), c.accent, 2.5f, 1.4f);
                    else if (ld == today) d.border(sq, c.ink, 2.5f, 1.f, .5f);
                    wstring tip = ld.toWLabel();
                    if (ds) tip += L" · " + formatDurationShort(ds->seconds) + L" · " + to_wstring(ds->pageTurns) + L" 页";
                    else tip += L" · 无记录";
                    hitSafe(sq, Action::StatsPickDate, tip, int(ld.dayIndex()));
                }
            }
            wstring hint = L"颜色分级：无记录 · <25% 目标 · ≥25% · ≥50% · 达成 " + to_wstring(goalMin) + L" 分钟目标";
            d.text(hint, box(hmCard.l + 18, hmCard.b - 22, innerW - 36, 16), 10.6f, c.hint);
        }
        y += hmCardH + ui::lg;

        // Row 4: Per-book statistics card
        auto allBooks = stats.sortedBooks();
        float bookRowH = 56.f;
        float booksBodyH = allBooks.empty() ? 92.f : float(min<size_t>(allBooks.size(), 12)) * bookRowH + 8.f;
        float booksCardH = 48.f + booksBodyH;
        Rect booksCard = box(left, y, innerW, booksCardH);
        if (!measureOnly && booksCard.intersects(body)) {
            d.fill(booksCard, c.panel, ui::overlayRadius);
            d.border(booksCard, c.border, ui::overlayRadius);
            d.text(L"书籍阅读统计", box(booksCard.l + 18, booksCard.t + 12, 180, 26), 14.5f, c.ink, 650);
            d.text(to_wstring(allBooks.size()) + L" 本", box(booksCard.r - 86, booksCard.t + 14, 68, 22),
                   12.f, c.muted, 500, Align::Right);
            d.fill(box(booksCard.l + 16, booksCard.t + 44, booksCard.width() - 32, 1), c.border);

            if (allBooks.empty()) {
                d.symbol(Icon::Book, booksCard.cx(), booksCard.t + 82, 24, c.rail);
                d.text(L"还没有阅读统计数据，打开任意文档开始阅读即可自动记录。",
                       box(booksCard.l + 20, booksCard.t + 102, booksCard.width() - 40, 24),
                       12.8f, c.muted, 500, Align::Center);
            } else {
                float ry = booksCard.t + 50.f;
                size_t limit = min<size_t>(allBooks.size(), 12);
                for (size_t i = 0; i < limit; ++i) {
                    const BookStat *b = allBooks[i];
                    Rect row = box(booksCard.l + 12, ry, booksCard.width() - 24, bookRowH - 4);
                    if (row.intersects(body)) {
                        if (highlight(row)) d.fill(row, c.hover, ui::controlRadius);
                        else if (i + 1 < limit) d.fill(box(row.l + 8, row.b + 2, row.width() - 16, 1), c.border);
                        d.fileIcon(fs::path(b->bookKey), row.l + 24, row.cy(), 30, c.accent);
                        wstring title = b->title.empty() ? b->fileName : b->title;
                        bool wideRow = row.width() >= 620.f;
                        float rightStatsW = wideRow ? 290.f : 170.f;
                        d.text(title, box(row.l + 48, row.t + 6, row.width() - rightStatsW - 56, 22), 13.5f, c.ink, 600);
                        wstring sub = (b->format.empty() ? L"DOC" : b->format);
                        if (!b->lastDate.empty()) sub += L" · 最近 " + fromUTF8(b->lastDate.c_str());
                        if (b->sessions > 0) sub += L" · " + to_wstring(b->sessions) + L" 次阅读";
                        d.text(sub, box(row.l + 48, row.t + 29, row.width() - rightStatsW - 56, 17), ui::caption, c.muted);

                        // Progress bar
                        if (wideRow && b->totalPages > 0) {
                            float pct = b->progress();
                            Rect track = box(row.r - 290, row.cy() - 3, 94, 6);
                            d.fill(track, c.border, 3);
                            d.fill(box(track.l, track.t, max(4.f, track.width() * pct), 6), c.brand, 3);
                            d.text(to_wstring(int(pct * 100.f + .5f)) + L"%",
                                   box(row.r - 190, row.t, 44, row.height()), ui::caption, c.muted, 500);
                        }
                        d.text(formatDurationShort(b->totalSeconds),
                               box(row.r - 144, row.t + 7, 132, 20), 13.f, c.ink, 650, Align::Right);
                        d.text(L"翻页 " + to_wstring(b->pageTurns) +
                               (b->totalPages > 0 ? (L" · " + to_wstring(b->maxPage + 1) + L"/" + to_wstring(b->totalPages)) : L""),
                               box(row.r - 144, row.t + 28, 132, 17), ui::caption, c.muted, 400, Align::Right);
                        hitSafe(row, Action::StatsBookOpen, title, int(i));
                    }
                    ry += bookRowH;
                }
            }
        }
        y += booksCardH + 24.f;
        return double(y - (body.t + 12.f - float(measureOnly ? 0.0 : statsScrollY))) + 18.0;
    };

    statsContentH = drawContent(true);
    statsScrollY = clamp(statsScrollY, 0., max(0., statsContentH - double(body.height())));
    d.clip(body);
    drawContent(false);
    d.releaseClip();

    // Vertical scrollbar
    if (statsContentH > body.height() + 2.0) {
        Rect track{area.r - 13.f, body.t + 4.f, area.r - 2.f, body.b - 4.f};
        scrollBar(2, track, statsScrollY, statsContentH, body.height());
    }
}

} // namespace desk
