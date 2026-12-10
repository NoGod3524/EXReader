/* SPDX-License-Identifier: MIT */
#include "engine.h"

#include <math.h>
#include <psapi.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <wchar.h>

#define IR_SURFACE_PIXELS 5000000.0
#define IR_SURFACE_EDGE 3200.0
#define IR_REFLOW_WIDTH 680.0
#define IR_REFLOW_HEIGHT 880.0

typedef struct {
    size_t id, scanned, count;
} Part;

typedef struct {
    size_t part, used;
    exr_pager *pager;
} Pager;

struct IrBook {
    char *path;
    exr_format format;
    exr_fixed_document *fixed;
    exr_document *document;
    exr_publication *publication;
    const exr_toc_entry *toc;
    size_t toc_count;
    exr_font *font;
    const exr_control *control;
    Part *parts;
    size_t part_count, fixed_count, count_part, clock;
    Pager pagers[3];
    int reflow_width, reflow_height;
    double open_ms;
    IrView view;
};

static exr_status error_with(exr_error *error, exr_status code, const char *message)
{
    if (error) {
        error->code = code;
        snprintf(error->message, sizeof(error->message), "%s", message);
    }
    return code;
}

double ir_now(void)
{
    LARGE_INTEGER counter, frequency;
    QueryPerformanceCounter(&counter);
    QueryPerformanceFrequency(&frequency);
    return 1000.0 * (double)counter.QuadPart / (double)frequency.QuadPart;
}

double ir_peak_mib(void)
{
    PROCESS_MEMORY_COUNTERS counters = {0};
    counters.cb = sizeof(counters);
    return GetProcessMemoryInfo(GetCurrentProcess(), &counters, sizeof(counters))
        ? (double)counters.PeakWorkingSetSize / (1024 * 1024) : 0;
}

char *ir_utf8(const wchar_t *wide)
{
    int size = WideCharToMultiByte(CP_UTF8, WC_ERR_INVALID_CHARS, wide, -1, NULL, 0, NULL, NULL);
    char *utf8 = size ? malloc((size_t)size) : NULL;
    if (utf8 && !WideCharToMultiByte(CP_UTF8, WC_ERR_INVALID_CHARS, wide, -1, utf8, size, NULL, NULL)) {
        free(utf8);
        utf8 = NULL;
    }
    return utf8;
}

wchar_t *ir_wide(const char *utf8, size_t length)
{
    if (length > INT_MAX) return NULL;
    if (!length) return calloc(1, sizeof(wchar_t));
    int size = MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, utf8, (int)length, NULL, 0);
    wchar_t *wide = size ? calloc((size_t)size + 1, sizeof(wchar_t)) : NULL;
    if (wide && !MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, utf8, (int)length, wide, size)) {
        free(wide);
        wide = NULL;
    }
    return wide;
}

const wchar_t *ir_format_name(exr_format format)
{
    switch (format) {
    case EXR_PDF: return L"PDF";
    case EXR_CBZ: return L"CBZ";
    case EXR_EPUB: return L"EPUB";
    case EXR_TXT: return L"TXT";
    case EXR_HTML: return L"HTML";
    case EXR_DOCX: return L"DOCX";
    default: return L"Document";
    }
}

/* Map Windows' fonts only on the first document. EXReader copies the selected
   faces, so the mappings can be released immediately. */
