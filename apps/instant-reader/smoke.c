/* SPDX-License-Identifier: MIT */
#include "engine.h"

#include <stdio.h>
#include <stdlib.h>
#include <wchar.h>
#ifdef _MSC_VER
#include <crtdbg.h>
#endif

static exr_error error;
#define CHECK(expression) do { \
    if (!(expression)) { fprintf(stderr, "line %d: %s (%s)\n", __LINE__, #expression, error.message); exit(1); } \
} while (0)
#define OK(expression) CHECK((expression) == EXR_OK)

typedef struct {
    const wchar_t *name;
    exr_format format;
    const char *query;
    int outline;
} Fixture;

static void fixture(const wchar_t *directory, Fixture file, exr_font *font, int report)
{
    wchar_t path[1024];
    CHECK(swprintf(path, ARRAYSIZE(path), L"%ls/%ls", directory, file.name) > 0);
    IrBook *book = NULL;
    double start = ir_now();
    OK(ir_open(path, font, NULL, &book, &error));
    IrView view = {1020, 730, 96, 100, IR_LIGHT, IR_FIT_PAGE};
    ir_set_view(book, view);
    IrPosition zero = {0}, position;
    IrFrame *frame;
    OK(ir_go(book, IR_FIRST, zero, 0, &position, &error));
    OK(ir_render(book, position, NULL, &frame, &error));
    double first = ir_now() - start, render = frame->render_ms, open = frame->open_ms;
    CHECK(frame->format == file.format && frame->pixels.pixels);
    CHECK(frame->pixels.width > 1 && frame->pixels.height > 1 && frame->pixels.stride == frame->pixels.width * 4);
    CHECK(frame->open_ms >= 0 && frame->render_ms >= 0);
    unsigned char light = frame->pixels.pixels[0];
    ir_frame_free(frame);

    int done = 0;
    while (!done) OK(ir_count_step(book, &done, &error));
    size_t number, total;
    ir_numbers(book, position, &number, &total);
    CHECK(number == 1 && total > 0);
    IrPosition last;
    OK(ir_go(book, IR_LAST, position, 0, &last, &error));
    ir_numbers(book, last, &number, &total);
    CHECK(total == number);
    if (total > 1) {
        OK(ir_go(book, IR_NUMBER, zero, 1, &position, &error));
        ir_numbers(book, position, &number, &total);
        CHECK(number == 2);
        OK(ir_go(book, IR_PREVIOUS, position, 0, &position, &error));
        CHECK(!position.part && !position.page);
    }

    view.theme = IR_DARK;
    ir_set_view(book, view);
    OK(ir_go(book, IR_FIRST, zero, 0, &position, &error));
    OK(ir_render(book, position, NULL, &frame, &error));
    if (file.format != EXR_CBZ) CHECK(frame->pixels.pixels[0] != light);
    ir_frame_free(frame);
    view.theme = IR_SEPIA;
    ir_set_view(book, view);
    OK(ir_render(book, position, NULL, &frame, &error));
    if (file.format != EXR_CBZ) CHECK(frame->pixels.pixels[0] != light);
    ir_frame_free(frame);
    view.theme = IR_LIGHT;
    ir_set_view(book, view);

    if (file.outline) {
        IrOutline outline;
        OK(ir_outline(book, &outline, &error));
        CHECK(outline.count > 0 && outline.entries[0].title[0]);
        OK(ir_go(book, IR_OUTLINE, zero, outline.entries[0].target, &position, &error));
        OK(ir_render(book, position, NULL, &frame, &error));
        ir_frame_free(frame);
        ir_outline_free(&outline);
    }
    IrSearch search;
    start = ir_now();
    OK(ir_search(path, file.query, NULL, &search, &error));
    double search_ms = ir_now() - start;
    if (file.format == EXR_CBZ) CHECK(!search.count);
    else {
        CHECK(search.count > 0);
        IrHit hit = search.hits[0];
        IrPosition match = {hit.part, hit.page == SIZE_MAX ? 0 : hit.page, hit.start};
        OK(ir_go(book, hit.page == SIZE_MAX ? IR_TEXT : IR_POSITION, match, 0, &position, &error));
        OK(ir_render(book, position, &hit, &frame, &error));
        CHECK(frame->mark_count > 0);
        ir_frame_free(frame);
    }
    if (report)
        printf("%ls pages=%zu matches=%zu open_ms=%.3f render_ms=%.3f first_ms=%.3f search_ms=%.3f peak_mib=%.3f\n",
            file.name, total, search.count, open, render, first, search_ms, ir_peak_mib());
    ir_search_free(&search);
    ir_close(book);
}

static int stop(void *unused)
{
    (void)unused;
    return 1;
}

static void pdf_outline_fixture(const wchar_t *path, exr_font *font)
{
    const char *objects[] = {
        "<< /Type /Catalog /Pages 2 0 R /Outlines 5 0 R /Names << /Dests 8 0 R >> >>",
        "<< /Type /Pages /Count 2 /Kids [3 0 R 4 0 R] /MediaBox [0 0 160 200] >>",
        "<< /Type /Page /Parent 2 0 R >>",
        "<< /Type /Page /Parent 2 0 R >>",
        "<< /Type /Outlines /First 6 0 R /Last 6 0 R /Count 2 >>",
        "<< /Title (Start) /Parent 5 0 R /Dest [3 0 R /Fit] /First 7 0 R /Last 7 0 R /Count 1 >>",
        "<< /Title <FEFF005300650063006F006E0064> /Parent 6 0 R /A << /S /GoTo /D (end) >> >>",
        "<< /Names [(end) [4 0 R /Fit]] >>"
    };
    FILE *file = _wfopen(path, L"wb");
    CHECK(file);
    long offsets[ARRAYSIZE(objects)];
    fputs("%PDF-1.7\n", file);
    for (size_t i = 0; i < ARRAYSIZE(objects); ++i) {
        offsets[i] = ftell(file);
        fprintf(file, "%zu 0 obj\n%s\nendobj\n", i + 1, objects[i]);
    }
    long xref = ftell(file);
    fprintf(file, "xref\n0 %zu\n0000000000 65535 f \n", ARRAYSIZE(objects) + 1);
    for (size_t i = 0; i < ARRAYSIZE(objects); ++i) fprintf(file, "%010ld 00000 n \n", offsets[i]);
    fprintf(file, "trailer\n<< /Size %zu /Root 1 0 R >>\nstartxref\n%ld\n%%%%EOF\n", ARRAYSIZE(objects) + 1, xref);
    CHECK(fclose(file) == 0);
    IrBook *book;
    IrOutline outline;
    IrPosition position;
    OK(ir_open(path, font, NULL, &book, &error));
    OK(ir_outline(book, &outline, &error));
    CHECK(outline.count == 2 && outline.entries[0].target == 0);
    CHECK(outline.entries[1].level == 2 && !wcscmp(outline.entries[1].title, L"Second"));
    OK(ir_go(book, IR_OUTLINE, (IrPosition){0}, outline.entries[1].target, &position, &error));
    CHECK(position.page == 1);
    ir_outline_free(&outline);
    ir_close(book);
    CHECK(DeleteFileW(path));
}

int wmain(int argc, wchar_t **argv)
{
    double entry = ir_now();
    CHECK(argc == 3);
    exr_font *fixed = NULL, *reflow = NULL;
    OK(ir_font(0, &fixed, &error));
    OK(ir_font(1, &reflow, &error));
    printf("font_setup_ms=%.3f\n", ir_now() - entry);

    Fixture files[] = {
        {L"pdf-public.pdf", EXR_PDF, "A", 0},
        {L"toc-split.epub", EXR_EPUB, "Heading", 1},
        {L"sample.txt", EXR_TXT, "Native", 0},
        {L"sample.html", EXR_HTML, "reading", 1},
        {L"comic.cbz", EXR_CBZ, "comic", 0},
        {L"sample.docx", EXR_DOCX, "DOCX", 0}
    };
    for (size_t i = 0; i < ARRAYSIZE(files); ++i)
        fixture(argv[1], files[i], ir_reflow_path(files[i].name) ? reflow : fixed, 1);
    pdf_outline_fixture(argv[2], fixed);
    DWORD handles_before, handles_after;
    CHECK(GetProcessHandleCount(GetCurrentProcess(), &handles_before));
#if defined(_MSC_VER) && defined(_DEBUG)
    _CrtMemState before, after, difference;
    _CrtMemCheckpoint(&before);
#endif
    for (int i = 0; i < 12; ++i) {
        fixture(argv[1], files[0], fixed, 0);
        fixture(argv[1], files[1], reflow, 0);
    }
    CHECK(GetProcessHandleCount(GetCurrentProcess(), &handles_after));
    CHECK(handles_before == handles_after);
    wchar_t path[1024];
    CHECK(swprintf(path, ARRAYSIZE(path), L"%ls/%ls", argv[1], files[0].name) > 0);
    exr_control cancellation = {stop, NULL, NULL};
    IrBook *book = NULL;
    CHECK(ir_open(path, fixed, &cancellation, &book, &error) == EXR_CANCELLED && !book);
    CHECK(ir_peak_mib() > 0);
#if defined(_MSC_VER) && defined(_DEBUG)
    _CrtMemCheckpoint(&after);
    if (_CrtMemDifference(&difference, &before, &after))
        CHECK(difference.lCounts[_NORMAL_BLOCK] == 0 && difference.lSizes[_NORMAL_BLOCK] == 0);
#endif
    exr_font_free(reflow);
    exr_font_free(fixed);
    puts("24 repeated PDF/EPUB cycles, no retained Windows handles.");
    return 0;
}
