// SPDX-License-Identifier: MIT
#pragma once
#include "notes.h"

namespace desk {

constexpr size_t maxStatsFileBytes = 32u * 1024u * 1024u;
constexpr int minDailyGoalMinutes = 5;
constexpr int maxDailyGoalMinutes = 600;
constexpr int defaultDailyGoalMinutes = 30;
constexpr u64 statsIdleThresholdMs = 120'000ull;   // 2 minutes without interaction pauses tracking
constexpr u64 statsMaxSegmentDeltaMs = 15'000ull;  // Reject suspend/sleep/debugger gaps > 15s
constexpr u64 statsMaxClockDriftMs = 30'000ull;    // Reject wall-clock jumps vs monotonic clock
constexpr unsigned statsHeartbeatIntervalMs = 5000u;

struct LocalDate {
    int year = 0;
    int month = 0; // 1..12
    int day = 0;   // 1..31

    bool valid() const;
    auto operator<=>(const LocalDate &) const = default;
    int64_t dayIndex() const;
    static LocalDate fromDayIndex(int64_t days);
    LocalDate addDays(int n) const { return fromDayIndex(dayIndex() + n); }
    int weekday() const; // 0 = Monday .. 6 = Sunday
    static int daysInMonth(int year, int month);
    static bool isLeapYear(int year);
    static bool parseKey(const string &key, LocalDate &out);
    string toKey() const;
    wstring toWKey() const;
    wstring toWLabel() const;
    wstring toShortLabel() const;
};

using TzOffsetFn = std::function<int(u64 epochMs)>;

int defaultTzOffsetMinutes(u64 epochMs);
LocalDate localDateFromEpochMs(u64 epochMs, int tzOffsetMinutes);
LocalDate localDateFromEpochMs(u64 epochMs, const TzOffsetFn &tz);
LocalDate todayLocalDate(u64 epochMs = 0, const TzOffsetFn &tz = defaultTzOffsetMinutes);
// Splits an active UTC interval [startEpochMs, endEpochMs] across local calendar midnights.
vector<std::pair<LocalDate, u64>> splitAcrossLocalMidnight(
    u64 startEpochMs, u64 endEpochMs, const TzOffsetFn &tz = defaultTzOffsetMinutes);

int statsHeatmapLevel(u64 seconds, int dailyGoalMinutes);
wstring formatDurationShort(u64 seconds);
wstring formatDurationFull(u64 seconds);
wstring statsFormatLabel(const fs::path &path);

struct DayBookStat {
    u64 seconds = 0;
    int pageTurns = 0;
};

struct DayStat {
    u64 seconds = 0;
    int pageTurns = 0;
    int sessions = 0;
    std::map<wstring, DayBookStat> books; // keyed by normalized lowercase bookKey
};

struct BookStat {
    wstring bookKey;
    wstring fileName;
    wstring title;
    wstring format;
    int totalPages = 0;
    int lastPage = 0;
    int maxPage = 0;
    u64 totalSeconds = 0;
    int pageTurns = 0;
    int sessions = 0;
    string firstDate;
    string lastDate;
    u64 lastEpochMs = 0;

    float progress() const {
        if (totalPages <= 0) return 0.f;
        return clamp(float(maxPage + 1) / float(totalPages), 0.f, 1.f);
    }
};

struct StatsSummary {
    u64 totalSeconds = 0;
    u64 todaySeconds = 0;
    u64 weekSeconds = 0;   // Last 7 days including today
    u64 monthSeconds = 0;  // Calendar month of today
    u64 yearSeconds = 0;   // Last 365 days including today
    int totalPageTurns = 0;
    int todayPageTurns = 0;
    int totalBooks = 0;
    int todayBooks = 0;
    int activeDays = 0;
    int currentStreak = 0; // Consecutive active days (>=60s or >=1 turn), today or yesterday grace
    int longestStreak = 0;
    int goalStreak = 0;    // Consecutive days meeting dailyGoalMinutes, today or yesterday grace
    int goalDays = 0;
};

struct StatsTime {
    u64 monoMs = 0;
    u64 wallMs = 0;
};

// Local reading statistics store backed atomically by base/stats.json.
// Never stores document body, highlights, passwords, or search queries.
class StatsStore {
    fs::path base;
    int goalMinutes = defaultDailyGoalMinutes;
    std::map<string, DayStat> days;
    std::map<wstring, BookStat> books;
    bool corruptOnLoad = false;
    bool dirty = false;
    static std::atomic<u64> tempSeq;

