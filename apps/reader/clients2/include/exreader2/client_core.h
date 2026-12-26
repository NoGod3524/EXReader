// SPDX-License-Identifier: MIT
#pragma once
#include <cstddef>
#include <cstdint>
#include <filesystem>
#include <map>
#include <string>
#include <vector>

namespace exreader2 {

inline constexpr const char *kClientVersion = "2.0.0";
inline constexpr uint64_t kMaxImportBytes = 32ull * 1024ull * 1024ull;
inline constexpr uint64_t kMaxLargeDocumentBytes = 128ull * 1024ull * 1024ull;
inline constexpr size_t kMaxAnnotationNoteBytes = 16384;
inline constexpr size_t kMaxAnnotationQuoteBytes = 2048;
inline constexpr size_t kMaxAnnotations = 10000;
inline constexpr size_t kMaxBookTags = 32;
inline constexpr size_t kMaxBookTagBytes = 256;
inline constexpr size_t kMaxAnnotationSpans = 256;
inline constexpr size_t kMaxAnnotationRectsPerSpan = 256;
inline constexpr uint64_t kMaxFlowOffsetBytes = 512ull * 1024ull * 1024ull;
inline constexpr size_t kMaxPageLabelBytes = 256;
inline constexpr size_t kMaxChapterBytes = 1024;
inline constexpr size_t kMaxContextBytes = 384;

enum class Format : int { Unknown = 0, Pdf, Epub, Cbz, Txt, Html, Fb2, Docx, Rtf, Mobi, Ppt, Pptx };

struct FormatSpec {
  Format format = Format::Unknown;
  const char *id = "";
  const char *label = "";
  int sdkCode = 0;
  bool fixed = false;
  bool searchable = false;
  bool pageTheme = false;
  uint64_t maxBytes = kMaxImportBytes;
  std::vector<std::string> extensions;
};

const std::vector<FormatSpec> &supportedFormats();
const FormatSpec *formatSpec(Format format);
Format formatFromExtension(const std::string &fileName);
Format formatFromSdkCode(int sdkCode);
Format formatFromId(const std::string &id);
std::string formatId(Format format);
Format detectFormat(const std::string &fileName, const std::string &mimeHint,
                    const uint8_t *head = nullptr, size_t headSize = 0);

bool isValidUtf8(const std::string &value);
std::string trimText(const std::string &value);
std::string truncateUtf8(const std::string &value, size_t maxBytes);
std::string lowerAscii(std::string value);

struct Rgba {
  uint8_t r = 0, g = 0, b = 0, a = 255;
};
uint32_t argb(Rgba color);

enum class ThemePreset : int { Paper = 0, Day = 1, Sepia = 2, Night = 3, System = 4 };
struct ThemeColors {
  Rgba lightForeground, lightBackground, darkForeground, darkBackground;
  int nativeTheme = 1; // 1 light, 2 dark, 3 system (reader_preferences ABI)
  bool resolvedDark = false;
  Rgba foreground, background;
};
ThemeColors themeColors(ThemePreset preset, bool systemDark = false);

enum class PageDirection : int { Ltr = 0, Rtl = 1, Vertical = 2 };
enum class ComicLayout : int { Single = 0, Dual = 1 };

struct ReaderSettings {
  int fontPoint = 24;              // 12..34
  int linePercent = 160;           // 120..240
  int paragraphPoint = 12;         // 0..24
  int marginPoint = 48;            // 16..64
  ThemePreset theme = ThemePreset::Paper;
  bool originalColors = false;
  PageDirection direction = PageDirection::Ltr;
  int fixedZoomPercent = 100;      // 50..300
  ComicLayout comicLayout = ComicLayout::Single;
  bool comicRtl = false;
  bool comicCoverAlone = true;
  bool comicAutoCrop = false;
  bool comicShowOriginal = false;
  int comicSafetyPermille = 15;    // 0..80
  int dailyGoalMinutes = 30;       // 5..600
  bool saveHistory = true;
};

ReaderSettings defaultSettings();
void normalizeSettings(ReaderSettings &settings);

enum class AnnotationKind : int { Highlight = 0, Note = 1, Bookmark = 2, PageNote = 3 };

struct TextRect {
  float l = 0.0f;
  float t = 0.0f;
  float r = 0.0f;
  float b = 0.0f;
};

struct TextSpan {
  int page = 0;          // 0-based page index (primary for fixed, cached for flow)
  int part = -1;         // flow chapter index (-1 for fixed)
  uint64_t byteStart = 0;
  uint64_t byteEnd = 0;
  int charStart = 0;     // UTF-16 offset in page plain text (fixed)
  int charEnd = 0;
  std::vector<TextRect> rects;
};

struct Book {
  std::string key;       // "<format>:<64 lowercase hex sha256>"
  std::string sha256;
  std::string title;
  std::string author;
  std::string series;
  int seriesIndex = 0;
  std::vector<std::string> tags;
  std::string format;
  uint64_t bytes = 0;
  int64_t sdkId = 0;
  bool favorite = false;
  bool metaEdited = false;
  uint64_t metaUpdatedAt = 0;
  uint64_t addedAt = 0;
  uint64_t lastOpenedAt = 0;
  int page = 0;
  int totalPages = 0;
  int progressPermille = 0;
  bool finished = false;
  bool isFlow = false;
  int flowPart = -1;
  uint64_t flowOffset = 0;
  int rotation = 0;      // 0..3 quarter-turns
  float fraction = 0.5f; // 0..1 vertical page anchor
  float ratio = 1.0f;    // 0.1..8.0 free zoom scale
  float pan = 0.5f;      // 0..1 horizontal pan anchor
  int zoomMode = 1;      // 0=Free, 1=Page, 2=Width
  uint64_t readingUpdatedAt = 0;
};

struct Annotation {
  std::string id;
  std::string bookKey;
  AnnotationKind kind = AnnotationKind::Highlight;
  int color = 0;         // 0 amber, 1 lime, 2 sky, 3 coral, 4 lavender
  int page = 0;
  int endPage = 0;
  int64_t start = 0;
  int64_t end = 0;
  bool isFlow = false;
  bool quoteRedacted = false;
  int part = -1;
  uint64_t byteStart = 0;
  uint64_t byteEnd = 0;
  uint64_t charStart = 0;
  uint64_t charEnd = 0;
  std::string pageLabel;
  std::string chapter;
  std::string prefix;
  std::string suffix;
  std::vector<TextSpan> spans;
  std::string quote;
  std::string note;
  int64_t sdkNoteId = 0;
  uint64_t createdAt = 0;
  uint64_t updatedAt = 0;
};

// Portable product state. Only aggregate library metadata, settings, bookmarks and
// user-created annotations are stored; imported document bytes stay in the host.
class DataStore {
 public:
  explicit DataStore(std::filesystem::path directory);

