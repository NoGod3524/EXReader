// SPDX-License-Identifier: MIT
#include "app.h"
#include "epub.h"
#include <cstring>
#include <iterator>

namespace desk {
namespace {
// Minimal deterministic ZIP writer (STORED entries) for genuine synthetic EPUB test fixtures.
uint32_t crc32(const void *data, size_t len) {
    const auto *p = static_cast<const uchar *>(data);
    uint32_t crc = 0xffffffffu;
    for (size_t i = 0; i < len; ++i) {
        crc ^= p[i];
        for (int b = 0; b < 8; ++b)
            crc = (crc >> 1) ^ (crc & 1u ? 0xedb88320u : 0u);
    }
    return ~crc;
}

void writeU16(string &out, uint16_t v) {
    out.push_back(char(v & 0xffu));
    out.push_back(char((v >> 8) & 0xffu));
}
void writeU32(string &out, uint32_t v) {
    for (int i = 0; i < 4; ++i) out.push_back(char((v >> (i * 8)) & 0xffu));
}

bool writeEpub(const fs::path &dest, const vector<std::pair<string, string>> &files) {
    string archive, central;
    for (const auto &[name, body] : files) {
        uint32_t offset = uint32_t(archive.size());
        uint32_t crc = crc32(body.data(), body.size());
        uint32_t sz = uint32_t(body.size());
        writeU32(archive, 0x04034b50u);
        writeU16(archive, 20);
        writeU16(archive, 0);
        writeU16(archive, 0); // STORED
        writeU16(archive, 0);
        writeU16(archive, 0);
        writeU32(archive, crc);
        writeU32(archive, sz);
        writeU32(archive, sz);
        writeU16(archive, uint16_t(name.size()));
        writeU16(archive, 0);
        archive += name;
        archive += body;

        writeU32(central, 0x02014b50u);
        writeU16(central, 20);
        writeU16(central, 20);
        writeU16(central, 0);
        writeU16(central, 0);
        writeU16(central, 0);
        writeU16(central, 0);
        writeU32(central, crc);
        writeU32(central, sz);
        writeU32(central, sz);
        writeU16(central, uint16_t(name.size()));
        writeU16(central, 0);
        writeU16(central, 0);
        writeU16(central, 0);
        writeU16(central, 0);
        writeU32(central, 0);
        writeU32(central, offset);
        central += name;
    }
    uint32_t cdOffset = uint32_t(archive.size());
    archive += central;
    writeU32(archive, 0x06054b50u);
    writeU16(archive, 0);
    writeU16(archive, 0);
    writeU16(archive, uint16_t(files.size()));
    writeU16(archive, uint16_t(files.size()));
    writeU32(archive, uint32_t(central.size()));
    writeU32(archive, cdOffset);
    writeU16(archive, 0);

    fs::create_directories(dest.parent_path());
    std::ofstream f(dest, std::ios::binary | std::ios::trunc);
    if (!f) return false;
    f.write(archive.data(), std::streamsize(archive.size()));
    return bool(f);
}

fs::path createLongCjkLatinEpub(const fs::path &dir, const string &opening = {}) {
    string cjkPara =
        "<p>阅读是一座随身携带的避难所。在安静的午后打开一本排版舒朗的电子书，"
        "文字仿佛有了呼吸与节奏。合理的字号、舒展的行距与柔和的纸感背景，"
        "能让长篇中文阅读变得更加轻松自然。EXReader 通过原生排版引擎实时重排文字，"
        "而不是简单地缩放位图图片。</p>\n";
    string latinPara =
        "<p>Good typography honors content. When readers adjust font size, line height, "
        "paragraph spacing, margins, or first-line indentation, every line genuinely reflows "
        "across chapters while preserving the exact reading position and bookmarks.</p>\n";

    string ch1 =
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>"
        "<html xmlns=\"http://www.w3.org/1999/xhtml\"><head><title>第一章 排版之美</title>"
        "<link rel=\"stylesheet\" href=\"style.css\"/></head><body>"
        "<h1>第一章 排版之美</h1>"
        "<p class=\"lead\">本章测试中英文混排、出版商样式与跨章节跳转："
        "<a href=\"ch2.xhtml#sec-target\">前往第二章锚点</a>，"
        "或访问 <a href=\"https://example.org/reader\">外部网页链接</a>。</p>";
    if (!opening.empty()) ch1 += "<p>" + opening + "</p>";
    for (int i = 0; i < 18; ++i) ch1 += (i % 3 == 1) ? latinPara : cjkPara;
    ch1 += "</body></html>";

    string ch2 =
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>"
        "<html xmlns=\"http://www.w3.org/1999/xhtml\"><head><title>第二章 主题与舒适度</title>"
        "<link rel=\"stylesheet\" href=\"style.css\"/></head><body>"
        "<h1>第二章 主题与舒适度</h1>"
        "<h2 id=\"sec-target\">护眼与夜间主题</h2>"
        "<p>ANCHOR-MARKER-2026：这是用于验证重排后位置与书签保持稳定的唯一锚点段落。</p>"
        "<blockquote>在纸感、日间、护眼、夜间以及自定义配色之间切换时，背景与墨色实时更新。</blockquote>";
    for (int i = 0; i < 20; ++i) ch2 += (i % 2 == 0) ? cjkPara : latinPara;
    ch2 += "</body></html>";

    string ch3 =
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>"
        "<html xmlns=\"http://www.w3.org/1999/xhtml\"><head><title>第三章 长期阅读与检索</title>"
        "<link rel=\"stylesheet\" href=\"style.css\"/></head><body>"
        "<h1>第三章 长期阅读与检索</h1>";
    for (int i = 0; i < 18; ++i) ch3 += (i % 3 == 0) ? latinPara : cjkPara;
    ch3 += "</body></html>";

    string css =
        "body { background-color: #ffffff; color: #222222; }\n"
        ".lead { color: #005588; }\n"
        "blockquote { margin-left: 1.5em; color: #444444; }\n";

    string opf =
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>"
        "<package xmlns=\"http://www.idpf.org/2007/opf\" version=\"3.0\" unique-identifier=\"uid\">"
        "<metadata xmlns:dc=\"http://purl.org/dc/elements/1.1/\">"
        "<dc:identifier id=\"uid\">urn:exreader:test:m3</dc:identifier>"
        "<dc:title>EXReader 排版测试长书</dc:title>"
        "<dc:language>zh-CN</dc:language></metadata>"
        "<manifest>"
        "<item id=\"nav\" href=\"nav.xhtml\" media-type=\"application/xhtml+xml\" properties=\"nav\"/>"
        "<item id=\"css\" href=\"style.css\" media-type=\"text/css\"/>"
        "<item id=\"c1\" href=\"ch1.xhtml\" media-type=\"application/xhtml+xml\"/>"
        "<item id=\"c2\" href=\"ch2.xhtml\" media-type=\"application/xhtml+xml\"/>"
        "<item id=\"c3\" href=\"ch3.xhtml\" media-type=\"application/xhtml+xml\"/>"
        "</manifest><spine>"
        "<itemref idref=\"c1\"/><itemref idref=\"c2\"/><itemref idref=\"c3\"/>"
        "</spine></package>";

    string nav =
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>"
        "<html xmlns=\"http://www.w3.org/1999/xhtml\" xmlns:epub=\"http://www.idpf.org/2007/ops\">"
        "<head><title>目录</title></head><body><nav epub:type=\"toc\"><ol>"
        "<li><a href=\"ch1.xhtml\">第一章 排版之美</a></li>"
        "<li><a href=\"ch2.xhtml\">第二章 主题与舒适度</a></li>"
        "<li><a href=\"ch2.xhtml#sec-target\">护眼与夜间主题</a></li>"
        "<li><a href=\"ch3.xhtml\">第三章 长期阅读与检索</a></li>"
        "</ol></nav></body></html>";

    string container =
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>"
        "<container version=\"1.0\" xmlns=\"urn:oasis:names:tc:opendocument:xmlns:container\">"
        "<rootfiles><rootfile full-path=\"OEBPS/content.opf\" media-type=\"application/oebps-package+xml\"/>"
        "</rootfiles></container>";

    auto path = dir / L"cjk-latin-long.epub";
    vector<std::pair<string, string>> files = {
        {"mimetype", "application/epub+zip"},
        {"META-INF/container.xml", container},
        {"OEBPS/content.opf", opf},
        {"OEBPS/nav.xhtml", nav},
        {"OEBPS/style.css", css},
        {"OEBPS/ch1.xhtml", ch1},
        {"OEBPS/ch2.xhtml", ch2},
        {"OEBPS/ch3.xhtml", ch3},
    };
    return writeEpub(path, files) ? path : fs::path{};
}

// A local fixture with a textless plate section. Its three images intentionally
// share the same source byte range and are omitted from the package manifest.
enum class IllustrationSet { Normal, Large, Adjacent, Linked };

fs::path createIllustratedEpub(const fs::path &dir, IllustrationSet set = IllustrationSet::Normal) {
    const bool adjacent = set == IllustrationSet::Adjacent;
    const bool heavy = set == IllustrationSet::Large || adjacent;
    auto bmp = [](unsigned w, unsigned h, unsigned channel) {
        string s("BM");
        const unsigned bytes = w * h * 3; // These widths are multiples of four.
        writeU32(s, 54 + bytes); writeU32(s, 0); writeU32(s, 54);
        writeU32(s, 40); writeU32(s, w); writeU32(s, h);
        writeU16(s, 1); writeU16(s, 24); writeU32(s, 0); writeU32(s, bytes);
        s.resize(54 + bytes, 0);
        for (size_t i = 54 + channel; i < s.size(); i += 3) s[i] = char(255);
        return s;
    };
    const string container = "<container xmlns='urn:oasis:names:tc:opendocument:xmlns:container' version='1.0'>"
                             "<rootfiles><rootfile full-path='package.opf' media-type='application/oebps-package+xml'/>"
                             "</rootfiles></container>";
    vector<std::pair<string, string>> entries = {
        {"mimetype", "application/epub+zip"}, {"META-INF/container.xml", container},
        {"red.bmp", bmp(400, 600, 2)}, {"green.bmp", bmp(800, 400, 1)},
        {"blue.bmp", bmp(600, 400, 0)}, {"icon.bmp", bmp(16, 16, 2)}
    };
    vector<string> parts = {
        "<div style='text-align: center;'><img src='red.bmp'/></div>"
        "<div id='second' style='text-align: center;'><img src='green.bmp'/></div>"
        "<div style='text-align: center;'><img src='blue.bmp'/></div>",
        "<div><img src='icon.bmp'/></div>",
        "<div><img style='width:25%' src='red.bmp'/></div>",
        "<p>Caption</p><div><img src='green.bmp'/></div>",
        "<a href='p0.xhtml'><img src='red.bmp'/></a>",
        "<div style='position:absolute;left:0;top:0'><img src='blue.bmp'/></div>",
        "<div><img src='red.bmp'/><img src='blue.bmp'/></div>",
        "<div><img src='green.bmp'/></div>"
    };
    if (set == IllustrationSet::Linked) {
        // Repeated resources have different source positions. Neither linked
        // image should take the special, non-interactive plate rendering path.
        parts.resize(1);
        parts.emplace_back(
            "<div><a href='p0.xhtml'><img src='red.bmp'/></a></div>"
            "<div id='again' style='page-break-before:always'><a href='p0.xhtml#second'>"
            "<span><img src='red.bmp'/></span></a></div>");
        parts.emplace_back(
            "<p>Before the illustration</p><div style='page-break-before:always'>"
            "<img id='plate' src='blue.bmp'/></div>"
            "<img style='display:none' src='icon.bmp'/>"
            "<div><img id='repeat' src='blue.bmp'/></div>"
            "<p>After the illustration</p>");
        parts.emplace_back(
            "<div><img src='green.bmp'/></div>"
            "<p id='heading' style='page-break-before:always'>First text after a frontispiece</p>");
        parts.emplace_back(
            "<p>Mixed direction <span dir='rtl'>אבגד</span> end</p>"
            "<p><a href='p1.xhtml#again'>Return to the second link</a></p>"
            "<p><a href='p2.xhtml#plate'>View the illustration</a></p>"
            "<p><a href='p3.xhtml'>Open the chapter</a></p>"
            "<p><a href='p3.xhtml#heading'>Read the first paragraph</a></p>");
    }
    if (heavy) {
        // Either 17 smaller images or two adjacent large images exceed 64 MiB
        // in RGBA. One-bit palette data keeps the generated EPUB small.
        const unsigned side = adjacent ? 3000 : 1024;
        const unsigned bytes = (side + 31) / 32 * 4 * side;
        entries.resize(2);
        parts = {"", "<p>After the plates</p>"};
        for (unsigned i = 0; i < (adjacent ? 2u : 17u); ++i) {
            const string name = "plate" + std::to_string(i) + ".bmp";
            string s("BM");
            writeU32(s, 62 + bytes); writeU32(s, 0); writeU32(s, 62);
            writeU32(s, 40); writeU32(s, side); writeU32(s, side);
            writeU16(s, 1); writeU16(s, 1); writeU32(s, 0); writeU32(s, bytes);
            writeU32(s, 0); writeU32(s, 0); writeU32(s, 2); writeU32(s, 0);
            // Keep the blue-channel page ID and distinguish the two plates visually.
            writeU32(s, adjacent && i == 1 ? 0x00deb421u : 0x00664420u + i);
            writeU32(s, 0x00ffffffu);
            s.resize(62 + bytes, 0);
            entries.emplace_back(name, std::move(s));
            parts[0] += "<div><img src='" + name + "'/></div>";
        }
    }
    string manifest, spine;
    for (size_t i = 0; i < parts.size(); ++i) {
        string id = "p" + std::to_string(i);
        string file = id + ".xhtml";
        const bool fixed = set == IllustrationSet::Normal && i + 1 == parts.size();
        string head = fixed ? "<meta name='viewport' content='width=800,height=400'/>" : "";
        entries.emplace_back(file, "<html xmlns='http://www.w3.org/1999/xhtml'><head><title/>" +
                             head + "</head><body>" + parts[i] + "</body></html>");
        manifest += "<item id='" + id + "' href='" + file + "' media-type='application/xhtml+xml'/>";
        spine += "<itemref idref='" + id + "'" + (fixed ? " properties='rendition:layout-pre-paginated'" : "") + "/>";
    }
    if (set == IllustrationSet::Linked) {
        manifest += "<item id='nav' href='nav.xhtml' media-type='application/xhtml+xml' properties='nav'/>";
        entries.emplace_back("nav.xhtml",
            "<html xmlns='http://www.w3.org/1999/xhtml' xmlns:epub='http://www.idpf.org/2007/ops'>"
            "<head><title>Contents</title></head><body><nav epub:type='toc'><ol>"
            "<li><a href='p3.xhtml'>Frontispiece</a></li>"
            "<li><a href='p3.xhtml#heading'>Opening paragraph</a></li>"
            "<li><a href='p1.xhtml#again'>Second link</a></li>"
            "</ol></nav></body></html>");
    }
    entries.emplace_back("package.opf",
        "<package xmlns='http://www.idpf.org/2007/opf' version='3.0' unique-identifier='uid'>"
        "<metadata xmlns:dc='http://purl.org/dc/elements/1.1/'><dc:identifier id='uid'>urn:exreader:plates</dc:identifier>"
        "<dc:title>Plates</dc:title><dc:language>en</dc:language></metadata><manifest>" +
        manifest + "</manifest><spine>" + spine + "</spine></package>");
    auto file = dir / (adjacent ? L"adjacent-plates.epub" : heavy ? L"large-plates.epub" :
                       set == IllustrationSet::Linked ? L"linked-plates.epub" : L"illustrations.epub");
    return writeEpub(file, entries) ? file : fs::path{};
}

bool checkIllustrationPixels(const fs::path &file, const fs::path &fontPath, int galleryCount = 0) {
    exr_font *raw = nullptr;
    exr_error error{};
    if (exr_font_open(utf8(fontPath.wstring()).c_str(), &raw, &error) != EXR_OK) return false;
    shared_ptr<exr_font> font(raw, exr_font_free);
    std::ifstream in(file, std::ios::binary);
    vector<uchar> data{std::istreambuf_iterator<char>(in), std::istreambuf_iterator<char>()};
    exr_source source{};
    source.size = data.size();
    source.context = &data;
    source.read_at = [](void *ctx, uint64_t off, void *out, size_t n) -> size_t {
        auto &v = *static_cast<const vector<uchar> *>(ctx);
        if (off >= v.size()) return 0;
        n = min(n, v.size() - size_t(off));
        std::memcpy(out, v.data() + off, n);
        return n;
    };
    FlowDocument flow;
    Book book;
    book.kind = EXR_EPUB;
    book.path = file;
    FlowParams p;
    p.pageW = 800; p.pageH = 600;
    p.style.marginH = p.style.marginV = 30;
    if (flow.open(book, font, source, data, p) != EXR_OK || book.total() < 3 ||
        flow.pageForPos({0, 0}) != 0) return false;
    if (galleryCount) {
        if (book.total() != galleryCount + 1 || book.coveredTextBytes != book.sourceTextBytes) return false;
        for (int i : {galleryCount - 1, 0, galleryCount / 2, 1, galleryCount - 1}) {
            Pixels thumb;
            if (flow.posForPage(i) != TextPos{0, 0, unsigned(i + 1)} ||
                flow.render({Work::Thumb, i, 160, 0, 0, 160, 120}, thumb, {}) != EXR_OK ||
                thumb.bytes.size() != 160 * 120 * 4 || thumb.bytes[(60 * 160 + 80) * 4] != 32 + i)
                return false;
            // Exercise the reader's paint path too, including a cold seek back
            // to the other oversized plate after a thumbnail has been cached.
            if (galleryCount == 2) {
                const int other = 1 - i;
                Pixels tile;
                if (flow.render({Work::Paint, other, 800, 0, 260, 800, 80}, tile, {}) != EXR_OK ||
                    tile.bytes.size() != 800 * 80 * 4 || tile.bytes[(40 * 800 + 400) * 4] != 32 + other)
                    return false;
            }
        }
        PageText tail;
        return flow.extract(galleryCount, tail, {}, true) == EXR_OK && tail.plain.find(L"After the plates") != wstring::npos;
    }
    // Expected extents after aspect-fit, with equal padding on opposing sides.
    const int widths[] = {360, 740, 740}, heights[] = {540, 370, 493};
    for (int i = 0; i < 3; ++i) {
        if (flow.pageForPos({0, 0, unsigned(i+1)}) != i || flow.posForPage(i).image != unsigned(i+1)) return false;
        Pixels page, thumb, tile;
        if (flow.render({Work::Paint, i, 800, 0, 0, 800, 600}, page, {}) != EXR_OK ||
            flow.render({Work::Thumb, i, 160, 0, 0, 160, 120}, thumb, {}) != EXR_OK ||
            flow.render({Work::Paint, i, 800, 0, 260, 800, 80}, tile, {}) != EXR_OK) return false;
        if (!std::equal(tile.bytes.begin(), tile.bytes.end(), page.bytes.begin() + 260 * 800 * 4)) return false;
        for (const Pixels *img : {&page, &thumb}) {
            int x0 = int(img->width), x1 = -1, y0 = int(img->height), y1 = -1;
            for (int y = 0; y < int(img->height); ++y)
                for (int x = 0; x < int(img->width); ++x) {
                    auto px = img->bytes.data() + (y * img->width + x) * 4;
                    if (px[2-i] != 255 || px[0] + px[1] + px[2] != 255 || px[3] != 255) continue;
                    x0 = min(x0, x); x1 = max(x1, x);
                    y0 = min(y0, y); y1 = max(y1, y);
                }
            const int scale = img == &page ? 1 : 5;
            if (std::abs(x0 + x1 + 1 - int(img->width)) > 1 || std::abs(y0 + y1 + 1 - int(img->height)) > 1 ||
                std::abs(x1 - x0 + 1 - widths[i] / scale) > 1 || std::abs(y1 - y0 + 1 - heights[i] / scale) > 1)
                return false;
        }
    }
    return true;
}

bool posInsidePage(const Paper &p, const TextPos &pos) {
    return p.contains(pos);
}

} // namespace

void App::checkFlow(const fs::path &out, const fs::path &fixtures, std::ostream &log,
                    const std::function<void(bool, const string &)> &checkFn) {
    auto check = [&](bool passed, const string &label) { checkFn(passed, label); return passed; };
    // 1. Unit checks on FlowStyle CSS generation, normalization, and color math.
    {
        FlowStyle s;
        s.fontSize = 999.f;
        s.lineHeight = 0.2f;
        s.paraSpacing = -5.f;
        s.marginH = 2.f;
        s.marginV = 500.f;
        s.normalize();
        check(s.fontSize == 34.f && s.lineHeight == 1.2f && s.paraSpacing == 0.f &&
              s.marginH == 12.f && s.marginV == 100.f,
              "flow style clamps out-of-range parameters");

        s = FlowStyle{};
        string css = s.buildUserCSS();
        check(css.find("line-height:") == string::npos && css.find("p{") == string::npos,
              "default spacing lets publisher line height and paragraph margins win");

        s.lineHeight = 1.9f;
        css = s.buildUserCSS();
        check(css.find("line-height:1.90!important") != string::npos && css.find("p{") == string::npos,
              "line height alone preserves publisher margins and indent");

        s = FlowStyle{};
        s.paraSpacing = 0.f;
        css = s.buildUserCSS();
        check(css.find("margin-top:0!important;margin-bottom:0.00em!important") != string::npos &&
              css.find("line-height:") == string::npos && css.find("text-indent:") == string::npos,
              "zero paragraph spacing preserves publisher line height and indent");

        s = FlowStyle{};
        s.indent = 0;
        css = s.buildUserCSS();
        check(css.find("p{text-indent:0em!important}") != string::npos &&
              css.find("line-height:") == string::npos,
              "indent alone preserves publisher spacing");

        s = FlowStyle{};
        s.publisherCss = false;
        css = s.buildUserCSS();
        check(css.find("line-height:") != string::npos && css.find("margin-bottom:") != string::npos,
              "disabling publisher CSS applies reader spacing");

        s = FlowStyle{};
        s.theme = ReaderTheme::Sepia;
        s.indent = 2;
        s.align = TextAlignMode::Justify;
        s.cjkFont = 2;
        s.latinFont = 1;
        css = s.buildUserCSS();
        check(css.find("letter-spacing") == string::npos &&
              css.find("text-indent:2em!important") != string::npos &&
              css.find("text-align:justify!important") != string::npos &&
              css.find("background-color:transparent!important") != string::npos &&
              css.find("font-family:\"Georgia\",\"SimSun\"!important") != string::npos,
              "flow CSS emits only supported SDK properties (no fake letter-spacing)");

        unsigned rgb = 0;
        check(parseHexColor(L"#102a36", rgb) && rgb == 0x102a36u &&
              formatHexColor(rgb) == L"#102A36" &&
              parseHexColor(L"fff", rgb) && rgb == 0xffffffu &&
              !parseHexColor(L"notcolor", rgb),
              "custom hex color parsing and formatting");
        check(contrastRatio(0xffffffu, 0x000000u) > 20.9 &&
              contrastRatio(0x333333u, 0x333333u) < 1.01,
              "WCAG contrast ratio calculation");
    }

    auto epubPath = createLongCjkLatinEpub(out / L"flow-test");
    if (!check(!epubPath.empty(), "generate synthetic long CJK+Latin EPUB")) return;

    bool prevRemember = settings.remember;
    bool prevDark = settings.dark;
    bool prevSidebar = settings.sidebar;
    settings.remember = true;
    settings.dark = false;
    settings.sidebar = true;
    settings.resetStyleFor({}, false);
    resize(1336, 838, 1.f);

    // 2. Open long CJK + Latin EPUB and verify zero content loss + internal/external links.
    open(epubPath);
    if (!check(settle(40000) && doc && !isFixed(doc->kind) && doc->total() >= 3,
               "open long CJK+Latin EPUB with real reflow")) return;
    int pages18 = doc->total();
    log << "flow cjk-latin pages18=" << pages18 << " src=" << doc->sourceTextBytes
        << " cov=" << doc->coveredTextBytes << std::endl;
    check(doc->sourceTextBytes > 1000 && doc->coveredTextBytes == doc->sourceTextBytes,
          "initial EPUB reflow preserves 100% of source text bytes");
    check(doc->chapters.size() == 4, "EPUB TOC navigation loaded");
    {
        jump(pages18 - 1, false);
        bool reachedEnd = settle(15000) && current == pages18 - 1;
        auto first = std::find_if(images.begin(), images.end(), [](const auto &entry) {
            return entry.first.type == Work::Paint && entry.first.page == 0;
        });
        bool cached = first != images.end() && !first->second.bitmap && !first->second.rowStarts.empty();
        check(reachedEnd && cached, "offscreen EPUB page keeps pixels without retaining its Direct2D bitmap");
        auto renders = worker->renderCount();
        jump(0, false);
        check(settle(15000) && current == 0 && worker->renderCount() == renders &&
              std::any_of(images.begin(), images.end(), [](const auto &entry) {
                  return entry.first.page == 0 && entry.first.type == Work::Paint && entry.second.bitmap;
              }),
              "return to cached EPUB page without rendering it again");
    }
    check(texts.contains(0) && texts.at(0).text->links.size() >= 1,
          "EPUB first page extracts clickable links");
    if (texts.contains(0)) {
        bool hasInternal = false, hasExternal = false;
        for (const auto &lk : texts.at(0).text->links) {
            if (lk.page > 0) hasInternal = true;
            if (lk.uri.starts_with(L"https://example.org")) hasExternal = true;
        }
        check(hasInternal && hasExternal, "EPUB extracts both internal chapter and external HTTPS links");
        // Click internal link to jump to chapter 2 anchor!
        for (const auto &lk : texts.at(0).text->links) {
            if (lk.page > 0) {
                auto pt = screenPoint(0, {lk.area.cx(), lk.area.cy()});
                press(pt, 1); release(pt, 1);
                check(settle(15000) && current == lk.page, "clicking internal EPUB link jumps to target chapter");
                break;
            }
        }
    }
    jump(0, false);
    settle(15000);
    shot(out / L"flow-01-paper-scroll.png");

    // 3. Open typography panel and screenshot.
    doAction(Action::TypoOpen);
    check(popup == Popup::Typography, "open typography panel from action");
    paint();
    shot(out / L"flow-02-typo-panel.png");
    doAction(Action::Cancel);

    // 4. Verify toolbar hit-box non-overlap across 10 widths for flow books.
    {
        bool spacing = true;
        for (int width : {770, 809, 810, 861, 862, 899, 900, 1012, 1120, 1336}) {
            resize(width, 640, 1.f);
            paint();
            bool hasTypo = false, hasSearch = false;
            for (size_t i = 0; i < hits.size(); ++i) {
                const auto &item = hits[i];
                if (item.rect.t >= 56) continue;
                if (item.act == Action::TypoOpen) hasTypo = true;
                if (item.act == Action::Search) hasSearch = true;
                if (item.rect.l < 0 || item.rect.r > W) spacing = false;
                for (size_t j = i + 1; j < hits.size(); ++j)
                    if (hits[j].rect.t < 56 && item.rect.intersects(hits[j].rect)) spacing = false;
            }
            spacing = spacing && hasTypo && hasSearch;
        }
        check(spacing, "no flow toolbar hit-box overlap across ten widths");
        resize(1336, 838, 1.f);
        settle(20000);
    }

    // 5. Real reflow test: font size 18 -> 26 increases page count & preserves text + anchor + bookmark!
    int ch2Start = doc->chapters.size() > 1 ? doc->chapters[1].page : 1;
    jump(ch2Start, false);
    settle(15000);
    TextPos anchorPos = {doc->pages[current].part, doc->pages[current].textStart};
    key('B', true, false, false);
    check(flowMarks.size() == 1 && flowMarks[0].pos == anchorPos, "add text-offset bookmark on flow book");

    // Change font size, line height, margin, indent, align, fonts -> REAL reflow!
    FlowStyle big = activeFlow;
    big.fontSize = 26.f;
    big.lineHeight = 2.0f;
    big.paraSpacing = 1.0f;
    big.marginH = 72.f;
    big.indent = 2;
    big.align = TextAlignMode::Justify;
    if (fontOptionAvailable(findCjkFont(2), assetsFontsDir, sysFontsDir)) big.cjkFont = 2; // SimSun
    if (fontOptionAvailable(findLatinFont(1), assetsFontsDir, sysFontsDir)) big.latinFont = 1; // Georgia
    applyFlowStyle(big, true, true);
    check(settle(30000) && doc->total() > pages18, "larger font/spacing/margin triggers real SDK reflow");
    check(doc->sourceTextBytes > 0 && doc->coveredTextBytes == doc->sourceTextBytes,
          "no silent content loss after typography reflow");
    check(posInsidePage(doc->pages[current], anchorPos),
          "reading position preserved by chapter/text offset across reflow");
    check(flowMarks.size() == 1 && posInsidePage(doc->pages[flowMarks[0].page], anchorPos),
          "bookmark relocated accurately to new page across reflow");

    // The worker can commit a different page count before the UI processes
    // the result. A palette update must not keep stale page rectangles.
    resize(820, 650, 1.f);
    scheduleRelayout(false, true);
    const bool queued = worker->wait(30000);
    auto recolored = activeFlow;
    recolored.theme = activeFlow.theme == ReaderTheme::Sepia ? ReaderTheme::Day : ReaderTheme::Sepia;
    applyFlowStyle(recolored, false, true);
    check(queued && settle(30000) && doc && pages.size() == doc->pages.size() &&
          currentFlowParams().sameVisual(doc->flowParams) && doc->pages[current].contains(anchorPos),
          "recoloring an in-flight layout commits the new geometry and location");
    resize(1336, 838, 1.f);
    applyFlowStyle(big, false, true);
    check(settle(30000) && doc && currentFlowParams().sameVisual(doc->flowParams),
          "restore the original theme and page geometry");

    // Toggle publisher CSS off & back on.
    big.publisherCss = false;
    applyFlowStyle(big, true, true);
    check(settle(25000) && doc->coveredTextBytes == doc->sourceTextBytes,
          "disable publisher CSS reflows cleanly without content loss");
    big.publisherCss = true;
    applyFlowStyle(big, true, true);
    settle(25000);

    // 6. Themes: Sepia, Dark (with panel open), Custom! Jump to anchor section (rich text).
    int secTargetPage = doc->chapters.size() > 2 ? doc->chapters[2].page : ch2Start;
    jump(secTargetPage, false);
    settle(15000);
    big.theme = ReaderTheme::Sepia;
    big.fontSize = 19.f;
    big.lineHeight = 1.7f;
    big.marginH = 48.f;
    applyFlowStyle(big, true, true);
    check(settle(25000), "apply Sepia theme");
    shot(out / L"flow-03-sepia.png");

    big.theme = ReaderTheme::Dark;
    applyFlowStyle(big, true, true);
    check(settle(25000), "apply Dark theme");
    doAction(Action::TypoOpen);
    paint();
    shot(out / L"flow-04-dark-panel.png");
    doAction(Action::Cancel);

    big.theme = ReaderTheme::Custom;
    big.customBg = 0x102a36u;
    big.customInk = 0xe9e2d0u;
    applyFlowStyle(big, true, true);
    check(settle(25000), "apply Custom theme");
    doAction(Action::TypoOpen);
    paint();
    shot(out / L"flow-05-custom.png");
    doAction(Action::Cancel);

    // 7. Paged mode toggle via Ctrl+M and page-at-a-time navigation.
    key('M', true, false, false);
    check(flowPaged(), "Ctrl+M switches to paged reading mode");
    int beforePaged = current;
    key(VK_RIGHT, false, false, false);
    check(settle(15000) && current == min(doc->total() - 1, beforePaged + 1),
          "paged mode advances one page on Right arrow");
    key(VK_LEFT, false, false, false);
    check(settle(15000) && current == beforePaged,
          "paged mode steps back one page on Left arrow");
    shot(out / L"flow-06-paged.png");

    // 8. Search across reflow!
    beginSearch();
    find(L"ANCHOR-MARKER-2026");
    check(settle(30000) && matches.size() == 1 && !matchSkipped,
          "search finds unique marker across reflowed EPUB");
    int foundBefore = matches[0].page;
    FlowStyle smaller = activeFlow;
    smaller.fontSize = 14.f;
    smaller.lineHeight = 1.4f;
    applyFlowStyle(smaller, true, true);
    check(settle(30000) && !matches.empty() && matches[0].page <= foundBefore,
          "active search re-indexes cleanly after reflow");
    endSearch();

    // 9. Rapid repeated style changes under load!
    for (float sz : {20.f, 24.f, 28.f, 16.f, 22.f, 30.f, 18.f}) {
        FlowStyle burst = activeFlow;
        burst.fontSize = sz;
        applyFlowStyle(burst, true, false);
    }
    FlowStyle finalBurst = activeFlow;
    finalBurst.fontSize = 21.f;
    finalBurst.theme = ReaderTheme::Paper;
    finalBurst.mode = FlowMode::Scroll;
    applyFlowStyle(finalBurst, true, false);
    check(settle(35000) && !reflowing && int(activeFlow.fontSize + .5f) == 21 &&
          doc->coveredTextBytes == doc->sourceTextBytes,
          "rapid repeated typography changes settle cleanly with zero loss");

    // 10. Per-book vs global persistence across close & reload!
    typoScopeBook = true;
    FlowStyle bookStyle = activeFlow;
    bookStyle.theme = ReaderTheme::Sepia;
    bookStyle.fontSize = 23.f;
    bookStyle.perBook = true;
    settings.setStyleFor(epubPath, bookStyle, true);
    activeFlow = bookStyle;
    settings.globalFlow = FlowStyle{}; // global remains Paper / 18 px
    TextPos savedPos = currentTextPos();
    savePending = true;
    save();
    closeBook();
    settle(10000);
    check(images.empty(), "closing the EPUB releases both cached pixels and display bitmaps");

    settings.globalFlow = FlowStyle{};
    settings.flowStates.clear();
    settings.loadTypography();
    auto reloadedBook = settings.styleFor(epubPath);
    check(reloadedBook.perBook && reloadedBook.theme == ReaderTheme::Sepia &&
          int(reloadedBook.fontSize + .5f) == 23 &&
          settings.globalFlow.theme == ReaderTheme::Paper &&
          int(settings.globalFlow.fontSize + .5f) == 18,
          "per-book and global typography preferences persist independently");

    open(epubPath);
    check(settle(30000) && doc && activeFlow.theme == ReaderTheme::Sepia &&
          int(activeFlow.fontSize + .5f) == 23 &&
          posInsidePage(doc->pages[current], savedPos) &&
          flowMarks.size() == 1,
          "reopening EPUB restores per-book style, text offset position and bookmark");

    // 11. Narrow & High DPI real reflow!
    int normalPages = doc->total();
    resize(810, 520, 1.f);
    check(settle(30000) && doc->total() > normalPages, "narrow window genuinely reflows to more pages");
    shot(out / L"flow-07-narrow.png");

    resize(1698, 1062, 1.5f);
    check(settle(30000) && doc->coveredTextBytes == doc->sourceTextBytes,
          "high DPI 150% reflows cleanly");
    shot(out / L"flow-08-high-dpi.png");

    // Reset back to default style.
    doAction(Action::TypoReset);
    check(settle(25000) && !typoScopeBook && int(activeFlow.fontSize + .5f) == 18,
          "reset clears per-book override and restores default style");
    closeBook();
    settle(5000);

    // 12. Real RTL EPUB test (Arabic/Hebrew) if fixtures available.
    if (!fixtures.empty()) {
        auto rtlBook = fixtures / L"rtl" / L"arabic-journey.epub";
        if (fs::exists(rtlBook)) {
            resize(1336, 838, 1.f);
            open(rtlBook);
            if (check(settle(30000) && doc && doc->rtl, "open Arabic RTL EPUB and detect RTL progression")) {
                int p0 = current;
                if (doc->total() > 1) {
                    key(VK_LEFT, false, false, false);
                    check(settle(15000) && current == p0 + 1, "RTL EPUB Left arrow advances reading order");
                }
                shot(out / L"flow-09-rtl-arabic.png");
                closeBook();
                settle(5000);
            }
        }
        auto heBook = fixtures / L"rtl" / L"hebrew-journey.epub";
        if (fs::exists(heBook)) {
            open(heBook);
            check(settle(30000) && doc && doc->rtl, "open Hebrew RTL EPUB and detect RTL progression");
            closeBook();
            settle(5000);
        }
        // 13. Real long book (pg2701.epub - Moby Dick) performance & stability!
        std::error_code mobyEc;
        auto moby = fs::absolute(fixtures / L".." / L"reading_real_e1" / L"inputs" / L"pg2701.epub", mobyEc).lexically_normal();
        if (!mobyEc && fs::exists(moby)) {
            auto t0 = GetTickCount64();
            open(moby);
            if (check(settle(60000) && doc && doc->total() > 50,
                      "open real long EPUB (Moby Dick) cleanly")) {
                jump(doc->total() / 3, false);
                settle(15000);
                TextPos mobyAnchor = currentTextPos();
                int mobyPages18 = doc->total();
                FlowStyle mStyle = activeFlow;
                mStyle.fontSize = 24.f;
                applyFlowStyle(mStyle, false, true);
                auto t1 = GetTickCount64();
                bool ok = settle(90000);
                auto elapsed = GetTickCount64() - t1;
                (void)t0;
                log << "moby reflow ok=" << ok << " p18=" << mobyPages18 << " p24=" << doc->total()
                    << " elapsed=" << elapsed << "ms anchor=" << mobyAnchor.part << ":" << mobyAnchor.offset
                    << " landed=" << current << "[" << doc->pages[current].part << ":"
                    << doc->pages[current].textStart << ".." << doc->pages[current].textEnd << "]" << std::endl;
                check(ok && doc->total() > mobyPages18 && posInsidePage(doc->pages[current], mobyAnchor),
                      "real long EPUB reflows with preserved reading position");
                closeBook();
                settle(5000);
                // Leave Moby Dick clean so main acceptance opens it at page 0 (cover thumbnail check).
                settings.eraseFlowHistory(moby);
                int recIdx = settings.index(moby);
                if (recIdx >= 0) settings.items.erase(settings.items.begin() + recIdx);
            }
        }
    }

    // One face only: system fallback cannot hide missing portable glyphs.
    const auto &bundled = findCjkFont(7);
    if (fontOptionAvailable(bundled, assetsFontsDir, sysFontsDir)) {
        exr_font *font = nullptr;
        exr_error error{};
        const auto file = utf8((assetsFontsDir / bundled.files[0]).wstring());
        bool covered = exr_font_open(file.c_str(), &font, &error) == EXR_OK;
        auto options = exr_shape_defaults();
        for (const string sample : {"春江中文", "縦書き、東京。", "한글"}) {
            exr_shaped_glyph *glyphs = nullptr;
            size_t count = 0;
            covered = covered && exr_shape_vertical(font, 0, sample.data(), sample.size(), &options,
                                                     &glyphs, &count, &error) == EXR_OK && count;
            for (size_t i = 0; i < count; ++i)
                covered &= glyphs[i].glyph != 0 && glyphs[i].advance_y < 0;
            exr_free(glyphs);
        }
        exr_font_free(font);
        check(covered, "bundled Noto Sans CJK SC independently shapes Chinese, Japanese and Hangul vertically");
    }

    // Mixed CJK source, real SDK glyph flags, geometry and persisted source anchors.
    const wstring phrase = L"春の海、月明かり。東京 ABC 中文 한글";
    const string opening = utf8(phrase) + "「縦書き」と横組み。春江潮水连海平，海上明月共潮生。";
    const auto verticalDir = out / "vertical-test";
    const auto verticalEpub = createLongCjkLatinEpub(verticalDir, opening);
    const auto verticalTxt = verticalDir / "mixed.txt";
    {
        std::ofstream txt(verticalTxt, std::ios::binary);
        for (int i = 0; i < 48; ++i) txt << "星空  2026\t" << opening << "\n";
    }
    settings.sidebar = false;
    settings.resetStyleFor({}, false);
    resize(1220, 840, 1.f);
    for (auto path : {verticalEpub, verticalTxt}) {
        const bool epub = path == verticalEpub;
        const string label = epub ? "vertical EPUB " : "vertical TXT ";
        open(path);
        if (!check(settle(30000) && flowDoc() && !activeFlow.verticalRL && !doc->rtl,
                   label + "starts in original writing mode")) return;
        doAction(Action::TypoScope, 1);
        doAction(Action::TypoVertical);
        if (!check(settle(30000) && doc->rtl && doc->flowParams.style.verticalRL &&
                   doc->coveredTextBytes == doc->sourceTextBytes && doc->total() > 1 &&
                   texts.contains(0) && texts.at(0).text, label + "repaginates all source bytes")) return;
        {
            const auto &tx = *texts.at(0).text;
            if (!epub) check(!tx.glyphs.empty() && doc->total() < 24 && tx.plain.find(L"星空  2026\t") != wstring::npos &&
                             tx.glyphs.front().area.cx() > doc->pages[0].width * .75,
                             label + "continuous right-aligned columns and preserved source spacing");
            auto start = tx.plain.find(phrase);
            int a = -1, b = -1;
            bool upright = false, latin = false, kana = false, punctuation = false, hangul = false;
            bool complete = true, columns = false, downward = false, hit = true;
            for (int i = 0; i < int(tx.glyphs.size()); ++i) {
                const auto &g = tx.glyphs[i];
                if (i && g.area.cx() < tx.glyphs[i - 1].area.cx() - 10.f) columns = true;
                if (start == wstring::npos || size_t(g.start) < start || size_t(g.start) >= start + phrase.size()) continue;
                if (a < 0) a = i;
                if (b >= 0 && g.area.cy() > tx.glyphs[b].area.cy() + 5.f) downward = true;
                b = i;
                complete &= (g.flowFlags & (EXR_GLYPH_MISSING | EXR_GLYPH_VERTICAL)) == EXR_GLYPH_VERTICAL;
                bool rotated = (g.flowFlags & EXR_GLYPH_SIDEWAYS) != 0;
                switch (tx.plain[g.start]) {
                case L'春': upright = !rotated; break;
                case L'한': hangul = !rotated; break;
                case L'の': kana = !rotated; break;
                case L'。': punctuation = !rotated; break;
                case L'A': latin = rotated; break;
                }
                hit &= tx.nearest({g.area.cx(),g.area.cy()},true) == i;
            }
            check(complete && upright && kana && hangul && punctuation && latin, label + "upright CJK, Hangul and punctuation, sideways Latin without missing glyphs");
            check(hit && columns && downward, label + "top-down columns, right-to-left progression and hit testing");
            if (epub) check(std::any_of(tx.links.begin(), tx.links.end(), [](const Link &link) {
                return link.page > 0 && link.area.height() > link.area.width();
            }), label + "vertical internal link region");
            if (!check(a >= 0 && b > a, label + "mixed phrase located")) return;
            selection = {{0,b},{0,a},true};
            auto range = selected(0);
            check(range && tx.plain.substr(range->start,range->end-range->start) == phrase,
                  label + "reverse selection in source order");
        }
        shot(out / (epub ? "vertical-epub.png" : "vertical-txt.png"));
        auto id = createHighlightFromSelection(NoteColor::Green, false);
        auto note = notes.find(id);
        if (!check(note && note->quote == phrase && note->byteEnd - note->byteStart == utf8(phrase).size(),
                   label + "highlight stores precise UTF-8 text")) return;
        const size_t noteOffset = note->byteStart;
        if (epub) {
            const auto links = texts.at(0).text->links;
            for (const auto &link : links) if (link.page > 0) {
                auto pt = screenPoint(0, {link.area.cx(), link.area.cy()});
                press(pt, 1); release(pt, 1);
                check(settle(15000) && current == link.page, label + "click resolves to chapter");
                jump(0, false);
                settle(15000);
                break;
            }
        }
        key(VK_LEFT, false, false, false);
        check(settle(15000) && current == 1, label + "left advances");
        auto anchor = currentTextPos();
        bookmark(current);
        doAction(Action::TypoVertical);
        check(settle(30000) && !doc->rtl && posInsidePage(doc->pages[current], anchor) &&
              currentTextPos() == anchor && flowMarks.size() == 1 && flowMarks[0].page == current,
              label + "switching to original restores book progression and bookmark");
        doAction(Action::TypoVertical);
        check(settle(30000) && current == 1 && currentTextPos() == anchor &&
              notes.find(id) && notes.find(id)->byteStart == noteOffset,
              label + "roundtrip anchors and highlight");
        savePending = true;
        save();
        closeBook();
        settle(10000);
        settings.flowStates.clear();
        settings.loadTypography();
        check(settings.styleFor(path).verticalRL && !settings.globalFlow.verticalRL,
              label + "per-book preference persists independently");
        open(path);
        if (!check(settle(30000) && doc && doc->rtl && currentTextPos() == anchor, label + "reopens at exact byte")) return;
        key(VK_RIGHT, false, false, false);
        check(settle(15000) && current == 0, label + "right returns");
        if (epub) {
            beginSearch();
            find(L"東京");
            check(settle(30000) && matches.size() == 1 && !matchSkipped, label + "Japanese search");
            endSearch();
            jump(0, false);
            FlowStyle dark = activeFlow;
            dark.theme = ReaderTheme::Dark;
            dark.mode = FlowMode::Paged;
            dark.publisherCss = false;
            applyFlowStyle(dark, true, true);
            resize(1500, 1050, 1.5f);
            check(settle(30000) && doc->coveredTextBytes == doc->sourceTextBytes && doc->rtl,
                  label + "dark 150% paged layout with publisher styles off");
            shot(out / "vertical-dark-dpi.png");
            resize(720, 540, 1.f);
            check(settle(30000) && doc->coveredTextBytes == doc->sourceTextBytes,
                  label + "narrow window reflow");
            doAction(Action::TypoOpen);
            typoScrollY = 10000;
            paint();
            check(std::any_of(hits.begin(),hits.end(),[&](const Hit &item) {
                return item.act == Action::TypoVertical && item.rect.height() >= 31 &&
                       item.rect.t >= typoBody.t && item.rect.b <= typoBody.b;
            }), label + "narrow panel offers full vertical control");
            shot(out / "vertical-panel.png");
            doAction(Action::Cancel);
            resize(1220, 840, 1.f);
            settle(30000);
        }
        doAction(Action::TypoReset);
        check(settle(30000) && !doc->rtl && !activeFlow.verticalRL, label + "reset follows global style");
        if (!epub) {
            doAction(Action::TypoVertical);
            check(settle(30000) && settings.saveTypography(), label + "save global writing mode");
            settings.globalFlow = {};
            settings.loadTypography();
            check(settings.globalFlow.verticalRL && settings.styleFor(verticalEpub).verticalRL,
                  label + "global vertical layout applies to books without overrides");
            doAction(Action::TypoReset);
            check(settle(30000) && !settings.globalFlow.verticalRL, label + "global reset");
        }
        closeBook();
        settle(10000);
    }

    // Image-only chapters may have several bookmarks at one UTF-8 offset.
    {
        const auto plates = createIllustratedEpub(out / L"flow-test");
        if (!check(!plates.empty(), "write a synthetic illustrated EPUB")) return;
        check(checkIllustrationPixels(plates, assetsFontsDir / L"NotoSans-Regular.ttf"),
              "each full plate, tile and thumbnail is centered, uncropped and aspect-correct");
        const auto heavy = createIllustratedEpub(out / L"flow-test", IllustrationSet::Large);
        check(!heavy.empty() && checkIllustrationPixels(heavy, assetsFontsDir / L"NotoSans-Regular.ttf", 17),
              "oversized chapter streams full-resolution plates and can seek backward within the image budget");
        const auto adjacent = createIllustratedEpub(out / L"flow-test", IllustrationSet::Adjacent);
        check(!adjacent.empty() && checkIllustrationPixels(adjacent, assetsFontsDir / L"NotoSans-Regular.ttf", 2),
              "seek both ways when two adjacent illustrations exceed the shared bitmap budget");
        if (!adjacent.empty()) {
            App gallery(out / L"adjacent-state", true);
            gallery.init(nullptr);
            gallery.settings.globalFlow.mode = FlowMode::Paged;
            gallery.resize(1180, 800, 1.f);
            gallery.open(adjacent);
            auto visible = [&](int page) {
                if (!gallery.settle(30000) || !gallery.flowDoc() || gallery.doc->total() != 3 ||
                    gallery.current != page) return false;
                bool painted = false;
                for (const auto &[key, image] : gallery.images) {
                    if (key.page != page) continue;
                    if (image.error != EXR_OK || !image.bitmap) return false;
                    if (key.type == Work::Paint && image.nonwhite) painted = true;
                }
                return painted;
            };
            if (check(visible(0), "open first oversized illustration in the paged reader")) {
                gallery.shot(out / L"flow-adjacent-1.png");
                gallery.key(VK_RIGHT, false, false, false);
                bool turns = visible(1);
                gallery.shot(out / L"flow-adjacent-2.png");
                gallery.key(VK_RIGHT, false, false, false);
                turns = visible(2) && turns;
                gallery.key(VK_LEFT, false, false, false);
                turns = visible(1) && turns;
                gallery.key(VK_LEFT, false, false, false);
                check(visible(0) && turns, "turn across two oversized illustrations to text and back without a blank page");
            }
            gallery.closeBook();
            gallery.settle(10000);
        }
        const auto state = out / L"plate-state";
        App app(state, true);
        app.init(nullptr);
        app.settings.remember = true;
        app.settings.globalFlow.mode = FlowMode::Paged;
        app.resize(1180, 800, 1.f);
        app.open(plates);
        if (!check(app.settle(30000) && app.flowDoc() && app.doc->total() >= 10,
                   "open illustrated EPUB and controls")) return;
        auto exact = [](const App &a) {
            bool ok = a.doc && a.doc->total() >= 10;
            std::set<int> ordinary;
            unsigned enclosed = 0;
            if (ok) {
                for (int i = 0; i < a.doc->total(); ++i) {
                    const auto &p = a.doc->pages[i];
                    if (i < 3) {
                        ok = ok && p.part == 0 && p.textStart == 0 && p.textEnd == 0 &&
                             p.image == unsigned(i + 1) && p.otherImages.empty();
                    } else if (p.part == 6) {
                        // Two images inside a shared wrapper follow normal pagination.
                        // They can share a page, or have separate source ranges.
                        ordinary.insert(p.part);
                        if (!p.image && p.otherImages == vector<unsigned>{1, 2} && !enclosed) {
                            ok = ok && p.contains({6, 0, 1}) && p.contains({6, 0, 2});
                            enclosed = 2;
                        } else {
                            ++enclosed;
                            ok = ok && p.image == enclosed && p.otherImages.empty() &&
                                 p.contains({6, 0, enclosed}) && !p.contains({6, 0, 3 - enclosed});
                        }
                    } else if (p.part >= 1 && p.part <= 7 && !p.image) ordinary.insert(p.part);
                    else ok = false;
                }
            }
            return ok && enclosed == 2 && ordinary.size() == 7 &&
                   a.doc->sourceTextBytes == a.doc->coveredTextBytes;
        };
        check(exact(app), "only plain independent illustrations become plates, preserving source bytes");
        app.jump(1, false);
        app.bookmark(1);
        app.jump(2, false);
        app.bookmark(2);
        auto anchored = [](const App &a) {
            return a.current == 2 && a.currentTextPos() == TextPos{0, 0, 3} && a.flowMarks.size() == 2 &&
                   a.flowMarks[0].page == 1 && a.flowMarks[0].pos == TextPos{0, 0, 2} &&
                   a.flowMarks[1].page == 2 && a.flowMarks[1].pos == TextPos{0, 0, 3};
        };
        auto style = app.activeFlow;
        style.fontSize = 26;
        app.applyFlowStyle(style, false, true);
        check(app.settle(30000) && anchored(app), "reflow preserves two zero-byte illustration bookmarks");
        app.resize(820, 1040, 1.f);
        check(app.settle(30000) && exact(app) && anchored(app), "portrait resize preserves plate order and anchors");
        app.shot(out / L"flow-plates.png");
        app.closeBook();
        app.settle(10000);
        App reopened(state, true);
        reopened.init(nullptr);
        reopened.resize(1380, 820, 1.f);
        reopened.open(plates);
        check(reopened.settle(30000) && exact(reopened) && anchored(reopened),
              "reopening restores the third illustration and both distinct bookmarks");
        reopened.closeBook();
        reopened.settle(10000);
        // A partially written optional trailer must not erase legacy text positions.
        const auto file = state / L"typography.dat";
        std::error_code ec;
        const auto size = fs::file_size(file, ec);
        if (!ec && size > 0) fs::resize_file(file, size - 1, ec);
        Settings partial(state);
        partial.remember = true;
        partial.loadTypography();
        auto base = partial.findFlowState(plates);
        check(!ec && base && base->pos == TextPos{0, 0} && base->marks.size() == 2 &&
              base->marks[0].pos == TextPos{0, 0}, "truncated plate ordinals preserve legacy history");
    }

    // These pages share both their chapter byte offset and their bitmap.
    {
        const auto book = createIllustratedEpub(out / L"flow-test", IllustrationSet::Linked);
        const auto state = out / L"linked-image-state";
        App app(state, true);
        app.init(nullptr);
        app.settings.remember = true;
        app.settings.globalFlow.mode = FlowMode::Paged;
        app.resize(1050, 660, 1.f);
        app.open(book);
        if (!check(!book.empty() && app.settle(30000) && app.flowDoc() &&
                   app.doc->coveredTextBytes == app.doc->sourceTextBytes,
                   "open two linked illustrations with a repeated resource")) return;
        const TextPos first{1, 0, 1}, second{1, 0, 2};
        auto findPage = [](const App &reader, TextPos pos) {
            if (reader.doc) for (int i = 0; i < reader.doc->total(); ++i)
                if (reader.doc->pages[i].contains(pos)) return i;
            return -1;
        };
        int left = findPage(app, first), right = findPage(app, second);
        if (!check(left >= 3 && right > left, "linked zero-byte pages have distinct source ordinals")) return;
        app.jump(left, false);
        app.bookmark(left);
        app.jump(right, false);
        app.bookmark(right);
        auto onSecond = [&](const App &reader) {
            return reader.flowDoc() && reader.currentTextPos() == second && reader.flowMarks.size() == 2 &&
                   reader.flowMarks[0].page == findPage(reader, first) && reader.flowMarks[0].pos == first &&
                   reader.flowMarks[1].page == reader.current && reader.flowMarks[1].pos == second;
        };
        check(app.settle(20000) && onSecond(app), "bookmarking the second linked image keeps its page");
        app.resize(920, 570, 1.f);
        check(app.settle(30000) && onSecond(app), "linked image bookmarks survive repagination");
        app.closeBook();
        app.settle(10000);
        App reopened(state, true);
        reopened.init(nullptr);
        reopened.resize(1050, 660, 1.f);
        reopened.open(book);
        if (!check(reopened.settle(30000) && onSecond(reopened),
                   "restore the second linked image and its bookmarks")) return;
        auto activate = [&](int target) {
            auto it = reopened.texts.find(reopened.current);
            if (target < 0 || it == reopened.texts.end() || !it->second.text) return false;
            for (const auto &link : it->second.text->links) {
                if (link.page != target || link.area.r <= link.area.l || link.area.b <= link.area.t) continue;
                const auto pt = reopened.screenPoint(reopened.current, {link.area.cx(), link.area.cy()});
                if (reopened.pageAtPoint(pt) != reopened.current) return false;
                reopened.press(pt, 1);
                reopened.release(pt, 1);
                return reopened.settle(15000) && reopened.current == target;
            }
            return false;
        };
        check(activate(1), "click an image inside a span to reach the second full-page plate");
        reopened.jump(reopened.doc->total() - 1, false);
        if (!check(reopened.settle(15000) && reopened.texts.contains(reopened.current) &&
                   reopened.texts.at(reopened.current).text, "mixed-direction links and text are ready")) return;
        auto rtlSelection = [&]() {
            const auto &text = *reopened.texts.at(reopened.current).text;
            const auto start = text.plain.find(L"אבגד");
            if (start == wstring::npos) return false;
            Caret a{}, b{};
            for (const auto &g : text.glyphs) {
                if (g.start != int(start) && g.end != int(start + 4)) continue;
                const auto pt = reopened.screenPoint(reopened.current, {g.area.cx(), g.area.cy()});
                if (g.start == int(start)) a = reopened.hitText(pt, true);
                if (g.end == int(start + 4)) b = reopened.hitText(pt, true);
            }
            if (!a.valid() || !b.valid()) return false;
            for (int dir : {0, 1}) {
                reopened.selection = {dir ? b : a, dir ? a : b, true};
                auto range = reopened.selected(reopened.current);
                reopened.clearSelection();
                if (!range || range->start != int(start) || range->end != int(start + 4)) return false;
            }
            return true;
        };
        check(rtlSelection(), "dragging either way across RTL text selects the logical cluster range");
        check(activate(findPage(reopened, {2, 0, 1})), "a link targets the illustration between two text pages");
        reopened.jump(reopened.doc->total() - 1, false);
        check(reopened.settle(15000) && activate(findPage(reopened, second)),
              "a text link can target the second occurrence of the same image");

        const int front = findPage(reopened, {3, 0, 1});
        if (check(front >= 0 && front + 1 < reopened.doc->total() &&
                  reopened.doc->pages[front].textEnd == 0 &&
                  reopened.doc->pages[front + 1].part == 3 &&
                  reopened.doc->pages[front + 1].textStart == 0 && reopened.doc->pages[front + 1].textEnd > 0,
                  "a frontispiece shares byte zero with the first paragraph")) {
            const auto &toc = reopened.doc->chapters;
            check(toc.size() == 3 && toc[0].page == front && toc[1].page == front + 1 &&
                  toc[2].page == findPage(reopened, second),
                  "the table of contents distinguishes a chapter link, byte zero and a repeated image");
            reopened.jump(reopened.doc->total() - 1, false);
            check(reopened.settle(15000) && activate(front), "a chapter link opens on the frontispiece");
            reopened.jump(reopened.doc->total() - 1, false);
            check(reopened.settle(15000) && activate(front + 1),
                  "a fragment link at byte zero opens on the paragraph following the frontispiece");
            reopened.jump(front + 1, false);
            reopened.resize(1060, 680, 1.f);
            check(reopened.settle(30000) && reopened.currentTextPos() == TextPos{3, 0, 0} &&
                  reopened.doc->pages[reopened.current].textEnd > 0,
                  "reflow keeps a text anchor at byte zero on the paragraph");
        }

        // Both pictures fill a short page. In a taller window they share a
        // page with the following text, but the hidden image still has no page.
        reopened.resize(1050, 400, 1.f);
        if (!check(reopened.settle(30000), "repaginate mixed text and illustrations")) return;
        const int a = findPage(reopened, {2, 0, 1}), b = findPage(reopened, {2, 0, 3});
        if (!check(a >= 0 && b > a && findPage(reopened, {2, 0, 2}) < 0,
                   "repeated images have distinct source ordinals across a hidden image")) return;
        const auto firstImage = reopened.doc->pages[a].startPos();
        const auto lastImage = reopened.doc->pages[b].startPos();
        if (!check(firstImage.image == 1 && lastImage.image == 3 &&
                   firstImage.offset > 0 && firstImage.offset == lastImage.offset,
                   "separate illustrations share a nonzero source byte offset")) return;
        reopened.jump(a, false);
        reopened.bookmark(a);
        reopened.jump(b, false);
        reopened.bookmark(b);
        auto restored = [&](const App &reader) {
            return reader.currentTextPos() == lastImage && reader.flowMarks.size() == 4 &&
                   reader.flowMarks[2].pos == firstImage && reader.flowMarks[3].pos == lastImage &&
                   reader.flowMarks[2].page == findPage(reader, firstImage) &&
                   reader.flowMarks[3].page == reader.current;
        };
        reopened.resize(1050, 1040, 1.f);
        if (check(reopened.settle(30000) && restored(reopened), "merged page retains the second image anchor")) {
            const auto &page = reopened.doc->pages[reopened.current];
            check(page.textEnd > page.textStart && !page.startPos().image && page.contains(firstImage) &&
                  page.contains(lastImage) && !page.contains({2, firstImage.offset, 2}),
                  "a text page preserves its byte anchor and only the images actually present");
        }
        reopened.resize(1050, 400, 1.f);
        check(reopened.settle(30000) && restored(reopened) &&
              reopened.flowMarks[2].page != reopened.flowMarks[3].page,
              "shrinking the viewport separates both mixed illustrations and bookmarks again");
        reopened.closeBook();
        reopened.settle(10000);
        App again(state, true);
        again.init(nullptr);
        again.resize(1050, 400, 1.f);
        again.open(book);
        check(again.settle(30000) && restored(again),
              "reopening restores the second repeated image at a nonzero byte offset");
        again.closeBook();
        again.settle(10000);
    }

    // Reading view: direction and novel mode belong to one book, never to the typography.
    {
        const auto viewState = out / L"view-state";
        std::error_code viewEc;
        fs::remove_all(viewState, viewEc);
        App app(viewState, true);
        app.init(nullptr);
        app.settings.remember = true;
        app.settings.sidebar = true;
        app.resize(1336, 838, 1.f);
        auto click = [&](Action act, int arg) {
            app.paint();
            auto it = std::find_if(app.hits.begin(), app.hits.end(), [&](const Hit &h) {
                return h.act == act && h.arg == arg && h.enabled;
            });
            if (it == app.hits.end()) return false;
            const Point at{it->rect.cx(), it->rect.cy()};
            app.press(at, 1);
            app.release(at, 1);
            return true;
        };
        auto tap = [&](Point at) { app.press(at, 1); app.release(at, 1); };

        app.open(epubPath);
        if (!check(app.settle(40000) && app.flowDoc() && app.bookView.empty() && !app.flowPaged(),
                   "reading view starts in standard vertical mode")) return;
        const FlowStyle global = app.settings.globalFlow;
        app.jump(app.doc->total() / 2, false);
        app.settle(15000);
        app.key('B', true, false, false);
        const TextPos anchor = app.currentTextPos();
        const int page = app.current;

        const bool panel = click(Action::ViewOpen, 0) && app.popup == Popup::View;
        app.shot(out / L"view-01-panel.png");
        check(panel && std::any_of(app.hits.begin(), app.hits.end(), [](const Hit &h) {
                  return h.act == Action::ViewMode && h.arg == int(ReadMode::Comic) && !h.enabled && !h.tip.empty();
              }), "toolbar opens the reading view panel and explains the unavailable comic mode");
        check(click(Action::ViewTurn, 0) && app.popup == Popup::View && app.flowPaged() && app.current == page &&
              app.currentTextPos() == anchor && !app.activeFlow.verticalRL && app.settings.globalFlow == global,
              "horizontal direction keeps position, writing direction and global typography");
        app.key(VK_ESCAPE, false, false, false);

        app.key(VK_RIGHT, false, false, false);
        bool turns = app.current == page + 1;
        app.key(VK_UP, false, false, false);
        turns = turns && app.current == page;
        app.mouse = app.center();
        app.wheel(-1, false);
        turns = turns && app.current == page + 1;
        app.wheel(.5f, false);
        turns = turns && app.current == page + 1;
        app.wheel(.5f, false);
        turns = turns && app.current == page;
        check(turns, "horizontal keyboard, wheel and partial touchpad steps turn exactly one page");
        tap({app.viewport.r - 20, app.viewport.cy()});
        bool zones = app.current == page + 1;
        tap({app.viewport.l + 20, app.viewport.cy()});
        zones = zones && app.current == page;
        app.settle(15000);
        tap(app.center());
        check(zones && app.current == page, "left and right click zones turn pages, the center does not");

        // Novel mode adapts typography and hides the chrome without storing either as preference.
        app.key('V', true, true, false);
        check(app.popup == Popup::View && click(Action::ViewMode, int(ReadMode::Novel)) && app.settle(30000) &&
              app.focusView() && app.flowPaged() && !app.visibleSidebar && app.settings.sidebar &&
              app.activeFlow.fontSize > global.fontSize && app.activeFlow.lineHeight > global.lineHeight &&
              app.activeFlow.indent == 2 && app.settings.globalFlow == global &&
              app.doc->coveredTextBytes == app.doc->sourceTextBytes,
              "novel mode reflows this book for comfort and leaves global settings alone");
        const auto novelCss = app.activeFlow.buildUserCSS();
        check(novelCss.find("line-height:") != string::npos && novelCss.find("margin-bottom:") != string::npos &&
              novelCss.find("text-indent:2em!important") != string::npos,
              "novel mode applies its line height, paragraph spacing and indent");
        check(posInsidePage(app.doc->pages[app.current], anchor) && app.flowMarks.size() == 1 &&
              app.flowMarks[0].page == app.current, "novel mode keeps the reading position and bookmark");
        app.key(VK_ESCAPE, false, false, false);
        app.shot(out / L"view-02-novel.png");

        if (check(app.facingFlow() && app.doc->total() > 5, "wide landscape novels show facing text pages")) {
            const int savedPage = app.current;
            const auto pinned = app.pinnedTextPos;
            app.jump(3, false);
            bool ok = app.settle(15000) && app.current == 3 && app.flowFirst() == 2 && app.flowLast() == 3;
            const Rect left = app.paperRect(2), right = app.paperRect(3);
            ok = ok && left.l >= app.viewport.l && left.r < right.l && right.r <= app.viewport.r &&
                 app.pageAtPoint({left.cx(), left.cy()}) == 2 && app.pageAtPoint({right.cx(), right.cy()}) == 3;
            check(ok, "exact jump to right column preserves page and both columns fit the window");
            for (int i : {2, 3}) {
                const auto it = app.texts.find(i);
                bool hit = false;
                if (it != app.texts.end() && it->second.text) {
                    for (const auto &g : it->second.text->glyphs) {
                        auto caret = app.hitText(app.screenPoint(i, {g.area.cx(), g.area.cy()}), true);
                        if (caret.valid() && caret.page == i) { hit = true; break; }
                    }
                }
                check(hit, i == 2 ? "left column glyph hit testing" : "right column glyph hit testing");
            }
            auto copyAcross = [&] {
                std::ifstream in(epubPath, std::ios::binary);
                vector<uchar> data{std::istreambuf_iterator<char>(in), std::istreambuf_iterator<char>()};
                exr_publication *raw = nullptr;
                exr_error err{};
                if (exr_publication_open_memory(EXR_EPUB, data.data(), data.size(), &raw, &err) != EXR_OK)
                    return false;
                std::unique_ptr<exr_publication, decltype(&exr_publication_free)> pub(raw, exr_publication_free);
                bool testedGap = false, testedJoin = false;
                for (int i = 2; i + 1 < app.doc->total() && !(testedGap && testedJoin); i += 2) {
                    const auto &first = app.doc->pages[i], &last = app.doc->pages[i + 1];
                    if (first.part < 0 || first.part != last.part || first.textEnd > last.textStart) continue;
                    const size_t skipped = last.textStart - first.textEnd;
                    if (skipped ? testedGap : testedJoin) continue;
                    exr_document *chapter = nullptr;
                    if (exr_publication_load(pub.get(), first.part, &chapter, &err) != EXR_OK) return false;
                    std::unique_ptr<exr_document, decltype(&exr_document_free)> part(chapter, exr_document_free);
                    size_t bytes = 0;
                    const char *sourceText = exr_document_text(part.get(), &bytes);
                    if (!sourceText || last.textStart > bytes) return false;
                    const std::string_view gap(sourceText + first.textEnd, skipped);
                    if (gap.find_first_not_of(" \t\r\n") != std::string_view::npos) return false;
                    app.jump(i + 1, false);
                    if (!app.settle(15000) || !app.texts.contains(i) || !app.texts.contains(i + 1) ||
                        !app.texts.at(i).text || !app.texts.at(i + 1).text) return false;
                    const auto &a = *app.texts.at(i).text, &b = *app.texts.at(i + 1).text;
                    if (a.glyphs.empty() || b.glyphs.empty()) return false;
                    const auto expected = a.plain.substr(a.glyphs.back().start) +
                        fromUTF8(gap.data(), gap.size()) + b.plain.substr(0, b.glyphs.front().end);
                    app.selection = {{i + 1, 0}, {i, int(a.glyphs.size() - 1)}, true};
                    const auto reverse = app.copiedText();
                    std::swap(app.selection.start, app.selection.end);
                    const auto forward = app.copiedText();
                    app.clearSelection();
                    if (expected.empty() || expected != forward || expected != reverse) return false;
                    (skipped ? testedGap : testedJoin) = true;
                }
                return testedGap && testedJoin;
            };
            const bool copied = copyAcross();
            app.jump(3, false);
            check(app.settle(15000) && copied,
                  "copying either way across consecutive and whitespace-separated columns preserves the source");
            app.key(VK_NEXT, false, false, false);
            bool pairs = app.current == 4;
            app.key(VK_LEFT, false, false, false);
            pairs = pairs && app.current == 2;
            app.mouse = app.center();
            app.wheel(-1, false);
            pairs = pairs && app.current == 4;
            tap({app.viewport.l + 5, app.viewport.cy()});
            pairs = pairs && app.current == 2;
            app.jump(1);
            app.restoreJump();
            check(pairs && app.current == 2, "keyboard, wheel, margin taps and history respect paired pages");
            const int endPage = app.doc->total() - 1;
            app.jump(endPage, false);
            app.stepSpread(1);
            check(app.current == endPage && app.flowLast() == endPage &&
                  (endPage % 2 || std::fabs(app.paperRect(endPage).cx() - app.viewport.cx()) < 1.f),
                  "last spread stays in bounds and a lone final page is centered");
            app.jump(savedPage, false);
            app.pinnedTextPos = pinned;
            auto beforeJump = app.currentTextPos();
            app.jump(0);
            app.resize(1000, 838, 1.f);
            app.settle(30000);
            app.restoreJump();
            check(app.settle(15000) && !app.facingFlow() && app.doc->pages[app.current].contains(beforeJump),
                  "back after a width change returns to the same passage");
            app.resize(1600, 838, 1.f);
            app.settle(30000);
            app.toggleSide(true);
            check(app.settle(30000) && app.facingFlow(), "a wide novel can share the screen with a sidebar");
            // Dispatch but do not collect the intermediate repagination. The
            // last resize can match the committed book while a different layout
            // is already in flight on the worker.
            app.resize(1000, 838, 1.f);
            app.scheduleRelayout(false, true);
            app.resize(1600, 838, 1.f);
            app.jump(3, false);
            const auto manual = app.currentTextPos();
            check(app.settle(30000) && app.facingFlow() && app.currentFlowParams().sameLayout(app.doc->flowParams) &&
                  app.doc->pages[app.current].contains(manual),
                  "a quick narrow-wide resize keeps the final spread and the user's jump");
            app.beginSearch();
            app.scheduleRelayout(false, true);
            app.endSearch();
            check(app.settle(30000) && app.facingFlow() && app.currentFlowParams().sameLayout(app.doc->flowParams),
                  "immediately closing search discards the narrower in-flight layout");
            app.beginSearch();
            app.find(L"typography");
            if (check(app.settle(30000) && !app.facingFlow() && app.matches.size() >= 3,
                      "the wider search panel can switch the novel to one column")) {
                app.goMatch(2);
                app.resize(1820, 838, 1.f);
                check(app.settle(30000) && app.facingFlow() && app.activeMatch == 2 &&
                      app.matches.size() >= 3 && app.current == app.matches[2].page,
                      "crossing the spread threshold keeps the selected search occurrence");
                app.resize(1600, 838, 1.f);
                app.scheduleRelayout(false, true);
                app.jump(app.doc->total() - 1, false);
                const auto passage = app.currentTextPos();
                check(app.settle(30000) && app.activeMatch == 2 && app.matches.size() >= 3 &&
                      app.doc->pages[app.current].contains(passage) && app.current != app.matches[2].page,
                      "a manual jump during reflow takes priority over the previous search hit");
                app.goMatch(2);
                check(app.settle(15000) && app.matches.size() >= 3 && app.current == app.matches[2].page,
                      "explicit search navigation still returns to the selected hit");
            }
            app.endSearch();
            app.settle(30000);
            if (app.visibleSidebar) app.toggleSide();
            app.resize(1336, 838, 1.f);
            app.settle(30000);
            app.jump(savedPage, false);
            app.pinnedTextPos = pinned;
            app.settle(15000);
        }

        bool fits = true;
        for (int width : {779, 800, 1000, 1336}) {
            app.resize(width, 640, 1.f);
            app.paint();
            bool entry = false, leave = false;
            for (size_t i = 0; i < app.hits.size(); ++i) {
                const auto &h = app.hits[i];
                if (h.rect.t >= 56) continue;
                entry = entry || h.act == Action::ViewOpen;
                leave = leave || (h.act == Action::ViewMode && h.arg == int(ReadMode::Standard));
                if (h.rect.l < 0 || h.rect.r > app.W) fits = false;
                for (size_t j = i + 1; j < app.hits.size(); ++j)
                    if (app.hits[j].rect.t < 56 && h.rect.intersects(app.hits[j].rect)) fits = false;
            }
            fits = fits && entry && leave;
        }
        check(fits, "distraction-free toolbar offers the view panel and return without overlap");

        app.resize(810, 520, 1.f);
        app.settle(30000);
        check(!app.facingFlow() && app.flowPaged(), "narrow novel windows return to single-page reading");
        app.doAction(Action::ViewOpen);
        app.shot(out / L"view-03-narrow-panel.png");
        check(app.popupRect.l >= 0 && app.popupRect.t >= 0 && app.popupRect.r <= app.W && app.popupRect.b <= app.H,
              "reading view panel fits a narrow window");
        app.key(VK_ESCAPE, false, false, false);
        const int narrowPage = app.current;
        const auto narrowText = app.texts.find(narrowPage);
        if (check(narrowText != app.texts.end() && narrowText->second.text && narrowPage > 0,
                  "narrow novel page text is ready")) {
            Point word{-1, -1};
            for (const auto &g : narrowText->second.text->glyphs) {
                auto p = app.screenPoint(narrowPage, {g.area.cx(), g.area.cy()});
                if (p.x < app.viewport.l + 150 && app.hitText(p, true).valid()) { word = p; break; }
            }
            tap(word);
            const bool kept = word.x > 0 && app.current == narrowPage;
            tap({app.viewport.l + 6, app.viewport.cy()});
            check(kept && app.current == narrowPage - 1, "clicking text inside a turn zone never turns the page");
        }

        // Vertical scrolling joins novel pages. Writing direction is a separate choice.
        app.resize(1336, 838, 1.f);
        app.settle(30000);
        app.key('H', true, true, false);
        app.settle(15000);
        const double from = app.offsetY;
        app.key(VK_NEXT, false, false, false);
        check(!app.flowPaged() && !app.doc->flowParams.facing && app.focusView() && app.offsetY > from &&
              std::fabs(app.pages[1].top - app.pages[0].top - app.pages[0].h) < .01,
              "Ctrl+Shift+H switches novel mode to seamless vertical scrolling");
        app.settle(15000);
        app.shot(out / L"view-04-novel-scroll.png");
        app.doAction(Action::TypoScope, 1);
        app.doAction(Action::TypoVertical);
        bool independent = app.settle(30000) && app.doc->rtl && app.activeFlow.verticalRL && !app.flowPaged();
        app.key('H', true, true, false);
        independent = independent && app.settle(15000) && app.flowPaged() && app.activeFlow.verticalRL && app.doc->rtl;
        app.jump(0, false);
        app.settle(15000);
        app.key(VK_LEFT, false, false, false);
        app.settle(15000);
        check(independent && !app.facingFlow() && app.current == 1 && !app.settings.globalFlow.verticalRL,
              "page direction and CJK vertical writing change independently");
        app.shot(out / L"view-05-novel-vertical-writing.png");
        app.doAction(Action::TypoVertical);
        check(app.settle(30000) && !app.doc->rtl && app.flowPaged() && app.focusView(),
              "horizontal writing returns without leaving novel mode");

        app.doAction(Action::TypoFontSize, 1);
        app.settle(30000);
        const float ownSize = app.activeFlow.fontSize;
        check(app.bookView.ownNovel && app.settings.styleFor(epubPath).fontSize == global.fontSize &&
              app.settings.globalFlow == global, "novel adjustments stay out of the saved typography");
        app.setAcross(false);
        app.setAcross(true);
        check(app.settle(30000) && app.facingFlow() && app.currentFlowParams().sameLayout(app.doc->flowParams),
              "two quick direction changes keep the last choice and manual novel style");
        app.scheduleRelayout(false, true);
        const int editedPage = app.record.marks.contains(1) ? 2 : 1;
        app.jump(editedPage, false);
        const auto editedPos = app.currentTextPos();
        app.bookmark(editedPage);
        check(app.settle(30000) && app.currentTextPos() == editedPos && app.flowMarks.size() == 2 &&
              app.record.marks.contains(app.current), "a pending layout preserves later jumps and bookmark edits");
        if (app.record.marks.contains(app.current)) app.bookmark(app.current);
        const TextPos last = app.currentTextPos();
        app.closeBook();
        app.settle(10000);
        app.open(verticalTxt);
        check(app.settle(30000) && app.flowDoc() && app.bookView.empty() && !app.flowPaged() && app.visibleSidebar &&
              app.activeFlow == global, "another book keeps standard mode and global typography");
        app.closeBook();
        app.settle(10000);

        App again(viewState, true);
        again.init(nullptr);
        again.resize(1336, 838, 1.f);
        again.open(epubPath);
        check(again.settle(40000) && again.novelFlow() && again.flowPaged() && again.activeFlow.fontSize == ownSize &&
              posInsidePage(again.doc->pages[again.current], last) && again.flowMarks.size() == 1,
              "mode, direction, novel size, position and bookmark return after a restart");
        again.key(VK_ESCAPE, false, false, false);
        check(again.settle(30000) && !again.focusView() && again.flowPaged() && again.visibleSidebar &&
              again.activeFlow.fontSize == global.fontSize && again.activeFlow.indent == global.indent &&
              posInsidePage(again.doc->pages[again.current], last),
              "Escape returns to standard mode with the manual typography and position");
        again.settings.clearAllFlowHistory();
        again.settings.remember = false;
        again.save();
        Settings off(viewState);
        off.load();
        check(!off.remember && off.bookViews.empty() && off.bookViewFor(epubPath).empty(),
              "reading views are not kept while history is disabled");
        again.closeBook();
        again.settle(10000);
    }

    settings.remember = prevRemember;
    settings.dark = prevDark;
    settings.sidebar = prevSidebar;
    settings.resetStyleFor({}, false);
    settings.saveTypography();
    resize(1336, 838, 1.f);
}

void App::checkNativeFlow(const fs::path &out, const std::function<void(bool, const string &)> &checkFn) {
    auto check = [&](bool passed, const string &label) { checkFn(passed, label); return passed; };
    if (!quietNative || testing || hwnd) throw std::logic_error("wrong test mode");
    HWND w = createMainWindow(GetModuleHandleW(nullptr));
    if (!w) { check(false, "native flow window creation"); return; }
    auto close = [](HWND window) { if (IsWindow(window)) DestroyWindow(window); };
    std::unique_ptr<std::remove_pointer_t<HWND>, decltype(close)> guard(w, close);
    RECT r{};
    GetClientRect(w, &r);
    SendMessageW(w, WM_SIZE, SIZE_RESTORED, MAKELPARAM(r.right, r.bottom));

    // Reuse the synthetic EPUB in the private test output directory.
    auto epub = createLongCjkLatinEpub(out / L"native-flow-tmp");
    if (!check(!epub.empty(), "native flow create EPUB")) return;
    open(epub);
    if (!check(settle(30000) && doc && !isFixed(doc->kind), "native flow open EPUB")) {
        std::error_code ec; fs::remove_all(epub.parent_path(), ec);
        return;
    }
    SendMessageW(w, WM_PAINT, 0, 0);
    // Open typography panel with real Ctrl+T shortcut.
    key('T', true, false, false);
    SendMessageW(w, WM_PAINT, 0, 0);
    check(popup == Popup::Typography, "native Ctrl+T opens typography panel");

    // Select Custom theme and drive real Win32 EDIT controls for hex colors!
    doAction(Action::TypoTheme, int(ReaderTheme::Custom));
    SendMessageW(w, WM_PAINT, 0, 0);
    // In quietNative mode child windows intentionally remain hidden (no focus stealing);
    // verify real EDIT HWNDs exist and panel laid out valid input bounds.
    check(IsWindow(edits[int(Edit::CustomBg)]) && IsWindow(edits[int(Edit::CustomInk)]) &&
          customBgEdit.width() > 30.f && customInkEdit.width() > 30.f &&
          !IsWindowVisible(edits[int(Edit::CustomBg)]),
          "native custom hex Win32 EDIT controls created and laid out invisibly");

    SetWindowTextW(edits[int(Edit::CustomBg)], L"#18222B");
    SetWindowTextW(edits[int(Edit::CustomInk)], L"#E6E1D6");
    SendMessageW(edits[int(Edit::CustomInk)], WM_KEYDOWN, VK_RETURN, 0);
    check(settle(20000) && activeFlow.customBg == 0x18222bu && activeFlow.customInk == 0xe6e1d6u,
          "native Win32 hex EDIT Enter applies custom theme colors");

    // Invalid hex color rejected with visible error message.
    SetWindowTextW(edits[int(Edit::CustomBg)], L"ZZZZZZ");
    SendMessageW(edits[int(Edit::CustomBg)], WM_KEYDOWN, VK_RETURN, 0);
    check(!customColorError.empty() && activeFlow.customBg == 0x18222bu,
          "native Win32 hex EDIT rejects invalid color without clobbering");

    // Close panel via Escape.
    SendMessageW(w, WM_KEYDOWN, VK_ESCAPE, 0);
    SendMessageW(w, WM_PAINT, 0, 0);
    check(popup == Popup::None && !IsWindowVisible(edits[int(Edit::CustomBg)]),
          "native Escape closes typography panel and hides EDIT controls");

    closeBook();
    std::error_code ec;
    fs::remove_all(epub.parent_path(), ec);
}

} // namespace desk