exr_status ir_font(int reflow, exr_font **out, exr_error *error)
{
    static const wchar_t *const names[] = {
        L"arial.ttf", L"arialbd.ttf", L"ariali.ttf", L"arialbi.ttf",
        L"segoeui.ttf", L"simsun.ttc", L"seguisym.ttf"
    };
    wchar_t windows[MAX_PATH], path[MAX_PATH + 32];
    exr_font_input inputs[ARRAYSIZE(names)] = {0};
    size_t count = 0;
    UINT length = GetWindowsDirectoryW(windows, ARRAYSIZE(windows));
    if (!length || length >= ARRAYSIZE(windows))
        return error_with(error, EXR_FONT, "Windows font directory is unavailable.");

    for (size_t i = 0; i < ARRAYSIZE(names); ++i) {
        if (i >= 5 && !reflow) break;
        if (i == 4 && count) continue;
        swprintf(path, ARRAYSIZE(path), L"%ls\\Fonts\\%ls", windows, names[i]);
        HANDLE file = CreateFileW(path, GENERIC_READ, FILE_SHARE_READ, NULL, OPEN_EXISTING, 0, NULL);
        if (file == INVALID_HANDLE_VALUE) continue;
        LARGE_INTEGER size;
        HANDLE mapping = GetFileSizeEx(file, &size) && size.QuadPart > 0 &&
            size.QuadPart <= 32 * 1024 * 1024 ? CreateFileMappingW(file, NULL, PAGE_READONLY, 0, 0, NULL) : NULL;
        CloseHandle(file);
        if (!mapping) continue;
        const void *bytes = MapViewOfFile(mapping, FILE_MAP_READ, 0, 0, 0);
        CloseHandle(mapping);
        if (bytes) inputs[count++] = (exr_font_input){bytes, (size_t)size.QuadPart, 0};
    }
    exr_status status = count ? exr_font_create(inputs, count, out, error)
        : error_with(error, EXR_FONT, "No usable Windows reading font was found.");
    for (size_t i = 0; i < count; ++i) UnmapViewOfFile(inputs[i].data);
    return status;
}

static exr_format path_format(const wchar_t *path)
{
    const wchar_t *extension = wcsrchr(path, L'.');
    if (!extension) return EXR_CUSTOM;
    if (!_wcsicmp(extension, L".pdf")) return EXR_PDF;
    if (!_wcsicmp(extension, L".cbz")) return EXR_CBZ;
    if (!_wcsicmp(extension, L".epub")) return EXR_EPUB;
    if (!_wcsicmp(extension, L".docx")) return EXR_DOCX;
    if (!_wcsicmp(extension, L".txt")) return EXR_TXT;
    if (!_wcsicmp(extension, L".html") || !_wcsicmp(extension, L".htm") ||
        !_wcsicmp(extension, L".xhtml")) return EXR_HTML;
    return EXR_CUSTOM;
}

int ir_reflow_path(const wchar_t *path)
{
    exr_format format = path_format(path);
    return format != EXR_PDF && format != EXR_CBZ;
}

exr_status ir_open(const wchar_t *path, exr_font *font, const exr_control *control,
                   IrBook **out, exr_error *error)
{
    double start = ir_now();
    *out = NULL;
    exr_format format = path_format(path);
    if (format == EXR_CUSTOM)
        return error_with(error, EXR_UNSUPPORTED, "Choose a PDF, EPUB, TXT, HTML, CBZ or DOCX file.");
    IrBook *book = calloc(1, sizeof(*book));
    if (!book) return error_with(error, EXR_MEMORY, "Document allocation failed.");
    book->path = ir_utf8(path);
    book->format = format;
    book->font = font;
    book->control = control;
    exr_status status;
    if (!book->path) {
        status = error_with(error, EXR_ENCODING, "The document path could not be read.");
    } else if (format == EXR_PDF || format == EXR_CBZ) {
        exr_fixed_open_options options = {0};
        options.struct_size = sizeof(options);
        options.fallback_font = font;
        if (control) options.control = *control;
        status = exr_fixed_open(book->path, &options, &book->fixed, error);
        if (status == EXR_OK) exr_fixed_pages(book->fixed, &book->fixed_count);
    } else if (format == EXR_EPUB) {
        status = exr_publication_open(book->path, &book->publication, error);
    } else {
        status = exr_document_open(book->path, &book->document, error);
        if (status == EXR_OK) book->format = exr_document_format(book->document);
    }
    if (status == EXR_OK && !book->fixed) {
        size_t count = 1;
        const exr_part *parts = book->publication ? exr_publication_parts(book->publication, &count) : NULL;
        book->parts = calloc(count, sizeof(*book->parts));
        if (!book->parts && count) status = error_with(error, EXR_MEMORY, "Reading order allocation failed.");
        for (size_t i = 0; status == EXR_OK && i < count; ++i) {
            if (!parts || parts[i].in_reading_order)
                book->parts[book->part_count++] = (Part){i, 0, SIZE_MAX};
        }
    }
    if (status == EXR_OK && !book->fixed_count && !book->part_count)
        status = error_with(error, EXR_FORMAT, "The document has no pages in reading order.");
    if (status == EXR_OK) {
        book->open_ms = ir_now() - start;
        *out = book;
    } else {
        ir_close(book);
    }
    return status;
}