  bool load(std::string *error = nullptr);
  // False leaves client-state.json untouched and keeps edits dirty for a later retry.
  bool save(std::string *error = nullptr);
  bool isDirty() const { return dirty_; }
  const std::filesystem::path &directory() const { return directory_; }
  bool corruptOnLoad() const { return corruptOnLoad_; }
  const std::string &loadNotice() const { return loadNotice_; }

  ReaderSettings &settings() { return settings_; }
  const ReaderSettings &settings() const { return settings_; }
  bool setSettings(const ReaderSettings &value, std::string *error = nullptr);

  std::vector<Book> &books() { return books_; }
  const std::vector<Book> &books() const { return books_; }
  Book *findBook(const std::string &key);
  const Book *findBook(const std::string &key) const;
  Book &upsertBook(const std::string &sha256, const std::string &title,
                   const std::string &author, const std::string &format,
                   uint64_t bytes, int64_t sdkId, uint64_t nowMs);
  bool removeBook(const std::string &key);
  bool setFavorite(const std::string &key, bool favorite, uint64_t nowMs = 0);
  bool updateBookMeta(const std::string &key, const std::string &title,
                      const std::string &author, uint64_t nowMs = 0);
  bool updateBookDetails(const std::string &key, const std::string &title,
                         const std::string &author, const std::string &series,
                         int seriesIndex, const std::vector<std::string> &tags,
                         bool metaEdited = true, uint64_t nowMs = 0);
  bool updateProgress(const std::string &key, int page, int totalPages,
                      int progressPermille, bool finished, uint64_t nowMs);
  bool updateFlowProgress(const std::string &key, int part, uint64_t offset,
                          int displayPage, int progressPermille, bool finished,
                          uint64_t nowMs);
  bool updateFixedViewState(const std::string &key, int rotation, float fraction,
                            float ratio, float pan, int zoomMode,
                            uint64_t nowMs = 0);
  // filter: 0 all, 1 reading, 2 favorites, 3 finished.
  // sort: 0 recentOpened, 1 recentAdded, 2 title, 3 progress.
  std::vector<Book> shelf(int filter, int sort, bool ascending,
                          const std::string &query) const;