    fs::path storePath() const { return base / L"stats.json"; }
    BookStat &ensureBook(const wstring &bookKey, const wstring &fileName,
                         const wstring &title, const wstring &format,
                         int totalPages, int page, const string &dateKey, u64 epochMs);
public:
    explicit StatsStore(fs::path folder) : base(std::move(folder)) {}
    const fs::path &directory() const { return base; }
    bool wasCorruptOnLoad() const { return corruptOnLoad; }
    bool isDirty() const { return dirty; }
    bool empty() const { return days.empty() && books.empty(); }

    void load();
    bool save();
    void reset();
    bool exportJson(const fs::path &dest, const fs::path &protectSource = {}) const;
    bool exportMarkdown(const fs::path &dest, const LocalDate &today, const fs::path &protectSource = {}) const;

    int dailyGoalMinutes() const { return goalMinutes; }
    void setDailyGoalMinutes(int mins);

    void recordDuration(const LocalDate &date, const wstring &bookKey,
                        const wstring &fileName, const wstring &title,
                        const wstring &format, int totalPages, int page,
                        u64 seconds, u64 epochMs, bool newSession = false);
    void recordPageTurn(const LocalDate &date, const wstring &bookKey,
                        const wstring &fileName, const wstring &title,
                        const wstring &format, int totalPages, int page,
                        u64 epochMs);
    void updateBookMeta(const wstring &bookKey, const wstring &fileName,
                        const wstring &title, int totalPages, int page);

    const std::map<string, DayStat> &allDays() const { return days; }
    const std::map<wstring, BookStat> &allBooks() const { return books; }
    const DayStat *findDay(const LocalDate &d) const;
    const BookStat *findBook(const wstring &bookKey) const;
    vector<const BookStat*> sortedBooks() const;
    vector<std::pair<wstring, DayBookStat>> sortedDayBooks(const LocalDate &d) const;
    StatsSummary summary(const LocalDate &today) const;
    int levelFor(u64 seconds) const { return statsHeatmapLevel(seconds, goalMinutes); }
};

// Event-driven active reading tracker.
// Credits time ONLY while a document is loaded, window is active/visible/unminimized,
// no modal popup is open, history saving is enabled, user is not idle, and clock
// deltas are monotonic and bounded (no sleep/suspend/rollback/overnight inflation).
class ReadingTracker {
    StatsStore &store;
    TzOffsetFn tzFn;

    bool docLoaded = false;
    bool windowActive = true;
    bool windowVisible = true;
    bool windowMinimized = false;
    bool modalOpen = false;
    bool historyEnabled = true;

    wstring bookKey, fileName, title, format;
    int totalPages = 0;
    int currentPage = 0;
    bool sessionCounted = false;
    string sessionDateKey;

    bool hasClock = false;
    u64 lastMonoMs = 0;
    u64 lastWallMs = 0;
    u64 lastActivityMonoMs = 0;
    u64 carryMs = 0;

    u64 advance(StatsTime now, bool allowCredit);
    void rebase(StatsTime now);
    bool isIdle(u64 monoMs) const;
public:
    explicit ReadingTracker(StatsStore &s, TzOffsetFn tz = defaultTzOffsetMinutes)
        : store(s), tzFn(std::move(tz)) {}

    static StatsTime systemNow();

    bool isTrackingEligible() const {
        return docLoaded && windowActive && windowVisible &&
               !windowMinimized && !modalOpen && historyEnabled;
    }
    bool shouldRunTimer(u64 nowMonoMs) const {
        return isTrackingEligible() && hasClock && !isIdle(nowMonoMs);
    }
    bool hasDocument() const { return docLoaded; }

    u64 onDocumentLoaded(const wstring &key, const wstring &file, const wstring &docTitle,
                         const wstring &fmt, int pages, int initialPage, StatsTime now);
    u64 onDocumentClosed(StatsTime now);
    u64 onFocusChanged(bool active, StatsTime now);
    u64 onMinimizedChanged(bool minimized, StatsTime now);
    u64 onVisibleChanged(bool visible, StatsTime now);
    u64 onModalChanged(bool modal, StatsTime now);
    u64 onHistoryEnabledChanged(bool enabled, StatsTime now);
    u64 onActivity(StatsTime now);
    u64 onPageChanged(int newPage, StatsTime now);
    u64 onTick(StatsTime now);
};

} // namespace desk