void ir_close(IrBook *book)
{
    if (!book) return;
    for (size_t i = 0; i < ARRAYSIZE(book->pagers); ++i) exr_pager_free(book->pagers[i].pager);
    exr_fixed_free(book->fixed);
    exr_document_free(book->document);
    exr_publication_free(book->publication);
    free(book->parts);
    free(book->path);
    free(book);
}

int ir_same_view(IrView a, IrView b)
{
    return a.width == b.width && a.height == b.height && a.dpi == b.dpi &&
        a.percent == b.percent && a.theme == b.theme && a.zoom == b.zoom;
}

double ir_scale(IrView view, exr_format format, double width, double height)
{
    double actual = view.dpi / (format == EXR_PDF ? 72.0 : 96.0);
    if (view.zoom == IR_ACTUAL) return actual;
    if (view.zoom == IR_CUSTOM) return actual * view.percent / 100.0;
    double available_width = fmax(1, view.width - 40.0 * view.dpi / 96.0);
    double available_height = fmax(1, view.height - 40.0 * view.dpi / 96.0);
    if (view.zoom == IR_FIT_WIDTH) return available_width / width;
    return fmin(available_width / width, available_height / height);
}

static double raster_scale(double scale, double width, double height)
{
    return fmin(scale, fmin(IR_SURFACE_EDGE / fmax(width, height),
        sqrt(IR_SURFACE_PIXELS / width / height)));
}

void ir_set_view(IrBook *book, IrView view)
{
    IrTheme previous = book->view.theme;
    book->view = view;
    if (book->fixed) return;
    double scale = raster_scale(ir_scale(view, book->format, IR_REFLOW_WIDTH, IR_REFLOW_HEIGHT),
        IR_REFLOW_WIDTH, IR_REFLOW_HEIGHT);
    scale = fmax(0.35, scale);
    int width = (int)round(IR_REFLOW_WIDTH * scale);
    int height = (int)round(IR_REFLOW_HEIGHT * scale);
    int resized = width != book->reflow_width || height != book->reflow_height;
    if (!resized && previous == view.theme) return;
    book->reflow_width = width;
    book->reflow_height = height;
    for (size_t i = 0; i < ARRAYSIZE(book->pagers); ++i) {
        exr_pager_free(book->pagers[i].pager);
        book->pagers[i] = (Pager){0};
    }
    if (!resized) return;
    for (size_t i = 0; i < book->part_count; ++i) {
        book->parts[i].scanned = 0;
        book->parts[i].count = SIZE_MAX;
    }
    book->count_part = 0;
}

static exr_status get_pager(IrBook *book, size_t part, exr_pager **out, exr_error *error)
{
    Pager *slot = &book->pagers[0];
    for (size_t i = 0; i < ARRAYSIZE(book->pagers); ++i) {
        Pager *candidate = &book->pagers[i];
        if (candidate->pager && candidate->part == part) {
            candidate->used = ++book->clock;
            *out = candidate->pager;
            return EXR_OK;
        }
        if (candidate->used < slot->used) slot = candidate;
    }
    if (!book->font) return error_with(error, EXR_FONT, "A reading font is required.");
    float scale = (float)(book->reflow_width / IR_REFLOW_WIDTH);
    exr_layout_config config = exr_layout_config_defaults();
    config.page = (exr_layout_options){(float)book->reflow_width, (float)book->reflow_height,
        50 * scale, 21 * scale, 1.5f, 8 * scale};
    if (book->control) config.control = *book->control;
    if (book->view.theme == IR_DARK)
        config.user_css = "* { color: #e5e2dc !important; } html, body { background-color: #222427 !important; }";
    else if (book->view.theme == IR_SEPIA)
        config.user_css = "html, body { color: #3e3024 !important; background-color: #f4e9d0 !important; }";
    exr_pager *pager = NULL;
    exr_status status = book->publication
        ? exr_publication_pager_create(book->publication, book->parts[part].id,
            book->font, &config, NULL, &pager, error)
        : exr_pager_create(book->document, book->font, &config, &pager, error);
    if (status == EXR_OK) status = exr_pager_set_cache(pager, 3, 16 * 1024 * 1024, error);
    if (status != EXR_OK) {
        exr_pager_free(pager);
        return status;
    }
    exr_pager_free(slot->pager);
    *slot = (Pager){part, ++book->clock, pager};
    *out = pager;
    return EXR_OK;
}

