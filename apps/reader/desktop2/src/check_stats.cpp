// SPDX-License-Identifier: MIT
#include "app.h"
#include <cstdio>

namespace desk {
namespace {

// Fixed UTC epoch ms helper for deterministic timezone tests (no CRT tz dependency).
u64 utcMs(int y, int m, int d, int hh = 0, int mm = 0, int ss = 0, int ms = 0) {
    LocalDate ld{y, m, d};
    int64_t day = ld.dayIndex();
    int64_t totalMs = day * 86'400'000LL +
        int64_t(hh) * 3'600'000LL + int64_t(mm) * 60'000LL +
        int64_t(ss) * 1000LL + int64_t(ms);
    return u64(totalMs);
}

bool readTextFile(const fs::path &p, string &out) {
    std::ifstream in(p, std::ios::binary);
    if (!in) return false;
    out.assign(std::istreambuf_iterator<char>(in), std::istreambuf_iterator<char>());
    return true;
}

} // namespace

void App::checkStats(const fs::path &out, const fs::path & /*fixtures*/, std::ostream &log,
                     const std::function<void(bool, const string &)> &check) {
    if (!testing) throw std::logic_error("stats checks require headless mode");
    auto statsDir = out / L"stats-state";
    std::error_code ec;
    fs::remove_all(statsDir, ec);
    fs::create_directories(statsDir, ec);

    log << "--- Milestone 6: Reading Statistics, Calendar & Heatmap ---" << std::endl;

    // 1. LocalDate math, leap years, weekdays, midnight split & DST boundary
    {
        LocalDate leap{2024, 2, 29};
        check(leap.valid() && leap.addDays(1) == LocalDate{2024, 3, 1} &&
              !LocalDate{2025, 2, 29}.valid(),
              "stats date leap-year validation and rollover");
        check(LocalDate{2025, 12, 31}.addDays(1) == LocalDate{2026, 1, 1},
              "stats date year boundary rollover");
        check(LocalDate{2024, 1, 1}.weekday() == 0 && LocalDate{2024, 1, 7}.weekday() == 6,
              "stats Monday-first ISO weekday mapping");
        LocalDate parsed{};
        check(LocalDate::parseKey("2026-12-24", parsed) && parsed == LocalDate{2026, 12, 24} &&
              !LocalDate::parseKey("2026-13-01", parsed) && !LocalDate::parseKey("bad", parsed),
              "stats date key parsing rejects invalid strings");

        // Fixed UTC+8 midnight split: 2026-12-24 15:59:56 UTC == 2026-12-24 23:59:56 UTC+8
        auto tzPlus8 = [](u64) { return 480; };
        u64 s1 = utcMs(2026, 12, 24, 15, 59, 56);
        u64 e1 = utcMs(2026, 12, 25, 16, 0, 4) - 86'400'000ull; // 16:00:04 UTC
        auto parts = splitAcrossLocalMidnight(s1, e1, tzPlus8);
        check(parts.size() == 2 &&
              parts[0].first == LocalDate{2026, 12, 24} && parts[0].second == 4000 &&
              parts[1].first == LocalDate{2026, 12, 25} && parts[1].second == 4000,
              "stats splits active interval cleanly across local UTC+8 midnight");

        // Simulated DST spring-forward offset change (-300 -> -240) across midnight
        auto dstJump = [](u64 ms) {
            return ms >= utcMs(2026, 3, 8, 7, 0, 0) ? -240 : -300;
        };
        auto dstParts = splitAcrossLocalMidnight(
            utcMs(2026, 3, 8, 4, 59, 55), utcMs(2026, 3, 8, 5, 0, 5), dstJump);
        check(dstParts.size() == 2 &&
              dstParts[0].first == LocalDate{2026, 3, 7} && dstParts[0].second == 5000 &&
              dstParts[1].first == LocalDate{2026, 3, 8} && dstParts[1].second == 5000,
              "stats handles local midnight split with DST timezone function");
    }

    // 2. ReadingTracker deterministic event/clock policy tests
    {
        auto unitDir = statsDir / L"tracker-unit";
        StatsStore st(unitDir);
        auto tzUtc = [](u64) { return 0; };
        ReadingTracker tr(st, tzUtc);

        u64 mono = 10'000;
        u64 wall = utcMs(2026, 12, 24, 10, 0, 0);

        // No document loaded -> zero credited
        check(tr.onTick({mono + 5000, wall + 5000}) == 0 && !tr.shouldRunTimer(mono + 5000) &&
              st.empty(),
              "tracker does not count time or run timer without loaded document");

        // Load document (does NOT count initial page as a page turn)
        tr.onDocumentLoaded(L"C:\\Books\\测试.pdf", L"测试.pdf", L"测试书籍", L"PDF", 100, 0, {mono, wall});
        check(tr.hasDocument() && tr.shouldRunTimer(mono) && st.empty(),
              "tracker starts eligible session without fake initial turn or seconds");

        // Normal ticks with sub-second accumulation (400ms * 5 = 2s exactly)
        u64 subSum = 0;
        for (int i = 0; i < 5; ++i) {
            mono += 400; wall += 400;
            subSum += tr.onTick({mono, wall});
        }
        check(subSum == 2 && st.findDay({2026, 12, 24}) && st.findDay({2026, 12, 24})->seconds == 2,
              "tracker accumulates sub-second ticks without double-counting or rounding inflation");

        // Repeated identical tick & backwards monotonic tick -> idempotent 0
        check(tr.onTick({mono, wall}) == 0 && tr.onTick({mono - 100, wall}) == 0,
              "tracker ignores repeated and backwards monotonic ticks");

        // Wall-clock rollback -> discarded safely, no negative or duplicate duration
        u64 beforeRollback = st.findDay({2026, 12, 24})->seconds;
        check(tr.onTick({mono + 5000, wall - 60'000}) == 0 &&
              st.findDay({2026, 12, 24})->seconds == beforeRollback,
              "tracker handles wall-clock rollback safely without negative or duplicate time");
        mono += 5000; wall -= 60'000;

        // Forward wall-clock jump / sleep gap (> 15s) -> rejected
        u64 beforeSleep = st.findDay({2026, 12, 24})->seconds;
        check(tr.onTick({mono + 3'600'000, wall + 3'600'000}) == 0 &&
              st.findDay({2026, 12, 24})->seconds == beforeSleep,
              "tracker rejects 1-hour sleep/suspend gap");
        mono += 3'600'000; wall += 3'600'000;

        // Overnight gap with sudden morning activity -> rejected
        check(tr.onActivity({mono + 28'800'000, wall + 28'800'000}) == 0 &&
              st.findDay({2026, 12, 24})->seconds == beforeSleep,
              "tracker rejects 8-hour overnight idle gap on next activity");
        mono += 28'800'000; wall += 28'800'000;

        // Idle threshold policy: continuous 5s ticks with no activity stop at 120s
        u64 idleAdded = 0;
        u64 idleStart = st.findDay({2026, 12, 24})->seconds;
        for (int i = 0; i < 40; ++i) { // 200 seconds total
            mono += 5000; wall += 5000;
            idleAdded += tr.onTick({mono, wall});
        }
        check(idleAdded == 120 && !tr.shouldRunTimer(mono) &&
              st.findDay({2026, 12, 24})->seconds == idleStart + 120,
              "tracker stops counting at 120s idle threshold and stops timer");

        // Fresh activity resumes tracking
        tr.onActivity({mono, wall});
        check(tr.shouldRunTimer(mono), "tracker resumes eligibility on fresh activity");
        mono += 5000; wall += 5000;
        check(tr.onTick({mono, wall}) == 5, "tracker credits active 5s tick after resume");

        // Inactive focus pauses immediately
        u64 beforeBlur = st.findDay({2026, 12, 24})->seconds;
        tr.onFocusChanged(false, {mono + 2000, wall + 2000});
        mono += 2000; wall += 2000;
        check(st.findDay({2026, 12, 24})->seconds == beforeBlur + 2 && !tr.shouldRunTimer(mono),
              "tracker flushes final 2s on blur and pauses timer");
        mono += 5000; wall += 5000;
        check(tr.onTick({mono, wall}) == 0, "tracker does not count while unfocused");
        tr.onFocusChanged(true, {mono, wall});

        // Minimized pauses immediately
        tr.onMinimizedChanged(true, {mono, wall});
        mono += 5000; wall += 5000;
        check(!tr.shouldRunTimer(mono) && tr.onTick({mono, wall}) == 0,
              "tracker does not count while minimized");
        tr.onMinimizedChanged(false, {mono, wall});

        // Hidden/invisible pauses immediately
        tr.onVisibleChanged(false, {mono, wall});
        mono += 5000; wall += 5000;
        check(!tr.shouldRunTimer(mono) && tr.onTick({mono, wall}) == 0,
              "tracker does not count while hidden");
        tr.onVisibleChanged(true, {mono, wall});

        // Modal dialog pauses immediately
        tr.onModalChanged(true, {mono, wall});
        mono += 5000; wall += 5000;
        check(!tr.shouldRunTimer(mono) && tr.onTick({mono, wall}) == 0,
              "tracker does not count while modal settings/dialog is open");
        tr.onModalChanged(false, {mono, wall});

        // History opt-out suppresses new duration AND page turns
        u64 beforeOptOut = st.findDay({2026, 12, 24})->seconds;
        int turnsBefore = st.findDay({2026, 12, 24})->pageTurns;
        tr.onHistoryEnabledChanged(false, {mono, wall});
        mono += 5000; wall += 5000;
        tr.onTick({mono, wall});
        tr.onPageChanged(5, {mono, wall});
        check(!tr.shouldRunTimer(mono) &&
              st.findDay({2026, 12, 24})->seconds == beforeOptOut &&
              st.findDay({2026, 12, 24})->pageTurns == turnsBefore,
              "tracker respects privacy opt-out for both duration and page turns");
        tr.onHistoryEnabledChanged(true, {mono, wall});

        // Page turns update progress & count only real page changes
        tr.onPageChanged(5, {mono, wall}); // already on page 5 during opt-out -> no retroactive turn
        tr.onPageChanged(6, {mono, wall}); // 5 -> 6 (1st real turn)
        tr.onPageChanged(6, {mono, wall}); // same page -> no extra turn
        tr.onPageChanged(12, {mono + 1000, wall + 1000}); // 6 -> 12 (2nd real turn)
        mono += 1000; wall += 1000;
        auto *bs = st.findBook(L"C:\\Books\\测试.pdf");
        check(bs && bs->pageTurns == 2 && bs->lastPage == 12 && bs->maxPage == 12,
              "tracker records real page turns and ignores same-page no-op");

        // Midnight split through ReadingTracker (2026-12-24 23:59:56 -> 2026-12-25 00:00:04)
        u64 midWall = utcMs(2026, 12, 24, 23, 59, 56);
        u64 midMono = mono + 2000;
        tr.onDocumentClosed({mono, wall});
        tr.onDocumentLoaded(L"C:\\Books\\跨夜.epub", L"跨夜.epub", L"跨夜阅读", L"EPUB", 50, 0, {midMono, midWall});
        u64 d24Before = st.findDay({2026, 12, 24})->seconds;
        u64 creditedMid = tr.onTick({midMono + 8000, midWall + 8000});
        check(creditedMid == 8 &&
              st.findDay({2026, 12, 24})->seconds == d24Before + 4 &&
              st.findDay({2026, 12, 25}) && st.findDay({2026, 12, 25})->seconds == 4,
              "tracker splits active reading across local midnight into both dates");
        tr.onDocumentClosed({midMono + 8000, midWall + 8000});
    }

    // 3. Persistence, privacy, corruption safety, streaks, export & reset
    {
        auto storeDir = statsDir / L"persist";
        StatsStore s(storeDir);
        s.setDailyGoalMinutes(30);
        LocalDate base{2026, 12, 24};
        s.recordDuration(base.addDays(-2), L"C:\\Lib\\A.pdf", L"A.pdf", L"红楼梦", L"PDF", 120, 30, 1800, 1000, true);
        s.recordDuration(base.addDays(-1), L"C:\\Lib\\A.pdf", L"A.pdf", L"红楼梦", L"PDF", 120, 45, 2100, 2000, true);
        s.recordDuration(base, L"C:\\Lib\\B.epub", L"B.epub", L"三体 \"典藏\"", L"EPUB", 300, 80, 900, 3000, true);
        s.recordPageTurn(base, L"C:\\Lib\\B.epub", L"B.epub", L"三体 \"典藏\"", L"EPUB", 300, 81, 3100);
        s.recordDuration(base.addDays(-5), L"C:\\Lib\\B.epub", L"B.epub", L"三体 \"典藏\"", L"EPUB", 300, 10, 600, 500, true);
        s.recordDuration(base.addDays(-6), L"C:\\Lib\\A.pdf", L"A.pdf", L"红楼梦", L"PDF", 120, 5, 1900, 400, true);

        check(s.save(), "stats store saves atomically to stats.json");

        StatsStore reloaded(storeDir);
        reloaded.load();
        auto sum = reloaded.summary(base);
        check(!reloaded.wasCorruptOnLoad() && reloaded.dailyGoalMinutes() == 30 &&
              sum.totalSeconds == 7300 && sum.totalBooks == 2 && sum.activeDays == 5 &&
              sum.currentStreak == 3 && sum.longestStreak == 3 &&
              sum.goalStreak == 2 && sum.goalDays == 3 &&
              sum.todaySeconds == 900 && sum.todayPageTurns == 1,
              "stats store reloads accurately and computes totals, streaks and goals");

        // Heatmap scale consistency
        check(reloaded.levelFor(0) == 0 && reloaded.levelFor(300) == 1 &&
              reloaded.levelFor(450) == 2 && reloaded.levelFor(900) == 3 &&
              reloaded.levelFor(1800) == 4 && reloaded.levelFor(5000) == 4,
              "heatmap color scale levels are monotonic and goal-relative");

        // Privacy check: JSON contains no body text / notes / quotes / passwords
        string rawJson;
        JsonVal parsedStore;
        check(readTextFile(storeDir / L"stats.json", rawJson) && parseJson(rawJson, parsedStore) &&
              parsedStore.get("books") && parsedStore.get("days") &&
              !parsedStore.get("quotes") && !parsedStore.get("body") && !parsedStore.get("password") &&
              rawJson.find("\"quote\"") == string::npos && rawJson.find("\"password\"") == string::npos,
              "stats.json stores only aggregate metrics without document body or secrets");

        // Export Markdown & JSON + source protection
        auto mdPath = storeDir / L"export.md";
        auto jsonPath = storeDir / L"export.json";
        auto protectedDoc = storeDir / L"source.pdf";
        { std::ofstream f(protectedDoc, std::ios::binary); f << "PDF"; }
        check(reloaded.exportMarkdown(mdPath, base, protectedDoc) &&
              reloaded.exportJson(jsonPath, protectedDoc) &&
              !reloaded.exportJson(protectedDoc, protectedDoc),
              "stats export writes MD/JSON and refuses overwriting source document");
        string mdContent, expJsonContent;
        JsonVal expParsed;
        check(readTextFile(mdPath, mdContent) && mdContent.find("EXReader 阅读统计") != string::npos &&
              mdContent.find("红楼梦") != string::npos &&
              readTextFile(jsonPath, expJsonContent) && parseJson(expJsonContent, expParsed) &&
              expParsed.type == JsonVal::Type::Object,
              "exported Markdown and JSON are valid UTF-8 and contain expected Chinese data");

        // Corrupt JSON safety: does NOT crash or overwrite original file
        auto corruptDir = statsDir / L"corrupt";
        fs::create_directories(corruptDir, ec);
        auto corruptFile = corruptDir / L"stats.json";
        const string badContent = "{corrupt json [";
        { std::ofstream f(corruptFile, std::ios::binary); f << badContent; }
        StatsStore cs(corruptDir);
        cs.load();
        check(cs.wasCorruptOnLoad() && cs.empty() && !cs.save(),
              "corrupt stats.json falls back safely without overwriting original file");
        string afterCheck;
        check(readTextFile(corruptFile, afterCheck) && afterCheck == badContent,
              "corrupt stats.json bytes remain untouched on disk");

        // Full-width and ASCII file names are separate books. A key saved by an earlier build
        // follows the file name recorded with it.
        auto widthDir = statsDir / L"width";
        fs::create_directories(widthDir, ec);
        {
            std::ofstream f(widthDir / L"stats.json", std::ios::binary);
            f << "{\"version\":1,\"books\":{\"c:\\\\lib\\\\a.pdf\":{\"fileName\":" << jsonEscape(wstring(L"Ａ.pdf"))
              << ",\"totalSeconds\":60}},\"days\":{\"2026-12-24\":{\"seconds\":60,\"books\":"
                 "{\"c:\\\\lib\\\\a.pdf\":{\"seconds\":60}}}}}";
        }
        StatsStore width(widthDir);
        width.load();
        check(width.findBook(L"C:\\Lib\\Ａ.pdf") && !width.findBook(L"C:\\Lib\\A.pdf"),
              "legacy stats key follows its recorded full-width file name");
        width.recordDuration(base, L"C:\\Lib\\A.pdf", L"A.pdf", L"A", L"PDF", 10, 1, 30, 1000, true);
        check(width.save(), "stats with full-width and ASCII names save");
        StatsStore widthReloaded(widthDir);
        widthReloaded.load();
        auto *wideStat = widthReloaded.findBook(L"c:\\lib\\ａ.PDF");
        auto *asciiStat = widthReloaded.findBook(L"c:\\lib\\a.PDF");
        auto *widthDay = widthReloaded.findDay(base);
        check(wideStat && asciiStat && wideStat->totalSeconds == 60 && asciiStat->totalSeconds == 30 &&
              widthDay && widthDay->books.size() == 2 && widthDay->seconds == 90,
              "stats keep full-width and ASCII file names apart across reload");
        check(widthReloaded.exportJson(widthDir / L"Ｂ.json", widthDir / L"B.json") &&
              !widthReloaded.exportJson(widthDir / L"ｂ.json", widthDir / L"Ｂ.json"),
              "stats export protects the exact source file only");
        // "\\dir\file" is a share, not "C:\dir\file". The source is only compared, never opened.
        const auto localExport = fs::absolute(widthDir / L"share.json");
        check(widthReloaded.exportJson(localExport, L"\\" + localExport.wstring().substr(2)),
              "stats export tells a network source from a local file");

        // Reset clears data and writes fresh clean JSON
        reloaded.reset();
        check(reloaded.save() && reloaded.empty() && reloaded.dailyGoalMinutes() == 30,
              "confirmed reset clears stats while preserving daily goal");
        StatsStore afterReset(storeDir);
        afterReset.load();
        check(afterReset.empty() && !afterReset.wasCorruptOnLoad() && afterReset.dailyGoalMinutes() == 30,
              "reset persists cleanly across reload");
    }

    // 4. Real offscreen UI checks & screenshots (empty, populated, dark, narrow, high DPI, modal, dialogs)
    {
        auto uiDir = statsDir / L"ui";
        fs::create_directories(uiDir, ec);
        App ui(uiDir, true);
        ui.init(nullptr);
        ui.settings.items.clear();
        ui.settings.remember = true;
        ui.settings.dark = false;
        ui.resize(1336, 838, 1.f);
        ui.paint();

        // Reachable from Home even with zero history!
        auto findHit = [&](Action a, int arg = 0) -> const Hit * {
            for (const auto &h : ui.hits) {
                if (h.act == a && h.enabled && (arg == -999 || h.arg == arg)) return &h;
            }
            return nullptr;
        };
        auto clickAct = [&](Action a, int arg = -999) {
            const Hit *h = findHit(a, arg);
            if (!h) return false;
            Point pt{h->rect.cx(), h->rect.cy()};
            ui.press(pt, 1);
            ui.release(pt, 1);
            return true;
        };

        check(findHit(Action::StatsOpen) != nullptr, "stats tab is reachable from home with empty history");
        clickAct(Action::StatsOpen);
        ui.paint();
        check(ui.homeView == HomeView::Stats, "clicking stats tab opens stats home view");
        ui.shot(out / "stats-home-empty.png");

        // Populate realistic test-only history directly in isolated headless test App (never in production!)
        LocalDate today = todayLocalDate();
        ui.stats.setDailyGoalMinutes(30);
        for (int i = 0; i < 120; ++i) {
            // Deterministic varied reading pattern spanning ~4 months including today & yesterday.
            if ((i % 7 == 3) || (i > 4 && i % 11 == 0)) continue;
            LocalDate d = today.addDays(-i);
            u64 sec = 300ull + u64((i * 419 + 700) % 2700);
            if (i < 5) sec = 1950ull + u64(i * 180);
            if (i == 0) sec = 1560ull; // Today: 26 min / 30 min goal
            const wchar_t *key = (i % 3 == 0) ? L"C:\\Test\\红楼梦.epub" :
                                 (i % 3 == 1) ? L"C:\\Test\\EXReader 阅读指南.pdf" :
                                                L"C:\\Test\\算法导论.pdf";
            const wchar_t *fn = (i % 3 == 0) ? L"红楼梦.epub" :
                                (i % 3 == 1) ? L"EXReader 阅读指南.pdf" :
                                               L"算法导论.pdf";
            const wchar_t *title = (i % 3 == 0) ? L"红楼梦（插图珍藏版）" :
                                   (i % 3 == 1) ? L"EXReader 阅读指南" :
                                                  L"算法导论（第三版）";
            const wchar_t *fmt = (i % 3 == 0) ? L"EPUB" : L"PDF";
            int totalP = (i % 3 == 0) ? 480 : (i % 3 == 1) ? 6 : 720;
            int pg = clamp(totalP - 1 - (i % max(1, totalP / 2)), 0, totalP - 1);
            ui.stats.recordDuration(d, key, fn, title, fmt, totalP, pg, sec, nowEpochMs(), true);
            for (int t = 0; t < max(1, int(sec / 90)); ++t)
                ui.stats.recordPageTurn(d, key, fn, title, fmt, totalP, clamp(pg + t % 3, 0, totalP - 1), nowEpochMs());
        }
        ui.statsSelected = today;
        ui.statsMonth = {today.year, today.month, 1};
        ui.paint();
        ui.shot(out / "stats-home-light.png");

        // Scroll down to capture per-book statistics card visually
        ui.statsScrollY = max(0., ui.statsContentH - double(ui.statsBody.height()));
        ui.paint();
        ui.shot(out / "stats-home-books.png");
        ui.statsScrollY = 0;
        ui.paint();

        // Calendar navigation: prev, next, today & keyboard
        int origYear = ui.statsMonth.year, origMonth = ui.statsMonth.month;
        check(clickAct(Action::StatsCalPrev), "calendar previous month button clickable");
        ui.paint();
        check(ui.statsMonth.month != origMonth || ui.statsMonth.year != origYear,
              "calendar previous month changes displayed month");
        check(clickAct(Action::StatsCalNext), "calendar next month button clickable");
        ui.paint();
        check(ui.statsMonth.month == origMonth && ui.statsMonth.year == origYear,
              "calendar next month restores displayed month");
        ui.key(VK_LEFT, false, false, false);
        check(ui.statsSelected == today.addDays(-1), "Left arrow moves selected calendar date backward");
        ui.key('T', false, false, false);
        check(ui.statsSelected == today, "T key jumps calendar back to today");

        // Goal stepper
        int goalBefore = ui.stats.dailyGoalMinutes();
        check(clickAct(Action::StatsGoalStep, 5) && ui.stats.dailyGoalMinutes() == goalBefore + 5,
              "daily goal +5 button updates goal");
        clickAct(Action::StatsGoalStep, -5);

        // Dark mode, Narrow, High DPI, Privacy banner screenshots
        ui.toggleTheme();
        ui.paint();
        ui.shot(out / "stats-home-dark.png");
        ui.toggleTheme();

        ui.resize(810, 520, 1.f);
        ui.paint();
        ui.shot(out / "stats-home-narrow.png");

        ui.resize(1698, 1062, 1.5f);
        ui.paint();
        ui.shot(out / "stats-home-hidpi.png");

        ui.resize(1336, 838, 1.f);
        ui.settings.remember = false;
        ui.paint();
        ui.shot(out / "stats-home-privacy.png");
        ui.settings.remember = true;

        // Export & Reset confirmation modals
        check(clickAct(Action::StatsExportMenu) && ui.popup == Popup::ExportStats,
              "stats export button opens format picker dialog");
        ui.shot(out / "stats-export-dialog.png");
        ui.testSaveChoice = uiDir / L"ui-export.json";
        check(clickAct(Action::StatsExportFormat, 1) && fs::exists(uiDir / L"ui-export.json"),
              "stats export dialog writes JSON file");
        ui.paint();

        check(clickAct(Action::StatsResetAsk) && ui.popup == Popup::ResetStats,
              "stats reset button opens confirmation modal");
        ui.shot(out / "stats-reset-dialog.png");
        ui.key(VK_ESCAPE, false, false, false);
        check(!ui.stats.empty() && ui.popup == Popup::None,
              "cancelling reset preserves all stats");

        // Reader modal via Ctrl+Shift+S pauses active tracker and resumes on Escape
        ui.open(ui.guide);
        check(ui.settle() && ui.doc != nullptr, "reader opened guide for stats modal check");
        ui.key('S', true, true, false);
        ui.paint();
        check(ui.popup == Popup::Stats && !ui.tracker.isTrackingEligible(),
              "Ctrl+Shift+S opens stats modal inside reader and pauses tracking");
        ui.shot(out / "stats-reader-modal.png");
        ui.key(VK_ESCAPE, false, false, false);
        ui.paint();
        check(ui.popup == Popup::None && ui.tracker.isTrackingEligible(),
              "Escape closes stats modal and resumes tracking");
        ui.closeBook();
    }
}

void App::checkNativeStats(const fs::path & /*out*/, const std::function<void(bool, const string &)> &check) {
    if (!quietNative || testing || hwnd) throw std::logic_error("wrong native stats test mode");
    HWND w = createMainWindow(GetModuleHandleW(nullptr));
    if (!w) { check(false, "native stats window creation"); return; }
    auto close = [](HWND window) { if (IsWindow(window)) DestroyWindow(window); };
    std::unique_ptr<std::remove_pointer_t<HWND>, decltype(close)> guard(w, close);

    // Ensure no background timer runs without a loaded document
    SendMessageW(w, WM_TIMER, 11, 0);
    check(stats.empty() && !tracker.hasDocument() && !tracker.shouldRunTimer(GetTickCount64()),
          "native stats timer produces no fake history with no document");

    // Open guide document
    open(guide);
    check(settle() && doc && tracker.hasDocument(), "native stats tracks loaded document");

    // Ctrl+Shift+S opens stats modal and pauses tracking
    key('S', true, true, false);
    check(popup == Popup::Stats && !tracker.isTrackingEligible(),
          "native Ctrl+Shift+S opens stats modal and pauses tracker");
    SendMessageW(w, WM_TIMER, 11, 0);
    SendMessageW(w, WM_KEYDOWN, VK_ESCAPE, 0);
    check(popup == Popup::None && tracker.isTrackingEligible(),
          "native Escape closes stats modal and resumes tracker");

    // WM_ACTIVATE inactive & WM_SIZE SIZE_MINIMIZED pause tracking
    SendMessageW(w, WM_ACTIVATE, WA_INACTIVE, 0);
    check(!winActive && !tracker.isTrackingEligible(), "native WM_ACTIVATE inactive pauses stats");
    SendMessageW(w, WM_ACTIVATE, WA_ACTIVE, 0);
    check(winActive && tracker.isTrackingEligible(), "native WM_ACTIVATE active resumes stats");

    SendMessageW(w, WM_SIZE, SIZE_MINIMIZED, 0);
    check(winMinimized && !tracker.isTrackingEligible(), "native SIZE_MINIMIZED pauses stats");
    SendMessageW(w, WM_SIZE, SIZE_RESTORED, MAKELPARAM(1180, 770));
    check(!winMinimized && tracker.isTrackingEligible(), "native SIZE_RESTORED resumes stats");

    // Real page turn records in stats.json and persists on close
    jump(1);
    settle();
    check(stats.findBook(currentBookKey()) && stats.findBook(currentBookKey())->pageTurns >= 1,
          "native real page turn records book stat");
    SendMessageW(w, WM_CLOSE, 0, 0);
    check(fs::exists(stats.directory() / L"stats.json"), "native WM_CLOSE persists stats.json atomically");

    StatsStore reloaded(stats.directory());
    reloaded.load();
    check(!reloaded.wasCorruptOnLoad() && reloaded.summary(todayLocalDate()).totalPageTurns >= 1,
          "native stats.json reloads persisted page turns cleanly");
}

} // namespace desk
