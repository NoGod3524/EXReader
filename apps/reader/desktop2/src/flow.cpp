// SPDX-License-Identifier: MIT
#include "epub.h"
#include <cctype>
#include <cstring>
#include <string_view>

namespace desk {
namespace {
constexpr size_t maxTextCacheBytes = 32u * 1024u * 1024u;

std::string_view localTag(const exr_node &node) {
    if (!node.name) return {};
    const char *bar = std::strrchr(node.name, '|');
    return bar ? bar + 1 : node.name;
}

// Only plain wrappers and centering are safe to replace with a standalone image.
bool plainImagePath(const exr_node *nodes, size_t count, size_t index) {
    while (index < count) {
        const auto &node = nodes[index];
        if (node.kind == EXR_NODE_CHAPTER || node.kind == EXR_NODE_DOCUMENT) return true;
        const auto tag = localTag(node);
        if (tag != "img" && tag != "html" && tag != "body" && tag != "div" &&
            tag != "p" && tag != "center" && tag != "section" && tag != "figure") return false;
        if (exr_node_attribute(&node, "width") || exr_node_attribute(&node, "height")) return false;
        if (const char *css = exr_node_attribute(&node, "style")) {
            constexpr std::string_view center = "text-align:center";
            string rule;
            for (; *css; ++css) {
                const unsigned char ch = static_cast<unsigned char>(*css);
                if (ch == ' ' || ch == '\t' || ch == '\r' || ch == '\n') continue;
                if (rule.size() > center.size()) return false;
                rule.push_back(char(std::tolower(ch)));
            }
            if (rule.ends_with(';')) rule.pop_back();
            if (!rule.empty() && rule != center) return false;
        }
        if (node.parent >= index) return false;
        index = node.parent;
    }
    return false;
}

bool isHttpUri(const char *href) {
    if (!href) return false;
    auto eqPrefix = [](const char *s, const char *p) {
        while (*p) {
            char a = *s++;
            if (a >= 'A' && a <= 'Z') a = char(a + 32);
            if (a != *p++) return false;
        }
        return true;
    };
    return eqPrefix(href, "http://") || eqPrefix(href, "https://");
}

size_t snapUtf8Start(const string &s, size_t off) {
    if (off >= s.size()) return s.size();
    while (off > 0 && (uchar(s[off]) & 0xc0u) == 0x80u) --off;
    return off;
}
} // namespace

FlowDocument::~FlowDocument() {
    exr_bitmap_free(&surface);
}

exr_layout_config FlowDocument::makeConfig(exr_control control) const {
    const float pw = max(240.f, params.pageW);
    const float ph = max(260.f, params.pageH);
    const float fs = clamp(params.style.fontSize, 12.f, 34.f);
    const float lh = clamp(params.style.lineHeight, 1.2f, 2.4f);
    const float ps = clamp(params.style.paraSpacing, 0.f, 2.f);
    const float cw = max(fs * 4.f, pw - 2.f * effH);
    const float ch = max(fs * lh * 2.f, ph - 2.f * effV);
    auto cfg = exr_layout_config_defaults();
    cfg.page = {
        cw * layoutScale,
        ch * layoutScale,
        0.f,
        fs * layoutScale,
        lh,
        ps * fs * layoutScale
    };
    cfg.document_css = params.style.publisherCss ? 1 : 0;
    cfg.embedded_fonts = params.style.embeddedFonts ? 1 : 0;
    cfg.direction = EXR_DIRECTION_AUTO;
    cfg.user_css = userCss.empty() ? nullptr : userCss.c_str();
    cfg.control = control;
    return cfg;
}

size_t FlowDocument::sourceByte(size_t offset) const {
    auto it = std::upper_bound(textShifts.begin(), textShifts.end(), offset,
        [](size_t value, const auto &shift) { return value < shift.first; });
    if (it == textShifts.begin()) return offset;
    --it;
    return offset - it->first + it->second;
}

// The SDK's paragraph-only decoders use an anonymous chapter. CSS selectors
// cannot match it, so each paragraph would become its own orthogonal viewport.
// Name the chapter in a temporary public SDK tree to paginate one continuous flow.
exr_status FlowDocument::verticalText(exr_document **out, exr_control control) {
    size_t count = 0;
    auto src = exr_document_nodes(document.get(), &count);
    if (!src || count < 3 || src[1].kind != EXR_NODE_CHAPTER || src[1].name) return EXR_OK;
    vector<exr_node_input> nodes;
    nodes.reserve(count);
    for (size_t i = 0; i < count; ++i) {
        if (!(i % 1024) && cancelled(control)) return EXR_CANCELLED;
        const auto &n = src[i];
        if (i > 1 && n.kind != EXR_NODE_PARAGRAPH && n.kind != EXR_NODE_HEADING &&
            n.kind != EXR_NODE_TEXT) return EXR_OK;
        nodes.push_back({n.kind, n.parent, i == 1 ? "body" : n.name, n.text, n.attributes, n.attribute_count});
    }
    exr_chapter_input chapter{"text", "text.xhtml", 1, 1};
    exr_document_input input{"", nodes.data(), nodes.size(), &chapter, 1, nullptr, 0};
    exr_error err{};
    auto status = exr_document_create(&input, out, &err);
    if (status != EXR_OK) return status;
    // Constructed documents collapse whitespace. Keep selection and bookmarks
    // in the original SDK text, including tabs and full-width indentation.
    size_t n = 0, m = 0;
    auto a = exr_document_text(document.get(), &n);
    auto b = exr_document_text(*out, &m);
    size_t j = 0;
    for (size_t i = 0; i < n;) {
        if (!(i % 65536) && cancelled(control)) return EXR_CANCELLED;
        if (j < m && a[i] == b[j]) { ++i; ++j; continue; }
        if (a[i] == ' ' || a[i] == '\t' || a[i] == '\r' || a[i] == '\n') ++i;
        else if (n-i >= 3 && !std::memcmp(a+i, "\xe3\x80\x80", 3)) i += 3;
        else if (n-i >= 2 && !std::memcmp(a+i, "\xc2\xa0", 2)) i += 2;
        else return EXR_FORMAT;
        if (j < m && b[j] == ' ') ++j;
        if (i == j) continue;
        if (!textShifts.empty() && textShifts.back().first == j) textShifts.back().second = i;
        else if (textShifts.size() >= 1024u * 1024u) return EXR_LIMIT;
        else textShifts.emplace_back(j,i);
    }
    return j == m ? EXR_OK : EXR_FORMAT;
}

exr_status FlowDocument::select(size_t part, exr_control control) {
    if (cancelled(control)) return EXR_CANCELLED;
    if (loaded == part && (layout || pager)) return EXR_OK;
    loaded = SIZE_MAX;
    layout.reset();
    pager.reset();
    rendered = -1;
    exr_error err{};
    exr_status status = EXR_OK;
    if (publication) {
        document.reset();
        exr_document *chapter = nullptr;
        status = exr_publication_load(publication.get(), part, &chapter, &err);
        if (status != EXR_OK) return status;
        document.reset(chapter);
    }
    auto doc = document.get();
    if (!doc) return EXR_FORMAT;
    textShifts.clear();
    Owned<exr_document,exr_document_free> projected{nullptr,exr_document_free};
    if (params.style.verticalRL && !publication && exr_document_format(doc) == EXR_TXT) {
        exr_document *named = nullptr;
        status = verticalText(&named, control);
        projected.reset(named);
        if (status != EXR_OK) return status;
        if (named) doc = named;
    }
    auto cfg = makeConfig(control);
    exr_layout *view = nullptr;
    if (!pagedParts.contains(part)) {
        status = exr_layout_create_ex(doc, font.get(), &cfg, &view, &err);
        if (status == EXR_LIMIT && publication) {
            size_t count = 0, images = 0;
            const auto *nodes = exr_document_nodes(doc, &count);
            for (size_t i = 0; nodes && i < count && images < 2; ++i)
                if (nodes[i].kind == EXR_NODE_IMAGE) ++images;
            if (images < 2) return status;
        } else if (status != EXR_OK) return status;
        layout.reset(view);
    }
    if (!layout) {
        exr_pager *stream = nullptr;
        status = exr_pager_create(doc, font.get(), &cfg, &stream, &err);
        if (status != EXR_OK) return status;
        pager.reset(stream);
        // Text-only extraction may return without requesting any page. The
        // cached pager must not retain the caller's cancellation context.
        exr_pager_set_control(pager.get(), nullptr, &err);
        pagedParts.insert(part);
    }
    loaded = part;
    return EXR_OK;
}

// A get() view belongs to the pager and expires on the next request. Never
// retain it (or the caller's cancellation context) in the UI cache.
exr_status FlowDocument::pageView(const Span &span, exr_control ctrl, const exr_layout *&view, size_t &local) {
    auto status = select(span.chapter, ctrl);
    if (status != EXR_OK) return status;
    local = span.page;
    view = layout.get();
    if (pager) {
        exr_error err{};
        auto getPage = [&] {
            auto code = exr_pager_set_control(pager.get(), &ctrl, &err);
            if (code != EXR_OK) return code;
            code = exr_pager_get(pager.get(), span.page, &view, &err);
            exr_pager_set_control(pager.get(), nullptr, &err);
            return code;
        };
        status = getPage();
        if (status == EXR_LIMIT && publication && exr_pager_cached_count(pager.get()) && !cancelled(ctrl)) {
            // get() must retain the old cached page on failure. Two large
            // plates may fit individually but exceed the image budget together.
            // No view escapes this worker, so retry once with an empty pager.
            pager.reset();
            view = nullptr;
            auto cfg = makeConfig(ctrl);
            exr_pager *fresh = nullptr;
            status = exr_pager_create(document.get(), font.get(), &cfg, &fresh, &err);
            if (status != EXR_OK) return status;
            pager.reset(fresh);
            status = getPage();
        }
        if (status != EXR_OK) return status;
        local = 0;
    }
    return view ? EXR_OK : EXR_FORMAT;
}

bool FlowDocument::collectPlates(const exr_layout *view, size_t first, vector<Plate> &plates,
                                 vector<size_t> &nodePages, bool gallery) {
    size_t pageCount = 0, count = 0;
    const auto *list = exr_layout_pages(view, &pageCount);
    const auto *boxes = exr_layout_boxes(view, &count);
    if (!list || !boxes || !count) return false;
    gallery = gallery && count <= maxFlowPages - plates.size() && !exr_layout_fixed_viewport(view).fixed;
    for (size_t i = 0; gallery && i < pageCount; ++i)
        if (list[i].line_count || !list[i].box_count) gallery = false;
    for (size_t i = 0; i < count; ++i) {
        auto box = boxes[i];
        // Even a placeholder has a source position. Continue recording ordinary
        // page anchors after a missing image or decoration rules out full plates.
        if (box.kind == EXR_BOX_IMAGE && box.page < pageCount && box.node < nodePages.size())
            nodePages[box.node] = min(nodePages[box.node], first + box.page);
        if (!gallery) continue;
        if (box.kind != EXR_BOX_IMAGE || box.flags || box.page >= pageCount) {
            gallery = false;
            continue;
        }
        const auto *bitmap = exr_layout_image(view, box.resource);
        if (!bitmap || !bitmap->pixels || bitmap->channels != 4 ||
            min(bitmap->width, bitmap->height) < 160 || max(bitmap->width, bitmap->height) < 320) {
            gallery = false;
            continue;
        }
        box.page += first;
        plates.push_back({box, bitmap->width, bitmap->height});
    }
    return gallery;
}

vector<FlowDocument::Span> FlowDocument::illustrationPages(const vector<Plate> &plates, exr_control control) const {
    if (!publication || plates.empty()) return {};
    exr_part_rendition rendition{};
    exr_error err{};
    if (exr_publication_rendition(publication.get(), loaded, &rendition, &err) != EXR_OK ||
        rendition.layout == EXR_RENDITION_PRE_PAGINATED) return {};

    size_t nodeCount = 0;
    const size_t boxCount = plates.size();
    const auto *nodes = exr_document_nodes(document.get(), &nodeCount);
    if (!nodes) return {};
    size_t imageCount = 0;
    for (size_t i = 0; i < nodeCount; ++i) {
        if (!(i % 1024) && cancelled(control)) return {};
        if (nodes[i].kind == EXR_NODE_LINK) return {};
        if (nodes[i].kind == EXR_NODE_IMAGE) ++imageCount;
    }
    if (imageCount != boxCount) return {};

    const auto area = makeConfig(control).page;
    vector<Span> result;
    result.reserve(boxCount);
    std::set<size_t> wrappers;
    for (size_t i = 0; i < boxCount; ++i) {
        if (!(i % 1024) && cancelled(control)) return {};
        const auto &[b, width, height] = plates[i];
        if (b.node >= nodeCount || (i && b.node <= plates[i-1].box.node)) return {};
        if (i && b.page == plates[i-1].box.page) {
            const auto &previous = plates[i-1].box;
            // A row of panels or overlapping art is already a composed page.
            if (params.style.verticalRL ? b.x + b.width > previous.x + .01f
                                        : b.y < previous.y + previous.height - .01f) return {};
        }
        const auto &node = nodes[b.node];
        if (node.kind != EXR_NODE_IMAGE || localTag(node) != "img" || node.parent >= nodeCount ||
            !plainImagePath(nodes, nodeCount, b.node)) return {};
        // Images in the same figure or paragraph may be pieces of a single composition.
        if (localTag(nodes[node.parent]) != "body" && !wrappers.insert(node.parent).second) return {};
        // Skip author-sized images. Small differences from the natural fit are
        // expected for ordinary body margins in the publisher stylesheet.
        const float scale = min(1.f, min(area.width / width, area.height / height));
        const float w = width * scale, h = height * scale;
        if (std::abs(b.width - w) > w * .04f || std::abs(b.height - h) > h * .04f) return {};
        result.push_back({loaded, b.page, 0, 0, b.resource, unsigned(i+1)});
    }
    return result;
}

exr_status FlowDocument::paginate(Book &book, const FlowParams &nextParams, const shared_ptr<exr_font> &nextFont,
                                  exr_control control, bool initial) {
    if (cancelled(control)) return EXR_CANCELLED;
    FlowParams prevParams = params;
    string prevCss = userCss;
    auto prevFont = font;
    float prevScale = layoutScale, prevEffH = effH, prevEffV = effV;

    auto restore = [&]() {
        params = prevParams;
        userCss = std::move(prevCss);
        layoutScale = prevScale;
        effH = prevEffH;
        effV = prevEffV;
        layout.reset();
        pager.reset();
        font = prevFont;
        loaded = SIZE_MAX;
        rendered = -1;
        exr_bitmap_free(&surface);
        surface = {};
    };

    params = nextParams;
    params.style.normalize();
    params.pageW = clamp(params.pageW, 240.f, 1200.f);
    params.pageH = clamp(params.pageH, 260.f, 1600.f);
    const float fs = params.style.fontSize;
    const float lh = params.style.lineHeight;
    effH = clamp(params.style.marginH, 8.f, max(8.f, (params.pageW - fs * 4.f) * .5f));
    effV = clamp(params.style.marginV, 8.f, max(8.f, (params.pageH - fs * lh * 2.f) * .5f));
    // Keep native render area comfortably crisp and well under 32 MiB.
    double targetScale = clamp(double(max(1.f, params.dpi)) * 1.35, 1.5, 2.0);
    while (targetScale > 1.25 && params.pageW * params.pageH * targetScale * targetScale * 4.0 > 18.0 * 1024.0 * 1024.0)
        targetScale -= 0.25;
    layoutScale = float(targetScale);
    userCss = params.style.buildUserCSS();
    font = nextFont;

    layout.reset();
    pager.reset();
    loaded = SIZE_MAX;
    rendered = -1;
    exr_bitmap_free(&surface);
    surface = {};

    vector<Span> newSpans;
    vector<Paper> newPages;
    decltype(imageTargets) newImageTargets;
    vector<Chapter> fallbackEntries;
    vector<vector<size_t>> tocByPart;
    const exr_part *parts = nullptr;
    size_t partCount = 0;
    if (publication) {
        parts = exr_publication_parts(publication.get(), &partCount);
    }
    tocByPart.resize(max<size_t>(1, partCount));
    for (size_t k = 0; k < tocItems.size(); ++k) {
        if (tocItems[k].part < tocByPart.size()) tocByPart[tocItems[k].part].push_back(k);
    }
    vector<Chapter> newChapters(tocItems.size());
    std::map<int, size_t> newPartBytes;
    size_t srcBytes = 0, covBytes = 0;

    for (size_t part : readingParts) {
        if (cancelled(control)) { restore(); return EXR_CANCELLED; }
        exr_status status = select(part, control);
        if (status != EXR_OK) { restore(); return status; }
        size_t count = 0, bytes = 0;
        auto text = exr_document_text(document.get(), &bytes);
        const bool illustratedFormat = book.kind == EXR_EPUB || book.kind == EXR_MOBI;
        size_t nodeCount = 0;
        const auto *nodes = illustratedFormat ? exr_document_nodes(document.get(), &nodeCount) : nullptr;
        const bool imagePart = nodes && !bytes;
        vector<size_t> nodePages(imagePart ? nodeCount : 0, SIZE_MAX);
        std::map<size_t, size_t> mixedImagePages;
        bool gallery = imagePart;
        vector<Plate> plates;
        vector<exr_page> ranges;
        const exr_page *list = nullptr;
        auto collectImages = [&](const exr_layout *view, size_t start, size_t pageCount) {
            if (!nodes) return;
            if (imagePart) {
                gallery = collectPlates(view, start, plates, nodePages, gallery);
                return;
            }
            // Text offsets cannot distinguish an isolated picture from the
            // following paragraph. Index only its box and textless wrappers.
            size_t boxCount = 0;
            const auto *boxes = exr_layout_boxes(view, &boxCount);
            for (size_t i = 0; boxes && i < boxCount; ++i) {
                const auto &b = boxes[i];
                if (b.kind != EXR_BOX_IMAGE || b.page >= pageCount || b.node >= nodeCount ||
                    nodes[b.node].kind != EXR_NODE_IMAGE) continue;
                const size_t page = start + b.page;
                size_t node = b.node;
                for (;;) {
                    auto [entry, inserted] = mixedImagePages.try_emplace(node, page);
                    if (!inserted && entry->second <= page) break;
                    entry->second = page;
                    const size_t parent = nodes[node].parent;
                    if (parent >= node || nodes[parent].start != nodes[parent].end) break;
                    node = parent;
                }
            }
        };
        if (pager) {
            // Release each page before requesting the next. For painting or
            // hit testing we later reopen the same part in random-access mode.
            exr_error err{};
            status = exr_pager_set_control(pager.get(), &control, &err);
            if (status != EXR_OK) { restore(); return status; }
            for (;;) {
                if (cancelled(control)) { restore(); return EXR_CANCELLED; }
                exr_layout *raw = nullptr;
                status = exr_pager_next(pager.get(), &raw, &err);
                Owned<exr_layout,exr_layout_free> page{raw, exr_layout_free};
                if (status != EXR_OK) { restore(); return status; }
                if (!page) break;
                if (ranges.size() >= maxFlowPages - newSpans.size()) { restore(); return EXR_LIMIT; }
                size_t n = 0;
                const auto *range = exr_layout_pages(page.get(), &n);
                if (!range || n != 1) { restore(); return EXR_FORMAT; }
                collectImages(page.get(), ranges.size(), n);
                ranges.push_back(*range);
            }
            pager.reset();
            count = ranges.size();
            list = ranges.data();
        } else {
            list = exr_layout_pages(layout.get(), &count);
            collectImages(layout.get(), 0, count);
        }
        if (!list || !count) continue;
        vector<Span> images;
        if (gallery) {
            images = illustrationPages(plates, control);
            if (cancelled(control)) { restore(); return EXR_CANCELLED; }
        }
        const size_t partPages = images.empty() ? count : images.size();
        if (partPages > maxFlowPages - newSpans.size()) { restore(); return EXR_LIMIT; }
        // A plate can split a native page. From here on, use the reader's
        // page indices for both source positions and fragment destinations.
        for (size_t i = 0; i < images.size(); ++i) nodePages[plates[i].box.node] = i;
        if (initial && text && bytes <= maxTextCacheBytes - cachedBytes && !textCache.contains(part)) {
            textCache.emplace(part, string(text, bytes));
            cachedBytes += bytes;
        }
        newPartBytes[int(part)] = bytes;
        srcBytes += bytes;
        int first = int(newSpans.size());
        size_t prevEnd = 0;
        for (size_t j = 0; j < partPages; ++j) {
            Span p = images.empty() ? Span{part, j, list[j].start, list[j].end} : images[j];
            p.start = p.start ? sourceByte(p.start) : 0;
            p.end = sourceByte(p.end);
            if (p.start > p.end || p.end > bytes) { restore(); return EXR_FORMAT; }
            if (p.end > prevEnd) {
                size_t lo = max(p.start, prevEnd);
                if (p.end > lo) covBytes += (p.end - lo);
                prevEnd = p.end;
            }
            newSpans.push_back(p);
            Paper paper;
            paper.width = params.pageW;
            paper.height = params.pageH;
            paper.part = int(part);
            paper.textStart = p.start;
            paper.textEnd = p.end;
            paper.image = p.image;
            newPages.push_back(std::move(paper));
        }
        // Independent plates already have an exact ordinal. For ordinary
        // layouts use source order, including images omitted from this view.
        if (images.empty() && (imagePart || !mixedImagePages.empty())) {
            unsigned ordinal = 0;
            for (size_t i = 0; i < nodeCount; ++i) {
                if (!(i % 1024) && cancelled(control)) { restore(); return EXR_CANCELLED; }
                if (nodes[i].kind != EXR_NODE_IMAGE) continue;
                ++ordinal;
                size_t page = SIZE_MAX;
                if (imagePart) page = nodePages[i];
                else if (auto it = mixedImagePages.find(i); it != mixedImagePages.end()) page = it->second;
                if (page >= partPages || ordinal > maxFlowPages) continue;
                auto &span = newSpans[first + page];
                auto &paper = newPages[first + page];
                // Text pages keep their byte anchor, but can still receive a
                // bookmark from a previously separate image on this page.
                if (!span.image && partPages > 1 && span.start == span.end) {
                    span.image = paper.image = ordinal;
                } else {
                    span.otherImages.push_back(ordinal);
                    paper.otherImages.push_back(ordinal);
                }
            }
        }
        if (partPages > 1 && (imagePart || !mixedImagePages.empty())) {
            auto indexTarget = [&](size_t i, size_t page) {
                if (page >= partPages) return;
                auto addTarget = [&](const char *id) {
                    if (id && *id) newImageTargets.try_emplace({part, id}, first + int(page));
                };
                addTarget(exr_node_attribute(&nodes[i], "id"));
                addTarget(exr_node_attribute(&nodes[i], "http://www.w3.org/XML/1998/namespace|id"));
                if (nodes[i].kind == EXR_NODE_LINK) addTarget(exr_node_attribute(&nodes[i], "name"));
            };
            if (imagePart) {
                // Every anchor has offset zero. Map a wrapper to its first image.
                for (size_t i = nodeCount; i-- > 0;) {
                    const size_t parent = nodes[i].parent;
                    if (parent < i) nodePages[parent] = min(nodePages[parent], nodePages[i]);
                }
                for (size_t i = 0; i < nodeCount; ++i) {
                    if (!(i % 1024) && cancelled(control)) { restore(); return EXR_CANCELLED; }
                    indexTarget(i, nodePages[i]);
                }
            } else {
                for (const auto &[node, page] : mixedImagePages) indexTarget(node, page);
            }
        }
        if (text && prevEnd < bytes) {
            bool allWs = true;
            for (size_t u = prevEnd; u < bytes; ++u) {
                uchar ch = uchar(text[u]);
                if (ch != ' ' && ch != '\t' && ch != '\r' && ch != '\n') { allWs = false; break; }
            }
            if (allWs) covBytes += (bytes - prevEnd);
        }
        // Account for inter-page pure-whitespace breaks (e.g. newline between blocks).
        if (text) {
            size_t cursor = 0;
            for (size_t j = 0; j < count; ++j) {
                auto p = list[j];
                p.start = p.start ? sourceByte(p.start) : 0;
                p.end = sourceByte(p.end);
                if (p.start > cursor) {
                    bool allWs = true;
                    for (size_t u = cursor; u < p.start; ++u) {
                        uchar ch = uchar(text[u]);
                        if (ch != ' ' && ch != '\t' && ch != '\r' && ch != '\n') { allWs = false; break; }
                    }
                    if (allWs) covBytes += (p.start - cursor);
                }
                cursor = max(cursor, p.end);
            }
        }
        wstring pTitle;
        if (parts && part < partCount) pTitle = oneLine(fromUTF8(parts[part].title));
        if (pTitle.empty()) pTitle = L"第 " + to_wstring(fallbackEntries.size() + 1) + L" 节";
        fallbackEntries.push_back({std::move(pTitle), first, 0});
        if (part < tocByPart.size()) {
            exr_error err{};
            for (auto k : tocByPart[part]) {
                auto &item = tocItems[k];
                if (!item.fragment.empty()) {
                    const auto anchor = newImageTargets.find({part, item.fragment});
                    if (anchor != newImageTargets.end()) {
                        newChapters[k] = {item.title, anchor->second, item.depth};
                        continue;
                    }
                }
                if (initial && item.offset == SIZE_MAX && !item.fragment.empty()) {
                    exr_location loc{};
                    if (exr_document_locate(document.get(), item.fragment.c_str(), &loc, &err) == EXR_OK &&
                        loc.state == EXR_LINK_FOUND) {
                        item.offset = loc.offset;
                    } else {
                        item.offset = 0;
                    }
                }
                size_t at = (item.offset != SIZE_MAX && item.offset < bytes) ? item.offset : 0;
                size_t local = 0;
                // Chapter links include a leading frontispiece. A named text
                // target at byte zero can legitimately belong to a later page.
                const bool locate = bytes && (at || !item.fragment.empty());
                if (locate && layout) local = exr_layout_page_at(layout.get(), at);
                else if (locate) {
                    const auto *after = std::upper_bound(list, list + count, at,
                        [](size_t offset, const exr_page &p) { return offset < p.start; });
                    if (after != list) local = size_t(after - list - 1);
                }
                if (local >= count) local = 0;
                newChapters[k] = {item.title, first + int(local), item.depth};
            }
        }
    }
    if (newSpans.empty()) { restore(); return EXR_FORMAT; }

    vector<Chapter> resolvedChapters;
    resolvedChapters.reserve(newChapters.size());
    for (auto &c : newChapters) {
        if (c.page >= 0 && !c.title.empty()) resolvedChapters.push_back(std::move(c));
    }
    if (resolvedChapters.empty()) resolvedChapters = std::move(fallbackEntries);

    pages.swap(newSpans);
    imageTargets.swap(newImageTargets);
    book.pages.swap(newPages);
    book.chapters.swap(resolvedChapters);
    book.partBytes.swap(newPartBytes);
    book.flowParams = params;
    book.rtl = originalRTL || params.style.verticalRL;
    book.sourceTextBytes = srcBytes;
    book.coveredTextBytes = covBytes;
    return cancelled(control) ? EXR_CANCELLED : EXR_OK;
}

exr_status FlowDocument::open(Book &book, const shared_ptr<exr_font> &fallback, const exr_source &source,
                              const vector<uchar> &data, const FlowParams &initial) {
    exr_error err{};
    exr_publication *raw = nullptr;
    size_t n = 0, tocCount = 0;
    exr_part single{};
    const exr_part *parts = nullptr;
    exr_status status = EXR_OK;
    if (book.kind == EXR_EPUB || book.kind == EXR_MOBI || book.kind == EXR_FB2) {
        status = book.kind == EXR_EPUB ? exr_publication_open_source(&source, &raw, &err)
            : exr_publication_open_memory(book.kind, data.data(), data.size(), &raw, &err);
        if (status != EXR_OK) return status;
        publication.reset(raw);
        book.title = oneLine(fromUTF8(exr_publication_title(raw)));
        originalRTL = exr_publication_page_progression(raw) == EXR_DIRECTION_RTL;
        parts = exr_publication_parts(raw, &n);
    } else {
        exr_document *doc = nullptr;
        status = exr_document_open_memory(book.kind, data.data(), data.size(), &doc, &err);
        if (status != EXR_OK) return status;
        document.reset(doc);
        single.in_reading_order = 1;
        single.title = exr_document_title(doc);
        book.title = oneLine(fromUTF8(single.title));
        originalRTL = exr_document_page_progression(doc) == EXR_DIRECTION_RTL;
        n = 1;
        parts = &single;
    }
    if (book.title.empty()) book.title = shortTitle(book.path);
    if (!parts || !n) return EXR_FORMAT;
    if (n > 100000) return EXR_LIMIT;

    readingParts.clear();
    for (size_t part = 0; part < n; ++part) {
        if (parts[part].in_reading_order) readingParts.push_back(part);
    }
    if (readingParts.empty()) return EXR_FORMAT;

    const exr_toc_entry *toc = nullptr;
    if (!raw || exr_publication_toc(raw, &toc, &tocCount, &err) != EXR_OK || !toc) tocCount = 0;
    if (tocCount > 100000) return EXR_LIMIT;
    tocItems.clear();
    tocItems.reserve(tocCount);
    for (size_t k = 0; k < tocCount; ++k) {
        const auto &item = toc[k];
        if (item.target.part >= n) continue;
        TocItem t;
        t.part = item.target.part;
        t.offset = item.target.offset;
        if (item.target.fragment && *item.target.fragment) t.fragment = item.target.fragment;
        t.title = oneLine(fromUTF8(item.title));
        t.depth = int(min<size_t>(item.level ? item.level - 1 : 0, 10));
        tocItems.push_back(std::move(t));
    }
    return paginate(book, initial, fallback, source.control, true);
}

bool FlowDocument::recolor(const FlowParams &nextParams) {
    if (!params.sameLayout(nextParams)) return false;
    params.style.theme = nextParams.style.theme;
    params.style.customBg = nextParams.style.customBg;
    params.style.customInk = nextParams.style.customInk;
    params.style.mode = nextParams.style.mode;
    params.style.perBook = nextParams.style.perBook;
    userCss = params.style.buildUserCSS();
    // Invalidate current chapter layout/surface so next render picks up new ink/bg immediately.
    layout.reset();
    pager.reset();
    loaded = SIZE_MAX;
    rendered = -1;
    exr_bitmap_free(&surface);
    surface = {};
    return true;
}

exr_status FlowDocument::relayout(Book &book, const shared_ptr<exr_font> &nextFont, const FlowParams &nextParams,
                                  TextPos anchor, exr_control ctrl, int &outPage, float &outFrac,
                                  vector<FlowBookmark> &bookmarks) {
    exr_status status = paginate(book, nextParams, nextFont, ctrl, false);
    if (status != EXR_OK) return status;
    outPage = pageForPos(anchor);
    if (outPage >= 0 && size_t(outPage) < pages.size()) {
        const auto &sp = pages[outPage];
        if (anchor.part == int(sp.chapter) && sp.end > sp.start && anchor.offset > sp.start) {
            outFrac = clamp(float(anchor.offset - sp.start) / float(sp.end - sp.start), 0.f, .98f);
        } else {
            outFrac = 0.f;
        }
    } else {
        outPage = 0;
        outFrac = 0.f;
    }
    for (auto &bm : bookmarks) {
        bm.page = pageForPos(bm.pos);
        if (bm.label.empty()) bm.label = snippetAt(bm.pos);
    }
    return EXR_OK;
}

TextPos FlowDocument::posForPage(int page, float yFrac) const {
    if (pages.empty()) return {};
    int idx = clamp(page, 0, int(pages.size()) - 1);
    const auto &sp = pages[idx];
    size_t off = sp.start;
    if (yFrac > 0.02f && sp.end > sp.start) {
        auto it = textCache.find(sp.chapter);
        size_t delta = size_t(double(sp.end - sp.start) * clamp(yFrac, 0.f, .98f));
        off = min(sp.end - 1, sp.start + delta);
        if (it != textCache.end()) off = snapUtf8Start(it->second, off);
    }
    return {int(sp.chapter), off, sp.image};
}

int FlowDocument::pageForPos(TextPos pos, bool partStart) const {
    if (pages.empty()) return 0;
    if (!pos.valid()) return 0;
    int firstInPart = -1, lastInPart = -1, emptyMatch = -1;
    for (size_t i = 0; i < pages.size(); ++i) {
        const auto &sp = pages[i];
        if (int(sp.chapter) == pos.part) {
            if (partStart) return int(i);
            if (firstInPart < 0) firstInPart = int(i);
            lastInPart = int(i);
            if (!pos.matches(int(sp.chapter), sp.start, sp.end, sp.image, sp.otherImages)) continue;
            // An image-only page can share its byte offset with the next
            // paragraph. A plain text anchor belongs to the paragraph.
            if (pos.image || sp.start < sp.end) return int(i);
            if (emptyMatch < 0) emptyMatch = int(i);
        } else if (int(sp.chapter) > pos.part && firstInPart < 0) {
            return int(i);
        }
    }
    if (emptyMatch >= 0) return emptyMatch;
    if (lastInPart >= 0) return lastInPart;
    return 0;
}

wstring FlowDocument::snippetFromText(size_t part, size_t offset) const {
    auto it = textCache.find(part);
    if (it == textCache.end() || it->second.empty()) return {};
    size_t start = snapUtf8Start(it->second, min(offset, it->second.size()));
    size_t len = min<size_t>(120, it->second.size() - start);
    while (len > 0 && (uchar(it->second[start + len]) & 0xc0u) == 0x80u && start + len < it->second.size())
        --len;
    wstring raw = fromUTF8(it->second.data() + start, len);
    return oneLine(std::move(raw), 26);
}

wstring FlowDocument::snippetAt(TextPos pos) const {
    if (!pos.valid()) return {};
    return snippetFromText(size_t(pos.part), pos.offset);
}

size_t FlowDocument::totalTextBytes() const {
    size_t sum = 0;
    for (const auto &[k, v] : textCache) { (void)k; sum += v.size(); }
    return sum;
}

size_t FlowDocument::coveredTextBytes() const {
    size_t sum = 0;
    size_t prevPart = SIZE_MAX, prevEnd = 0;
    for (const auto &sp : pages) {
        if (sp.chapter != prevPart) { prevPart = sp.chapter; prevEnd = 0; }
        size_t lo = max(sp.start, prevEnd);
        if (sp.end > lo) sum += (sp.end - lo);
        prevEnd = max(prevEnd, sp.end);
    }
    return sum;
}

exr_status FlowDocument::render(const Key &key, Pixels &out, exr_control ctrl) {
    if (key.width <= 0 || key.w <= 0 || key.h <= 0 || key.x < 0 || key.y < 0 ||
        size_t(key.w) * key.h > 32u * 1024u * 1024u)
        return EXR_LIMIT;
    if (key.page < 0 || size_t(key.page) >= pages.size()) return EXR_ARGUMENT;
    const auto &span = pages[key.page];
    auto tc = params.style.colors();
    const uint32_t bgRgba = (tc.bg << 8) | 0xffu;
    const uchar bgB = uchar(tc.bg & 255u);
    const uchar bgG = uchar((tc.bg >> 8) & 255u);
    const uchar bgR = uchar((tc.bg >> 16) & 255u);

    const exr_layout *view = nullptr;
    size_t local = 0;
    const bool plate = span.imageResource != SIZE_MAX;
    if (rendered != key.page || plate) {
        auto status = pageView(span, ctrl, view, local);
        if (status != EXR_OK) return status;
    }
    if (rendered != key.page) {
        exr_bitmap_free(&surface);
        surface = {};
        rendered = -1;
        if (!plate) {
            exr_error err{};
            auto status = exr_render_page_background(view, exr_layout_font(view),
                                                     local, 4, bgRgba, &ctrl, &surface, &err);
            if (status != EXR_OK) return status;
        }
        rendered = key.page;
    }

    // The layout owns the decoded picture. Borrow it for this tile only, using
    // the same page coordinates for full-size views, thumbnails and partial tiles.
    const auto *bitmap = plate ? exr_layout_image(view, span.imageResource) : &surface;
    if (!bitmap || !bitmap->pixels || bitmap->channels != 4 || !bitmap->width || !bitmap->height)
        return EXR_FORMAT;
    out.width = key.w;
    out.height = key.h;
    out.bytes.resize(size_t(key.w) * key.h * 4);
    const double pageW = max(1.0, double(params.pageW));
    const double pageH = max(1.0, double(params.pageH));
    const double outH = ceil(pageH * (double(key.width) / pageW));
    const double dipPerPxX = pageW / double(key.width);
    const double dipPerPxY = pageH / max(1.0, outH);
    double contentW = max(1.0, pageW - 2.0 * effH);
    double contentH = max(1.0, pageH - 2.0 * effV);
    double left = effH, top = effV;
    const double srfW = bitmap->width, srfH = bitmap->height;
    if (plate) {
        const double fit = min(contentW / srfW, contentH / srfH);
        contentW = fit * srfW;
        contentH = fit * srfH;
        left = (pageW - contentW) * .5;
        top = (pageH - contentH) * .5;
    }
    const uchar background[] = {bgR, bgG, bgB};
    auto sample = [&](const uchar *rgba, unsigned channel) {
        if (!plate || rgba[3] == 255) return double(rgba[channel]);
        return (rgba[channel] * rgba[3] + background[channel] * (255 - rgba[3])) / 255.;
    };

    for (int y = 0; y < key.h; ++y) {
        if (cancelled(ctrl)) return EXR_CANCELLED;
        auto dst = out.bytes.data() + size_t(y) * key.w * 4;
        double py = (double(key.y) + y + .5) * dipPerPxY;
        if (py < top || py >= top + contentH) {
            for (int x = 0; x < key.w; ++x) {
                dst[0] = bgB; dst[1] = bgG; dst[2] = bgR; dst[3] = 255;
                dst += 4;
            }
            continue;
        }
        double v = clamp(((py - top) / contentH) * srfH - .5, 0., srfH - 1.);
        unsigned iy = unsigned(v);
        double fy = v - iy;
        auto r0 = bitmap->pixels + size_t(iy) * bitmap->stride;
        auto r1 = iy + 1 < bitmap->height ? r0 + bitmap->stride : r0;
        for (int x = 0; x < key.w; ++x) {
            double px = (double(key.x) + x + .5) * dipPerPxX;
            if (px < left || px >= left + contentW) {
                dst[0] = bgB; dst[1] = bgG; dst[2] = bgR; dst[3] = 255;
                dst += 4;
                continue;
            }
            double u = clamp(((px - left) / contentW) * srfW - .5, 0., srfW - 1.);
            unsigned ix = unsigned(u), a = ix * 4, b = ix + 1 < bitmap->width ? a + 4 : a;
            double fx = u - ix;
            for (unsigned c = 0; c < 3; ++c) {
                double upper = sample(r0 + a, c) * (1 - fx) + sample(r0 + b, c) * fx;
                double lower = sample(r1 + a, c) * (1 - fx) + sample(r1 + b, c) * fx;
                dst[2 - c] = uchar(clamp(upper * (1 - fy) + lower * fy + .5, 0., 255.));
            }
            dst[3] = 255;
            dst += 4;
        }
    }
    return EXR_OK;
}

exr_status FlowDocument::extract(int index, PageText &out, exr_control ctrl, bool geometry) {
    if (index < 0 || size_t(index) >= pages.size()) return EXR_ARGUMENT;
    const auto &span = pages[index];
    if (cancelled(ctrl)) return EXR_CANCELLED;
    if (span.end - span.start > 16u * 1024u * 1024u) return EXR_LIMIT;
    auto it = textCache.find(span.chapter);
    if (geometry || it == textCache.end()) {
        auto status = select(span.chapter, ctrl);
        if (status != EXR_OK) return status;
    }
    size_t bytes = 0;
    const char *text = nullptr;
    if (it == textCache.end()) text = exr_document_text(document.get(), &bytes);
    else { text = it->second.data(); bytes = it->second.size(); }
    if (span.end > bytes || (bytes && !text)) return EXR_FORMAT;
    out.separatorAfter.clear();
    if (geometry && size_t(index + 1) < pages.size()) {
        const auto &next = pages[index + 1];
        if (next.chapter == span.chapter && next.start > span.end && next.start <= bytes &&
            next.start - span.start <= 16u * 1024u * 1024u) {
            // Never bring hidden or otherwise unpainted text into a selection.
            const std::string_view gap(text + span.end, next.start - span.end);
            if (gap.find_first_not_of(" \t\r\n") == std::string_view::npos)
                out.separatorAfter = fromUTF8(gap.data(), gap.size());
        }
    }
    if (span.start == span.end) {
        // Standalone plates have no links. An ordinary image-only page can
        // have clickable boxes even when there is no text to extract.
        if (!geometry || span.imageResource != SIZE_MAX) return EXR_OK;
        bytes = 0;
    } else {
        text += span.start;
        bytes = span.end - span.start;
        out.plain = fromUTF8(text, bytes);
    }
    if (!geometry) return EXR_OK;

    vector<int> offsets(bytes + 1);
    int units = 0;
    for (size_t i = 0; i < bytes; ++i) {
        offsets[i] = units;
        uchar ch = uchar(text[i]);
        if (ch >= 240) units += 2;
        else if ((ch & 192) != 128) ++units;
    }
    offsets[bytes] = units;
    if (units != int(out.plain.size())) return EXR_ENCODING;

    size_t count = 0, lineCount = 0, glyphCount = 0, nodeCount = 0;
    const exr_layout *view = nullptr;
    size_t local = 0;
    auto status = pageView(span, ctrl, view, local);
    if (status != EXR_OK) return status;
    auto list = exr_layout_pages(view, &count);
    auto lines = exr_layout_lines(view, &lineCount);
    auto glyphs = exr_layout_glyphs(view, &glyphCount);
    auto nodes = document ? exr_document_nodes(document.get(), &nodeCount) : nullptr;
    if (!list || local >= count) return EXR_FORMAT;
    auto &p = list[local];
    if (p.line_start > lineCount || p.line_count > lineCount - p.line_start) return EXR_FORMAT;

    const exr_part *parts = nullptr;
    size_t partCount = 0;
    const char *partPath = nullptr;
    if (publication) {
        parts = exr_publication_parts(publication.get(), &partCount);
        if (parts && span.chapter < partCount) partPath = parts[span.chapter].path;
    }

    auto findLinkNode = [&](size_t nodeIdx) -> size_t {
        if (!nodes || nodeIdx >= nodeCount) return SIZE_MAX;
        size_t cur = nodeIdx;
        while (cur < nodeCount) {
            if (nodes[cur].kind == EXR_NODE_LINK) return cur;
            if (nodes[cur].parent >= cur) break;
            cur = nodes[cur].parent;
        }
        return SIZE_MAX;
    };

    struct LinkInfo { bool resolved = false; int page = -1; wstring uri; };
    std::map<size_t, LinkInfo> linkCache;
    auto resolveLink = [&](size_t linkNode) -> const LinkInfo & {
        auto [itL, fresh] = linkCache.try_emplace(linkNode);
        if (!fresh) return itL->second;
        const char *href = exr_node_attribute(&nodes[linkNode], "href");
        if (!href || !*href) return itL->second;
        if (isHttpUri(href)) {
            itL->second = {true, -1, fromUTF8(href)};
            return itL->second;
        }
        if (publication && partPath) {
            char frag[2048]{};
            exr_target target{};
            exr_error err{};
            if (exr_publication_resolve_href(publication.get(), partPath, href, frag, &target, &err) == EXR_OK &&
                target.part < partCount) {
                size_t destOff = 0;
                if (target.fragment && *target.fragment) {
                    const auto anchor = imageTargets.find({target.part, target.fragment});
                    if (anchor != imageTargets.end()) {
                        itL->second = {true, anchor->second, {}};
                        return itL->second;
                    }
                    exr_location loc{};
                    if (exr_publication_locate(publication.get(), &target, &loc, &err) == EXR_OK &&
                        loc.state == EXR_LINK_FOUND) {
                        destOff = loc.offset;
                    }
                }
                int destPage = pageForPos({int(target.part), destOff}, !target.fragment || !*target.fragment);
                itL->second = {true, destPage, {}};
            }
        } else if (href[0] == '#' && document) {
            exr_location loc{};
            exr_error err{};
            if (exr_document_locate(document.get(), href + 1, &loc, &err) == EXR_OK &&
                loc.state == EXR_LINK_FOUND) {
                itL->second = {true, pageForPos({int(span.chapter), loc.offset}), {}};
            }
        }
        return itL->second;
    };

    const float invScale = 1.f / layoutScale;
    if (p.box_count) {
        size_t boxCount = 0;
        const auto *boxes = exr_layout_boxes(view, &boxCount);
        if (!boxes || p.box_start > boxCount || p.box_count > boxCount - p.box_start) return EXR_FORMAT;
        const auto area = makeConfig(ctrl).page;
        std::set<std::tuple<size_t, float, float, float, float>> regions;
        for (size_t i = p.box_start; i < p.box_start + p.box_count; ++i) {
            if (!(i % 1024) && cancelled(ctrl)) return EXR_CANCELLED;
            const auto &b = boxes[i];
            if (b.kind != EXR_BOX_IMAGE || b.page != local) continue;
            const auto node = findLinkNode(b.node);
            if (node == SIZE_MAX) continue;
            const float x0 = max(0.f, b.x), y0 = max(0.f, b.y);
            const float x1 = min(area.width, b.x + b.width), y1 = min(area.height, b.y + b.height);
            if (!(x1 > x0 && y1 > y0) || !regions.emplace(node, x0, y0, x1, y1).second) continue;
            const auto &info = resolveLink(node);
            if (!info.resolved || (info.page < 0 && info.uri.empty())) continue;
            const Rect r{effH + x0 * invScale, effV + y0 * invScale,
                         effH + x1 * invScale, effV + y1 * invScale};
            out.links.push_back({r, info.page, info.uri});
        }
    }
    for (size_t l = p.line_start; l < p.line_start + p.line_count; ++l) {
        if (cancelled(ctrl)) return EXR_CANCELLED;
        auto &line = lines[l];
        if (line.glyph_start > glyphCount || line.glyph_count > glyphCount - line.glyph_start) return EXR_FORMAT;
        size_t activeLinkNode = SIZE_MAX;
        Rect activeLinkRect{};
        bool hasLinkRect = false;
        auto flushLink = [&]() {
            if (!hasLinkRect || activeLinkNode == SIZE_MAX) return;
            const auto &info = resolveLink(activeLinkNode);
            if (info.resolved && (info.page >= 0 || !info.uri.empty())) {
                out.links.push_back({activeLinkRect, info.page, info.uri});
            }
            hasLinkRect = false;
            activeLinkNode = SIZE_MAX;
        };
        for (size_t j = line.glyph_start; j < line.glyph_start + line.glyph_count; ++j) {
            auto &g = glyphs[j];
            if (g.flags & EXR_GLYPH_HIDDEN) continue;
            size_t begin = g.cluster_end > g.cluster_start ? g.cluster_start : g.start;
            size_t end = g.cluster_end > g.cluster_start ? g.cluster_end : g.end;
            begin = sourceByte(begin);
            if (end && !textShifts.empty()) {
                // A collapsed space represents its complete source whitespace run.
                // Other clusters must not absorb whitespace removed after them.
                end = g.codepoint == ' ' ? sourceByte(end) : sourceByte(end - 1) + 1;
            }
            if (begin < span.start || end > span.end || begin >= end) continue;
            Glyph gl;
            gl.start = offsets[begin - span.start];
            gl.end = offsets[end - span.start];
            if (gl.end <= gl.start) continue;
            gl.flowFlags = g.flags;
            float left = g.x + g.offset_x + min(0.f, g.advance);
            auto r = box(
                effH + left * invScale,
                effV + (g.baseline - g.offset_y - g.size * .85f) * invScale,
                max(g.size * .2f, std::abs(g.advance)) * invScale,
                g.size * .95f * invScale
            );
            if (g.flags & EXR_GLYPH_VERTICAL) {
                // SDK lines are physical columns. Sideways and upright glyphs share
                // the same y pen. Bearings position ink, not the selection cell.
                r = box(effH + line.x * invScale,
                        effV + (g.baseline + min(0.f, g.advance)) * invScale,
                        line.width * invScale, max(.5f, std::abs(g.advance)) * invScale);
                if (!out.glyphs.empty() && out.glyphs.back().start == gl.start &&
                    out.glyphs.back().end == gl.end &&
                    (out.glyphs.back().flowFlags & EXR_GLYPH_VERTICAL)) {
                    auto &prev = out.glyphs.back();
                    r.t = min(prev.area.t, r.t);
                    r.b = max(prev.area.b, r.b);
                    gl.flowFlags |= prev.flowFlags;
                    out.glyphs.pop_back();
                }
            }
            gl.area = r;
            gl.points = {Point{r.l, r.t}, Point{r.r, r.t}, Point{r.r, r.b}, Point{r.l, r.b}};
            out.glyphs.push_back(gl);

            size_t ln = findLinkNode(g.node);
            if (ln != activeLinkNode) {
                flushLink();
                activeLinkNode = ln;
            }
            if (ln != SIZE_MAX) {
                if (!hasLinkRect) { activeLinkRect = r; hasLinkRect = true; }
                else {
                    activeLinkRect.l = min(activeLinkRect.l, r.l);
                    activeLinkRect.t = min(activeLinkRect.t, r.t);
                    activeLinkRect.r = max(activeLinkRect.r, r.r);
                    activeLinkRect.b = max(activeLinkRect.b, r.b);
                }
            }
        }
        flushLink();
    }
    // Selection compares glyph indices in source order. Embedded bidirectional
    // runs can paint in reverse order in either writing mode. Keep their
    // original rectangles and the order within each source cluster.
    const auto bySource = [](const Glyph &a, const Glyph &b) { return a.start < b.start; };
    if (!std::is_sorted(out.glyphs.begin(), out.glyphs.end(), bySource))
        std::stable_sort(out.glyphs.begin(), out.glyphs.end(), bySource);
    return EXR_OK;
}
} // namespace desk