/* The pager's borrowed-page API reports past-EOF as an argument error. A NULL
   layout with EXR_OK is the reader-side EOF convention. */
static exr_status get_page(IrBook *book, size_t part, size_t page,
                           const exr_layout **out, exr_error *error)
{
    *out = NULL;
    Part *info = &book->parts[part];
    if (page >= info->count) return EXR_OK;
    exr_pager *pager;
    exr_status status = get_pager(book, part, &pager, error);
    if (status != EXR_OK) return status;
    exr_error local = {0};
    status = exr_pager_get(pager, page, out, &local);
    if (status == EXR_ARGUMENT && !strcmp(local.message, "Page index is outside the document")) {
        if (page == info->scanned) info->count = page;
        return EXR_OK;
    }
    if (status == EXR_OK && page >= info->scanned) info->scanned = page + 1;
    if (status != EXR_OK && error) *error = local;
    return status;
}

static exr_status count_part(IrBook *book, size_t part, exr_error *error)
{
    const exr_layout *layout;
    return get_page(book, part, book->parts[part].scanned, &layout, error);
}

exr_status ir_count_step(IrBook *book, int *done, exr_error *error)
{
    while (book->count_part < book->part_count && book->parts[book->count_part].count != SIZE_MAX)
        ++book->count_part;
    *done = book->count_part == book->part_count;
    return *done ? EXR_OK : count_part(book, book->count_part, error);
}

void ir_numbers(const IrBook *book, IrPosition position, size_t *number, size_t *total)
{
    if (book->fixed) {
        *number = position.page + 1;
        *total = book->fixed_count;
        return;
    }
    *number = 0;
    *total = 0;
    size_t prefix = 0;
    for (size_t i = 0; i < book->part_count; ++i) {
        if (i == position.part) *number = prefix + position.page + 1;
        if (book->parts[i].count == SIZE_MAX) return;
        prefix += book->parts[i].count;
    }
    *total = prefix;
}

static exr_status locate_offset(IrBook *book, size_t part, size_t offset, size_t *page, exr_error *error)
{
    const exr_layout *layout;
    *page = 0;
    exr_status status = get_page(book, part, 0, &layout, error);
    if (status != EXR_OK || !layout || offset < exr_layout_pages(layout, NULL)->end) return status;
    size_t lo = 0, hi = 1;
    for (;;) {
        status = get_page(book, part, hi, &layout, error);
        if (status != EXR_OK) return status;
        if (!layout || offset < exr_layout_pages(layout, NULL)->end) break;
        lo = hi;
        hi *= 2;
    }
    while (hi - lo > 1) {
        size_t mid = lo + (hi - lo) / 2;
        status = get_page(book, part, mid, &layout, error);
        if (status != EXR_OK) return status;
        if (!layout || offset < exr_layout_pages(layout, NULL)->end) hi = mid;
        else lo = mid;
    }
    status = get_page(book, part, hi, &layout, error);
    *page = layout ? hi : lo;
    return status;
}

static exr_status page_by_number(IrBook *book, size_t target, IrPosition *position, exr_error *error)
{
    for (size_t part = 0; part < book->part_count; ++part) {
        Part *info = &book->parts[part];
        while (info->count == SIZE_MAX && info->scanned <= target) {
            exr_status status = count_part(book, part, error);
            if (status != EXR_OK) return status;
        }
        if (target < info->count) {
            *position = (IrPosition){part, target, 0};
            return EXR_OK;
        }
        target -= info->count;
    }
    return error_with(error, EXR_ARGUMENT, "Page number is outside the document.");
}

