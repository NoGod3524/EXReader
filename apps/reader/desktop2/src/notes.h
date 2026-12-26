// SPDX-License-Identifier: MIT
#pragma once
#include "reader.h"

namespace desk {

constexpr size_t maxAnnotationsPerBook = 4096;
constexpr size_t maxNoteTextChars = 16384;
constexpr size_t maxQuoteTextChars = 8192;
constexpr size_t maxContextChars = 96;
constexpr size_t maxAnnotationFileBytes = 64u * 1024u * 1024u;
constexpr const wchar_t *annotationsTooLargeText =
    L"批注总量超过 64 MB 上限，新修改未保存，原文件未改动；请先导出，再删减部分批注。";
constexpr size_t maxUndoDeletes = 32;

enum class NoteColor : int { Yellow = 0, Green = 1, Blue = 2, Pink = 3, Purple = 4 };
enum class NoteKind : int { Highlight = 0, PageNote = 1 };
enum class ExportFormat : int { Markdown = 0, Json = 1 };

struct NotePaletteEntry {
    NoteColor id;
    const wchar_t *name;
    const char *slug;
    unsigned fillLight;
    float alphaLight;
    unsigned fillDark;
    float alphaDark;
    unsigned stroke;
    const char *hex;
};

const NotePaletteEntry &noteColorInfo(NoteColor c);
NoteColor noteColorFromSlug(const string &slug);
wstring generateNoteId();
u64 nowEpochMs();
wstring formatLocalTime(u64 epochMs);
wstring sanitizeFileStem(const wstring &raw);
wstring escapeMarkdownInline(const wstring &s);
string jsonEscape(const string &utf8Str);
string jsonEscape(const wstring &w);

struct AnnotationSpan {
    int page = 0;          // 0-based page index (primary for fixed, cached for flow)
    int part = -1;         // flow chapter index (-1 for fixed)
    size_t byteStart = 0;  // flow UTF-8 byte start within chapter
    size_t byteEnd = 0;    // flow UTF-8 byte end within chapter
    int charStart = 0;     // UTF-16 offset in PageText::plain (fixed)
    int charEnd = 0;       // UTF-16 end offset in PageText::plain (fixed)
    vector<Rect> rects;    // unrotated, unit-scale page coordinates (fixed)
};

struct Annotation {
    wstring id;
    u64 revision = 1;
    u64 createdAt = 0;
    u64 updatedAt = 0;

    wstring bookKey;       // pathKey() of the normalized absolute path
    bool legacyKey = false; // saved before keys kept full-width characters
    wstring fileName;
    wstring docTitle;
    u64 docSize = 0;

    NoteKind kind = NoteKind::Highlight;
    NoteColor color = NoteColor::Yellow;
    bool isFlow = false;
    bool quoteRedacted = false; // true if created on copy-restricted PDF

    // Primary anchor / cached page
    int page = 0;
    int endPage = 0;
    wstring pageLabel;
    wstring chapter;

    // Reflowable anchor: exact chapter index + UTF-8 byte offsets + UTF-16 char offsets
    int part = -1;
    size_t byteStart = 0;
    size_t byteEnd = 0;
    size_t charStart = 0;
    size_t charEnd = 0;

    // Fixed-layout per-page spans (supports multi-page highlights & instant fallback draw)
    vector<AnnotationSpan> spans;

    wstring quote;
    wstring note;
    wstring prefix;
    wstring suffix;

    // Runtime only (recomputed on open/relayout)
    bool anchorInvalid = false;

    bool hasNote() const { return !note.empty(); }
    bool touchesPage(int p) const;
    int sortPage() const { return max(0, page); }
    vector<AnnotationSpan> flowSpans() const;
};

struct NoteFilter {
    wstring search;
    int colorFilter = -1; // -1 = all, 0..4 = NoteColor, 5 = PageNote only
};

// Lightweight RFC 8259 JSON value used for both storage and export verification.
struct JsonVal {
    enum class Type { Null, Bool, Number, String, Array, Object };
    Type type = Type::Null;
    bool b = false;
    double num = 0.0;
    string str;
    vector<JsonVal> arr;
    vector<std::pair<string, JsonVal>> obj;