  std::vector<Annotation> &annotations() { return annotations_; }
  const std::vector<Annotation> &annotations() const { return annotations_; }
  const Annotation *findAnnotation(const std::string &id) const;
  std::string addAnnotation(const Annotation &value, uint64_t nowMs);
  bool upsertAnnotation(const Annotation &value, uint64_t nowMs);
  bool updateAnnotation(const std::string &id, int color, const std::string &note,
                        uint64_t nowMs, bool replaceNote = true);
  bool setAnnotationRedacted(const std::string &id, uint64_t nowMs = 0);
  bool removeAnnotation(const std::string &id);
  std::vector<Annotation> annotationsFor(const std::string &bookKey) const;
  std::string exportAnnotationsMarkdown(const std::string &bookKey,
                                        const std::string &title) const;
  std::string exportAnnotationsJson(const std::string &bookKey,
                                    const std::string &title) const;

  static bool validBookKey(const std::string &key);
  static bool validSha256(const std::string &value);
  static std::string annotationKindLabel(AnnotationKind kind);
  static std::string annotationColorLabel(int color);

 private:
  std::filesystem::path directory_;
  ReaderSettings settings_ = defaultSettings();
  std::vector<Book> books_;
  std::vector<Annotation> annotations_;
  uint64_t annotationSequence_ = 0;
  bool corruptOnLoad_ = false;
  bool dirty_ = false;
  std::string loadNotice_;
};

struct DayStats {
  uint64_t seconds = 0;
  int pageTurns = 0;
  int sessions = 0;
};

struct BookStats {
  std::string bookKey;
  std::string title;
  std::string format;
  int totalPages = 0;
  int lastPage = 0;
  int maxPage = 0;
  uint64_t seconds = 0;
  int pageTurns = 0;
  std::string firstDate;
  std::string lastDate;
  uint64_t lastMs = 0;
};

struct StatsSummary {
  uint64_t totalSeconds = 0;
  uint64_t todaySeconds = 0;
  uint64_t weekSeconds = 0;
  uint64_t monthSeconds = 0;
  int totalPageTurns = 0;
  int todayPageTurns = 0;
  int activeDays = 0;
  int currentStreak = 0;
  int longestStreak = 0;
  int goalDays = 0;
  int goalStreak = 0;
  int totalBooks = 0;
};

// Aggregate reading statistics with no document text or user annotation content.
class StatsStore {
 public:
  explicit StatsStore(std::filesystem::path directory);

  bool load(std::string *error = nullptr);
  bool save(std::string *error = nullptr);
  bool corruptOnLoad() const { return corruptOnLoad_; }
  int goalMinutes() const { return goalMinutes_; }
  void setGoal(int minutes);
  bool addReading(const std::string &bookKey, const std::string &title,
                  const std::string &format, int totalPages, int page,
                  uint64_t seconds, int pageTurns, uint64_t nowMs,
                  int tzOffsetMinutes);
  void clear();
  StatsSummary summary(const std::string &today) const;
  std::string reportJson(int64_t nowMs, int tzOffsetMinutes) const;
  std::string exportJson(int64_t nowMs, int tzOffsetMinutes) const;
  std::string exportMarkdown(int64_t nowMs, int tzOffsetMinutes) const;

  static std::string localDateKey(int64_t epochMs, int tzOffsetMinutes);
  static bool parseDateKey(const std::string &key, int &year, int &month, int &day);
  static std::string addDays(const std::string &key, int days);
  static int heatmapLevel(uint64_t seconds, int goalMinutes);
  static std::string formatDuration(uint64_t seconds);

 private:
  std::filesystem::path directory_;
  int goalMinutes_ = 30;
  std::map<std::string, DayStats> days_;
  std::map<std::string, BookStats> books_;
  bool corruptOnLoad_ = false;
  bool dirty_ = false;
};

struct CropBox {
  float l = 0.0f, t = 0.0f, r = 1.0f, b = 1.0f;
  bool valid = false;
  bool trimmed = false;
  bool darkBorder = false;
  bool blank = false;
  int sampleW = 0, sampleH = 0;
  bool isFull() const {
    return l <= 0.001f && t <= 0.001f && r >= 0.999f && b >= 0.999f;
  }
};

CropBox analyzeComicCrop(const uint8_t *rgba, int width, int height);
CropBox effectiveComicCrop(const CropBox &raw, const ReaderSettings &settings);
bool isWideComicPage(int width, int height);
std::vector<std::vector<int>> buildComicSpreads(int pageCount, bool coverAlone,
                                                const std::vector<bool> &wide);
std::vector<int> visualSpreadOrder(const std::vector<int> &pages, bool rtl);
std::vector<int> comicSpreadAt(int pageCount, bool coverAlone, int page,
                               const std::vector<bool> &wide);

// UTF-8 JSON views used by thin platform bridges (Android JNI now, Apple hosts later).
std::string supportedFormatsJson();
std::string storeSnapshotJson(const DataStore &store);
std::string shelfQueryJson(const DataStore &store, int filter, int sort, bool ascending,
                           const std::string &query);
std::string annotationsJson(const DataStore &store, const std::string &bookKey);

} // namespace exreader2