exr_status ir_go(IrBook *book, IrMove move, IrPosition base, size_t target,
                 IrPosition *position, exr_error *error)
{
    *position = base;
    if (book->fixed) {
        size_t page = base.page < book->fixed_count ? base.page : book->fixed_count - 1;
        if (move == IR_FIRST) page = 0;
        if (move == IR_LAST) page = book->fixed_count - 1;
        if (move == IR_NEXT && page + 1 < book->fixed_count) ++page;
        if (move == IR_PREVIOUS && page) --page;
        if (move == IR_NUMBER || move == IR_OUTLINE) {
            if (target >= book->fixed_count)
                return error_with(error, EXR_ARGUMENT, "Page number is outside the document.");
            page = target;
        }
        *position = (IrPosition){0, page, page};
        return EXR_OK;
    }
    if (move == IR_NUMBER) return page_by_number(book, target, position, error);
    exr_status status = EXR_OK;
    const exr_layout *layout;
    size_t part = base.part < book->part_count ? base.part : 0;
    size_t page = base.page;
    if (move == IR_OUTLINE) {
        size_t offset = target;
        if (book->publication) {
            if (target >= book->toc_count)
                return error_with(error, EXR_ARGUMENT, "This outline entry is unavailable.");
            exr_location location;
            status = exr_publication_locate(book->publication, &book->toc[target].target, &location, error);
            if (status != EXR_OK) return status;
            for (part = 0; part < book->part_count && book->parts[part].id != location.part; ++part) {}
            if (part == book->part_count)
                return error_with(error, EXR_UNSUPPORTED, "This outline entry is outside the reading order.");
            offset = location.offset;
        }
        page = 0;
        if (offset) status = locate_offset(book, part, offset, &page, error);
    } else if (move == IR_FIRST) {
        part = page = 0;
    } else if (move == IR_NEXT) {
        status = get_page(book, part, page + 1, &layout, error);
        if (status != EXR_OK) return status;
        if (layout) ++page;
        else if (part + 1 < book->part_count) { ++part; page = 0; }
    } else if (move == IR_TEXT) {
        status = locate_offset(book, part, base.offset, &page, error);
    } else if (move == IR_POSITION) {
        status = get_page(book, part, page, &layout, error);
        if (status == EXR_OK) {
            const exr_page *current = layout ? exr_layout_pages(layout, NULL) : NULL;
            if (!current || base.offset < current->start ||
                (base.offset >= current->end && base.offset != current->start))
                status = locate_offset(book, part, base.offset, &page, error);
        }
    } else if (move == IR_PREVIOUS && page) {
        --page;
    } else if (move == IR_LAST || (move == IR_PREVIOUS && part)) {
        part = move == IR_LAST ? book->part_count - 1 : part - 1;
        while (book->parts[part].count == SIZE_MAX) {
            status = count_part(book, part, error);
            if (status != EXR_OK) return status;
        }
        page = book->parts[part].count ? book->parts[part].count - 1 : 0;
    }
    *position = (IrPosition){part, page, 0};
    return status;
}

static int cancelled(const exr_control *control)
{
    return control && control->cancelled && control->cancelled(control->context);
}

static exr_status pixels_for_win32(IrFrame *frame, int fixed, const exr_control *control)
{
    exr_bitmap *bitmap = &frame->pixels;
    if (bitmap->channels != 4 || bitmap->stride != bitmap->width * 4) return EXR_FORMAT;
    IrTheme theme = fixed ? frame->view.theme : IR_LIGHT;
    for (uint32_t y = 0; y < bitmap->height; ++y) {
        if (!(y % 32) && cancelled(control)) return EXR_CANCELLED;
        unsigned char *pixel = bitmap->pixels + (size_t)y * bitmap->stride;
        for (uint32_t x = 0; x < bitmap->width; ++x, pixel += 4) {
            unsigned r = pixel[0], g = pixel[1], b = pixel[2];
            if (theme == IR_SEPIA) {
                r = 12 + r * 232 / 255;
                g = 9 + g * 224 / 255;
                b = 5 + b * 203 / 255;
            } else if (theme == IR_DARK) {
                unsigned luma = (77 * r + 150 * g + 29 * b) >> 8;
                unsigned inverted = 231 - 197 * luma / 255;
                unsigned max = r > g ? r : g, min = r < g ? r : g;
                if (b > max) max = b;
                if (b < min) min = b;
                unsigned color = max - min;
                if (color > 100) color = 100;
                unsigned gray = (100 - color) * inverted;
                r = (gray + color * (18 + r * 165 / 255)) / 100;
                g = (gray + color * (18 + g * 165 / 255)) / 100;
                b = (gray + color * (18 + b * 165 / 255)) / 100;
            }
            pixel[0] = (unsigned char)b;
            pixel[1] = (unsigned char)g;
            pixel[2] = (unsigned char)r;
            pixel[3] = 0;
        }
    }
    return EXR_OK;
}