    const JsonVal *get(const string &key) const;
    string asString(const string &def = {}) const;
    wstring asWString(const wstring &def = {}) const;
    double asDouble(double def = 0.0) const;
    int64_t asInt64(int64_t def = 0) const;
    uint64_t asUInt64(uint64_t def = 0) const;
    bool asBool(bool def = false) const;
};

bool parseJson(const string &input, JsonVal &out, string *error = nullptr);

// Missing is an ordinary new store. Unreadable and Corrupt mean a file exists whose
// annotations are not in memory, so it must not be replaced.
enum class NotesLoad : int { Ready = 0, Missing = 1, Unreadable = 2, Corrupt = 3 };
constexpr bool notesLoadBlocked(NotesLoad s) { return s == NotesLoad::Unreadable || s == NotesLoad::Corrupt; }

// Persists explicit user annotations in base/annotations.json independently of
// reading history (settings.remember). Writes atomically; never modifies originals.
// While that file is blocked, edits are parked in annotations-pending.json and merged
// back by the first load() or save() that can read the original again.
class AnnotationStore {
    fs::path base;
    vector<Annotation> items;
    vector<Annotation> undoStack;
    NotesLoad loadState = NotesLoad::Missing;
    NotesLoad parkedState = NotesLoad::Missing;
    bool parked = false;
    bool dirty = false;
    bool tooLarge = false;
    static std::atomic<u64> tempSeq;

    fs::path storePath() const { return base / L"annotations.json"; }
    fs::path parkedPath() const { return base / L"annotations-pending.json"; }
    static NotesLoad readStore(const fs::path &p, vector<Annotation> &out);
    bool parkEdits();
public:
    explicit AnnotationStore(fs::path folder) : base(std::move(folder)) {}
    const fs::path &directory() const { return base; }
    NotesLoad loadStatus() const { return loadState; }
    bool loadBlocked() const { return notesLoadBlocked(loadState); }
    bool wasCorruptOnLoad() const { return loadState == NotesLoad::Corrupt; }
    bool isDirty() const { return dirty; }
    // The last save() was refused because load() would reject a file of that size.
    bool saveTooLarge() const { return tooLarge; }
    wstring blockedMessage() const;

    void load();
    // False leaves annotations.json untouched and keeps edits dirty for a later retry.
    bool save();
    bool saveAsCopy(const fs::path &dest, bool *overLimit = nullptr) const;

    const vector<Annotation> &all() const { return items; }
    vector<size_t> indicesForBook(const wstring &bookKey) const;
    vector<size_t> queryBook(const wstring &bookKey, const NoteFilter &filter) const;
    int indexById(const wstring &id) const;
    Annotation *find(const wstring &id);
    const Annotation *find(const wstring &id) const;

    Annotation *add(Annotation ann);
    bool updateNote(const wstring &id, const wstring &noteText, NoteColor color);
    bool recolor(const wstring &id, NoteColor color);
    bool remove(const wstring &id, bool pushUndo = true);
    bool canUndo() const { return !undoStack.empty(); }
    wstring undoLastDelete();
    size_t undoCount() const { return undoStack.size(); }
    void clearUndo() { undoStack.clear(); }

    void syncForBook(const wstring &bookKey, const Book &book);
    // Claims legacy notes whose folder lost its full-width characters. Requires the same
    // file name and size, no file at the old spelling, and no other known file (path and
    // last recorded size, 0 if unknown) that fits as well; anything else stays as saved.
    void adoptLegacyNotes(const fs::path &path, u64 docSize,
                          const vector<std::pair<fs::path, u64>> &known);

    // Export generators (UTF-8).
    string exportMarkdown(const wstring &bookKey, const wstring &docTitle,
                          const wstring &fileName, u64 docBytes, int totalPages,
                          bool allowQuotes = true) const;
    string exportJson(const wstring &bookKey, const wstring &docTitle,
                      const wstring &fileName, u64 docBytes, int totalPages,
                      bool allowQuotes = true) const;
    bool writeExportFile(const fs::path &dest, const fs::path &sourceDocPath,
                         const string &utf8Content, wstring &errorMsg) const;

    static wstring bookKeyFor(const fs::path &path);
};

// Utilities for converting between UTF-8 byte offsets and UTF-16 code-unit offsets.
size_t utf8ByteOffsetOfUtf16(const wstring &plain, size_t utf16Idx);
size_t utf16OffsetOfUtf8Byte(const wstring &plain, size_t utf8ByteIdx);
vector<Rect> mergeLineRects(const vector<Rect> &raw);

} // namespace desk
