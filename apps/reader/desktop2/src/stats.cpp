// SPDX-License-Identifier: MIT
#include "stats.h"
#include <cstdio>
#include <iomanip>
#include <sstream>

namespace desk {
namespace {
constexpr unsigned statsSchemaVersion = 1u;

bool isValidPathKey(const wstring &k) {
    return !k.empty() && k.size() <= 4096;
}

wstring clampW(wstring s, size_t maxLen) {
    if (s.size() <= maxLen) return s;
    if (maxLen > 0 && IS_HIGH_SURROGATE(s[maxLen - 1])) --maxLen;
    s.resize(maxLen);
    return s;
}

int64_t daysFromCivil(int y, unsigned m, unsigned d) {
    y -= m <= 2;
    const int64_t era = (y >= 0 ? y : y - 399) / 400;
    const unsigned yoe = unsigned(y - era * 400);
    const unsigned doy = (153 * (m + (m > 2 ? -3 : 9)) + 2) / 5 + d - 1;
    const unsigned doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    return era * 146097 + int64_t(doe) - 719468;
}

LocalDate civilFromDays(int64_t z) {
    z += 719468;
    const int64_t era = (z >= 0 ? z : z - 146096) / 146097;
    const unsigned doe = unsigned(z - era * 146097);
    const unsigned yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    const int64_t y = int64_t(yoe) + era * 400;
    const unsigned doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    const unsigned mp = (5 * doy + 2) / 153;
    const unsigned d = doy - (153 * mp + 2) / 5 + 1;
    const unsigned m = mp + (mp < 10 ? 3 : -9);
    return {int(y + (m <= 2)), int(m), int(d)};
}

bool atomicWriteUtf8(const fs::path &dest, const string &content, u64 seq) {
    try {
        if (dest.has_parent_path()) fs::create_directories(dest.parent_path());
        auto temp = dest.parent_path() /
            (L"stats-" + to_wstring(GetCurrentProcessId()) + L"-" + to_wstring(seq) + L".tmp");
        {
            std::ofstream s(temp, std::ios::binary | std::ios::trunc);
            if (!s) return false;
            s.write(content.data(), std::streamsize(content.size()));
            s.close();
            if (!s) { DeleteFileW(temp.c_str()); return false; }
        }
        if (!MoveFileExW(temp.c_str(), dest.c_str(), MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH)) {
            DeleteFileW(temp.c_str());
            return false;
        }
        return true;
    } catch (...) {
        return false;
    }
}

bool sameNormalizedPath(const fs::path &a, const fs::path &b) {
    if (a.empty() || b.empty()) return false;
    return pathKey(absolutePath(a).wstring()) == pathKey(absolutePath(b).wstring());
}

int64_t localMinutesFromSystemTime(const SYSTEMTIME &st) {
    int64_t d = daysFromCivil(st.wYear, st.wMonth, st.wDay);
    return d * 1440LL + int64_t(st.wHour) * 60LL + int64_t(st.wMinute);
}

int computeStreakEnding(const std::map<string, DayStat> &days, const LocalDate &today,
                        const std::function<bool(const DayStat &)> &qualifies, int &longestOut) {
    longestOut = 0;
    vector<int64_t> activeIdx;
    activeIdx.reserve(days.size());
    for (const auto &[key, st] : days) {
        if (!qualifies(st)) continue;
        LocalDate d;
        if (!LocalDate::parseKey(key, d)) continue;
        activeIdx.push_back(d.dayIndex());
    }
    if (activeIdx.empty()) return 0;
    std::sort(activeIdx.begin(), activeIdx.end());
    activeIdx.erase(std::unique(activeIdx.begin(), activeIdx.end()), activeIdx.end());

    int run = 1;
    longestOut = 1;
    for (size_t i = 1; i < activeIdx.size(); ++i) {
        if (activeIdx[i] == activeIdx[i - 1] + 1) {
            ++run;
            longestOut = max(longestOut, run);
        } else {
            run = 1;
        }
    }

    int64_t t = today.dayIndex();
    // Filter out future dates for current streak calculation.
    size_t last = activeIdx.size();
    while (last > 0 && activeIdx[last - 1] > t) --last;
    if (last == 0) return 0;
    int64_t endDay = activeIdx[last - 1];
    // Allow today-or-yesterday grace so streak doesn't appear broken before today's session.
    if (endDay < t - 1) return 0;
    int current = 1;
    for (size_t i = last - 1; i > 0; --i) {
        if (activeIdx[i - 1] == activeIdx[i] - 1) ++current;
        else break;
    }
    return current;
}

bool isActiveDay(const DayStat &st) {
    return st.seconds >= 60 || st.pageTurns >= 1;
}

} // namespace

std::atomic<u64> StatsStore::tempSeq{1};

bool LocalDate::isLeapYear(int y) {
    return (y % 4 == 0 && y % 100 != 0) || (y % 400 == 0);
}

int LocalDate::daysInMonth(int y, int m) {
    static constexpr int md[12] = {31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31};
    if (m < 1 || m > 12) return 30;
    if (m == 2 && isLeapYear(y)) return 29;
    return md[m - 1];
}

bool LocalDate::valid() const {
    return year >= 1970 && year <= 9999 && month >= 1 && month <= 12 &&
           day >= 1 && day <= daysInMonth(year, month);
}

int64_t LocalDate::dayIndex() const {
    return daysFromCivil(year, unsigned(max(1, month)), unsigned(max(1, day)));
}

LocalDate LocalDate::fromDayIndex(int64_t days) {
    return civilFromDays(days);
}

int LocalDate::weekday() const {
    // 1970-01-01 was Thursday (index 3 in Mon=0..Sun=6).
    int64_t z = dayIndex();
    return int((z % 7 + 10) % 7);
}

bool LocalDate::parseKey(const string &key, LocalDate &out) {
    if (key.size() != 10 || key[4] != '-' || key[7] != '-') return false;
    for (int i : {0, 1, 2, 3, 5, 6, 8, 9}) {
        if (key[i] < '0' || key[i] > '9') return false;
    }
    LocalDate d;
    d.year = std::stoi(key.substr(0, 4));
    d.month = std::stoi(key.substr(5, 2));
    d.day = std::stoi(key.substr(8, 2));
    if (!d.valid()) return false;
    out = d;
    return true;
}

string LocalDate::toKey() const {
    char buf[32];
    std::snprintf(buf, sizeof(buf), "%04d-%02d-%02d", year, month, day);
    return buf;
}

wstring LocalDate::toWKey() const {
    return fromUTF8(toKey().c_str());
}

wstring LocalDate::toWLabel() const {
    wchar_t buf[64];
    std::swprintf(buf, 64, L"%d年%d月%d日", year, month, day);
    return buf;
}

wstring LocalDate::toShortLabel() const {
    wchar_t buf[32];
    std::swprintf(buf, 32, L"%d月%d日", month, day);
    return buf;
}

int defaultTzOffsetMinutes(u64 epochMs) {
    // Convert Unix epoch ms to Windows FILETIME (100-ns intervals since 1601-01-01).
    constexpr uint64_t epochDiff100ns = 116444736000000000ull;
    uint64_t ft64 = epochDiff100ns + epochMs * 10000ull;
    FILETIME ft{};
    ft.dwLowDateTime = DWORD(ft64 & 0xffffffffull);
    ft.dwHighDateTime = DWORD(ft64 >> 32);
    SYSTEMTIME utc{}, local{};
    if (!FileTimeToSystemTime(&ft, &utc) ||
        !SystemTimeToTzSpecificLocalTime(nullptr, &utc, &local)) {
        return 0;
    }
    return int(localMinutesFromSystemTime(local) - localMinutesFromSystemTime(utc));
}

LocalDate localDateFromEpochMs(u64 epochMs, int tzOffsetMinutes) {
    int64_t shiftedMs = int64_t(epochMs) + int64_t(tzOffsetMinutes) * 60'000LL;
    constexpr int64_t msPerDay = 86'400'000LL;
    int64_t days = shiftedMs >= 0 ? (shiftedMs / msPerDay) : ((shiftedMs - msPerDay + 1) / msPerDay);
    return LocalDate::fromDayIndex(days);
}

LocalDate localDateFromEpochMs(u64 epochMs, const TzOffsetFn &tz) {
    int offset = tz ? tz(epochMs) : defaultTzOffsetMinutes(epochMs);
    return localDateFromEpochMs(epochMs, offset);
}

LocalDate todayLocalDate(u64 epochMs, const TzOffsetFn &tz) {
    if (!epochMs) epochMs = nowEpochMs();
    return localDateFromEpochMs(epochMs, tz);
}

vector<std::pair<LocalDate, u64>> splitAcrossLocalMidnight(
    u64 startEpochMs, u64 endEpochMs, const TzOffsetFn &tz) {
    vector<std::pair<LocalDate, u64>> out;
    if (endEpochMs <= startEpochMs) return out;
    TzOffsetFn fn = tz ? tz : TzOffsetFn(defaultTzOffsetMinutes);
    u64 cur = startEpochMs;
    int guard = 0;
    while (cur < endEpochMs && guard++ < 8) {
        int off = fn(cur);
        LocalDate d = localDateFromEpochMs(cur, off);
        // Compute UTC ms estimate of next local midnight using current offset.
        int64_t nextMidnightLocal = (d.dayIndex() + 1) * 86'400'000LL;
        int64_t nextBoundary = nextMidnightLocal - int64_t(off) * 60'000LL;
        u64 segEnd = endEpochMs;
        if (nextBoundary > int64_t(cur) && u64(nextBoundary) < endEpochMs) {
            segEnd = u64(nextBoundary);
        }
        // Check if DST offset changed inside [cur, segEnd] causing date flip earlier or later.
        if (localDateFromEpochMs(segEnd, fn) != d && segEnd > cur + 1) {
            // Binary search to exact ms where localDate changes from d.
            u64 lo = cur, hi = segEnd;
            while (lo + 1 < hi) {
                u64 mid = lo + (hi - lo) / 2;
                if (localDateFromEpochMs(mid, fn) == d) lo = mid;
                else hi = mid;
            }
            segEnd = hi;
        } else if (segEnd < endEpochMs && localDateFromEpochMs(segEnd, fn) == d) {
            // DST fall-back shifted midnight later; advance until date changes.
            u64 probe = segEnd;
            while (probe < endEpochMs && localDateFromEpochMs(probe, fn) == d) {
                probe = min(endEpochMs, probe + 60'000ull);
            }
            if (probe > segEnd && localDateFromEpochMs(probe, fn) != d) {
                u64 lo = probe > 60'000ull ? probe - 60'000ull : cur;
                u64 hi = probe;
                while (lo + 1 < hi) {
                    u64 mid = lo + (hi - lo) / 2;
                    if (localDateFromEpochMs(mid, fn) == d) lo = mid;
                    else hi = mid;
                }
                segEnd = hi;
            } else {
                segEnd = probe;
            }
        }
        u64 dur = segEnd - cur;
        if (dur > 0) {
            if (!out.empty() && out.back().first == d) out.back().second += dur;
            else out.emplace_back(d, dur);
        }
        if (segEnd <= cur) break;
        cur = segEnd;
    }
    return out;
}

int statsHeatmapLevel(u64 seconds, int dailyGoalMinutes) {
    if (seconds == 0) return 0;
    u64 goalSec = u64(clamp(dailyGoalMinutes, minDailyGoalMinutes, maxDailyGoalMinutes)) * 60ull;
    if (seconds >= goalSec) return 4;
    if (seconds * 4 >= goalSec * 2) return 3; // >= 50% of goal
    if (seconds * 4 >= goalSec) return 2;     // >= 25% of goal
    return 1;
}

wstring formatDurationShort(u64 seconds) {
    if (seconds < 60) return to_wstring(seconds) + L"秒";
    u64 mins = seconds / 60;
    if (mins < 60) return to_wstring(mins) + L"分";
    u64 hours = mins / 60;
    u64 remMins = mins % 60;
    if (remMins == 0) return to_wstring(hours) + L"小时";
    return to_wstring(hours) + L"小时" + to_wstring(remMins) + L"分";
}

wstring formatDurationFull(u64 seconds) {
    if (seconds < 60) return to_wstring(seconds) + L" 秒";
    u64 mins = seconds / 60;
    if (mins < 60) return to_wstring(mins) + L" 分钟";
    u64 hours = mins / 60;
    u64 remMins = mins % 60;
    if (remMins == 0) return to_wstring(hours) + L" 小时";
    return to_wstring(hours) + L" 小时 " + to_wstring(remMins) + L" 分钟";
}

wstring statsFormatLabel(const fs::path &path) {
    auto ext = path.extension().wstring();
    if (!ext.empty() && ext.front() == L'.') ext.erase(ext.begin());
    for (auto &ch : ext) if (ch >= L'a' && ch <= L'z') ch = wchar_t(ch - 32);
    if (ext.size() > 6) ext.resize(6);
    return ext.empty() ? L"DOC" : ext;
}

// --- StatsStore ---

void StatsStore::load() {
    days.clear();
    books.clear();
    goalMinutes = defaultDailyGoalMinutes;
    corruptOnLoad = false;
    dirty = false;

    auto p = storePath();
    std::error_code ec;
    if (!fs::exists(p, ec) || ec) return;
    auto sz = fs::file_size(p, ec);
    if (ec || sz == 0) {
        corruptOnLoad = !ec && sz == 0;
        return;
    }
    if (sz > maxStatsFileBytes) {
        corruptOnLoad = true;
        return;
    }
    string content;
    {
        std::ifstream in(p, std::ios::binary);
        if (!in) return;
        content.resize(size_t(sz));
        if (!in.read(content.data(), std::streamsize(sz))) {
            corruptOnLoad = true;
            return;
        }
    }
    JsonVal root;
    if (!parseJson(content, root) || root.type != JsonVal::Type::Object) {
        corruptOnLoad = true;
        return;
    }
    if (auto *v = root.get("version")) {
        auto ver = v->asUInt64(0);
        if (ver == 0 || ver > statsSchemaVersion) {
            corruptOnLoad = true;
            return;
        }
    }
    if (auto *v = root.get("dailyGoalMinutes")) {
        goalMinutes = int(clamp<int64_t>(v->asInt64(defaultDailyGoalMinutes),
                                         minDailyGoalMinutes, maxDailyGoalMinutes));
    }
    std::map<wstring, wstring> restoredKeys; // width-folded key of an earlier build -> real key
    if (auto *bObj = root.get("books"); bObj && bObj->type == JsonVal::Type::Object) {
        for (const auto &[k, val] : bObj->obj) {
            if (val.type != JsonVal::Type::Object) continue;
            wstring key = pathKey(fromUTF8(k.data(), k.size()));
            if (!isValidPathKey(key)) continue;
            BookStat bs;
            if (auto *v = val.get("fileName")) bs.fileName = clampW(v->asWString(), 512);
            wstring real = restorePathKey(key, bs.fileName);
            if (real != key && !bObj->get(utf8(real))) {
                restoredKeys[key] = real;
                key = real;
            }
            bs.bookKey = key;
            if (auto *v = val.get("title")) bs.title = clampW(v->asWString(), 512);
            if (auto *v = val.get("format")) bs.format = clampW(v->asWString(), 16);
            if (auto *v = val.get("totalPages")) bs.totalPages = int(clamp<int64_t>(v->asInt64(0), 0, 200000));
            if (auto *v = val.get("lastPage")) bs.lastPage = int(clamp<int64_t>(v->asInt64(0), 0, 200000));
            if (auto *v = val.get("maxPage")) bs.maxPage = int(clamp<int64_t>(v->asInt64(0), 0, 200000));
            if (auto *v = val.get("totalSeconds")) bs.totalSeconds = min<u64>(v->asUInt64(0), 36500ull * 86400ull);
            if (auto *v = val.get("pageTurns")) bs.pageTurns = int(clamp<int64_t>(v->asInt64(0), 0, 100000000));
            if (auto *v = val.get("sessions")) bs.sessions = int(clamp<int64_t>(v->asInt64(0), 0, 10000000));
            if (auto *v = val.get("firstDate")) {
                LocalDate tmp;
                if (LocalDate::parseKey(v->asString(), tmp)) bs.firstDate = tmp.toKey();
            }
            if (auto *v = val.get("lastDate")) {
                LocalDate tmp;
                if (LocalDate::parseKey(v->asString(), tmp)) bs.lastDate = tmp.toKey();
            }
            if (auto *v = val.get("lastEpochMs")) bs.lastEpochMs = v->asUInt64(0);
            if (bs.maxPage < bs.lastPage) bs.maxPage = bs.lastPage;
            if (bs.totalPages > 0) {
                bs.lastPage = min(bs.lastPage, bs.totalPages - 1);
                bs.maxPage = min(bs.maxPage, bs.totalPages - 1);
            }
            books[key] = std::move(bs);
        }
    }
    if (auto *dObj = root.get("days"); dObj && dObj->type == JsonVal::Type::Object) {
        for (const auto &[k, val] : dObj->obj) {
            if (val.type != JsonVal::Type::Object) continue;
            LocalDate ld;
            if (!LocalDate::parseKey(k, ld)) continue;
            DayStat ds;
            if (auto *v = val.get("seconds")) ds.seconds = min<u64>(v->asUInt64(0), 86400ull * 2ull);
            if (auto *v = val.get("pageTurns")) ds.pageTurns = int(clamp<int64_t>(v->asInt64(0), 0, 1000000));
            if (auto *v = val.get("sessions")) ds.sessions = int(clamp<int64_t>(v->asInt64(0), 0, 100000));
            if (auto *bk = val.get("books"); bk && bk->type == JsonVal::Type::Object) {
                for (const auto &[bKeyUtf8, bVal] : bk->obj) {
                    if (bVal.type != JsonVal::Type::Object) continue;
                    wstring bKey = pathKey(fromUTF8(bKeyUtf8.data(), bKeyUtf8.size()));
                    if (!isValidPathKey(bKey)) continue;
                    if (auto it = restoredKeys.find(bKey); it != restoredKeys.end()) bKey = it->second;
                    DayBookStat dbs;
                    if (auto *v = bVal.get("seconds")) dbs.seconds = min<u64>(v->asUInt64(0), 86400ull * 2ull);
                    if (auto *v = bVal.get("pageTurns")) dbs.pageTurns = int(clamp<int64_t>(v->asInt64(0), 0, 1000000));
                    if (dbs.seconds > 0 || dbs.pageTurns > 0) ds.books[bKey] = dbs;
                }
            }
            if (ds.seconds > 0 || ds.pageTurns > 0 || ds.sessions > 0 || !ds.books.empty()) {
                days[ld.toKey()] = std::move(ds);
            }
        }
    }
}

static string serializeStatsJson(int goalMinutes, const std::map<string, DayStat> &days,
                                 const std::map<wstring, BookStat> &books) {
    std::ostringstream os;
    os << "{\n";
    os << "  \"version\": " << statsSchemaVersion << ",\n";
    os << "  \"app\": \"EXReader Desktop 2.0\",\n";
    os << "  \"privacyNote\": \"Only aggregate local reading metrics; no document content stored.\",\n";
    os << "  \"dailyGoalMinutes\": " << goalMinutes << ",\n";
    os << "  \"books\": {\n";
    size_t bi = 0;
    for (const auto &[key, b] : books) {
        os << "    " << jsonEscape(key) << ": {\n";
        os << "      \"fileName\": " << jsonEscape(b.fileName) << ",\n";
        os << "      \"title\": " << jsonEscape(b.title) << ",\n";
        os << "      \"format\": " << jsonEscape(b.format) << ",\n";
        os << "      \"totalPages\": " << b.totalPages << ",\n";
        os << "      \"lastPage\": " << b.lastPage << ",\n";
        os << "      \"maxPage\": " << b.maxPage << ",\n";
        os << "      \"totalSeconds\": " << b.totalSeconds << ",\n";
        os << "      \"pageTurns\": " << b.pageTurns << ",\n";
        os << "      \"sessions\": " << b.sessions << ",\n";
        os << "      \"firstDate\": " << jsonEscape(b.firstDate) << ",\n";
        os << "      \"lastDate\": " << jsonEscape(b.lastDate) << ",\n";
        os << "      \"lastEpochMs\": " << b.lastEpochMs << "\n";
        os << "    }" << (++bi < books.size() ? "," : "") << "\n";
    }
    os << "  },\n";
    os << "  \"days\": {\n";
    size_t di = 0;
    for (const auto &[dKey, d] : days) {
        os << "    " << jsonEscape(dKey) << ": {\n";
        os << "      \"seconds\": " << d.seconds << ",\n";
        os << "      \"pageTurns\": " << d.pageTurns << ",\n";
        os << "      \"sessions\": " << d.sessions << ",\n";
        os << "      \"books\": {\n";
        size_t dbi = 0;
        for (const auto &[bk, dbs] : d.books) {
            os << "        " << jsonEscape(bk) << ": {\"seconds\": " << dbs.seconds
               << ", \"pageTurns\": " << dbs.pageTurns << "}"
               << (++dbi < d.books.size() ? "," : "") << "\n";
        }
        os << "      }\n";
        os << "    }" << (++di < days.size() ? "," : "") << "\n";
    }
    os << "  }\n";
    os << "}\n";
    return os.str();
}

bool StatsStore::save() {
    // Do not silently clobber a corrupted file on load unless the user explicitly resets or records changes.
    if (corruptOnLoad && !dirty) return false;
    string content = serializeStatsJson(goalMinutes, days, books);
    if (!atomicWriteUtf8(storePath(), content, tempSeq.fetch_add(1))) return false;
    corruptOnLoad = false;
    dirty = false;
    return true;
}

void StatsStore::reset() {
    days.clear();
    books.clear();
    corruptOnLoad = false;
    dirty = true;
}

bool StatsStore::exportJson(const fs::path &dest, const fs::path &protectSource) const {
    if (dest.empty() || sameNormalizedPath(dest, protectSource)) return false;
    string content = serializeStatsJson(goalMinutes, days, books);
    return atomicWriteUtf8(dest, content, tempSeq.fetch_add(1));
}

bool StatsStore::exportMarkdown(const fs::path &dest, const LocalDate &today,
                                const fs::path &protectSource) const {
    if (dest.empty() || sameNormalizedPath(dest, protectSource)) return false;
    StatsSummary sum = summary(today);
    std::ostringstream os;
    os << "# EXReader 阅读统计\n\n";
    os << "- 导出日期：" << today.toKey() << "\n";
    os << "- 每日目标：" << goalMinutes << " 分钟\n";
    os << "- 累计阅读时长：" << utf8(formatDurationFull(sum.totalSeconds)) << "\n";
    os << "- 累计翻页：" << sum.totalPageTurns << " 页\n";
    os << "- 阅读书籍：" << sum.totalBooks << " 本\n";
    os << "- 活跃天数：" << sum.activeDays << " 天\n";
    os << "- 当前连续：" << sum.currentStreak << " 天（最长 " << sum.longestStreak << " 天）\n";
    os << "- 达标连续：" << sum.goalStreak << " 天（累计达标 " << sum.goalDays << " 天）\n\n";
    os << "## 书籍统计\n\n";
    auto list = sortedBooks();
    if (list.empty()) {
        os << "暂无书籍阅读统计。\n\n";
    } else {
        os << "| 书名 | 格式 | 进度 | 阅读时长 | 翻页 | 最近阅读 |\n";
        os << "| --- | --- | --- | --- | --- | --- |\n";
        for (const auto *b : list) {
            wstring name = b->title.empty() ? b->fileName : b->title;
            int pct = int(b->progress() * 100.f + .5f);
            os << "| " << utf8(escapeMarkdownInline(name))
               << " | " << utf8(b->format.empty() ? L"DOC" : b->format)
               << " | " << (b->totalPages > 0 ? std::to_string(pct) + "%" : "-")
               << " | " << utf8(formatDurationShort(b->totalSeconds))
               << " | " << b->pageTurns
               << " | " << (b->lastDate.empty() ? "-" : b->lastDate) << " |\n";
        }
        os << "\n";
    }
    os << "## 每日明细\n\n";
    if (days.empty()) {
        os << "暂无每日阅读记录。\n";
    } else {
        os << "| 日期 | 时长 | 翻页 | 书籍数 |\n";
        os << "| --- | --- | --- | --- |\n";
        for (auto it = days.rbegin(); it != days.rend(); ++it) {
            os << "| " << it->first
               << " | " << utf8(formatDurationShort(it->second.seconds))
               << " | " << it->second.pageTurns
               << " | " << it->second.books.size() << " |\n";
        }
    }
    return atomicWriteUtf8(dest, os.str(), tempSeq.fetch_add(1));
}

void StatsStore::setDailyGoalMinutes(int mins) {
    int next = clamp(mins, minDailyGoalMinutes, maxDailyGoalMinutes);
    if (next == goalMinutes) return;
    goalMinutes = next;
    dirty = true;
}

BookStat &StatsStore::ensureBook(const wstring &bookKey, const wstring &fileName,
                                 const wstring &title, const wstring &format,
                                 int totalPages, int page, const string &dateKey, u64 epochMs) {
    auto &b = books[bookKey];
    b.bookKey = bookKey;
    if (!fileName.empty()) b.fileName = clampW(fileName, 512);
    if (!title.empty()) b.title = clampW(title, 512);
    else if (b.title.empty()) b.title = b.fileName;
    if (!format.empty()) b.format = clampW(format, 16);
    if (totalPages > 0) b.totalPages = totalPages;
    if (page >= 0) {
        int clamped = b.totalPages > 0 ? min(page, b.totalPages - 1) : page;
        b.lastPage = clamped;
        b.maxPage = max(b.maxPage, clamped);
    }
    if (b.firstDate.empty() || dateKey < b.firstDate) b.firstDate = dateKey;
    if (b.lastDate.empty() || dateKey > b.lastDate) b.lastDate = dateKey;
    if (epochMs > b.lastEpochMs) b.lastEpochMs = epochMs;
    return b;
}

void StatsStore::recordDuration(const LocalDate &date, const wstring &bookKey,
                                const wstring &fileName, const wstring &title,
                                const wstring &format, int totalPages, int page,
                                u64 seconds, u64 epochMs, bool newSession) {
    if (seconds == 0 || !date.valid() || !isValidPathKey(bookKey)) return;
    wstring key = pathKey(bookKey);
    string dKey = date.toKey();
    auto &ds = days[dKey];
    ds.seconds += seconds;
    if (newSession) ++ds.sessions;
    auto &dbs = ds.books[key];
    dbs.seconds += seconds;
    auto &bs = ensureBook(key, fileName, title, format, totalPages, page, dKey, epochMs);
    bs.totalSeconds += seconds;
    if (newSession) ++bs.sessions;
    dirty = true;
}

void StatsStore::recordPageTurn(const LocalDate &date, const wstring &bookKey,
                                const wstring &fileName, const wstring &title,
                                const wstring &format, int totalPages, int page,
                                u64 epochMs) {
    if (!date.valid() || !isValidPathKey(bookKey)) return;
    wstring key = pathKey(bookKey);
    string dKey = date.toKey();
    auto &ds = days[dKey];
    ++ds.pageTurns;
    auto &dbs = ds.books[key];
    ++dbs.pageTurns;
    auto &bs = ensureBook(key, fileName, title, format, totalPages, page, dKey, epochMs);
    ++bs.pageTurns;
    dirty = true;
}

void StatsStore::updateBookMeta(const wstring &bookKey, const wstring &fileName,
                                const wstring &title, int totalPages, int page) {
    if (!isValidPathKey(bookKey)) return;
    wstring key = pathKey(bookKey);
    auto it = books.find(key);
    if (it == books.end()) return;
    if (!fileName.empty()) it->second.fileName = clampW(fileName, 512);
    if (!title.empty()) it->second.title = clampW(title, 512);
    if (totalPages > 0) it->second.totalPages = totalPages;
    if (page >= 0) {
        int clamped = it->second.totalPages > 0 ? min(page, it->second.totalPages - 1) : page;
        it->second.lastPage = clamped;
        it->second.maxPage = max(it->second.maxPage, clamped);
    }
    dirty = true;
}

const DayStat *StatsStore::findDay(const LocalDate &d) const {
    auto it = days.find(d.toKey());
    return it == days.end() ? nullptr : &it->second;
}

const BookStat *StatsStore::findBook(const wstring &bookKey) const {
    auto it = books.find(pathKey(bookKey));
    return it == books.end() ? nullptr : &it->second;
}

vector<const BookStat*> StatsStore::sortedBooks() const {
    vector<const BookStat*> out;
    out.reserve(books.size());
    for (const auto &[k, b] : books) out.push_back(&b);
    std::sort(out.begin(), out.end(), [](const BookStat *a, const BookStat *b) {
        if (a->totalSeconds != b->totalSeconds) return a->totalSeconds > b->totalSeconds;
        if (a->lastEpochMs != b->lastEpochMs) return a->lastEpochMs > b->lastEpochMs;
        return a->title < b->title;
    });
    return out;
}

vector<std::pair<wstring, DayBookStat>> StatsStore::sortedDayBooks(const LocalDate &d) const {
    vector<std::pair<wstring, DayBookStat>> out;
    const auto *ds = findDay(d);
    if (!ds) return out;
    out.reserve(ds->books.size());
    for (const auto &[k, b] : ds->books) out.emplace_back(k, b);
    std::sort(out.begin(), out.end(), [](const auto &a, const auto &b) {
        if (a.second.seconds != b.second.seconds) return a.second.seconds > b.second.seconds;
        return a.second.pageTurns > b.second.pageTurns;
    });
    return out;
}

StatsSummary StatsStore::summary(const LocalDate &today) const {
    StatsSummary sum;
    sum.totalBooks = int(books.size());
    int64_t todayIdx = today.dayIndex();
    int64_t weekStart = todayIdx - 6;
    int64_t yearStart = todayIdx - 364;
    u64 goalSec = u64(goalMinutes) * 60ull;

    for (const auto &[key, st] : days) {
        LocalDate d;
        if (!LocalDate::parseKey(key, d)) continue;
        int64_t idx = d.dayIndex();
        sum.totalSeconds += st.seconds;
        sum.totalPageTurns += st.pageTurns;
        if (isActiveDay(st)) ++sum.activeDays;
        if (st.seconds >= goalSec) ++sum.goalDays;
        if (idx == todayIdx) {
            sum.todaySeconds = st.seconds;
            sum.todayPageTurns = st.pageTurns;
            sum.todayBooks = int(st.books.size());
        }
        if (idx >= weekStart && idx <= todayIdx) sum.weekSeconds += st.seconds;
        if (d.year == today.year && d.month == today.month && idx <= todayIdx) sum.monthSeconds += st.seconds;
        if (idx >= yearStart && idx <= todayIdx) sum.yearSeconds += st.seconds;
    }

    sum.currentStreak = computeStreakEnding(days, today, isActiveDay, sum.longestStreak);
    int longestGoal = 0;
    sum.goalStreak = computeStreakEnding(days, today,
        [goalSec](const DayStat &st) { return st.seconds >= goalSec; }, longestGoal);
    return sum;
}

// --- ReadingTracker ---

StatsTime ReadingTracker::systemNow() {
    return {GetTickCount64(), nowEpochMs()};
}

bool ReadingTracker::isIdle(u64 monoMs) const {
    if (!hasClock || monoMs < lastActivityMonoMs) return true;
    return (monoMs - lastActivityMonoMs) >= statsIdleThresholdMs;
}

void ReadingTracker::rebase(StatsTime now) {
    lastMonoMs = now.monoMs;
    lastWallMs = now.wallMs;
    hasClock = true;
}

u64 ReadingTracker::advance(StatsTime now, bool allowCredit) {
    if (!hasClock) {
        rebase(now);
        return 0;
    }
    // Repeated / backwards monotonic tick: never double-count.
    if (now.monoMs <= lastMonoMs) return 0;
    // Wall clock rolled back: discard uncredited gap and rebase cleanly.
    if (now.wallMs < lastWallMs) {
        carryMs = 0;
        rebase(now);
        return 0;
    }

    u64 monoDelta = now.monoMs - lastMonoMs;
    u64 wallDelta = now.wallMs - lastWallMs;
    u64 drift = wallDelta > monoDelta ? wallDelta - monoDelta : monoDelta - wallDelta;

    // Suspend / sleep / system clock jump: reject gap completely.
    if (monoDelta > statsMaxSegmentDeltaMs || wallDelta > statsMaxSegmentDeltaMs || drift > statsMaxClockDriftMs) {
        carryMs = 0;
        rebase(now);
        return 0;
    }

    u64 prevMono = lastMonoMs;
    u64 prevWall = lastWallMs;
    rebase(now);

    if (!allowCredit || !isTrackingEligible()) {
        carryMs = 0;
        return 0;
    }

    // Clamp credited interval to the idle deadline so overnight/idle tails are excluded.
    u64 idleDeadlineMono = lastActivityMonoMs + statsIdleThresholdMs;
    if (prevMono >= idleDeadlineMono) {
        return 0;
    }
    u64 effectiveMonoEnd = min(now.monoMs, idleDeadlineMono);
    if (effectiveMonoEnd <= prevMono) return 0;

    u64 creditedMs = effectiveMonoEnd - prevMono;
    u64 segWallStart = prevWall;
    u64 segWallEnd = prevWall + min(wallDelta, creditedMs);
    if (segWallEnd <= segWallStart) return 0;

    // Accumulate sub-second remainder; only emit whole seconds to keep totals exact.
    carryMs += (segWallEnd - segWallStart);
    u64 wholeSec = carryMs / 1000ull;
    if (wholeSec == 0) return 0;
    u64 emitMs = wholeSec * 1000ull;
    carryMs -= emitMs;

    u64 emitEnd = segWallEnd;
    u64 emitStart = emitEnd > emitMs ? emitEnd - emitMs : segWallStart;
    auto segments = splitAcrossLocalMidnight(emitStart, emitEnd, tzFn);
    if (segments.empty()) {
        LocalDate d = localDateFromEpochMs(emitEnd, tzFn);
        segments.emplace_back(d, emitMs);
    }

    // Distribute exact whole seconds across date segments without losing any second on midnight split.
    u64 totalCredited = 0;
    u64 remainingMs = 0;
    for (size_t i = 0; i < segments.size(); ++i) {
        u64 segMs = segments[i].second + remainingMs;
        u64 segSec = segMs / 1000ull;
        remainingMs = segMs % 1000ull;
        if (i + 1 == segments.size() && remainingMs >= 500ull && totalCredited + segSec < wholeSec) {
            ++segSec;
            remainingMs = 0;
        }
        if (segSec == 0) continue;
        string dKey = segments[i].first.toKey();
        bool isNewSess = (!sessionCounted || sessionDateKey != dKey);
        if (isNewSess) {
            sessionCounted = true;
            sessionDateKey = dKey;
        }
        store.recordDuration(segments[i].first, bookKey, fileName, title, format,
                             totalPages, currentPage, segSec, emitEnd, isNewSess);
        totalCredited += segSec;
    }
    if (remainingMs > 0) carryMs += remainingMs;
    return totalCredited;
}

u64 ReadingTracker::onDocumentLoaded(const wstring &key, const wstring &file, const wstring &docTitle,
                                     const wstring &fmt, int pages, int initialPage, StatsTime now) {
    u64 flushed = docLoaded ? advance(now, true) : 0;
    bookKey = pathKey(key);
    fileName = file;
    title = docTitle.empty() ? file : docTitle;
    format = fmt;
    totalPages = max(0, pages);
    currentPage = max(0, initialPage);
    docLoaded = !bookKey.empty();
    sessionCounted = false;
    sessionDateKey.clear();
    carryMs = 0;
    rebase(now);
    lastActivityMonoMs = now.monoMs;
    return flushed;
}

u64 ReadingTracker::onDocumentClosed(StatsTime now) {
    if (!docLoaded) return 0;
    u64 flushed = advance(now, true);
    docLoaded = false;
    bookKey.clear();
    fileName.clear();
    title.clear();
    format.clear();
    totalPages = 0;
    currentPage = 0;
    sessionCounted = false;
    sessionDateKey.clear();
    carryMs = 0;
    rebase(now);
    return flushed;
}

u64 ReadingTracker::onFocusChanged(bool active, StatsTime now) {
    u64 flushed = (!active && windowActive) ? advance(now, true) : advance(now, false);
    windowActive = active;
    if (active) lastActivityMonoMs = now.monoMs;
    else carryMs = 0;
    return flushed;
}

u64 ReadingTracker::onMinimizedChanged(bool minimized, StatsTime now) {
    u64 flushed = (minimized && !windowMinimized) ? advance(now, true) : advance(now, false);
    windowMinimized = minimized;
    if (!minimized) lastActivityMonoMs = now.monoMs;
    else carryMs = 0;
    return flushed;
}

u64 ReadingTracker::onVisibleChanged(bool visible, StatsTime now) {
    u64 flushed = (!visible && windowVisible) ? advance(now, true) : advance(now, false);
    windowVisible = visible;
    if (visible) lastActivityMonoMs = now.monoMs;
    else carryMs = 0;
    return flushed;
}

u64 ReadingTracker::onModalChanged(bool modal, StatsTime now) {
    u64 flushed = (modal && !modalOpen) ? advance(now, true) : advance(now, false);
    modalOpen = modal;
    if (!modal) lastActivityMonoMs = now.monoMs;
    else carryMs = 0;
    return flushed;
}

u64 ReadingTracker::onHistoryEnabledChanged(bool enabled, StatsTime now) {
    u64 flushed = (!enabled && historyEnabled) ? advance(now, true) : advance(now, false);
    historyEnabled = enabled;
    if (enabled) lastActivityMonoMs = now.monoMs;
    else carryMs = 0;
    return flushed;
}

u64 ReadingTracker::onActivity(StatsTime now) {
    u64 flushed = advance(now, isTrackingEligible());
    if (isTrackingEligible()) lastActivityMonoMs = now.monoMs;
    return flushed;
}

u64 ReadingTracker::onPageChanged(int newPage, StatsTime now) {
    if (!docLoaded) return 0;
    int clamped = max(0, totalPages > 0 ? min(newPage, totalPages - 1) : newPage);
    if (clamped == currentPage) return onActivity(now);
    u64 flushed = advance(now, isTrackingEligible());
    currentPage = clamped;
    if (isTrackingEligible()) {
        lastActivityMonoMs = now.monoMs;
        LocalDate d = localDateFromEpochMs(now.wallMs, tzFn);
        store.recordPageTurn(d, bookKey, fileName, title, format, totalPages, currentPage, now.wallMs);
    }
    return flushed;
}

u64 ReadingTracker::onTick(StatsTime now) {
    return advance(now, isTrackingEligible());
}

} // namespace desk