static exr_status fixed_marks(IrBook *book, IrFrame *frame, const IrHit *hit,
                              exr_viewport view, exr_error *error)
{
    if (!hit || hit->page != frame->position.page) return EXR_OK;
    exr_fixed_text *text = NULL;
    exr_text_region *regions = NULL;
    size_t count = 0;
    exr_status status = exr_fixed_load_text(book->fixed, hit->page, book->control, &text, error);
    if (status == EXR_OK)
        status = exr_fixed_text_select(text, hit->start, hit->end, book->control, &regions, &count, error);
    if (status == EXR_OK && count) {
        frame->marks = calloc(count, sizeof(*frame->marks));
        if (!frame->marks) status = EXR_MEMORY;
    }
    for (size_t i = 0; status == EXR_OK && i < count; ++i) {
        double left = INFINITY, top = INFINITY, right = -INFINITY, bottom = -INFINITY;
        for (size_t j = 0; j < 8; j += 2) {
            double x = regions[i].quad[j], y = regions[i].quad[j + 1];
            double px = view.matrix[0] * x + view.matrix[2] * y + view.matrix[4];
            double py = view.matrix[1] * x + view.matrix[3] * y + view.matrix[5];
            left = fmin(left, px); right = fmax(right, px);
            top = fmin(top, py); bottom = fmax(bottom, py);
        }
        frame->marks[frame->mark_count++] = (RECT){(LONG)floor(left), (LONG)floor(top),
            (LONG)ceil(right), (LONG)ceil(bottom)};
    }
    exr_free(regions);
    exr_fixed_text_free(text);
    return status;
}

static exr_status reflow_marks(IrFrame *frame, const exr_layout *layout, const IrHit *hit)
{
    if (!hit || hit->part != frame->position.part) return EXR_OK;
    size_t count;
    const exr_glyph *glyphs = exr_layout_glyphs(layout, &count);
    size_t matches = 0;
    for (size_t i = 0; i < count; ++i)
        if (!(glyphs[i].flags & EXR_GLYPH_HIDDEN) && glyphs[i].start < hit->end && glyphs[i].end > hit->start)
            ++matches;
    if (!matches) return EXR_OK;
    frame->marks = calloc(matches, sizeof(*frame->marks));
    if (!frame->marks) return EXR_MEMORY;
    for (size_t i = 0; i < count; ++i) {
        const exr_glyph *g = &glyphs[i];
        if (g->flags & EXR_GLYPH_HIDDEN || g->start >= hit->end || g->end <= hit->start) continue;
        double x = g->x + g->offset_x, y = g->baseline - g->offset_y;
        double width = fmax(g->size * .22, fabs(g->advance));
        RECT box = {(LONG)floor(x), (LONG)floor(y - g->size), (LONG)ceil(x + width), (LONG)ceil(y + g->size * .25)};
        if (g->flags & EXR_GLYPH_VERTICAL)
            box = (RECT){(LONG)floor(x - g->size * .55), (LONG)floor(y),
                (LONG)ceil(x + g->size * .55), (LONG)ceil(y + width)};
        frame->marks[frame->mark_count++] = box;
    }
    return EXR_OK;
}

