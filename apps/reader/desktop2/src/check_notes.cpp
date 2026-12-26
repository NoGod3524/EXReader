// SPDX-License-Identifier: MIT
#include "app.h"
#include <cstring>

namespace desk {
namespace {
uint32_t crc32n(const void *data, size_t len) {
    const auto *p = static_cast<const uchar *>(data);
    uint32_t crc = 0xffffffffu;
    for (size_t i = 0; i < len; ++i) {
        crc ^= p[i];
        for (int b = 0; b < 8; ++b)
            crc = (crc >> 1) ^ (crc & 1u ? 0xedb88320u : 0u);
    }
    return ~crc;
}
void w16(string &out, uint16_t v) {
    out.push_back(char(v & 0xffu));
    out.push_back(char((v >> 8) & 0xffu));
}
void w32(string &out, uint32_t v) {
    for (int i = 0; i < 4; ++i) out.push_back(char((v >> (i * 8)) & 0xffu));
}
bool writeZipStored(const fs::path &dest, const vector<std::pair<string, string>> &files) {
    string archive, central;
    for (const auto &[name, body] : files) {
        uint32_t off = uint32_t(archive.size());
        uint32_t crc = crc32n(body.data(), body.size());
        uint32_t sz = uint32_t(body.size());
        w32(archive, 0x04034b50u); w16(archive, 20); w16(archive, 0); w16(archive, 0);
        w16(archive, 0); w16(archive, 0); w32(archive, crc); w32(archive, sz); w32(archive, sz);
        w16(archive, uint16_t(name.size())); w16(archive, 0);
        archive += name; archive += body;

        w32(central, 0x02014b50u); w16(central, 20); w16(central, 20); w16(central, 0); w16(central, 0);
        w16(central, 0); w16(central, 0); w32(central, crc); w32(central, sz); w32(central, sz);
        w16(central, uint16_t(name.size())); w16(central, 0); w16(central, 0); w16(central, 0);
        w16(central, 0); w32(central, 0); w32(central, off);
        central += name;
    }
    uint32_t cdOff = uint32_t(archive.size());
    archive += central;
    w32(archive, 0x06054b50u); w16(archive, 0); w16(archive, 0);
    w16(archive, uint16_t(files.size())); w16(archive, uint16_t(files.size()));
    w32(archive, uint32_t(central.size())); w32(archive, cdOff); w16(archive, 0);
    fs::create_directories(dest.parent_path());
    std::ofstream f(dest, std::ios::binary | std::ios::trunc);
    if (!f) return false;
    f.write(archive.data(), std::streamsize(archive.size()));
    return bool(f);
}

fs::path createDupQuoteEpub(const fs::path &dir) {
    string filler =
        "<p>在漫长的阅读旅程中，精准的批注锚点比简单的文本搜索更加可靠。"
        "无论字号如何变化、行距如何拉开，或是窗口在宽屏与窄屏之间切换，"
        "高亮与笔记都应当牢牢停留在最初标记的章节与句子上。</p>\n";
    string dupQuote = "<p>重复引文测试：每一处相同引文都必须定位到原始章节。</p>\n";

    string ch1 =
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>"
        "<html xmlns=\"http://www.w3.org/1999/xhtml\"><head><title>第一章 起点</title></head><body>"
        "<h1>第一章 起点</h1>" + dupQuote;
    for (int i = 0; i < 6; ++i) ch1 += filler;
    ch1 += "</body></html>";

    string ch2 =
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>"
        "<html xmlns=\"http://www.w3.org/1999/xhtml\"><head><title>第二章 过渡</title></head><body>"
        "<h1>第二章 过渡</h1>";
    for (int i = 0; i < 6; ++i) ch2 += filler;
    ch2 += "</body></html>";

    string ch3 =
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>"
        "<html xmlns=\"http://www.w3.org/1999/xhtml\"><head><title>第三章 目标</title></head><body>"
        "<h1>第三章 目标</h1><p>第三章独有段落，用于区分重复引文所在的真实章节。</p>" + dupQuote;
    for (int i = 0; i < 6; ++i) ch3 += filler;
    ch3 += "</body></html>";

    string opf =
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>"
        "<package xmlns=\"http://www.idpf.org/2007/opf\" version=\"3.0\" unique-identifier=\"uid\">"
        "<metadata xmlns:dc=\"http://purl.org/dc/elements/1.1/\">"
        "<dc:identifier id=\"uid\">urn:exreader:test:m4-dup</dc:identifier>"
        "<dc:title>重复引文锚点测试书</dc:title><dc:language>zh-CN</dc:language></metadata>"
        "<manifest>"
        "<item id=\"nav\" href=\"nav.xhtml\" media-type=\"application/xhtml+xml\" properties=\"nav\"/>"
        "<item id=\"c1\" href=\"ch1.xhtml\" media-type=\"application/xhtml+xml\"/>"
        "<item id=\"c2\" href=\"ch2.xhtml\" media-type=\"application/xhtml+xml\"/>"
        "<item id=\"c3\" href=\"ch3.xhtml\" media-type=\"application/xhtml+xml\"/>"
        "</manifest><spine><itemref idref=\"c1\"/><itemref idref=\"c2\"/><itemref idref=\"c3\"/></spine></package>";

    string nav =
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>"
        "<html xmlns=\"http://www.w3.org/1999/xhtml\" xmlns:epub=\"http://www.idpf.org/2007/ops\">"
        "<head><title>目录</title></head><body><nav epub:type=\"toc\"><ol>"
        "<li><a href=\"ch1.xhtml\">第一章 起点</a></li>"
        "<li><a href=\"ch2.xhtml\">第二章 过渡</a></li>"
        "<li><a href=\"ch3.xhtml\">第三章 目标</a></li>"
        "</ol></nav></body></html>";

    string container =
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>"
        "<container version=\"1.0\" xmlns=\"urn:oasis:names:tc:opendocument:xmlns:container\">"
        "<rootfiles><rootfile full-path=\"OEBPS/content.opf\" media-type=\"application/oebps-package+xml\"/>"
        "</rootfiles></container>";

    fs::path epub = dir / L"重复引文测试.epub";
    bool ok = writeZipStored(epub, {
        {"mimetype", "application/epub+zip"},
        {"META-INF/container.xml", container},
        {"OEBPS/content.opf", opf},
        {"OEBPS/nav.xhtml", nav},
        {"OEBPS/ch1.xhtml", ch1},
        {"OEBPS/ch2.xhtml", ch2},
        {"OEBPS/ch3.xhtml", ch3},
    });
    return ok ? epub : fs::path{};
}

u64 fileHash(const fs::path &p) {
    std::ifstream in(p, std::ios::binary);
    if (!in) return 0;
    u64 h = 14695981039346656037ull;
    char buf[8192];
    while (in.read(buf, sizeof(buf)) || in.gcount() > 0) {
        auto n = size_t(in.gcount());
        for (size_t i = 0; i < n; ++i) {
            h ^= uchar(buf[i]);
            h *= 1099511628211ull;
        }
    }
    return h;
}

string readAllBytes(const fs::path &p) {
    std::ifstream in(p, std::ios::binary);
    if (!in) return {};
    return string((std::istreambuf_iterator<char>(in)), std::istreambuf_iterator<char>());
}

bool containsDrivePath(const string &s) {
    for (size_t i = 0; i + 2 < s.size(); ++i) {
        char c = s[i];
        if (((c >= 'A' && c <= 'Z') || (c >= 'a' && c <= 'z')) && s[i + 1] == ':' &&
            (s[i + 2] == '\\' || s[i + 2] == '/')) {
            return true;
        }
    }
    return false;
}

bool isExportClean(const string &content, const wstring &bookKey, const fs::path &docPath,
                   const string &forbiddenQuote) {
    string lower = utf8(folded(fromUTF8(content.data(), content.size())));
    string keyUtf8 = utf8(folded(bookKey));
    string parentUtf8 = utf8(folded(docPath.parent_path().wstring()));
    if (!keyUtf8.empty() && lower.find(keyUtf8) != string::npos) return false;
    if (content.find("\"bookKey\"") != string::npos) return false;
    if (!parentUtf8.empty() && lower.find(parentUtf8) != string::npos) return false;
    if (containsDrivePath(content)) return false;
    if (lower.find("\\users\\") != string::npos || lower.find("/users/") != string::npos) return false;
    if (!forbiddenQuote.empty() && content.find(forbiddenQuote) != string::npos) return false;
    return true;
}

} // namespace

void App::checkNotes(const fs::path &out, const fs::path &fixtures, std::ostream &log,
                     const std::function<void(bool, const string &)> &checkFn) {
    auto check = [&](bool passed, const string &label) { checkFn(passed, label); return passed; };
    if (!testing) throw std::logic_error("notes checks require headless mode");

    auto workDir = out / L"notes-work";
    std::error_code ec;
    fs::remove_all(workDir, ec);
    fs::create_directories(workDir);

    // 1. Unit tests: JSON parser/escaper, corrupt/empty files, atomic store, revisions, exports.
    {
        auto unitDir = workDir / L"unit";
        fs::create_directories(unitDir);
        // Empty file safety
        {
            std::ofstream f(unitDir / L"annotations.json", std::ios::binary | std::ios::trunc);
        }
        {
            AnnotationStore s(unitDir);
            s.load();
            check(s.all().empty() && s.wasCorruptOnLoad(), "empty annotations.json handled safely");
        }
        // Corrupt JSON safety (truncated / invalid escapes / deeply nested)
        for (const char *bad : {"{broken", "{\"annotations\": [1,2,", "[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[0]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]"}) {
            std::ofstream f(unitDir / L"annotations.json", std::ios::binary | std::ios::trunc);
            f << bad;
            f.close();
            AnnotationStore s(unitDir);
            s.load();
            check(s.all().empty() && s.wasCorruptOnLoad(), "corrupt/deep annotations.json rejected without crash");
            // Unmodified corrupt store must NOT clobber the file on save()
            s.save();
            check(readAllBytes(unitDir / L"annotations.json") == bad, "unmodified corrupt file preserved");
        }

        // Round-trip Unicode + CJK + emoji + quotes + backslashes + multiline + revisions + undo
        fs::remove(unitDir / L"annotations.json", ec);
        AnnotationStore s(unitDir);
        s.load();
        wstring bkey = AnnotationStore::bookKeyFor(unitDir / L"demo.pdf");
        Annotation a;
        a.bookKey = bkey;
        a.fileName = L"demo.pdf";
        a.docTitle = L"中文 *标题* [v1]";
        a.docSize = 12345;
        a.kind = NoteKind::Highlight;
        a.color = NoteColor::Blue;
        a.page = 2;
        a.endPage = 2;
        a.chapter = L"第3章 \"引论\" \\ 路径";
        a.quote = L"原文引用：\n第二行包含 \"引号\"、\\反斜杠\\、日本語与 한국어、以及 📚✨";
        a.note = L"第一行笔记\r\n\r\n第三行含 `代码` 与 #井号\n末尾换行";
        AnnotationSpan sp;
        sp.page = 2; sp.charStart = 5; sp.charEnd = 20;
        sp.rects.push_back({10.5f, 20.25f, 180.75f, 34.5f});
        a.spans.push_back(sp);
        auto *added = s.add(a);
        check(added && !added->id.empty() && added->revision == 1, "add annotation assigns UUID and rev 1");
        wstring savedId = added->id;
        check(s.recolor(savedId, NoteColor::Purple) && s.find(savedId)->revision == 2,
              "recolor updates color and increments revision");
        check(s.updateNote(savedId, a.note, NoteColor::Green) && s.find(savedId)->revision == 3,
              "updateNote increments revision");
        check(s.save(), "atomic save annotations.json succeeds");

        AnnotationStore s2(unitDir);
        s2.load();
        auto *r = s2.find(savedId);
        check(r && r->revision == 3 && r->color == NoteColor::Green &&
              r->quote == a.quote && r->note == a.note &&
              r->spans.size() == 1 && r->spans[0].rects.size() == 1 &&
              fabsf(r->spans[0].rects[0].r - 180.75f) < 0.01f,
              "annotations.json round-trips CJK, emoji, escapes, multiline, revision, rects");

        // Delete & Undo
        check(s2.remove(savedId, true) && !s2.find(savedId) && s2.canUndo(), "delete pushes undo snapshot");
        wstring restored = s2.undoLastDelete();
        check(restored == savedId && s2.find(savedId) && s2.find(savedId)->revision == 4,
              "undo delete restores exact ID and bumps revision");

        // Export Markdown & JSON parsing + refuse overwriting source doc
        string md = s2.exportMarkdown(bkey, a.docTitle, a.fileName, a.docSize, 10, true);
        check(md.find("# 中文 \\*标题\\* \\[v1\\]") != string::npos &&
              md.find("> 原文引用：") != string::npos &&
              md.find("\n> 第二行包含") != string::npos &&
              md.find("第一行笔记") != string::npos &&
              md.find("r4") != string::npos,
              "Markdown export escapes heading, prefixes multiline blockquote, preserves CJK/emoji");

        string js = s2.exportJson(bkey, a.docTitle, a.fileName, a.docSize, 10, true);
        JsonVal parsed;
        string jerr;
        bool jOk = parseJson(js, parsed, &jerr);
        check(jOk && parsed.get("format")->asString() == "exreader-annotations" &&
              parsed.get("annotations")->arr.size() == 1 &&
              parsed.get("annotations")->arr[0].get("revision")->asUInt64() == 4 &&
              parsed.get("annotations")->arr[0].get("note")->asWString() == a.note &&
              parsed.get("annotations")->arr[0].get("quote")->asWString() == a.quote,
              "JSON export parses back cleanly as strict RFC 8259 JSON");

        string jsRedacted = s2.exportJson(bkey, a.docTitle, a.fileName, a.docSize, 10, false);
        JsonVal parsedRed;
        check(parseJson(jsRedacted, parsedRed) &&
              parsedRed.get("annotations")->arr[0].get("quote")->asString().empty() &&
              parsedRed.get("annotations")->arr[0].get("quoteRedacted")->asBool() == true &&
              isExportClean(jsRedacted, bkey, unitDir / L"demo.pdf", utf8(a.quote)),
              "JSON export redacts quote and leaks no bookKey/paths when copy disallowed");
        check(isExportClean(md, bkey, unitDir / L"demo.pdf", "") &&
              isExportClean(js, bkey, unitDir / L"demo.pdf", ""),
              "unit Markdown and JSON exports contain no absolute local paths or bookKey");

        wstring overwriteErr;
        fs::path dummySrc = unitDir / L"source.pdf";
        { std::ofstream f(dummySrc, std::ios::binary); f << "ORIGINAL"; }
        check(!s2.writeExportFile(dummySrc, dummySrc, md, overwriteErr) && !overwriteErr.empty() &&
              readAllBytes(dummySrc) == "ORIGINAL",
              "export refuses to overwrite original document");
    }

    // 1b. A locked or corrupt annotations.json must survive edits made while it cannot be read.
    {
        auto guardDir = workDir / L"guard";
        fs::create_directories(guardDir);
        const auto file = guardDir / L"annotations.json";
        const auto pending = guardDir / L"annotations-pending.json";
        auto pageNote = [&](const wchar_t *id, const wchar_t *text) {
            Annotation n;
            n.id = id;
            n.kind = NoteKind::PageNote;
            n.bookKey = AnnotationStore::bookKeyFor(guardDir / L"demo.pdf");
            n.note = text;
            return n;
        };
        auto writeBytes = [](const fs::path &p, const string &bytes) {
            std::ofstream f(p, std::ios::binary | std::ios::trunc);
            f << bytes;
        };

        {
            AnnotationStore fresh(guardDir);
            fresh.load();
            check(!fresh.loadBlocked() && fresh.loadStatus() == NotesLoad::Missing &&
                  fresh.blockedMessage().empty(), "missing annotations.json is a plain new store");
            check(fresh.add(pageNote(L"old-1", L"原有批注")) && fresh.save() && fs::exists(file),
                  "new annotation store saves normally");
        }

        // Locked during load, edited, restarted while still locked, then released.
        const string original = readAllBytes(file);
        HANDLE lock = CreateFileW(file.c_str(), GENERIC_READ, 0, nullptr, OPEN_EXISTING,
                                  FILE_ATTRIBUTE_NORMAL, nullptr);
        if (check(lock != INVALID_HANDLE_VALUE, "hold exclusive lock on annotations.json")) {
            AnnotationStore s(guardDir);
            s.load();
            check(s.loadStatus() == NotesLoad::Unreadable && !s.wasCorruptOnLoad() && s.all().empty(),
                  "locked annotations.json reported unreadable, not new or corrupt");
            check(!s.save() && !s.isDirty() && !fs::exists(pending), "locked store without edits writes nothing");
            s.add(pageNote(L"new-1", L"锁定期间新增"));
            check(!s.save() && s.isDirty() && s.find(L"new-1") && fs::exists(pending) &&
                  s.blockedMessage().find(L"已暂存") != wstring::npos,
                  "locked store refuses save, keeps edits dirty and parks them");
            AnnotationStore restarted(guardDir);
            restarted.load();
            check(restarted.loadBlocked() && restarted.isDirty() && restarted.find(L"new-1"),
                  "parked edits survive a restart while still locked");
            CloseHandle(lock);
            check(readAllBytes(file) == original, "locked annotations.json bytes unchanged after edits");
            check(s.save() && !s.loadBlocked() && !s.isDirty() && s.all().size() == 2 &&
                  s.find(L"old-1") && s.find(L"new-1") && !fs::exists(pending),
                  "released store merges original annotations with edits");
            AnnotationStore merged(guardDir);
            merged.load();
            check(merged.loadStatus() == NotesLoad::Ready && merged.all().size() == 2 &&
                  merged.find(L"old-1") && merged.find(L"old-1")->note == L"原有批注",
                  "merged annotations reload from disk");
        }

        // Corrupt during load, edited, then the user restores a backup and restarts.
        const string backup = readAllBytes(file);
        const string bad = "{\"annotations\": [1,2,";
        writeBytes(file, bad);
        {
            AnnotationStore s(guardDir);
            s.load();
            s.add(pageNote(L"new-2", L"损坏期间新增"));
            check(!s.save() && !s.save() && s.wasCorruptOnLoad() && s.isDirty() && readAllBytes(file) == bad,
                  "corrupt annotations.json is never replaced even after edits");
            check(s.blockedMessage().find(L"annotations.json") != wstring::npos,
                  "corrupt store explains how to recover");
        }
        writeBytes(file, backup);
        {
            AnnotationStore s(guardDir);
            s.load();
            check(!s.loadBlocked() && s.isDirty() && s.find(L"old-1") && s.find(L"new-2") && s.save() &&
                  !fs::exists(pending), "restored backup merges edits parked while corrupt");
        }

        // The app reports the failure and refuses to sync unread notes as deletions.
        writeBytes(file, bad);
        {
            App ui(guardDir, true);
            ui.init(nullptr);
            ui.saveNotes();
            check(ui.infoTip == ui.notes.blockedMessage() && !ui.infoTip.empty(),
                  "blocked annotation file surfaces a localized notice");
            ui.startSyncAction(false);
            check(ui.sync.lastError.find(L"已暂停同步") != wstring::npos && !ui.syncWorker->isBusy() &&
                  !ui.sync.config.enabled && readAllBytes(file) == bad,
                  "sync refuses to run while annotations are not loaded");
        }
    }

    // 1c. A store too large to be read back must not replace the readable one.
    {
        auto limitDir = workDir / L"limit";
        fs::create_directories(limitDir);
        const auto file = limitDir / L"annotations.json";
        App ui(limitDir, true);
        ui.init(nullptr);

        Annotation small;
        small.id = L"keep";
        small.kind = NoteKind::PageNote;
        small.bookKey = AnnotationStore::bookKeyFor(limitDir / L"demo.pdf");
        small.note = L"原有批注";
        for (int i = 0; i < 300; ++i) {
            AnnotationSpan sp;
            sp.page = i;
            small.spans.push_back(sp);
        }
        check(ui.notes.add(small) && ui.notes.save() && !ui.notes.saveTooLarge(), "store within limit saves");
        const string original = readAllBytes(file);

        Annotation big = small;
        big.spans.clear();
        big.note.assign(maxNoteTextChars, L'批');
        constexpr int bigNotes = 1401, trimmed = 101;
        for (int i = 0; i < bigNotes; ++i) {
            big.id = L"big-" + to_wstring(i);
            ui.notes.add(big);
        }
        ui.saveNotes();
        check(ui.notes.saveTooLarge() && ui.notes.isDirty() && ui.notes.all().size() == size_t(bigNotes) + 1,
              "oversized annotation save is refused and keeps edits dirty");
        check(ui.infoTip == annotationsTooLargeText, "oversized annotation save surfaces a localized notice");
        check(!original.empty() && readAllBytes(file) == original, "oversized save leaves annotations.json unchanged");
        ui.startSyncAction(false);
        check(ui.sync.lastError.find(L"已暂停同步") != wstring::npos && !ui.syncWorker->isBusy() &&
              !ui.sync.config.enabled, "sync refuses to run while annotations cannot be saved");
        {
            AnnotationStore restarted(limitDir);
            restarted.load();
            check(restarted.loadStatus() == NotesLoad::Ready && restarted.all().size() == 1 &&
                  restarted.find(L"keep") && restarted.find(L"keep")->spans.size() == 300,
                  "previous annotations reload with every span after a refused save");
        }

        for (int i = 0; i < trimmed; ++i) ui.notes.remove(L"big-" + to_wstring(i), false);
        check(ui.notes.save() && !ui.notes.isDirty() && !ui.notes.saveTooLarge(),
              "trimmed annotation store saves again");
        AnnotationStore reloaded(limitDir);
        reloaded.load();
        check(reloaded.loadStatus() == NotesLoad::Ready &&
              reloaded.all().size() == size_t(bigNotes - trimmed) + 1 &&
              reloaded.find(L"big-1400") && reloaded.find(L"big-1400")->note == big.note,
              "trimmed annotation store reloads without truncation");
    }

    // 1d. Full-width and ASCII file names never share annotations.
    {
        auto widthDir = fs::absolute(workDir / L"width").lexically_normal();
        const auto stateDir = widthDir / L"state";
        const auto ascii = widthDir / L"A.txt", wide = widthDir / L"Ａ.txt";
        auto writeText = [](const fs::path &p, const string &text) {
            fs::create_directories(p.parent_path());
            std::ofstream f(p, std::ios::binary | std::ios::trunc);
            f << text;
        };
        writeText(ascii, "ASCII document.\n");
        writeText(wide, "Full-width document.\n");
        const wstring asciiKey = AnnotationStore::bookKeyFor(ascii), wideKey = AnnotationStore::bookKeyFor(wide);
        check(asciiKey != wideKey && AnnotationStore::bookKeyFor(widthDir / L"a.TXT") == asciiKey &&
              AnnotationStore::bookKeyFor(widthDir / L"ａ.TXT") == wideKey,
              "annotation keys ignore case but keep full-width characters");
        {
            App ui(stateDir, true);
            ui.init(nullptr);
            ui.resize(1336, 838, 1.f);
            for (const auto &p : {ascii, wide}) {
                ui.open(p);
                if (!check(ui.settle(20000) && ui.doc && ui.doc->path == p, "open full-width or ASCII document"))
                    continue;
                check(ui.noteResults.empty(), "document opens without notes of its look-alike");
                auto id = ui.createPageNote(0, false);
                ui.notes.updateNote(id, p == ascii ? L"note-for-ascii" : L"note-for-wide", NoteColor::Yellow);
            }
            const wstring extended = L"\\\\?\\" + ascii.wstring();
            ui.open(extended);
            check(ui.opening.wstring() == extended, "open keeps both leading backslashes of a path");
            ui.closeBook();
            ui.settle(5000);
        }
        AnnotationStore s(stateDir);
        s.load();
        const string asciiMd = s.exportMarkdown(asciiKey, L"", L"A.txt", 1, 1);
        const string wideJson = s.exportJson(wideKey, L"", L"Ａ.txt", 1, 1);
        check(s.indicesForBook(asciiKey).size() == 1 && s.indicesForBook(wideKey).size() == 1 &&
              asciiMd.find("note-for-ascii") != string::npos && asciiMd.find("note-for-wide") == string::npos &&
              wideJson.find("note-for-wide") != string::npos && wideJson.find("note-for-ascii") == string::npos &&
              wideJson.find("exactKey") == string::npos,
              "save, reopen and export keep full-width and ASCII notes apart");
        wstring err;
        const string wideBytes = readAllBytes(wide);
        check(!s.writeExportFile(widthDir / L"ａ.TXT", wide, asciiMd, err) && readAllBytes(wide) == wideBytes &&
              s.writeExportFile(widthDir / L"Ｂ.md", widthDir / L"B.md", asciiMd, err),
              "note export protects the exact source file only");
        // "\\dir\file" is a share, not "C:\dir\file". The source is only compared, never opened.
        const auto localExport = widthDir / L"share.md";
        check(s.writeExportFile(localExport, L"\\" + localExport.wstring().substr(2), asciiMd, err),
              "note export tells a network source from a local file");

        // Records of an earlier build: width-folded key, original file name, no exactKey.
        const auto oldDir = widthDir / L"legacy";
        const auto lone = widthDir / L"书（一）" / L"C.txt", twin = widthDir / L"书（二）" / L"C.txt";
        writeText(widthDir / L"书(二)" / L"C.txt", "x");
        auto record = [](const char *id, const fs::path &p) {
            return string("{\"id\":\"") + id + "\",\"kind\":\"page_note\",\"docSize\":7,\"bookKey\":" +
                   jsonEscape(folded(AnnotationStore::bookKeyFor(p))) + ",\"fileName\":" +
                   jsonEscape(p.filename().wstring()) + "}";
        };
        writeText(oldDir / L"annotations.json", "{\"annotations\":[" + record("l-ascii", ascii) + "," +
                  record("l-wide", wide) + "," + record("l-lone", lone) + "," + record("l-twin", twin) + "]}");
        auto owns = [](const AnnotationStore &store, const fs::path &p, const wchar_t *id) {
            auto found = store.indicesForBook(AnnotationStore::bookKeyFor(p));
            return found.size() == 1 && store.all()[found[0]].id == id;
        };
        AnnotationStore old(oldDir);
        old.load();
        check(owns(old, ascii, L"l-ascii") && owns(old, wide, L"l-wide") && !old.isDirty(),
              "legacy notes follow their recorded file name");
        old.adoptLegacyNotes(lone, 8, {});
        old.adoptLegacyNotes(twin, 7, {});
        check(!old.isDirty() && old.indicesForBook(AnnotationStore::bookKeyFor(lone)).empty() &&
              old.indicesForBook(AnnotationStore::bookKeyFor(twin)).empty(),
              "ambiguous legacy notes are not assigned to another file");
        old.adoptLegacyNotes(lone, 7, {{lone, 7}});
        check(owns(old, lone, L"l-lone") && old.isDirty() && old.save(),
              "legacy notes return to the matching full-width folder");
        AnnotationStore upgraded(oldDir);
        upgraded.load();
        check(upgraded.all().size() == 4 && owns(upgraded, ascii, L"l-ascii") && owns(upgraded, wide, L"l-wide") &&
              owns(upgraded, lone, L"l-lone") && upgraded.find(L"l-twin"),
              "upgraded annotation store keeps every legacy note");

        // Two folders share one width-folded key, and a missing share cannot confirm absence.
        const auto sharedDir = widthDir / L"legacy-shared";
        const auto left = widthDir / L"书（三）" / L"C.txt", right = widthDir / L"书（三)" / L"C.txt";
        const fs::path remote = L"\\\\127.0.0.1\\exreader-missing-share\\书（四）\\C.txt";
        const fs::path device = L"\\\\?\\UNC\\127.0.0.1\\exreader-missing-share\\书（四）\\C.txt";
        check(AnnotationStore::bookKeyFor(remote) == pathKey(remote.wstring()) &&
              AnnotationStore::bookKeyFor(device) == pathKey(device.wstring()) &&
              AnnotationStore::bookKeyFor(L"//127.0.0.1/exreader-missing-share/x/../书（四）/C.txt") ==
                  pathKey(remote.wstring()),
              "annotation keys keep the server of a network share");
        const auto missing = widthDir / L"missing.txt";
        check(!confirmedAbsent(remote) && !confirmedAbsent(device) &&
              !confirmedAbsent(L"//127.0.0.1/exreader-missing-share/C.txt") &&
              !confirmedAbsent(L"\\\\.\\UNC\\127.0.0.1\\exreader-missing-share\\C.txt") &&
              !confirmedAbsent(ascii) && !confirmedAbsent(L"\\\\?\\" + ascii.wstring()) &&
              confirmedAbsent(missing) && confirmedAbsent(L"\\\\?\\" + missing.wstring()),
              "only local paths are confirmed absent");
        bool unmappedKept = !confirmedAbsent(L"missing.txt");
        for (int i = 0; i < 26; ++i) {
            if (GetLogicalDrives() & (1u << i)) continue;
            const wstring file = wstring(1, wchar_t(L'a' + i)) + L":\\missing.txt";
            unmappedKept = unmappedKept && !confirmedAbsent(file) && !confirmedAbsent(L"\\\\?\\" + file);
        }
        check(unmappedKept, "an unmapped drive or relative path cannot confirm absence");
        writeText(sharedDir / L"annotations.json",
                  "{\"annotations\":[" + record("l-shared", left) + "," + record("l-remote", remote) + "," +
                  record("l-device", device) + "]}");
        AnnotationStore shared(sharedDir);
        shared.load();
        const vector<std::pair<fs::path, u64>> bothFit{{left, 7}, {right, 7}}, unknownSize{{left, 7}, {right, 0}},
                                               oneFits{{left, 7}, {right, 9}};
        shared.adoptLegacyNotes(left, 7, bothFit);
        shared.adoptLegacyNotes(right, 7, bothFit);
        shared.adoptLegacyNotes(left, 7, unknownSize);
        check(!shared.isDirty() && owns(shared, folded(left.wstring()), L"l-shared"),
              "legacy notes stay as saved while several known files fit");
        shared.adoptLegacyNotes(remote, 7, {});
        check(!shared.isDirty() && owns(shared, folded(remote.wstring()), L"l-remote"),
              "legacy notes stay as saved when the old path cannot be checked");
        shared.adoptLegacyNotes(device, 7, {});
        check(!shared.isDirty() && owns(shared, folded(device.wstring()), L"l-device"),
              "legacy notes stay as saved for an extended network path");
        Annotation rival;
        rival.id = L"rival";
        rival.kind = NoteKind::PageNote;
        rival.bookKey = AnnotationStore::bookKeyFor(right);
        rival.fileName = L"C.txt";
        rival.docSize = 7;
        shared.add(rival);
        shared.adoptLegacyNotes(left, 7, oneFits);
        check(owns(shared, folded(left.wstring()), L"l-shared") && owns(shared, right, L"rival"),
              "another annotated file also keeps legacy notes unassigned");
        shared.remove(L"rival", false);
        shared.adoptLegacyNotes(left, 7, oneFits);
        check(owns(shared, left, L"l-shared"), "legacy notes return to the only known file of that size");
    }

    // 2. Integrated PDF tests: highlight, multiline note, page note, zoom, rotation, dark, narrow, export, reopen, history opt-out.
    bool prevDark = settings.dark;
    bool prevRemember = settings.remember;
    bool prevSidebar = settings.sidebar;
    settings.dark = false;
    settings.sidebar = true;
    settings.remember = false; // history opt-out: explicit annotations MUST STILL persist!
    resize(1336, 838, 1.f);

    fs::path pdfCopy = workDir / L"EXReader 批注测试.pdf";
    fs::copy_file(guide, pdfCopy, fs::copy_options::overwrite_existing);
    u64 origPdfHash = fileHash(pdfCopy);

    auto selectPhraseOnPage = [&](int pageIdx, const wstring &phrase) -> bool {
        auto it = texts.find(pageIdx);
        if (it == texts.end() || !it->second.text) return false;
        const auto &tx = *it->second.text;
        auto pos = tx.plain.find(phrase);
        if (pos == wstring::npos) return false;
        int a = -1, b = -1;
        for (int i = 0; i < int(tx.glyphs.size()); ++i) {
            if (size_t(tx.glyphs[i].start) <= pos && size_t(tx.glyphs[i].end) > pos && a < 0) a = i;
            if (size_t(tx.glyphs[i].end) >= pos + phrase.size()) { b = i; break; }
        }
        if (a < 0 || b < a) return false;
        selection = {{pageIdx, a}, {pageIdx, b}, true};
        return true;
    };

    open(pdfCopy);
    if (check(settle(30000) && doc && doc->total() == 6, "open PDF copy for annotation tests")) {
        jump(2, false);
        settle(15000);
        check(selectPhraseOnPage(2, L"阅读让我们看见不同的风景"), "select Chinese phrase on PDF page 3");
        wstring id1 = createHighlightFromSelection(NoteColor::Yellow, false);
        check(!id1.empty() && notes.find(id1) && notes.find(id1)->quote == L"阅读让我们看见不同的风景",
              "PDF selection creates Yellow highlight with exact Chinese quote");

        check(selectPhraseOnPage(2, L"查找关键词"), "select second phrase on PDF page 3");
        wstring id2 = createHighlightFromSelection(NoteColor::Blue, false);
        check(!id2.empty(), "create second PDF highlight in Blue");

        // Attach multiline Unicode note
        if (!id1.empty()) {
            notes.updateNote(id1, L"第一行：这段话很温暖。\n第二行：English + 📚 ✨\n第三行：\"引述\" \\ 笔记", NoteColor::Yellow);
        }

        // Page note on page 4 (no selection / landscape / image-like page)
        jump(3, false);
        settle(10000);
        clearSelection();
        wstring pnId = createPageNote(3, false);
        check(!pnId.empty(), "create no-selection page note on PDF page 4");
        notes.updateNote(pnId, L"第 4 页整页笔记\n适用于纯图像或扫描页。", NoteColor::Pink);

        // Open Notes tab & render screenshots
        chooseTab(Tab::Notes);
        refreshNotesView();
        jump(2, false);
        settle(15000);
        shot(out / "notes-01-pdf-highlights.png");

        // Zoom 200% & Rotate 90° -> highlights stay accurately transformed
        zoom(Zoom::Free, 2.0f, center());
        settle(15000);
        shot(out / "notes-02-pdf-zoom200.png");
        rotate();
        settle(15000);
        check(record.rotation == 1, "PDF rotated 90 degrees with annotations");
        shot(out / "notes-03-pdf-rotated.png");
        for (int i = 0; i < 3; ++i) rotate();
        zoom(Zoom::Page, 1.0f, center());
        settle(15000);

        // Page note badge visual
        jump(3, false);
        settle(10000);
        shot(out / "notes-04-pdf-pagenote.png");

        // Note editor popup visual (light & dark)
        openNoteEditor(id1);
        settle(5000);
        shot(out / "notes-05-editor.png");
        doAction(Action::NoteSave);

        // Dark mode & Narrow width visual
        jump(2, false);
        toggleTheme();
        settle(10000);
        shot(out / "notes-06-pdf-dark.png");
        toggleTheme();
        resize(810, 520, 1.f);
        settle(10000);
        shot(out / "notes-07-pdf-narrow.png");
        resize(1336, 838, 1.f);
        settle(10000);

        // Recolor & search filter in Notes tab
        notes.recolor(id1, NoteColor::Green);
        noteFilter.search = L"温暖";
        refreshNotesView();
        check(noteResults.size() == 1 && notes.all()[noteResults[0]].id == id1,
              "Notes tab CJK search filters accurately");
        noteFilter.search.clear();
        noteFilter.colorFilter = int(NoteColor::Green);
        refreshNotesView();
        check(noteResults.size() == 1, "Notes tab color filter matches recolored highlight");
        noteFilter.colorFilter = 5;
        refreshNotesView();
        check(noteResults.size() == 1 && notes.all()[noteResults[0]].kind == NoteKind::PageNote,
              "Notes tab page-note filter works");
        noteFilter.colorFilter = -1;
        refreshNotesView();

        // History opt-out independence + clear history preserves explicit notes!
        saveNotes();
        closeBook();
        settle(5000);
        settings.items.clear();
        settings.clearAllFlowHistory();
        settings.remember = false;
        notes.load();
        check(notes.indicesForBook(AnnotationStore::bookKeyFor(pdfCopy)).size() >= 2,
              "explicit annotations persist even with history opt-out and cleared history");

        // Reopen PDF & verify persistence + jump
        open(pdfCopy);
        settle(15000);
        check(doc && notes.find(id1) && notes.find(id1)->color == NoteColor::Green &&
              notes.find(id1)->note.find(L"温暖") != wstring::npos,
              "PDF annotations reload accurately after exit/reopen");
        jump(0, false);
        settle(8000);
        jumpToAnnotation(id1);
        settle(10000);
        check(current == 2, "jumpToAnnotation lands on exact PDF highlight page");

        // Export Markdown & JSON via exportNotesDialog testSaveChoice
        fs::path mdOut = workDir / L"导出-指南.md";
        fs::path jsonOut = workDir / L"导出-指南.json";
        testSaveChoice = mdOut;
        exportNotesDialog(ExportFormat::Markdown);
        testSaveChoice = jsonOut;
        exportNotesDialog(ExportFormat::Json);
        string mdBytes = readAllBytes(mdOut), jsonBytes = readAllBytes(jsonOut);
        JsonVal exportedJson;
        check(!mdBytes.empty() && mdBytes.find("阅读让我们看见不同的风景") != string::npos &&
              parseJson(jsonBytes, exportedJson) &&
              exportedJson.get("annotations")->arr.size() >= 2 &&
              isExportClean(mdBytes, currentBookKey(), pdfCopy, "") &&
              isExportClean(jsonBytes, currentBookKey(), pdfCopy, ""),
              "PDF Markdown and JSON exports valid and free of local paths/keys");

        // Permission check simulation: canAnnotate=false blocks mutations, canCopy=false redacts
        doc->canAnnotate = false;
        jump(2, false);
        settle(8000);
        selectPhraseOnPage(2, L"选择和复制");
        size_t beforeCount = notes.all().size();
        wstring blockedId = createHighlightFromSelection(NoteColor::Yellow, false);
        wstring blockedPn = createPageNote(2, false);
        check(blockedId.empty() && blockedPn.empty() && notes.all().size() == beforeCount,
              "PDF annotate permission restriction blocks creating highlights and page notes");
        doc->canAnnotate = true;
        doc->canCopy = false;
        selectPhraseOnPage(2, L"选择和复制");
        wstring redactedId = createHighlightFromSelection(NoteColor::Purple, false);
        check(!redactedId.empty() && notes.find(redactedId)->quoteRedacted && notes.find(redactedId)->quote.empty(),
              "PDF copy restriction prevents capturing raw quote text in highlight");
        string redMd = notes.exportMarkdown(currentBookKey(), doc->title, doc->path.filename().wstring(),
                                            doc->bytes, doc->total(), doc->canCopy);
        string redJs = notes.exportJson(currentBookKey(), doc->title, doc->path.filename().wstring(),
                                        doc->bytes, doc->total(), doc->canCopy);
        check(isExportClean(redMd, currentBookKey(), pdfCopy, "阅读让我们看见不同的风景") &&
              isExportClean(redJs, currentBookKey(), pdfCopy, "阅读让我们看见不同的风景"),
              "copy-restricted PDF exports never leak restricted quote text or local paths");
        notes.remove(redactedId, false);
        doc->canCopy = true;

        // Original PDF MUST remain byte-for-byte identical
        check(fileHash(pdfCopy) == origPdfHash, "original PDF file was never modified");
        closeBook();
        settle(5000);
    }

    // 2b. Real non-sensitive restricted PDF fixture (empty-password permissions-only encrypted r6-empty.pdf).
    if (!fixtures.empty()) {
        fs::path restrictedPdf = fixtures / "pdf-crypto" / "r6-empty.pdf";
        if (fs::exists(restrictedPdf)) {
            u64 origRestrHash = fileHash(restrictedPdf);
            open(restrictedPdf);
            if (check(settle(20000) && doc && doc->locked && !doc->canCopy && !doc->canAnnotate,
                      "real restricted PDF (r6-empty.pdf) reports copy & annotate denied")) {
                settle(10000);
                size_t prevCnt = notes.all().size();
                selectPhraseOnPage(0, L"Secret");
                wstring hId = createHighlightFromSelection(NoteColor::Yellow, false);
                wstring pId = createPageNote(0, false);
                check(hId.empty() && pId.empty() && notes.all().size() == prevCnt,
                      "real restricted PDF blocks highlight and page-note creation");
                string rMd = notes.exportMarkdown(currentBookKey(), doc->title, doc->path.filename().wstring(),
                                                  doc->bytes, doc->total(), doc->canCopy);
                string rJs = notes.exportJson(currentBookKey(), doc->title, doc->path.filename().wstring(),
                                              doc->bytes, doc->total(), doc->canCopy);
                check(isExportClean(rMd, currentBookKey(), restrictedPdf, "Secret") &&
                      isExportClean(rJs, currentBookKey(), restrictedPdf, "Secret"),
                      "real restricted PDF exports leak no Secret text or local paths");
                check(fileHash(restrictedPdf) == origRestrHash, "real restricted PDF untouched");
                closeBook();
                settle(5000);
            }
        }
    }

    // 3. Integrated EPUB duplicate-quote & reflow tests + invalid anchor safety!
    fs::path epub = createDupQuoteEpub(workDir / L"epub-dup");
    if (check(!epub.empty(), "create synthetic multi-chapter EPUB with duplicate quotes")) {
        u64 origEpubHash = fileHash(epub);
        open(epub);
        if (check(settle(30000) && doc && !isFixed(doc->kind) && doc->total() >= 3,
                  "open duplicate-quote EPUB")) {
            // Find the page belonging to Chapter 3 (part index >= 2) containing duplicate quote
            int ch1Page = -1, ch3Page = -1;
            const wstring targetQuote = L"重复引文测试：每一处相同引文都必须定位到原始章节。";
            for (int i = 0; i < doc->total(); ++i) {
                jump(i, false);
                settle(12000);
                auto it = texts.find(i);
                if (it == texts.end() || !it->second.text) continue;
                if (it->second.text->plain.find(targetQuote) != wstring::npos) {
                    if (ch1Page < 0) ch1Page = i;
                    else if (doc->pages[i].part != doc->pages[ch1Page].part && ch3Page < 0) {
                        ch3Page = i;
                        break;
                    }
                }
            }
            if (check(ch1Page >= 0 && ch3Page > ch1Page, "located identical duplicate quotes in distinct chapters")) {
                int ch1Part = doc->pages[ch1Page].part;
                int ch3Part = doc->pages[ch3Page].part;
                jump(ch3Page, false);
                settle(12000);
                check(selectPhraseOnPage(ch3Page, targetQuote), "select duplicate quote in chapter 3");
                wstring epubNoteId = createHighlightFromSelection(NoteColor::Green, false);
                const auto *en = notes.find(epubNoteId);
                check(en && en->isFlow && en->part == ch3Part && en->part != ch1Part && en->byteEnd > en->byteStart,
                      "EPUB highlight anchors to chapter 3 exact part & UTF-8 byte range");
                if (en) {
                    notes.updateNote(epubNoteId, L"这是第三章的重复引文，不是第一章！", NoteColor::Green);
                    size_t origByteStart = en->byteStart, origByteEnd = en->byteEnd;

                    // Reflow: font size 18 -> 26 -> 14, theme Paper -> Dark -> Sepia, mode Scroll <-> Paged
                    FlowStyle s26 = activeFlow; s26.fontSize = 26.f; s26.theme = ReaderTheme::Dark;
                    applyFlowStyle(s26, false, true);
                    check(settle(30000), "EPUB reflow to 26px dark with annotation");
                    jump(0, false); settle(8000);
                    jumpToAnnotation(epubNoteId); settle(12000);
                    check(doc->pages[current].part == ch3Part &&
                          notes.find(epubNoteId)->byteStart == origByteStart &&
                          notes.find(epubNoteId)->byteEnd == origByteEnd,
                          "duplicate quote stays in chapter 3 after 26px dark reflow");
                    chooseTab(Tab::Notes); refreshNotesView();
                    shot(out / "notes-08-epub-dark-reflow.png");

                    FlowStyle sPaged = activeFlow; sPaged.fontSize = 16.f; sPaged.theme = ReaderTheme::Sepia; sPaged.mode = FlowMode::Paged;
                    applyFlowStyle(sPaged, false, true);
                    check(settle(30000), "EPUB reflow to 16px sepia paged");
                    jump(0, false); settle(8000);
                    jumpToAnnotation(epubNoteId); settle(12000);
                    check(doc->pages[current].part == ch3Part && doc->pages[current].part != ch1Part,
                          "duplicate quote jump in paged sepia mode lands in chapter 3, never chapter 1");
                    shot(out / "notes-09-epub-sepia-paged.png");

                    // Inject invalid anchor and verify safe handling without crash
                    Annotation bad;
                    bad.bookKey = currentBookKey();
                    bad.fileName = doc->path.filename().wstring();
                    bad.kind = NoteKind::Highlight;
                    bad.isFlow = true;
                    bad.part = 9999;
                    bad.byteStart = 999999;
                    bad.byteEnd = 1000050;
                    bad.quote = L"失效锚点测试";
                    auto *badPtr = notes.add(bad);
                    wstring badId = badPtr ? badPtr->id : wstring{};
                    syncNotesPages();
                    check(!badId.empty() && notes.find(badId)->anchorInvalid,
                          "out-of-range flow anchor flagged invalid safely");
                    jumpToAnnotation(badId);
                    paint();
                    check(doc && current >= 0 && current < doc->total(), "invalid anchor jump and paint do not crash");
                    notes.remove(badId, false);

                    // Cross-chapter drag selection covering Chapter 1 -> Chapter 2 -> Chapter 3 (incl. duplicate quote!)
                    FlowStyle sBase = activeFlow;
                    sBase.fontSize = 18.f;
                    sBase.theme = ReaderTheme::Paper;
                    sBase.mode = FlowMode::Scroll;
                    applyFlowStyle(sBase, false, true);
                    settle(25000);
                    int crossFirst = -1, crossMid = -1, crossLast = -1;
                    int crossPart1 = -1, crossPart2 = -1, crossPart3 = -1;
                    for (int i = 0; i < doc->total(); ++i) {
                        jump(i, false);
                        settle(10000);
                        if (crossFirst < 0 && doc->pages[i].part == ch1Part) {
                            auto it = texts.find(i);
                            if (it != texts.end() && it->second.text &&
                                it->second.text->plain.find(targetQuote) != wstring::npos) {
                                crossFirst = i;
                                crossPart1 = doc->pages[i].part;
                            }
                        } else if (crossFirst >= 0 && crossMid < 0 &&
                                   doc->pages[i].part != crossPart1 && doc->pages[i].part != ch3Part) {
                            crossMid = i;
                            crossPart2 = doc->pages[i].part;
                        } else if (crossMid >= 0 && crossLast < 0 && doc->pages[i].part == ch3Part) {
                            auto it = texts.find(i);
                            if (it != texts.end() && it->second.text &&
                                it->second.text->plain.find(targetQuote) != wstring::npos) {
                                crossLast = i;
                                crossPart3 = doc->pages[i].part;
                                break;
                            }
                        }
                    }
                    if (check(crossFirst >= 0 && crossMid > crossFirst && crossLast > crossMid,
                              "loaded pages across all 3 EPUB chapters for cross-chapter selection")) {
                        // Select from duplicate quote in Ch1 all the way through Ch2 into Ch3's duplicate quote!
                        auto &t1 = *texts.at(crossFirst).text;
                        auto &t3 = *texts.at(crossLast).text;
                        auto p1 = t1.plain.find(targetQuote);
                        auto p3 = t3.plain.find(targetQuote) + targetQuote.size();
                        int gStart = -1, gEnd = -1;
                        for (int i = 0; i < int(t1.glyphs.size()); ++i) {
                            if (size_t(t1.glyphs[i].start) <= p1 && size_t(t1.glyphs[i].end) > p1) { gStart = i; break; }
                        }
                        for (int i = 0; i < int(t3.glyphs.size()); ++i) {
                            if (size_t(t3.glyphs[i].end) >= p3) { gEnd = i; break; }
                        }
                        if (check(gStart >= 0 && gEnd >= 0, "resolved cross-chapter glyph endpoints Ch1->Ch3")) {
                            selection = {{crossFirst, gStart}, {crossLast, gEnd}, true};
                            wstring crossId = createHighlightFromSelection(NoteColor::Blue, false);
                            const auto *ca = notes.find(crossId);
                            check(ca && ca->spans.size() == 3 &&
                                  ca->spans[0].part == crossPart1 &&
                                  ca->spans[1].part == crossPart2 &&
                                  ca->spans[2].part == crossPart3 &&
                                  ca->quote.find(L"第二章") != wstring::npos &&
                                  ca->quote.find(L"第三章独有段落") != wstring::npos &&
                                  ca->quote.find(targetQuote) != wstring::npos &&
                                  ca->quote.rfind(targetQuote) > ca->quote.find(targetQuote),
                                  "single cross-chapter highlight covers Ch1+Ch2+Ch3 with both duplicate quotes and zero drift");
                            if (ca) {
                                wstring crossQuote = ca->quote;
                                vector<std::tuple<int, size_t, size_t>> origSpans;
                                for (const auto &sp : ca->spans)
                                    origSpans.emplace_back(sp.part, sp.byteStart, sp.byteEnd);
                                wstring crossNote = L"跨三章完整高亮笔记\n涵盖重复引文与第二章正文。";
                                notes.updateNote(crossId, crossNote, NoteColor::Blue);
                                check(notes.find(crossId)->revision == 2, "cross-chapter note edit bumps revision");

                                // Capture screenshots across all 3 chapters!
                                chooseTab(Tab::Notes); refreshNotesView();
                                jump(crossFirst, false); settle(10000);
                                shot(out / "notes-10-epub-cross-ch1.png");
                                jump(crossMid, false); settle(10000);
                                shot(out / "notes-11-epub-cross-ch2.png");
                                jump(crossLast, false); settle(10000);
                                shot(out / "notes-12-epub-cross-ch3.png");

                                // Reflow: 26px Dark & 16px Sepia Paged -> verify all 3 spans stay exact!
                                FlowStyle sCross = activeFlow;
                                sCross.fontSize = 26.f; sCross.theme = ReaderTheme::Dark; sCross.mode = FlowMode::Scroll;
                                applyFlowStyle(sCross, false, true);
                                settle(25000);
                                syncNotesPages();
                                auto sameSpans = [&](const Annotation *item) {
                                    if (!item || item->spans.size() != origSpans.size() || item->quote != crossQuote)
                                        return false;
                                    for (size_t k = 0; k < origSpans.size(); ++k) {
                                        if (std::make_tuple(item->spans[k].part, item->spans[k].byteStart, item->spans[k].byteEnd) != origSpans[k])
                                            return false;
                                    }
                                    return true;
                                };
                                check(sameSpans(notes.find(crossId)) && notes.find(crossId)->endPage > notes.find(crossId)->page,
                                      "cross-chapter highlight spans and quote stay exact after 26px dark reflow");

                                // Persist, close, reopen -> verify exact round-trip of all 3 spans, note, quote, revision!
                                saveNotes();
                                closeBook();
                                settle(5000);
                                notes.load();
                                open(epub);
                                settle(25000);
                                const auto *reloaded = notes.find(crossId);
                                check(sameSpans(reloaded) && reloaded->note == crossNote && reloaded->revision == 2,
                                      "cross-chapter highlight round-trips across close/reopen with zero drift");

                                // Export Markdown & JSON and verify no absolute paths/keys + all 3 spans present!
                                fs::path cMd = workDir / L"cross.md";
                                fs::path cJs = workDir / L"cross.json";
                                testSaveChoice = cMd; exportNotesDialog(ExportFormat::Markdown);
                                testSaveChoice = cJs; exportNotesDialog(ExportFormat::Json);
                                string cmBytes = readAllBytes(cMd), cjBytes = readAllBytes(cJs);
                                JsonVal cjVal;
                                bool hasThreeSpans = false;
                                if (parseJson(cjBytes, cjVal)) {
                                    for (const auto &it : cjVal.get("annotations")->arr) {
                                        if (it.get("id")->asWString() == crossId && it.get("spans")->arr.size() == 3)
                                            hasThreeSpans = true;
                                    }
                                }
                                check(hasThreeSpans &&
                                      cmBytes.find("第二章") != string::npos &&
                                      cmBytes.find("第三章独有段落") != string::npos &&
                                      isExportClean(cmBytes, currentBookKey(), epub, "") &&
                                      isExportClean(cjBytes, currentBookKey(), epub, ""),
                                      "cross-chapter Markdown/JSON exports preserve all 3 spans and leak no paths/keys");

                                // Delete & Undo preserves all 3 spans!
                                check(notes.remove(crossId, true) && !notes.find(crossId), "delete cross-chapter highlight");
                                wstring undoId = notes.undoLastDelete();
                                check(undoId == crossId && sameSpans(notes.find(crossId)),
                                      "undo delete restores cross-chapter highlight with all 3 spans intact");
                            }
                        }
                    }
                }
            }
            check(fileHash(epub) == origEpubHash, "original EPUB file was never modified");
            closeBook();
            settle(5000);
        }
    }

    // 4. Plain TXT text-flow highlight & note round-trip
    fs::path txtFile = workDir / L"中文笔记文本.txt";
    {
        std::ofstream f(txtFile, std::ios::binary | std::ios::trunc);
        f << "这是一段用于测试纯文本流式高亮与批注的中文示例文档。\n\n第二段包含 English text 与 123456。\n";
    }
    open(txtFile);
    if (check(settle(20000) && doc && !isFixed(doc->kind), "open TXT text-flow document")) {
        settle(10000);
        check(selectPhraseOnPage(0, L"纯文本流式高亮"), "select Chinese phrase in TXT");
        wstring txtId = createHighlightFromSelection(NoteColor::Purple, false);
        check(!txtId.empty() && notes.find(txtId)->isFlow && notes.find(txtId)->quote == L"纯文本流式高亮",
              "TXT highlight stored with stable flow anchor");
        saveNotes();
        closeBook();
        settle(5000);
    }

    log << "Notes check total stored annotations: " << notes.all().size() << std::endl;
    settings.dark = prevDark;
    settings.remember = prevRemember;
    settings.sidebar = prevSidebar;
    resize(1336, 838, 1.f);
    std::error_code ec2;
    fs::remove_all(workDir, ec2);
}

void App::checkNativeNotes(const fs::path &out, const std::function<void(bool, const string &)> &checkFn) {
    auto check = [&](bool passed, const string &label) { checkFn(passed, label); return passed; };
    if (!quietNative || testing || hwnd) throw std::logic_error("wrong test mode");
    HWND w = createMainWindow(GetModuleHandleW(nullptr));
    if (!w) { check(false, "native notes window creation"); return; }
    auto close = [](HWND window) { if (IsWindow(window)) DestroyWindow(window); };
    std::unique_ptr<std::remove_pointer_t<HWND>, decltype(close)> guard(w, close);

    auto invisible = [&]() {
        if (!IsWindow(w) || IsWindowVisible(w)) return false;
        for (auto edit : edits)
            if (!IsWindow(edit) || (GetWindowLongPtrW(edit, GWL_STYLE) & WS_VISIBLE)) return false;
        return !GetFocus() && !GetActiveWindow() && !GetCapture();
    };
    RECT r{}; GetClientRect(w, &r);
    SendMessageW(w, WM_SIZE, SIZE_RESTORED, MAKELPARAM(r.right, r.bottom));

    open(guide);
    if (!check(settle(30000) && doc && doc->total() == 6, "native notes open guide PDF")) return;
    SendMessageW(w, WM_PAINT, 0, 0);

    // Real multiline EDIT control (NoteText) & NoteSearch
    check(IsWindow(edits[int(Edit::NoteText)]) && IsWindow(edits[int(Edit::NoteSearch)]) &&
          (GetWindowLongPtrW(edits[int(Edit::NoteText)], GWL_STYLE) & ES_MULTILINE),
          "native multiline NoteText and NoteSearch Win32 EDIT controls created");

    // Ctrl+N without selection creates page note & opens editor
    key('N', true, false, false);
    SendMessageW(w, WM_PAINT, 0, 0);
    check(popup == Popup::EditNote && !editingNoteId.empty(), "native Ctrl+N opens page note editor");

    // Type Unicode multiline text and save with real Ctrl+Enter
    wstring multi = L"原生多行中文笔记\r\n第二行：Unicode ✨ \"引号\"";
    SetWindowTextW(edits[int(Edit::NoteText)], multi.c_str());
    // Send Ctrl+Enter via key() since GetKeyState(VK_CONTROL) isn't physically held in headless test.
    key(VK_RETURN, true, false, false, int(Edit::NoteText));
    check(popup == Popup::None && notes.all().size() == 1 && notes.all().front().note == multi,
          "native Ctrl+Enter saves multiline Unicode note from EDIT control");

    // Open Notes tab via Ctrl+Shift+N and filter with real Edit::NoteSearch + timer 9
    key('N', true, true, false);
    SendMessageW(w, WM_PAINT, 0, 0);
    check(tab == Tab::Notes && noteResults.size() == 1, "native Ctrl+Shift+N opens Notes tab");
    SetWindowTextW(edits[int(Edit::NoteSearch)], L"原生多行");
    SendMessageW(w, WM_TIMER, 9, 0);
    check(noteResults.size() == 1, "native NoteSearch EDIT matches Chinese note");
    SetWindowTextW(edits[int(Edit::NoteSearch)], L"不存在的词");
    SendMessageW(w, WM_TIMER, 9, 0);
    check(noteResults.empty(), "native NoteSearch EDIT filters out non-matches");
    SetWindowTextW(edits[int(Edit::NoteSearch)], L"");
    SendMessageW(w, WM_TIMER, 9, 0);

    // Delete with confirmation dialog + Ctrl+Z undo
    askDeleteNote(notes.all().front().id);
    check(popup == Popup::DeleteNote, "native delete confirmation dialog opens");
    key(VK_RETURN, false, false, false);
    check(popup == Popup::None && notes.all().empty() && notes.canUndo(), "native Enter confirms note delete");
    key('Z', true, false, false);
    check(notes.all().size() == 1 && notes.all().front().note == multi, "native Ctrl+Z restores deleted note");

    // Export Markdown & JSON with substituted save path
    auto expDir = out / L"native-export";
    fs::create_directories(expDir);
    testSaveChoice = expDir / L"guide.md";
    exportNotesDialog(ExportFormat::Markdown);
    testSaveChoice = expDir / L"guide.json";
    exportNotesDialog(ExportFormat::Json);
    JsonVal j;
    check(fs::exists(expDir / L"guide.md") && parseJson(readAllBytes(expDir / L"guide.json"), j) &&
          j.get("annotations")->arr.size() == 1,
          "native export writes valid Markdown and JSON files");
    std::error_code ec; fs::remove_all(expDir, ec);

    check(invisible(), "native notes test stayed invisible without stealing focus");
    closeBook();
    SendMessageW(w, WM_CLOSE, 0, 0);
}

} // namespace desk
