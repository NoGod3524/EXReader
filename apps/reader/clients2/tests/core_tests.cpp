// SPDX-License-Identifier: MIT
#include "../include/exreader2/client_core.h"
#include <chrono>
#include <cmath>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <filesystem>
#include <fstream>
#include <iostream>
#include <stdexcept>
#include <string>
#include <vector>

using namespace exreader2;
namespace fs = std::filesystem;

namespace {
int checks = 0;

void expect(bool condition, const std::string &message) {
  ++checks;
  if (!condition) throw std::runtime_error("check failed: " + message);
}

void expectContains(const std::string &text, const std::string &needle, const std::string &label) {
  expect(text.find(needle) != std::string::npos, label + " contains " + needle);
}

struct TempDir {
  fs::path path;
  TempDir() {
    auto stamp = std::chrono::steady_clock::now().time_since_epoch().count();
    path = fs::temp_directory_path() / ("exreader2-core-test-" + std::to_string(stamp));
    fs::create_directories(path);
  }
  ~TempDir() {
    std::error_code ec;
    fs::remove_all(path, ec);
  }
};

const std::string kSha1 = std::string(64, 'a');
const std::string kSha2 = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const std::string kSha3 = "fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210";

void testFormats() {
  expect(std::string(kClientVersion) == "2.0.0", "client version");
  expect(supportedFormats().size() == 11, "eleven supported formats");
  expect(formatFromExtension("Book.PDF") == Format::Pdf, "uppercase extension");
  expect(formatFromExtension("a.b.epub") == Format::Epub, "epub extension");
  expect(formatFromExtension("page.htm") == Format::Html, "htm extension");
  expect(formatFromExtension("page.xhtml") == Format::Html, "xhtml extension");
  expect(formatFromExtension("novel.fbz") == Format::Fb2, "fbz extension");
  expect(formatFromExtension("book.prc") == Format::Mobi, "prc extension");
  expect(formatFromExtension("book.azw") == Format::Mobi, "azw extension");
  expect(formatFromExtension("book.azw3") == Format::Mobi, "azw3 extension");
  expect(formatFromExtension("book.kf8") == Format::Mobi, "kf8 extension");
  expect(formatFromExtension("deck.ppt") == Format::Ppt, "ppt extension");
  expect(formatFromExtension("Deck.PPTX") == Format::Pptx, "pptx extension");
  expect(formatFromExtension("comic.cbz") == Format::Cbz, "cbz extension");
  expect(formatFromExtension("archive.zip") == Format::Unknown, "raw zip not associated");
  expect(formatFromExtension("legacy.doc") == Format::Unknown, "doc remains unknown");
  expect(formatFromExtension("sheet.xls") == Format::Unknown, "xls remains unknown");
  expect(formatFromExtension("unknown.rtf2") == Format::Unknown, "unknown extension");
  expect(formatFromExtension("noext") == Format::Unknown, "missing extension");
  expect(formatFromSdkCode(8) == Format::Pdf, "sdk pdf code");
  for (const auto &spec : supportedFormats()) {
    const bool large = spec.format == Format::Pdf || spec.format == Format::Cbz;
    expect(spec.maxBytes == (large ? 128ull : 32ull) * 1024 * 1024, "per-format byte limit");
  }
  expect(formatFromSdkCode(10) == Format::Ppt, "sdk ppt code");
  expect(formatFromSdkCode(11) == Format::Pptx, "sdk pptx code");
  expect(formatId(Format::Mobi) == "mobi", "format id");
  expect(formatId(Format::Ppt) == "ppt", "ppt format id");
  expect(formatId(Format::Pptx) == "pptx", "pptx format id");
  expect(formatFromId("EPUB") == Format::Epub, "format id case folded");
  expect(formatFromId("PPTX") == Format::Pptx, "pptx format id case folded");
  expect(formatSpec(Format::Cbz) && formatSpec(Format::Cbz)->fixed &&
             !formatSpec(Format::Cbz)->searchable, "cbz spec flags");
  expect(formatSpec(Format::Ppt) && formatSpec(Format::Ppt)->fixed &&
             !formatSpec(Format::Ppt)->searchable && !formatSpec(Format::Ppt)->pageTheme &&
             formatSpec(Format::Ppt)->maxBytes == kMaxImportBytes, "ppt spec flags");
  expect(formatSpec(Format::Pptx) && formatSpec(Format::Pptx)->fixed &&
             !formatSpec(Format::Pptx)->searchable && !formatSpec(Format::Pptx)->pageTheme &&
             formatSpec(Format::Pptx)->maxBytes == kMaxImportBytes, "pptx spec flags");
  expect(formatSpec(Format::Epub) && formatSpec(Format::Epub)->pageTheme,
         "epub supports page theme");
  const uint8_t pdfHead[] = {'%', 'P', 'D', 'F', '-', '1', '.', '7'};
  expect(detectFormat("upload.bin", "application/octet-stream", pdfHead, sizeof(pdfHead)) ==
             Format::Pdf,
         "pdf magic detection");
  expect(detectFormat("sample.txt", "") == Format::Txt, "txt name detection");
  expect(detectFormat("book.dat", "application/epub+zip") == Format::Epub, "mime detection");
  expect(detectFormat("deck.dat", "application/vnd.ms-powerpoint") == Format::Ppt,
         "ppt mime detection");
  expect(detectFormat("deck.dat",
                      "application/vnd.openxmlformats-officedocument.presentationml.presentation") ==
             Format::Pptx,
         "pptx mime detection");
  expect(detectFormat("book.dat", "application/x-fbz") == Format::Fb2, "fbz mime detection");
  expect(detectFormat("book.dat", "application/vnd.amazon.ebook") == Format::Mobi,
         "amazon ebook mime detection");
  expect(detectFormat("book.dat", "application/x-mobi8-ebook") == Format::Mobi,
         "mobi8 mime detection");
  expect(detectFormat("archive.dat", "application/zip") == Format::Unknown,
         "raw zip mime rejected");
  const uint8_t rawZip[] = {'P', 'K', 3, 4, 0, 0, 0, 0, 'f', 'o', 'o', '.', 't', 'x', 't'};
  expect(detectFormat("archive.bin", "application/octet-stream", rawZip, sizeof(rawZip)) ==
             Format::Unknown,
         "raw zip magic rejected");
  const uint8_t pptxHead[] = {'P', 'K', 3, 4, 0, 0, 'p', 'p', 't', '/', 'p', 'r', 'e', 's',
                              'e', 'n', 't', 'a', 't', 'i', 'o', 'n', '.', 'x', 'm', 'l'};
  expect(detectFormat("deck.bin", "application/octet-stream", pptxHead, sizeof(pptxHead)) ==
             Format::Pptx,
         "pptx magic detection");
  const uint8_t rawOle2[] = {0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1, 0, 0, 0, 0};
  expect(detectFormat("doc.bin", "application/octet-stream", rawOle2, sizeof(rawOle2)) ==
             Format::Unknown,
         "ambiguous raw ole2 rejected");
  const uint8_t pptOle2[] = {
      0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1,
      'P', 0, 'o', 0, 'w', 0, 'e', 0, 'r', 0, 'P', 0, 'o', 0, 'i', 0, 'n', 0, 't', 0,
      ' ', 0, 'D', 0, 'o', 0, 'c', 0, 'u', 0, 'm', 0, 'e', 0, 'n', 0, 't', 0};
  expect(detectFormat("deck.bin", "application/octet-stream", pptOle2, sizeof(pptOle2)) ==
             Format::Ppt,
         "ppt ole2 stream marker detection");
  const uint8_t htmlHead[] = "<!DOCTYPE html><html></html>";
  expect(detectFormat("book.dat", "", htmlHead, sizeof(htmlHead) - 1) == Format::Html,
         "html magic detection");
  expect(detectFormat("mystery.bin", "application/octet-stream") == Format::Unknown,
         "unknown remains unknown");
  expect(DataStore::validBookKey("ppt:" + kSha1) && DataStore::validBookKey("pptx:" + kSha2),
         "ppt and pptx book keys valid");
  expect(!DataStore::validBookKey("zip:" + kSha1), "zip book key invalid");
  expect(supportedFormatsJson().find("\"id\":\"pptx\"") != std::string::npos &&
             supportedFormatsJson().find("\"id\":\"ppt\"") != std::string::npos,
         "supportedFormatsJson lists ppt and pptx");
}

void testTextAndTheme() {
  expect(isValidUtf8("Hello 中文 😀"), "valid UTF-8");
  expect(!isValidUtf8(std::string("bad \xff")), "invalid UTF-8 rejected");
  std::string longText = "中文中文中文";
  std::string cut = truncateUtf8(longText, 7);
  expect(cut.size() <= 7 && isValidUtf8(cut) && cut == "中文", "UTF-8 truncation");
  expect(trimText("  hi \n") == "hi", "trim");
  ReaderSettings settings;
  settings.fontPoint = 99;
  settings.linePercent = 10;
  settings.paragraphPoint = -4;
  settings.marginPoint = 200;
  settings.theme = static_cast<ThemePreset>(99);
  settings.direction = static_cast<PageDirection>(99);
  settings.fixedZoomPercent = 999;
  settings.comicLayout = static_cast<ComicLayout>(9);
  settings.comicSafetyPermille = 900;
  settings.dailyGoalMinutes = 999;
  normalizeSettings(settings);
  expect(settings.fontPoint == 34 && settings.linePercent == 120 &&
             settings.paragraphPoint == 0 && settings.marginPoint == 64,
         "typography clamp");
  expect(settings.theme == ThemePreset::Paper && settings.direction == PageDirection::Ltr &&
             settings.fixedZoomPercent == 300 && settings.comicLayout == ComicLayout::Single &&
             settings.comicSafetyPermille == 80 && settings.dailyGoalMinutes == 600,
         "enum/range clamp");
  ThemeColors paper = themeColors(ThemePreset::Paper, true);
  expect(!paper.resolvedDark && paper.nativeTheme == 1 && argb(paper.background) == 0xf5f0e4ffu,
         "paper palette ignores system dark");
  ThemeColors night = themeColors(ThemePreset::Night, false);
  expect(night.resolvedDark && night.nativeTheme == 2 && argb(night.foreground) == 0xe5e1d8ffu,
         "night palette");
  ThemeColors system = themeColors(ThemePreset::System, true);
  expect(system.resolvedDark && system.nativeTheme == 3 && argb(system.background) == 0x171716ffu,
         "system dark resolution");
  expect(argb(themeColors(ThemePreset::System, false).background) == 0xf5f0e4ffu,
         "system light resolution");
}

void testStore() {
  TempDir temp;
  DataStore store(temp.path / "data");
  std::string error;
  expect(store.load(&error), "fresh load succeeds");
  expect(store.books().empty() && !store.corruptOnLoad(), "fresh store empty");
  Book &book = store.upsertBook(kSha1, "  My Book  ", "Author", "epub", 1234, 7, 1000);
  expect(book.key == "epub:" + kSha1 && book.title == "My Book" && book.sdkId == 7 &&
             book.addedAt == 1000,
         "upsert book");
  store.upsertBook(kSha1, "My Book Revised", "Author 2", "epub", 1234, 8, 2000);
  expect(store.books().size() == 1 && store.findBook(book.key)->title == "My Book" &&
             store.findBook(book.key)->sdkId == 8,
         "upsert preserves library title and updates SDK identity");
  store.upsertBook(kSha2, "Another PDF", "Zed", "pdf", 500, 9, 1500);
  store.upsertBook(kSha3, "Zebra TXT", "Amy", "txt", 100, 10, 1800);
  expect(store.setFavorite("pdf:" + kSha2, true), "set favorite");
  expect(store.updateProgress("epub:" + kSha1, 4, 10, 500, false, 3000), "update progress");
  expect(store.findBook("epub:" + kSha1)->progressPermille == 500, "stored progress");
  expect(store.updateProgress("txt:" + kSha3, 0, 1, 1000, true, 3100), "finished book");
  expect(store.shelf(2, 0, false, "").size() == 1 &&
             store.shelf(2, 0, false, "")[0].key == "pdf:" + kSha2,
         "favorites filter");
  expect(store.shelf(3, 0, false, "").size() == 1, "finished filter");
  expect(store.shelf(1, 0, false, "").size() == 1 &&
             store.shelf(1, 0, false, "")[0].key == "epub:" + kSha1,
         "reading filter");
  expect(store.shelf(0, 2, true, "")[0].title == "Another PDF", "title ascending");
  expect(store.shelf(0, 2, false, "")[0].title == "Zebra TXT", "title descending");
  expect(store.shelf(0, 0, false, "")[0].key == "txt:" + kSha3, "recent opened order");
  expect(store.shelf(0, 0, false, "zebra").size() == 1, "search title");
  expect(store.shelf(0, 0, false, "amy").size() == 1, "search author case folded");
  expect(store.shelf(0, 0, false, "pdf").size() == 1, "search format");
  expect(store.shelf(0, 0, false, "nothing").empty(), "search miss");
  expect(store.updateBookMeta("pdf:" + kSha2, "Edited PDF", "New Author"), "edit meta");
  expect(store.findBook("pdf:" + kSha2)->title == "Edited PDF", "meta changed");
  expect(store.save(&error), "store save");
  DataStore reopened(temp.path / "data");
  expect(reopened.load(&error), "store reload");
  expect(reopened.books().size() == 3 && reopened.findBook("pdf:" + kSha2)->favorite &&
             reopened.findBook("epub:" + kSha1)->progressPermille == 500 &&
             reopened.findBook("txt:" + kSha3)->finished,
         "persisted books");
  expect(reopened.removeBook("pdf:" + kSha2), "remove book");
  expect(reopened.books().size() == 2, "removed book hidden");
  bool rejected = false;
  try {
    reopened.upsertBook("xyz", "bad", "", "pdf", 10, 1, 1);
  } catch (const std::invalid_argument &) {
    rejected = true;
  }
  expect(rejected, "invalid sha rejected");
}

void testAnnotations() {
  TempDir temp;
  DataStore store(temp.path / "data");
  store.load();
  store.upsertBook(kSha1, "中文书 \"quoted\"", "", "epub", 100, 1, 1);
  const std::string key = "epub:" + kSha1;
  Annotation highlight;
  highlight.bookKey = key;
  highlight.kind = AnnotationKind::Highlight;
  highlight.color = 2;
  highlight.page = 1;
  highlight.start = 10;
  highlight.end = 20;
  highlight.quote = "Alpha \"quote\"\nsecond line";
  highlight.note = "我的笔记 😀";
  highlight.sdkNoteId = 42;
  std::string id = store.addAnnotation(highlight, 5000);
  expect(!id.empty() && store.annotations().size() == 1, "annotation added");
  Annotation bookmark;
  bookmark.bookKey = key;
  bookmark.kind = AnnotationKind::Bookmark;
  bookmark.page = 0;
  std::string bookmarkId = store.addAnnotation(bookmark, 5100);
  expect(store.annotationsFor(key).size() == 2 &&
             store.annotationsFor(key)[0].kind == AnnotationKind::Bookmark,
         "annotation sorted by page");
  expect(store.updateAnnotation(id, 4, "updated note", 5200), "annotation updated");
  expect(store.findAnnotation(id)->note == "updated note" &&
             store.findAnnotation(id)->color == 4,
         "annotation fields updated");
  std::string markdown = store.exportAnnotationsMarkdown(key, "中文书");
  expectContains(markdown, "# EXReader 2.0 批注与书签", "markdown title");
  expectContains(markdown, "> Alpha \"quote\"", "markdown quote");
  expectContains(markdown, "updated note", "markdown note");
  expectContains(markdown, "第 2 页", "markdown page");
  expectContains(markdown, "薰衣草", "markdown color");
  std::string jsonExport = store.exportAnnotationsJson(key, "中文书");
  expectContains(jsonExport, "\"schema\": \"exreader2-annotations-v1\"", "json schema");
  expectContains(jsonExport, "\"quote\": \"Alpha \\\"quote\\\"\\nsecond line\"",
                 "json escaping quote/newline");
  expectContains(jsonExport, "\"note\": \"updated note\"", "json note");
  expectContains(jsonExport, "\"page\": 2", "json one-based page");
  expect(store.save(), "annotation save");
  DataStore reopened(temp.path / "data");
  expect(reopened.load() && reopened.annotations().size() == 2 &&
             reopened.findAnnotation(bookmarkId) != nullptr &&
             reopened.findAnnotation(id)->note == "updated note",
         "annotation persistence");
  expect(reopened.removeAnnotation(bookmarkId) && reopened.annotations().size() == 1,
         "annotation removed");
  expect(reopened.exportAnnotationsMarkdown(key, "中文书").find("updated note") !=
             std::string::npos,
         "other annotation kept after remove");
  bool rejected = false;
  try {
    Annotation bad;
    bad.bookKey = key;
    bad.end = 1;
    bad.start = 2;
    store.addAnnotation(bad, 1);
  } catch (const std::invalid_argument &) {
    rejected = true;
  }
  expect(rejected, "invalid annotation range rejected");
  // Book removal also removes its annotations.
  store.removeBook(key);
  expect(store.annotationsFor(key).empty(), "annotations removed with book");
}

void testCorruptState() {
  TempDir temp;
  auto dir = temp.path / "data";
  fs::create_directories(dir);
  {
    std::ofstream out(dir / "client-state.json", std::ios::binary);
    out << "{ this is not valid json";
  }
  DataStore store(dir);
  std::string error;
  expect(!store.load(&error) && store.corruptOnLoad(), "corrupt state detected");
  expect(fs::exists(dir / "client-state.corrupt.json"), "corrupt state backup");
  expect(store.books().empty() && store.settings().fontPoint == 24, "defaults after corrupt");
  expect(store.upsertBook(kSha1, "Recovered", "", "txt", 50, 2, 9).title == "Recovered",
         "store usable after corrupt");
  expect(store.save(), "recovered state saves");
  {
    std::ifstream in(dir / "client-state.corrupt.json", std::ios::binary);
    std::string backup((std::istreambuf_iterator<char>(in)), std::istreambuf_iterator<char>());
    expect(backup.find("this is not valid json") != std::string::npos,
           "corrupt backup preserves original bytes");
  }
}

void testStateSizeLimit() {
  TempDir temp;
  const auto dir = temp.path / "data";
  auto readState = [&] {
    std::ifstream in(dir / "client-state.json", std::ios::binary);
    return std::string((std::istreambuf_iterator<char>(in)), std::istreambuf_iterator<char>());
  };
  DataStore store(dir);
  store.load();
  store.upsertBook(kSha1, "Book", "", "epub", 100, 1, 1);
  Annotation note;
  note.bookKey = "epub:" + kSha1;
  note.kind = AnnotationKind::PageNote;
  note.note = "original note";
  const std::string keptId = store.addAnnotation(note, 1);
  std::string error;
  expect(store.save(&error) && !store.isDirty(), "state within limit saves");
  const std::string original = readState();

  note.note.assign(kMaxAnnotationNoteBytes, 'x');
  std::vector<std::string> added;
  for (uint64_t i = 0; i < 1024; ++i) added.push_back(store.addAnnotation(note, 2 + i));
  expect(!store.save(&error) && store.isDirty() && store.annotations().size() == 1025,
         "oversized state refused and edits stay dirty");
  expectContains(error, "超过 16 MB 上限", "oversized state error");
  expect(!original.empty() && readState() == original, "oversized save leaves state file unchanged");
  DataStore restarted(dir);
  expect(restarted.load(&error) && restarted.annotations().size() == 1 &&
             restarted.findAnnotation(keptId) != nullptr,
         "previous state reloads after refused save");

  for (size_t i = 0; i < 100; ++i) store.removeAnnotation(added[i]);
  expect(store.save(&error) && !store.isDirty(), "trimmed state saves again");
  DataStore reloaded(dir);
  expect(reloaded.load(&error) && reloaded.annotations().size() == 925 &&
             reloaded.findAnnotation(added.back()) != nullptr &&
             reloaded.findAnnotation(added.back())->note == note.note,
         "trimmed state reloads without truncation");
}

void testStats() {
  TempDir temp;
  StatsStore stats(temp.path / "data");
  expect(stats.load(), "fresh stats load");
  stats.setGoal(30);
  // 2026-01-01 12:00 UTC.
  const int64_t noon = 1767268800000LL;
  const std::string key = "epub:" + kSha1;
  expect(stats.localDateKey(noon, 0) == "2026-01-01", "epoch date key");
  expect(stats.addDays("2026-01-01", -1) == "2025-12-31", "date add across year");
  expect(stats.addDays("2024-02-28", 1) == "2024-02-29", "leap day");
  expect(stats.addReading(key, "Book", "epub", 10, 1, 1800, 2, static_cast<uint64_t>(noon), 0),
         "add reading");
  expect(stats.addReading(key, "Book", "epub", 10, 2, 30, 0, static_cast<uint64_t>(noon + 60000), 0),
         "add second reading");
  StatsSummary summary = stats.summary("2026-01-01");
  expect(summary.todaySeconds == 1830 && summary.totalSeconds == 1830 &&
             summary.totalPageTurns == 2 && summary.todayPageTurns == 2,
         "today totals");
  expect(summary.activeDays == 1 && summary.currentStreak == 1 && summary.goalDays == 1 &&
             summary.goalStreak == 1,
         "goal and streak");
  // Add prior days directly through addReading with explicit end timestamps.
  expect(stats.addReading(key, "Book", "epub", 10, 1, 1200, 1, static_cast<uint64_t>(noon - 86400000LL), 0),
         "previous day reading");
  expect(stats.addReading(key, "Book", "epub", 10, 0, 30, 1, static_cast<uint64_t>(noon - 2 * 86400000LL), 0),
         "two days earlier short reading");
  summary = stats.summary("2026-01-01");
  expect(summary.totalSeconds == 3060 && summary.todaySeconds == 1830 && summary.weekSeconds == 3060 &&
             summary.monthSeconds == 1830,
         "range totals");
  expect(summary.activeDays == 3 && summary.currentStreak == 3 && summary.longestStreak == 3 &&
             summary.goalDays == 1 && summary.goalStreak == 1,
         "streak includes only active/goal days");
  // Split across local midnight: 30 seconds ending 10 seconds after midnight.
  const int64_t midnight = 1767312000000LL; // 2026-01-02 00:00 UTC
  expect(stats.addReading("txt:" + kSha2, "Night", "txt", 5, 0, 30, 0,
                          static_cast<uint64_t>(midnight + 10000), 0),
         "split midnight");
  expect(stats.summary("2026-01-01").todaySeconds == 1850, "old day receives pre-midnight share");
  StatsSummary day2 = stats.summary("2026-01-02");
  expect(day2.todaySeconds == 10, "post-midnight seconds attributed to new day");
  // Verify split previous day gained 20 seconds by checking report JSON.
  std::string report = stats.reportJson(midnight + 10000, 0);
  expectContains(report, "\"date\": \"2026-01-01\"", "report day");
  expectContains(report, "\"date\": \"2026-01-02\"", "report day 2");
  expectContains(report, "\"schema\": \"exreader2-stats-v1\"", "stats schema");
  expectContains(report, "不包含正文", "privacy statement");
  expect(report.find("updated note") == std::string::npos, "stats excludes annotation text");
  std::string markdown = stats.exportMarkdown(noon, 0);
  expectContains(markdown, "# EXReader 2.0 阅读统计", "stats markdown title");
  expectContains(markdown, "今日阅读", "stats markdown today");
  expectContains(markdown, "Book", "stats markdown book");
  expect(stats.save(), "stats save");
  StatsStore reopened(temp.path / "data");
  expect(reopened.load() && reopened.goalMinutes() == 30 &&
             reopened.summary("2026-01-01").totalSeconds == 3090,
         "stats persistence");
  reopened.clear();
  expect(reopened.summary("2026-01-01").totalSeconds == 0, "stats clear");
  expect(StatsStore::heatmapLevel(0, 30) == 0 && StatsStore::heatmapLevel(60, 30) == 1 &&
             StatsStore::heatmapLevel(450, 30) == 2 && StatsStore::heatmapLevel(900, 30) == 3 &&
             StatsStore::heatmapLevel(1800, 30) == 4,
         "heatmap levels");
  expect(StatsStore::formatDuration(45) == "45 秒" &&
             StatsStore::formatDuration(120) == "2 分钟" &&
             StatsStore::formatDuration(3660) == "1 小时 1 分钟",
         "duration labels");
}

void testCorruptStats() {
  TempDir temp;
  auto dir = temp.path / "data";
  fs::create_directories(dir);
  {
    std::ofstream out(dir / "stats.json", std::ios::binary);
    out << "{\"version\":99}";
  }
  StatsStore stats(dir);
  expect(!stats.load() && stats.corruptOnLoad(), "unsupported stats version detected");
  expect(fs::exists(dir / "stats.corrupt.json"), "stats backup created");
  expect(stats.summary("2026-01-01").totalSeconds == 0, "stats reset safely");
}

void testComic() {
  std::vector<bool> wide(6, false);
  wide[2] = true;
  auto spreads = buildComicSpreads(6, true, wide);
  expect(spreads.size() == 5, "spreads count with wide and cover alone");
  expect(spreads[0] == std::vector<int>{0}, "cover alone");
  expect(spreads[1] == std::vector<int>{1}, "page before wide stays single");
  expect(spreads[2] == std::vector<int>{2}, "wide page single");
  expect(spreads[3] == std::vector<int>{3, 4}, "normal pair");
  expect(spreads[4] == std::vector<int>{5}, "tail single");
  auto noCover = buildComicSpreads(4, false, std::vector<bool>(4, false));
  expect(noCover.size() == 2 && noCover[0] == std::vector<int>({0, 1}),
         "pair starts at cover when coverAlone false");
  expect(visualSpreadOrder({1, 2}, true) == std::vector<int>({2, 1}), "rtl visual order");
  expect(visualSpreadOrder({1, 2}, false) == std::vector<int>({1, 2}), "ltr visual order");
  expect(comicSpreadAt(6, true, 4, wide) == std::vector<int>({3, 4}), "spread containing page");
  expect(comicSpreadAt(6, true, 2, wide) == std::vector<int>({2}), "wide page resolves alone");
  expect(comicSpreadAt(6, true, 99, wide).empty(), "invalid page");
  expect(isWideComicPage(1200, 800) && !isWideComicPage(800, 1200) &&
             !isWideComicPage(0, 100),
         "wide detection");

  const int width = 100, height = 100;
  std::vector<uint8_t> rgba(static_cast<size_t>(width) * height * 4, 255);
  // White page with dark content box from (20,20) to (80,80).
  for (int y = 20; y < 80; ++y) {
    for (int x = 20; x < 80; ++x) {
      size_t at = (static_cast<size_t>(y) * width + x) * 4;
      rgba[at] = rgba[at + 1] = rgba[at + 2] = 10;
    }
  }
  CropBox raw = analyzeComicCrop(rgba.data(), width, height);
  expect(raw.valid && raw.trimmed && !raw.darkBorder && !raw.blank, "white border detected");
  expect(std::abs(raw.l - 0.2f) < 0.01f && std::abs(raw.r - 0.8f) < 0.01f &&
             std::abs(raw.t - 0.2f) < 0.01f && std::abs(raw.b - 0.8f) < 0.01f,
         "crop box normalized");
  ReaderSettings settings;
  settings.comicAutoCrop = false;
  expect(!effectiveComicCrop(raw, settings).valid, "auto crop disabled");
  settings.comicAutoCrop = true;
  settings.comicSafetyPermille = 20;
  CropBox effective = effectiveComicCrop(raw, settings);
  expect(effective.valid && effective.l <= 0.181f && effective.r >= 0.819f,
         "safety margin applied");
  settings.comicShowOriginal = true;
  expect(!effectiveComicCrop(raw, settings).valid, "show original ignores crop");
  settings.comicShowOriginal = false;
  settings.comicSafetyPermille = 80;
  CropBox safe = effectiveComicCrop(raw, settings);
  expect(safe.valid && safe.r - safe.l >= 0.45f, "capped safety still valid");
  // Full-bleed art with mixed/no border is not trimmed.
  std::vector<uint8_t> art(static_cast<size_t>(width) * height * 4, 0);
  for (size_t i = 0; i < art.size(); i += 4) {
    art[i] = static_cast<uint8_t>((i / 4) % width);
    art[i + 1] = static_cast<uint8_t>(((i / 4) / width) % height);
    art[i + 2] = 120;
    art[i + 3] = 255;
  }
  CropBox full = analyzeComicCrop(art.data(), width, height);
  expect(!full.trimmed, "full bleed art not trimmed");
  std::vector<uint8_t> blank(static_cast<size_t>(width) * height * 4, 255);
  CropBox blankBox = analyzeComicCrop(blank.data(), width, height);
  expect(blankBox.valid && blankBox.blank && !blankBox.trimmed, "blank page kept whole");
  CropBox dark = analyzeComicCrop(nullptr, 0, 0);
  expect(!dark.valid, "invalid pixels rejected");
}

void testInteropFieldsAndLegacyMigration() {
  TempDir temp;
  const std::string epubKey = "epub:" + kSha1;
  const std::string pdfKey = "pdf:" + kSha2;

  // 1. Legacy v1 client-state.json without any new optional fields migrates cleanly.
  auto legacyDir = temp.path / "legacy";
  fs::create_directories(legacyDir);
  {
    std::ofstream out(legacyDir / "client-state.json", std::ios::binary);
    out << "{\n"
           "  \"version\": 1,\n"
           "  \"app\": \"EXReader 2.0\",\n"
           "  \"settings\": { \"fontPoint\": 22, \"saveHistory\": true },\n"
           "  \"books\": [{\n"
           "    \"key\": \"" << epubKey << "\",\n"
           "    \"sha256\": \"" << kSha1 << "\",\n"
           "    \"title\": \"Legacy EPUB\",\n"
           "    \"author\": \"Old Author\",\n"
           "    \"format\": \"epub\",\n"
           "    \"bytes\": 2048,\n"
           "    \"sdkId\": 3,\n"
           "    \"favorite\": false,\n"
           "    \"addedAt\": 1000,\n"
           "    \"lastOpenedAt\": 1200,\n"
           "    \"page\": 5,\n"
           "    \"totalPages\": 0,\n"
           "    \"progressPermille\": 0,\n"
           "    \"finished\": false\n"
           "  }],\n"
           "  \"annotations\": [{\n"
           "    \"id\": \"legacy-ann-1\",\n"
           "    \"bookKey\": \"" << epubKey << "\",\n"
           "    \"kind\": 0,\n"
           "    \"color\": 1,\n"
           "    \"page\": 5,\n"
           "    \"start\": 10,\n"
           "    \"end\": 25,\n"
           "    \"quote\": \"Legacy quote\",\n"
           "    \"note\": \"Legacy note\",\n"
           "    \"sdkNoteId\": 7,\n"
           "    \"createdAt\": 1300,\n"
           "    \"updatedAt\": 1400\n"
           "  }]\n"
           "}\n";
  }

  DataStore legacy(legacyDir);
  expect(legacy.load(), "legacy v1 state loads cleanly");
  const Book *lb = legacy.findBook(epubKey);
  expect(lb != nullptr && !lb->isFlow && lb->flowPart == -1 && lb->flowOffset == 0 &&
             lb->rotation == 0 && std::fabs(lb->fraction - 0.5f) < 1e-5f &&
             std::fabs(lb->ratio - 1.0f) < 1e-5f && std::fabs(lb->pan - 0.5f) < 1e-5f &&
             lb->zoomMode == 1 && !lb->metaEdited && lb->metaUpdatedAt == 0 &&
             lb->readingUpdatedAt == 0 && lb->series.empty() && lb->tags.empty(),
         "legacy book gets safe interoperable defaults");
  const Annotation *la = legacy.findAnnotation("legacy-ann-1");
  expect(la != nullptr && !la->isFlow && !la->quoteRedacted && la->endPage == 5 &&
             la->part == -1 && la->spans.empty() && la->charStart == 10 && la->charEnd == 25,
         "legacy annotation migrates safely");

  // 2. Full interoperable fields persist and reload accurately (integer micros, no float drift).
  DataStore store(temp.path / "interop");
  store.load();
  store.upsertBook(kSha1, "EPUB Book", "Auth", "epub", 4096, 1, 1000);
  store.upsertBook(kSha2, "PDF Book", "Auth 2", "pdf", 8192, 2, 1000);

  expect(store.updateBookDetails(pdfKey, "PDF Edited", "Auth 2", "Classic Series", 3,
                                 {" 历史 ", "同步", "历史", ""}, true, 2500),
         "updateBookDetails succeeds");
  const Book *pb = store.findBook(pdfKey);
  expect(pb->metaEdited && pb->metaUpdatedAt == 2500 && pb->series == "Classic Series" &&
             pb->seriesIndex == 3 && pb->tags.size() == 2 && pb->tags[0] == "历史" &&
             pb->tags[1] == "同步",
         "tags trimmed/deduped and meta timestamp recorded");
  expect(store.shelf(0, 0, false, "classic").size() == 1 &&
             store.shelf(0, 0, false, "历史").size() == 1,
         "shelf search matches series and tags");

  expect(store.updateFixedViewState(pdfKey, 2, 0.375f, 1.75f, 0.625f, 2, 2600),
         "updateFixedViewState succeeds");
  expect(store.updateFixedViewState(pdfKey, 2, 0.375f, 1.75f, 0.625f, 2, 9999),
         "no-op fixed view update accepted");
  expect(store.findBook(pdfKey)->readingUpdatedAt == 2600,
         "no-op fixed view update does not bump readingUpdatedAt");

  expect(store.updateFlowProgress(epubKey, 4, 2048, 12, 350, false, 3000),
         "updateFlowProgress succeeds");
  expect(store.updateFlowProgress(epubKey, 4, 2048, 13, 360, false, 9999),
         "display-only page update accepted");
  expect(store.findBook(epubKey)->readingUpdatedAt == 3000,
         "unchanged flowOffset does not falsely bump readingUpdatedAt");
  expect(store.updateFlowProgress(epubKey, 4, 2100, 13, 360, false, 3500) &&
             store.findBook(epubKey)->readingUpdatedAt == 3500,
         "real flowOffset change updates readingUpdatedAt");

  Annotation rich;
  rich.id = "rich-flow-note";
  rich.bookKey = epubKey;
  rich.kind = AnnotationKind::Highlight;
  rich.color = 3;
  rich.page = 12;
  rich.endPage = 13;
  rich.start = 100;
  rich.end = 160;
  rich.isFlow = true;
  rich.part = 4;
  rich.byteStart = 100;
  rich.byteEnd = 160;
  rich.pageLabel = "xii";
  rich.chapter = "第四章";
  rich.prefix = "上文";
  rich.suffix = "下文";
  rich.quote = "重复的引用";
  rich.note = "批注内容";
  rich.spans = {{12, 4, 100, 130, 0, 0, {{0.125f, 0.25f, 0.75f, 0.375f}}},
                {13, 4, 130, 160, 0, 0, {{0.1f, 0.2f, 0.6f, 0.3f}}}};
  store.addAnnotation(rich, 4000);
  expect(store.save(), "interop store saves");

  DataStore reloaded(temp.path / "interop");
  expect(reloaded.load(), "interop store reloads");
  const Book *rpdf = reloaded.findBook(pdfKey);
  expect(rpdf->series == "Classic Series" && rpdf->seriesIndex == 3 &&
             rpdf->tags.size() == 2 && rpdf->metaEdited && rpdf->metaUpdatedAt == 2500 &&
             rpdf->rotation == 2 && std::fabs(rpdf->fraction - 0.375f) < 1e-5f &&
             std::fabs(rpdf->ratio - 1.75f) < 1e-5f && std::fabs(rpdf->pan - 0.625f) < 1e-5f &&
             rpdf->zoomMode == 2 && rpdf->readingUpdatedAt == 2600,
         "PDF metadata, view state, and timestamps persist exactly");
  const Book *repub = reloaded.findBook(epubKey);
  expect(repub->isFlow && repub->flowPart == 4 && repub->flowOffset == 2100 &&
             repub->readingUpdatedAt == 3500,
         "EPUB flow progress and timestamp persist exactly");
  const Annotation *rrich = reloaded.findAnnotation("rich-flow-note");
  expect(rrich != nullptr && rrich->isFlow && rrich->part == 4 && rrich->endPage == 13 &&
             rrich->byteStart == 100 && rrich->byteEnd == 160 &&
             rrich->pageLabel == "xii" && rrich->chapter == "第四章" &&
             rrich->prefix == "上文" && rrich->suffix == "下文" &&
             rrich->spans.size() == 2 &&
             std::fabs(rrich->spans[0].rects[0].l - 0.125f) < 1e-5f,
         "rich annotation spans/rects/context persist exactly");

  // Sticky one-way redaction clears quote/prefix/suffix and survives upsert/update/reload.
  expect(reloaded.setAnnotationRedacted("rich-flow-note", 4500), "setAnnotationRedacted");
  Annotation unredactAttempt = *reloaded.findAnnotation("rich-flow-note");
  unredactAttempt.quoteRedacted = false;
  unredactAttempt.quote = "SHOULD_NOT_RETURN";
  unredactAttempt.prefix = "PRE";
  unredactAttempt.suffix = "SUF";
  expect(reloaded.upsertAnnotation(unredactAttempt, 4600), "upsertAnnotation runs");
  expect(reloaded.updateAnnotation("rich-flow-note", 4, "edited after redact", 4700),
         "updateAnnotation after redact");
  const Annotation *afterRedact = reloaded.findAnnotation("rich-flow-note");
  expect(afterRedact->quoteRedacted && afterRedact->quote.empty() &&
             afterRedact->prefix.empty() && afterRedact->suffix.empty() &&
             afterRedact->note == "edited after redact",
         "quoteRedacted is strictly one-way sticky");
  expect(reloaded.exportAnnotationsJson(epubKey, "EPUB Book").find("SHOULD_NOT_RETURN") ==
             std::string::npos,
         "redacted quote never appears in annotation JSON export");
  expect(reloaded.save(), "save after redact");
  DataStore finalReload(temp.path / "interop");
  expect(finalReload.load() && finalReload.findAnnotation("rich-flow-note")->quoteRedacted &&
             finalReload.findAnnotation("rich-flow-note")->quote.empty(),
         "sticky redaction persists across reload");
}
} // namespace

int main() {
  try {
    testFormats();
    testTextAndTheme();
    testStore();
    testAnnotations();
    testCorruptState();
    testStateSizeLimit();
    testStats();
    testCorruptStats();
    testComic();
    testInteropFieldsAndLegacyMigration();
  } catch (const std::exception &error) {
    std::cerr << "FAILED: " << error.what() << "\n";
    return 1;
  }
  std::cout << "exreader2 core tests passed (" << checks << " checks)\n";
  return 0;
}