exr_status ir_render(IrBook *book, IrPosition position, const IrHit *hit,
                     IrFrame **out, exr_error *error)
{
    double started = ir_now();
    *out = NULL;
    IrFrame *frame = calloc(1, sizeof(*frame));
    if (!frame) return error_with(error, EXR_MEMORY, "Frame allocation failed.");
    frame->refs = 1;
    frame->position = position;
    frame->format = book->format;
    frame->open_ms = book->open_ms;
    frame->view = book->view;
    exr_status status;
    if (book->fixed) {
        const exr_fixed_page *pages = exr_fixed_pages(book->fixed, NULL);
        exr_viewport natural, viewport;
        status = exr_viewport_create(&pages[position.page].geometry, 1, &natural, error);
        if (status == EXR_OK) {
            frame->natural_width = natural.width;
            frame->natural_height = natural.height;
            double scale = ir_scale(book->view, book->format, natural.width, natural.height);
            scale = raster_scale(scale, natural.width, natural.height);
            scale = fmin(100, fmax(.0001, scale));
            status = exr_viewport_create(&pages[position.page].geometry, scale, &viewport, error);
            exr_fixed_render_options options = {0};
            options.channels = 4;
            options.background = 0xffffffff;
            if (book->control) options.control = *book->control;
            if (status == EXR_OK)
                status = exr_fixed_render(book->fixed, position.page, scale, &options, &frame->pixels, error);
            frame->render_ms = ir_now() - started;
            if (status == EXR_OK) status = fixed_marks(book, frame, hit, viewport, error);
        }
    } else {
        frame->natural_width = IR_REFLOW_WIDTH;
        frame->natural_height = IR_REFLOW_HEIGHT;
        const exr_layout *layout;
        status = get_page(book, position.part, position.page, &layout, error);
        if (status == EXR_OK && !layout)
            status = error_with(error, EXR_ARGUMENT, "This section has no rendered page.");
        if (status == EXR_OK) {
            const exr_page *page = exr_layout_pages(layout, NULL);
            frame->position.offset = page->start;
            uint32_t background = book->view.theme == IR_DARK ? 0x222427ff :
                book->view.theme == IR_SEPIA ? 0xf4e9d0ff : 0xffffffff;
            status = exr_render_page_background(layout, exr_layout_font(layout), 0, 4, background,
                book->control, &frame->pixels, error);
            frame->render_ms = ir_now() - started;
            if (status == EXR_OK) status = reflow_marks(frame, layout, hit);
        }
    }
    if (status == EXR_OK) status = pixels_for_win32(frame, !!book->fixed, book->control);
    if (status != EXR_OK) {
        ir_frame_free(frame);
        return status;
    }
    ir_numbers(book, frame->position, &frame->number, &frame->total);
    *out = frame;
    return EXR_OK;
}

IrFrame *ir_frame_ref(IrFrame *frame)
{
    if (frame) InterlockedIncrement(&frame->refs);
    return frame;
}

void ir_frame_free(IrFrame *frame)
{
    if (frame && InterlockedDecrement(&frame->refs) == 0) {
        exr_bitmap_free(&frame->pixels);
        free(frame->marks);
        free(frame);
    }
}

void ir_search_free(IrSearch *search)
{
    free(search->hits);
    *search = (IrSearch){0};
}

static int append_hit(IrSearch *search, IrHit hit)
{
    if (search->count == search->capacity) {
        size_t capacity = search->capacity ? search->capacity * 2 : 64;
        /* Bound the match list for extremely repetitive input. */
        if (capacity > 1048576) return 0;
        IrHit *hits = realloc(search->hits, capacity * sizeof(*hits));
        if (!hits) return 0;
        search->hits = hits;
        search->capacity = capacity;
    }
    search->hits[search->count++] = hit;
    return 1;
}

typedef struct {
    IrSearch *search;
    const IrBook *book;
    size_t part;
    int failed;
} PublicationSearch;

static int publication_hit(void *context, const exr_search_result *hit)
{
    PublicationSearch *search = context;
    while (search->part < search->book->part_count && search->book->parts[search->part].id < hit->part)
        ++search->part;
    if (search->part >= search->book->part_count || search->book->parts[search->part].id != hit->part)
        return 1;
    search->failed = !append_hit(search->search,
        (IrHit){search->part, SIZE_MAX, hit->offset, hit->offset + hit->length});
    return !search->failed;
}

