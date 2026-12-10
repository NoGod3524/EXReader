/* SPDX-License-Identifier: MIT */
#ifndef INSTANT_READER_ENGINE_H
#define INSTANT_READER_ENGINE_H

#include <windows.h>
#include <exreader.h>

typedef enum { IR_LIGHT, IR_SEPIA, IR_DARK } IrTheme;
typedef enum { IR_FIT_PAGE, IR_FIT_WIDTH, IR_ACTUAL, IR_CUSTOM } IrZoom;
typedef enum { IR_POSITION, IR_TEXT, IR_NEXT, IR_PREVIOUS, IR_FIRST, IR_LAST, IR_NUMBER, IR_OUTLINE } IrMove;

typedef struct {
    size_t part, page, offset; /* Zero based. Reflow offsets are part-local UTF-8 bytes. */
} IrPosition;

typedef struct {
    int width, height, dpi, percent;
    IrTheme theme;
    IrZoom zoom;
} IrView;

typedef struct {
    size_t part, page, start, end; /* page is SIZE_MAX for reflow text. */
} IrHit;

typedef struct {
    IrHit *hits;
    size_t count, capacity, unreadable;
} IrSearch;

typedef struct {
    wchar_t *title;
    unsigned level;
    size_t target;
} IrEntry;

typedef struct {
    IrEntry *entries;
    size_t count, capacity;
} IrOutline;

typedef struct IrBook IrBook;

typedef struct {
    LONG refs;
    exr_bitmap pixels; /* Top-down BGRX for GDI. */
    IrPosition position;
    IrView view;
    exr_format format;
    size_t number, total;
    double open_ms, render_ms, natural_width, natural_height;
    RECT *marks;
    size_t mark_count;
} IrFrame;

double ir_now(void);
double ir_peak_mib(void);
char *ir_utf8(const wchar_t *wide);
wchar_t *ir_wide(const char *utf8, size_t length);
const wchar_t *ir_format_name(exr_format format);
exr_status ir_font(int reflow, exr_font **out, exr_error *error);
int ir_reflow_path(const wchar_t *path);
exr_status ir_open(const wchar_t *path, exr_font *font, const exr_control *control,
                   IrBook **out, exr_error *error);
void ir_close(IrBook *book);
void ir_set_view(IrBook *book, IrView view);
int ir_same_view(IrView a, IrView b);
double ir_scale(IrView view, exr_format format, double width, double height);
exr_status ir_go(IrBook *book, IrMove move, IrPosition base, size_t target,
                 IrPosition *position, exr_error *error);
exr_status ir_render(IrBook *book, IrPosition position, const IrHit *hit,
                     IrFrame **out, exr_error *error);
IrFrame *ir_frame_ref(IrFrame *frame);
void ir_frame_free(IrFrame *frame);
/* One background pagination step. Number and total return zero while unknown. */
exr_status ir_count_step(IrBook *book, int *done, exr_error *error);
void ir_numbers(const IrBook *book, IrPosition position, size_t *number, size_t *total);
exr_status ir_search(const wchar_t *path, const char *query, const exr_control *control,
                     IrSearch *out, exr_error *error);
void ir_search_free(IrSearch *search);
exr_status ir_outline(IrBook *book, IrOutline *out, exr_error *error);
void ir_outline_free(IrOutline *outline);
exr_status ir_outline_add(IrOutline *outline, const char *title, size_t size,
                          unsigned level, size_t target);
exr_status ir_pdf_outline(const char *path, const exr_control *control, IrOutline *out);

#endif