exr_status ir_search(const wchar_t *path, const char *query, const exr_control *control,
                     IrSearch *out, exr_error *error)
{
    *out = (IrSearch){0};
    if (!*query || path_format(path) == EXR_CBZ) return EXR_OK;
    IrBook *book;
    exr_status status = ir_open(path, NULL, control, &book, error);
    if (status != EXR_OK) return status;
    if (book->publication) {
        PublicationSearch search = {out, book, 0, 0};
        size_t count;
        status = exr_publication_search_all(book->publication, query, EXR_SEARCH_CASE_SENSITIVE,
            publication_hit, &search, control, &count, error);
        if (status == EXR_OK && search.failed) status = EXR_LIMIT;
    } else {
        size_t length = strlen(query);
        size_t pages = book->fixed ? book->fixed_count : 1;
        for (size_t i = 0; status == EXR_OK && i < pages; ++i) {
            exr_fixed_text *text = NULL;
            if (cancelled(control)) { status = EXR_CANCELLED; break; }
            if (book->fixed) {
                status = exr_fixed_load_text(book->fixed, i, control, &text, error);
                if (status == EXR_FORMAT || status == EXR_LIMIT || status == EXR_NO_TEXT_LAYER ||
                    status == EXR_UNSUPPORTED) {
                    ++out->unreadable;
                    status = EXR_OK;
                    continue;
                }
            }
            size_t from = 0;
            while (status == EXR_OK) {
                if (cancelled(control)) { status = EXR_CANCELLED; break; }
                size_t start, end;
                status = text ? exr_fixed_text_find(text, query, length, from, control, &start, &end, error)
                    : exr_document_find(book->document, query, from, &start, &end, error);
                if (status != EXR_OK || start == SIZE_MAX) break;
                if (!append_hit(out, (IrHit){0, text ? i : SIZE_MAX, start, end})) status = EXR_LIMIT;
                from = end;
            }
            exr_fixed_text_free(text);
        }
    }
    ir_close(book);
    if (status != EXR_OK) ir_search_free(out);
    if (status == EXR_LIMIT) error_with(error, status, "Too many matches. Try a longer search term.");
    return status;
}

void ir_outline_free(IrOutline *outline)
{
    for (size_t i = 0; i < outline->count; ++i) free(outline->entries[i].title);
    free(outline->entries);
    *outline = (IrOutline){0};
}

exr_status ir_outline_add(IrOutline *outline, const char *title, size_t size, unsigned level, size_t target)
{
    if (outline->count == outline->capacity) {
        size_t capacity = outline->capacity ? outline->capacity * 2 : 32;
        if (capacity > 4096) return EXR_LIMIT;
        IrEntry *entries = realloc(outline->entries, capacity * sizeof(*entries));
        if (!entries) return EXR_MEMORY;
        outline->entries = entries;
        outline->capacity = capacity;
    }
    if (size > 2048) {
        size = 2048;
        while (((unsigned char)title[size] & 0xc0) == 0x80) --size;
    }
    wchar_t *wide = ir_wide(title, size);
    if (!wide) return EXR_MEMORY;
    outline->entries[outline->count++] = (IrEntry){wide, level, target};
    return EXR_OK;
}

exr_status ir_outline(IrBook *book, IrOutline *out, exr_error *error)
{
    *out = (IrOutline){0};
    if (book->format == EXR_PDF) return ir_pdf_outline(book->path, book->control, out);
    exr_status status = EXR_OK;
    if (book->publication) {
        status = exr_publication_toc(book->publication, &book->toc, &book->toc_count, error);
        for (size_t i = 0; status == EXR_OK && i < book->toc_count && out->count < 4096; ++i) {
            const exr_toc_entry *entry = &book->toc[i];
            if (entry->target.part == SIZE_MAX) continue;
            status = ir_outline_add(out, entry->title, strlen(entry->title), (unsigned)entry->level, i);
        }
    } else if (book->document) {
        size_t count, size;
        const exr_block *blocks = exr_document_blocks(book->document, &count);
        const char *text = exr_document_text(book->document, &size);
        for (size_t i = 0; status == EXR_OK && i < count && out->count < 4096; ++i) {
            exr_block block = blocks[i];
            if (!block.heading || block.start >= block.end || block.end > size) continue;
            status = ir_outline_add(out, text + block.start, block.end - block.start, block.heading, block.start);
        }
    }
    if (status != EXR_OK) ir_outline_free(out);
    return status;
}
