/* SPDX-License-Identifier: MIT */
#include "worker.h"
#include "recent.h"
#include "resources.h"

#include <commctrl.h>
#include <commdlg.h>
#include <math.h>
#include <shellapi.h>
#include <shlobj.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <uxtheme.h>
#include <windowsx.h>
#include <wchar.h>

#define APP_TITLE L"Instant Reader"
#define WM_OPEN_ARGUMENT (WM_APP + 2)
enum {
    ZOOM_MENU = 199, OPEN, TOC, FIND, PREVIOUS, NEXT, FIRST, LAST, JUMP, ZOOM_OUT, ZOOM_IN,
    FIT_PAGE, FIT_WIDTH, ACTUAL, LIGHT, SEPIA, DARK, HUD, ABOUT, QUIT,
    FIND_EDIT, FIND_PREVIOUS, FIND_NEXT, FIND_CLOSE, EMPTY_OPEN, RECENT = 300
};
enum { RESIZE_TIMER = 1, SEARCH_TIMER, SAVE_TIMER, HUD_TIMER, VERIFY_TIMER };

typedef struct {
    COLORREF chrome, desk, text, muted, line, active, accent, shadow;
} Palette;

static const Palette palettes[] = {
    {RGB(250,251,253), RGB(232,237,243), RGB(31,42,57), RGB(77,94,113),
        RGB(207,216,226), RGB(216,229,248), RGB(26,80,162), RGB(196,207,220)},
    {RGB(249,241,224), RGB(227,215,191), RGB(50,40,31), RGB(101,79,59),
        RGB(213,196,169), RGB(226,206,169), RGB(115,67,36), RGB(198,180,153)},
    {RGB(31,35,41), RGB(22,25,30), RGB(229,232,237), RGB(167,179,194),
        RGB(55,63,74), RGB(44,66,97), RGB(157,194,250), RGB(12,14,17)}
};

typedef struct {
    HWND window, canvas, tree, toc_label, status, search, result, zoom, page, hud_button, empty;
    HWND open, contents, find, previous, next, smaller, larger, find_previous, find_next, find_close;
    HFONT font, title_font;
    HBRUSH chrome;
    HMENU menu, recent_menu, view_menu;
    HINSTANCE instance;
    IrWorker *worker;
    IrFrame *frame;
    IrHistory history;
    IrSearch matches;
    IrHit active_hit;
    IrView view;
    wchar_t *path;
    wchar_t notice[300];
    size_t number, total, selected, outline_count;
    LONG book, serial, search_serial;
    int busy, sidebar, searching, highlight, hud, outline_requested, saved;
    int pan_x, pan_y, drag_x, drag_y, wheel, dragging;
    int verify_stage, verify_cached, verify_drop;
    double entry_ms, shell_ms, process_to_shell, opened_ms, first_ms, open_ms, render_ms, turn_ms, turn_start;
    const wchar_t *verify_path, *verify_query;
    size_t verify_part;
} App;

static App app;

static int px(int dip) { return MulDiv(dip, app.view.dpi, 96); }
static const Palette *colors(void) { return &palettes[app.view.theme]; }
static int pressed(int key) { return (GetKeyState(key) & 0x8000) != 0; }
static const wchar_t *file_name(const wchar_t *path)
{
    const wchar_t *slash = wcsrchr(path, L'\\');
    return slash ? slash + 1 : path;
}

static void fill(HDC dc, const RECT *rect, COLORREF color)
{
    SetDCBrushColor(dc, color);
    FillRect(dc, rect, GetStockObject(DC_BRUSH));
}

static void update_status(void)
{
    wchar_t line[400], page[68];
    if (app.number && app.total) swprintf(page, ARRAYSIZE(page), L"%zu / %zu", app.number, app.total);
    else if (app.number) swprintf(page, ARRAYSIZE(page), L"%zu / …", app.number);
    else wcscpy(page, L"Go to page");
    SetWindowTextW(app.page, page);
    EnableWindow(app.page, app.frame != NULL);
    EnableWindow(app.previous, app.frame && (app.frame->position.part || app.frame->position.page));
    EnableWindow(app.next, app.frame && (!app.total || app.number < app.total));
    if (app.notice[0]) {
        wcscpy(line, app.notice);
    } else if (app.frame && app.hud) {
        wchar_t count[28] = L"counting pages";
        if (app.total) swprintf(count, ARRAYSIZE(count), L"%zu pages", app.total);
        swprintf(line, ARRAYSIZE(line), L"%ls · %ls    Open %.2f ms    Render %.2f ms    Peak RSS %.1f MiB",
            ir_format_name(app.frame->format), count, app.frame->open_ms, app.frame->render_ms, ir_peak_mib());
    } else if (app.frame) {
        swprintf(line, ARRAYSIZE(line), L"%.380ls", file_name(app.path));
    } else {
        wcscpy(line, L"PDF  ·  EPUB  ·  TXT  ·  HTML  ·  CBZ  ·  DOCX");
    }
    SetWindowTextW(app.status, line);
    if (app.frame) {
        double scale = ir_scale(app.view, app.frame->format, app.frame->natural_width, app.frame->natural_height);
        double actual = app.view.dpi / (app.frame->format == EXR_PDF ? 72.0 : 96.0);
        swprintf(page, ARRAYSIZE(page), L"%.0f%%  ▾", scale * 100 / actual);
    } else {
        wcscpy(page, L"Zoom  ▾");
    }
    SetWindowTextW(app.zoom, page);
    ShowWindow(app.empty, !app.path && !app.busy ? SW_SHOWNA : SW_HIDE);
}

static void put(HWND control, int x, int y, int w, int h)
{
    MoveWindow(control, x, y, w > 0 ? w : 0, h > 0 ? h : 0, TRUE);
}

static void layout(void)
{
    RECT r;
    GetClientRect(app.window, &r);
    int bar = px(47), bottom = px(33), search_height = app.searching ? px(41) : 0;
    int side = app.sidebar ? px(247) : 0;
    int y = px(8), h = px(31);
    put(app.open, px(12), y, px(72), h);
    put(app.contents, px(90), y, px(88), h);
    put(app.find, px(183), y, px(60), h);
    put(app.previous, r.right - px(259), y, px(35), h);
    put(app.next, r.right - px(222), y, px(35), h);
    put(app.smaller, r.right - px(170), y, px(33), h);
    put(app.zoom, r.right - px(136), y, px(84), h);
    put(app.larger, r.right - px(50), y, px(36), h);
    HWND search_widgets[] = {app.search, app.result, app.find_previous, app.find_next, app.find_close};
    for (size_t i = 0; i < ARRAYSIZE(search_widgets); ++i)
        ShowWindow(search_widgets[i], app.searching ? SW_SHOWNA : SW_HIDE);
    if (app.searching) {
        put(app.search, px(15), bar + px(7), r.right - px(338), px(25));
        put(app.result, r.right - px(311), bar + px(9), px(168), px(22));
        put(app.find_previous, r.right - px(143), bar + px(4), px(43), px(30));
        put(app.find_next, r.right - px(98), bar + px(4), px(43), px(30));
        put(app.find_close, r.right - px(53), bar + px(4), px(39), px(30));
    }
    y = bar + search_height;
    ShowWindow(app.tree, app.sidebar ? SW_SHOWNA : SW_HIDE);
    ShowWindow(app.toc_label, app.sidebar ? SW_SHOWNA : SW_HIDE);
    put(app.toc_label, px(15), y + px(10), side - px(23), px(24));
    put(app.tree, px(10), y + px(37), side - px(19), r.bottom - bottom - y - px(43));
    put(app.canvas, side, y, r.right - side, r.bottom - bottom - y);
    app.view.width = r.right > side ? r.right - side : 1;
    app.view.height = r.bottom > bottom + y ? r.bottom - bottom - y : 1;
    put(app.empty, (app.view.width - px(158)) / 2, app.view.height / 2 + px(19), px(158), px(34));
    put(app.status, px(15), r.bottom - bottom + px(7), r.right - px(194), px(23));
    put(app.page, r.right - px(179), r.bottom - bottom + px(3), px(95), px(27));
    put(app.hud_button, r.right - px(81), r.bottom - bottom + px(3), px(69), px(27));
    InvalidateRect(app.window, NULL, FALSE);
    InvalidateRect(app.canvas, NULL, FALSE);
}

static void set_notice(const wchar_t *message)
{
    wcsncpy(app.notice, message, ARRAYSIZE(app.notice) - 1);
    app.notice[ARRAYSIZE(app.notice) - 1] = 0;
    update_status();
    InvalidateRect(app.canvas, NULL, FALSE);
}

static void tell_error(const IrReply *reply)
{
    wchar_t *message = ir_wide(reply->error.message, strlen(reply->error.message));
    set_notice(message && *message ? message : L"EXReader could not complete the request.");
    free(message);
}

static HWND child(HWND parent, const wchar_t *class_name, const wchar_t *text, DWORD style, int id)
{
    return CreateWindowExW(0, class_name, text, WS_CHILD | WS_VISIBLE | style,
        0, 0, 0, 0, parent, (HMENU)(INT_PTR)id, app.instance, NULL);
}

static HWND button(HWND parent, const wchar_t *label, int id)
{
    return child(parent, L"BUTTON", label, WS_TABSTOP | BS_OWNERDRAW, id);
}

static void style_controls(void)
{
    HFONT old = app.font, old_title = app.title_font;
    app.font = CreateFontW(-px(14), 0, 0, 0, FW_NORMAL, 0, 0, 0, DEFAULT_CHARSET,
        OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS, CLEARTYPE_QUALITY, DEFAULT_PITCH, L"Segoe UI");
    app.title_font = CreateFontW(-px(28), 0, 0, 0, FW_SEMIBOLD, 0, 0, 0, DEFAULT_CHARSET,
        OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS, CLEARTYPE_QUALITY, DEFAULT_PITCH, L"Segoe UI");
    HWND controls[] = {app.open, app.contents, app.find, app.previous, app.next, app.smaller, app.zoom,
        app.larger, app.page, app.hud_button, app.status, app.toc_label, app.tree, app.search, app.result,
        app.find_previous, app.find_next, app.find_close, app.empty};
    for (size_t i = 0; i < ARRAYSIZE(controls); ++i)
        SendMessageW(controls[i], WM_SETFONT, (WPARAM)(app.font ? app.font : GetStockObject(DEFAULT_GUI_FONT)), TRUE);
    TreeView_SetItemHeight(app.tree, px(24));
    if (old) DeleteObject(old);
    if (old_title) DeleteObject(old_title);
    if (app.chrome) DeleteObject(app.chrome);
    app.chrome = CreateSolidBrush(colors()->chrome);
    TreeView_SetBkColor(app.tree, colors()->chrome);
    TreeView_SetTextColor(app.tree, colors()->text);
    TreeView_SetLineColor(app.tree, colors()->muted);
    RedrawWindow(app.window, NULL, NULL, RDW_INVALIDATE | RDW_ALLCHILDREN);
}

static void draw_button(const DRAWITEMSTRUCT *item)
{
    const Palette *p = colors();
    int active = item->CtlID == EMPTY_OPEN || (item->CtlID == HUD && app.hud) ||
        (item->CtlID == TOC && app.sidebar) || (item->CtlID == FIND && app.searching);
    RECT r = item->rcItem;
    fill(item->hDC, &r, p->chrome);
    SetDCBrushColor(item->hDC, active || (item->itemState & ODS_SELECTED) ? p->active : p->chrome);
    SetDCPenColor(item->hDC, active ? p->accent : p->line);
    HGDIOBJ pen = SelectObject(item->hDC, GetStockObject(DC_PEN));
    HGDIOBJ brush = SelectObject(item->hDC, GetStockObject(DC_BRUSH));
    RoundRect(item->hDC, r.left, r.top, r.right, r.bottom, px(8), px(8));
    SelectObject(item->hDC, pen);
    SelectObject(item->hDC, brush);
    HGDIOBJ font = SelectObject(item->hDC, app.font ? app.font : GetStockObject(DEFAULT_GUI_FONT));
    wchar_t label[80];
    GetWindowTextW(item->hwndItem, label, ARRAYSIZE(label));
    SetBkMode(item->hDC, TRANSPARENT);
    SetTextColor(item->hDC, (item->itemState & ODS_DISABLED) ? p->muted : (active ? p->accent : p->text));
    DrawTextW(item->hDC, label, -1, &r, DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
    if (item->itemState & ODS_FOCUS) { InflateRect(&r, -px(4), -px(4)); DrawFocusRect(item->hDC, &r); }
    SelectObject(item->hDC, font);
}

static RECT paper(void)
{
    IrFrame *frame = app.frame;
    double scale = ir_scale(app.view, frame->format, frame->natural_width, frame->natural_height);
    scale = fmin(scale, 30000.0 / fmax(frame->natural_width, frame->natural_height));
    int w = (int)fmax(1, round(frame->natural_width * scale));
    int h = (int)fmax(1, round(frame->natural_height * scale));
    int margin = px(20);
    int xlim = (int)fmax(0, (w - app.view.width) / 2 + min(margin, w / 2));
    int ymin = min(0, app.view.height - h - 2 * margin);
    int x = (app.view.width - w) / 2;
    int y = max(margin, (app.view.height - h) / 2);
    if (w + 2 * margin <= app.view.width) xlim = 0;
    app.pan_x = min(xlim, max(-xlim, app.pan_x));
    app.pan_y = min(0, max(ymin, app.pan_y));
    return (RECT){x + app.pan_x, y + app.pan_y, x + app.pan_x + w, y + app.pan_y + h};
}

static void paint_page(HDC dc, RECT area)
{
    const Palette *p = colors();
    fill(dc, &area, p->desk);
    if (!app.frame) {
        RECT title = area, caption = area;
        title.top = area.bottom / 2 - px(77);
        title.bottom = title.top + px(40);
        caption.top = title.bottom;
        caption.bottom = caption.top + px(26);
        SetBkMode(dc, TRANSPARENT);
        SetTextColor(dc, p->text);
        HGDIOBJ old = SelectObject(dc, app.title_font ? app.title_font : GetStockObject(DEFAULT_GUI_FONT));
        DrawTextW(dc, app.busy ? L"Opening document…" : (app.path ? L"Document unavailable" : L"Drop a document here"),
            -1, &title, DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
        SelectObject(dc, app.font ? app.font : GetStockObject(DEFAULT_GUI_FONT));
        SetTextColor(dc, p->muted);
        if (app.path)
            DrawTextW(dc, file_name(app.path), -1, &caption,
                DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX);
        SelectObject(dc, old);
        return;
    }
    RECT r = paper(), shadow = r;
    OffsetRect(&shadow, px(3), px(4));
    fill(dc, &shadow, p->shadow);
    exr_bitmap *bitmap = &app.frame->pixels;
    BITMAPINFO info = {0};
    info.bmiHeader.biSize = sizeof(BITMAPINFOHEADER);
    info.bmiHeader.biWidth = (LONG)bitmap->width;
    info.bmiHeader.biHeight = -(LONG)bitmap->height;
    info.bmiHeader.biPlanes = 1;
    info.bmiHeader.biBitCount = 32;
    int w = r.right - r.left, h = r.bottom - r.top;
    SetStretchBltMode(dc, HALFTONE);
    SetBrushOrgEx(dc, 0, 0, NULL);
    StretchDIBits(dc, r.left, r.top, w, h, 0, 0, (int)bitmap->width, (int)bitmap->height,
        bitmap->pixels, &info, DIB_RGB_COLORS, SRCCOPY);
    if (!app.highlight || !app.frame->mark_count) return;
    HDC overlay = CreateCompatibleDC(dc);
    if (!overlay) return;
    HBITMAP swatch = CreateCompatibleBitmap(dc, 1, 1);
    if (swatch) {
        HGDIOBJ old = SelectObject(overlay, swatch);
        SetPixelV(overlay, 0, 0, RGB(255,189,51));
        BLENDFUNCTION blend = {AC_SRC_OVER, 0, 100, 0};
        for (size_t i = 0; i < app.frame->mark_count; ++i) {
            RECT q = app.frame->marks[i], clipped;
            q = (RECT){r.left + MulDiv(q.left, w, (int)bitmap->width),
                r.top + MulDiv(q.top, h, (int)bitmap->height),
                r.left + MulDiv(q.right, w, (int)bitmap->width),
                r.top + MulDiv(q.bottom, h, (int)bitmap->height)};
            if (IntersectRect(&clipped, &r, &q))
                AlphaBlend(dc, clipped.left, clipped.top, clipped.right - clipped.left,
                    clipped.bottom - clipped.top, overlay, 0, 0, 1, 1, blend);
        }
        SelectObject(overlay, old);
        DeleteObject(swatch);
    }
    DeleteDC(overlay);
}

static void save_position(void)
{
    if (app.frame && !app.saved) {
        ir_history_save(&app.history, app.path, app.frame->position);
        app.saved = 1;
    }
}

static void request(IrMove move, IrPosition position, size_t target, int marked, wchar_t *path)
{
    KillTimer(app.window, RESIZE_TIMER);
    IrRequest job = {app.book, ++app.serial, move, app.view, position, target, app.active_hit, marked, path};
    app.busy = 1;
    ir_worker_view(app.worker, job);
}

static void refresh_frame(void)
{
    if (!app.frame || app.busy) return;
    IrPosition position = app.frame->position;
    IrMove move = IR_POSITION;
    if (app.highlight && app.active_hit.page == SIZE_MAX) {
        position.offset = app.active_hit.start;
        move = IR_TEXT;
    }
    request(move, position, 0, app.highlight, NULL);
}

static void update_result(void)
{
    wchar_t text[80] = L"";
    if (app.matches.count)
        swprintf(text, ARRAYSIZE(text), app.matches.unreadable ? L"%zu of %zu (partial)" : L"%zu of %zu",
            app.selected + 1, app.matches.count);
    SetWindowTextW(app.result, text);
    EnableWindow(app.find_previous, app.matches.count != 0);
    EnableWindow(app.find_next, app.matches.count != 0);
}

static void clear_search(void)
{
    KillTimer(app.window, SEARCH_TIMER);
    ir_worker_cancel_search(app.worker, ++app.search_serial);
    ir_search_free(&app.matches);
    app.highlight = 0;
    update_result();
    InvalidateRect(app.canvas, NULL, FALSE);
}

static void queue_search(void)
{
    clear_search();
    if (app.frame && GetWindowTextLengthW(app.search))
        SetTimer(app.window, SEARCH_TIMER, 140, NULL);
}

static void start_search(void)
{
    wchar_t query[257];
    if (!app.frame || !GetWindowTextW(app.search, query, ARRAYSIZE(query))) return;
    if (app.frame->format == EXR_CBZ) {
        SetWindowTextW(app.result, L"No text layer");
        return;
    }
    char *utf8 = ir_utf8(query);
    int ok = utf8 && ir_worker_search(app.worker, app.book, app.search_serial, app.path, utf8);
    free(utf8);
    SetWindowTextW(app.result, ok ? L"Searching…" : L"Search unavailable");
}

static void show_hit(size_t index)
{
    if (!app.frame || index >= app.matches.count) return;
    app.selected = index;
    app.active_hit = app.matches.hits[index];
    IrHit hit = app.active_hit;
    IrPosition position = {hit.part, hit.page == SIZE_MAX ? 0 : hit.page, hit.start};
    app.highlight = 1;
    app.pan_x = app.pan_y = 0;
    request(hit.page == SIZE_MAX ? IR_TEXT : IR_POSITION, position, 0, 1, NULL);
    update_result();
}

static void request_outline(void)
{
    if (!app.frame || app.outline_requested) return;
    app.outline_requested = 1;
    SetWindowTextW(app.toc_label, L"Loading contents…");
    ir_worker_outline(app.worker, app.book);
}

static wchar_t *absolute_path(const wchar_t *path)
{
    DWORD capacity = GetFullPathNameW(path, 0, NULL, NULL);
    wchar_t *absolute = capacity && capacity <= 32768 ? calloc(capacity, sizeof(wchar_t)) : NULL;
    DWORD length = absolute ? GetFullPathNameW(path, capacity, absolute, NULL) : 0;
    if (length && length < capacity) return absolute;
    free(absolute);
    return NULL;
}

static void open_path(const wchar_t *path)
{
    wchar_t *absolute = absolute_path(path);
    wchar_t *copy = absolute ? _wcsdup(absolute) : NULL;
    if (!copy) { free(absolute); set_notice(L"The document path could not be opened."); return; }
    save_position();
    IrPosition position = {0};
    const IrRecent *recent = ir_history_find(&app.history, absolute);
    if (recent) position = recent->position;
    free(app.path);
    app.path = absolute;
    ir_frame_free(app.frame);
    app.frame = NULL;
    ++app.book;
    app.number = app.total = app.outline_count = 0;
    app.saved = app.outline_requested = 0;
    TreeView_DeleteAllItems(app.tree);
    SetWindowTextW(app.toc_label, L"Contents");
    clear_search();
    app.pan_x = app.pan_y = 0;
    app.notice[0] = 0;
    app.opened_ms = ir_now();
    request(IR_POSITION, position, 0, 0, copy);
    wchar_t title[320];
    swprintf(title, ARRAYSIZE(title), L"%.280ls — " APP_TITLE, file_name(app.path));
    SetWindowTextW(app.window, title);
    InvalidateRect(app.canvas, NULL, FALSE);
    update_status();
}

static void open_dialog(void)
{
    wchar_t *path = calloc(32768, sizeof(wchar_t));
    if (!path) return;
    OPENFILENAMEW picker = {0};
    picker.lStructSize = sizeof(picker);
    picker.hwndOwner = app.window;
    picker.lpstrFilter = L"Reading files (*.pdf;*.epub;*.txt;*.html;*.cbz;*.docx)\0"
        L"*.pdf;*.epub;*.txt;*.html;*.htm;*.xhtml;*.cbz;*.docx\0All files (*.*)\0*.*\0";
    picker.lpstrFile = path;
    picker.nMaxFile = 32768;
    picker.Flags = OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_EXPLORER | OFN_NOCHANGEDIR;
    if (GetOpenFileNameW(&picker)) open_path(path);
    free(path);
}

static void tree_fill(const IrOutline *outline)
{
    HTREEITEM parents[33] = {0};
    for (size_t i = 0; i < outline->count; ++i) {
        const IrEntry *entry = &outline->entries[i];
        unsigned level = min(32u, max(1u, entry->level));
        unsigned parent = level - 1;
        while (parent && !parents[parent]) --parent;
        TVINSERTSTRUCTW insert = {0};
        insert.hParent = parent ? parents[parent] : TVI_ROOT;
        insert.hInsertAfter = TVI_LAST;
        insert.item.mask = TVIF_TEXT | TVIF_PARAM;
        insert.item.pszText = entry->title;
        insert.item.lParam = (LPARAM)entry->target;
        parents[level] = TreeView_InsertItem(app.tree, &insert);
        for (unsigned j = level + 1; j <= 32; ++j) parents[j] = NULL;
        if (parent) TreeView_Expand(app.tree, parents[parent], TVE_EXPAND);
    }
    app.outline_count = outline->count;
    SetWindowTextW(app.toc_label, outline->count ? L"Contents" : L"No outline available");
}

static void show_search(int show)
{
    app.searching = show;
    if (!show) {
        clear_search();
        if (!app.verify_path) SetFocus(app.canvas);
    }
    layout();
    refresh_frame();
    if (show) {
        if (!app.verify_path) SetFocus(app.search);
        SendMessageW(app.search, EM_SETSEL, 0, -1);
        if (!app.matches.count) queue_search();
    }
}

static void move_page(IrMove move, size_t target)
{
    if (!app.frame || (app.busy && move != IR_OUTLINE)) return;
    app.pan_x = app.pan_y = 0;
    app.highlight = 0;
    app.notice[0] = 0;
    request(move, app.frame->position, target, 0, NULL);
}

static void zoom_by(int steps)
{
    double percent = app.view.percent;
    if (app.frame && app.view.zoom != IR_CUSTOM) {
        double scale = ir_scale(app.view, app.frame->format, app.frame->natural_width, app.frame->natural_height);
        percent = scale * (app.frame->format == EXR_PDF ? 7200.0 : 9600.0) / app.view.dpi;
    }
    app.view.percent = (int)fmax(20, fmin(600, round(percent * pow(1.16, steps))));
    app.view.zoom = IR_CUSTOM;
    InvalidateRect(app.canvas, NULL, FALSE);
    update_status();
    SetTimer(app.window, RESIZE_TIMER, 45, NULL);
}

static INT_PTR CALLBACK jump_dialog(HWND window, UINT message, WPARAM wparam, LPARAM lparam)
{
    if (message == WM_INITDIALOG) {
        (void)lparam;
        wchar_t label[72];
        if (app.total) {
            swprintf(label, ARRAYSIZE(label), L"Page number (1–%zu)", app.total);
            SetDlgItemTextW(window, IR_JUMP_LABEL, label);
        }
        if (app.number) {
            swprintf(label, ARRAYSIZE(label), L"%zu", app.number);
            SetDlgItemTextW(window, IR_JUMP_EDIT, label);
            SendDlgItemMessageW(window, IR_JUMP_EDIT, EM_SETSEL, 0, -1);
        }
        SendDlgItemMessageW(window, IR_JUMP_EDIT, EM_SETLIMITTEXT, 12, 0);
        return TRUE;
    }
    if (message != WM_COMMAND) return FALSE;
    if (LOWORD(wparam) == IDCANCEL) { EndDialog(window, 0); return TRUE; }
    if (LOWORD(wparam) == IDOK) {
        wchar_t number[20], *end;
        GetDlgItemTextW(window, IR_JUMP_EDIT, number, ARRAYSIZE(number));
        unsigned long long page = _wcstoui64(number, &end, 10);
        if (!page || *end || page > SIZE_MAX || (app.total && page > app.total)) {
            MessageBeep(MB_ICONWARNING);
            SetFocus(GetDlgItem(window, IR_JUMP_EDIT));
        } else {
            move_page(IR_NUMBER, (size_t)page - 1);
            EndDialog(window, 1);
        }
        return TRUE;
    }
    return FALSE;
}

static void menus(void)
{
    app.menu = CreateMenu();
    HMENU file = CreatePopupMenu(), view = CreatePopupMenu(), help = CreatePopupMenu();
    app.recent_menu = CreatePopupMenu();
    app.view_menu = CreatePopupMenu();
    AppendMenuW(file, MF_STRING, OPEN, L"&Open…\tCtrl+O");
    AppendMenuW(file, MF_POPUP, (UINT_PTR)app.recent_menu, L"&Recent files");
    AppendMenuW(file, MF_SEPARATOR, 0, NULL);
    AppendMenuW(file, MF_STRING, QUIT, L"E&xit");
    AppendMenuW(view, MF_STRING, TOC, L"&Contents\tF9");
    AppendMenuW(view, MF_STRING, FIND, L"&Find in document…\tCtrl+F");
    AppendMenuW(view, MF_STRING, JUMP, L"&Go to page…\tG");
    AppendMenuW(view, MF_POPUP, (UINT_PTR)app.view_menu, L"&Zoom");
    AppendMenuW(app.view_menu, MF_STRING, FIT_PAGE, L"Fit &page");
    AppendMenuW(app.view_menu, MF_STRING, FIT_WIDTH, L"Fit &width");
    AppendMenuW(app.view_menu, MF_STRING, ACTUAL, L"&100%\tCtrl+0");
    AppendMenuW(view, MF_SEPARATOR, 0, NULL);
    AppendMenuW(view, MF_STRING, LIGHT, L"&Light");
    AppendMenuW(view, MF_STRING, SEPIA, L"&Warm sepia");
    AppendMenuW(view, MF_STRING, DARK, L"&Dark");
    AppendMenuW(view, MF_SEPARATOR, 0, NULL);
    AppendMenuW(view, MF_STRING, HUD, L"Engine &telemetry\tF12");
    AppendMenuW(help, MF_STRING, ABOUT, L"&About Instant Reader");
    AppendMenuW(app.menu, MF_POPUP, (UINT_PTR)file, L"&File");
    AppendMenuW(app.menu, MF_POPUP, (UINT_PTR)view, L"&View");
    AppendMenuW(app.menu, MF_POPUP, (UINT_PTR)help, L"&Help");
    SetMenu(app.window, app.menu);
}

static void recent_menu(void)
{
    while (GetMenuItemCount(app.recent_menu) > 0) DeleteMenu(app.recent_menu, 0, MF_BYPOSITION);
    if (!app.history.count) AppendMenuW(app.recent_menu, MF_STRING | MF_GRAYED, 0, L"No recent files");
    for (size_t i = 0; i < IR_RECENT_COUNT && i < app.history.count; ++i) {
        const wchar_t *path = app.history.items[i].path;
        wchar_t label[112];
        size_t length = 0;
        for (const wchar_t *s = file_name(path); *s && length < ARRAYSIZE(label) - 3; ++s) {
            if (*s == L'&') label[length++] = L'&';
            label[length++] = *s;
        }
        label[length] = 0;
        AppendMenuW(app.recent_menu, MF_STRING, RECENT + i, label);
    }
}

static void menu_state(HMENU menu)
{
    if (menu == app.recent_menu) { recent_menu(); return; }
    for (int id = LIGHT; id <= DARK; ++id)
        CheckMenuItem(menu, (UINT)id, MF_BYCOMMAND | ((int)app.view.theme == id - LIGHT ? MF_CHECKED : MF_UNCHECKED));
    for (int id = FIT_PAGE; id <= ACTUAL; ++id)
        CheckMenuItem(menu, (UINT)id, MF_BYCOMMAND | ((int)app.view.zoom == id - FIT_PAGE ? MF_CHECKED : MF_UNCHECKED));
    CheckMenuItem(menu, HUD, MF_BYCOMMAND | (app.hud ? MF_CHECKED : MF_UNCHECKED));
    CheckMenuItem(menu, TOC, MF_BYCOMMAND | (app.sidebar ? MF_CHECKED : MF_UNCHECKED));
    EnableMenuItem(menu, JUMP, MF_BYCOMMAND | (app.frame ? MF_ENABLED : MF_GRAYED));
}

static void command(unsigned id)
{
    if (id >= RECENT && id < RECENT + IR_RECENT_COUNT) {
        if (id - RECENT < app.history.count) open_path(app.history.items[id - RECENT].path);
        return;
    }
    switch (id) {
    case OPEN: case EMPTY_OPEN: open_dialog(); break;
    case QUIT: PostMessageW(app.window, WM_CLOSE, 0, 0); break;
    case TOC:
        app.sidebar = !app.sidebar;
        layout();
        if (app.sidebar) request_outline();
        refresh_frame();
        break;
    case FIND: show_search(1); break;
    case FIND_CLOSE: show_search(0); break;
    case FIND_PREVIOUS:
        if (app.matches.count) show_hit((app.selected + app.matches.count - 1) % app.matches.count);
        break;
    case FIND_NEXT:
        if (app.matches.count) show_hit((app.selected + 1) % app.matches.count);
        else if (!app.searching) show_search(1);
        break;
    case PREVIOUS: move_page(IR_PREVIOUS, 0); break;
    case NEXT: move_page(IR_NEXT, 0); break;
    case FIRST: move_page(IR_FIRST, 0); break;
    case LAST: move_page(IR_LAST, 0); break;
    case JUMP:
        if (app.frame) DialogBoxParamW(app.instance, MAKEINTRESOURCEW(IR_JUMP_DIALOG), app.window, jump_dialog, 0);
        break;
    case ZOOM_OUT: zoom_by(-1); break;
    case ZOOM_IN: zoom_by(1); break;
    case ZOOM_MENU: {
        RECT rect;
        GetWindowRect(app.zoom, &rect);
        menu_state(app.view_menu);
        TrackPopupMenu(app.view_menu, TPM_LEFTALIGN | TPM_TOPALIGN, rect.left, rect.bottom, 0, app.window, NULL);
        break;
    }
    case FIT_WIDTH: case FIT_PAGE: case ACTUAL:
        app.view.zoom = (IrZoom)(id - FIT_PAGE);
        app.pan_x = app.pan_y = 0;
        refresh_frame();
        update_status();
        InvalidateRect(app.canvas, NULL, FALSE);
        break;
    case LIGHT: case SEPIA: case DARK:
        app.view.theme = (IrTheme)(id - LIGHT);
        style_controls();
        refresh_frame();
        break;
    case HUD:
        app.hud = !app.hud;
        if (app.hud) SetTimer(app.window, HUD_TIMER, 750, NULL);
        else KillTimer(app.window, HUD_TIMER);
        update_status();
        InvalidateRect(app.hud_button, NULL, FALSE);
        break;
    case ABOUT: {
        wchar_t text[172];
        const char *sdk = exr_version();
        wchar_t *version = ir_wide(sdk, strlen(sdk));
        swprintf(text, ARRAYSIZE(text), L"Instant Reader\n\nPowered by EXReader C11 (MIT)\nEngine %ls",
            version ? version : L"");
        free(version);
        MessageBoxW(app.window, text, L"About Instant Reader", MB_OK | MB_ICONINFORMATION);
        break;
    }
    }
}

static void accept(IrReply *reply)
{
    if (reply->book != app.book) return;
    if (reply->kind == IR_FRAME_REPLY && reply->serial == app.serial) {
        app.busy = 0;
        if (reply->status != EXR_OK || !reply->frame) {
            tell_error(reply);
            if (app.verify_path) PostQuitMessage(3);
            return;
        }
        int first = !app.frame;
        int moved = first || app.frame->position.part != reply->frame->position.part ||
            app.frame->position.page != reply->frame->position.page ||
            app.frame->position.offset != reply->frame->position.offset;
        ir_frame_free(app.frame);
        app.frame = ir_frame_ref(reply->frame);
        app.number = reply->number;
        app.total = reply->total;
        app.notice[0] = 0;
        if (app.highlight && app.frame->mark_count) {
            RECT r = paper(), mark = app.frame->marks[0];
            int left = r.left + MulDiv(mark.left, r.right - r.left, (int)app.frame->pixels.width);
            int top = r.top + MulDiv(mark.top, r.bottom - r.top, (int)app.frame->pixels.height);
            if (left < 0 || left >= app.view.width - px(18)) app.pan_x += app.view.width / 2 - left;
            if (top < 0 || top >= app.view.height - px(18)) app.pan_y += app.view.height / 2 - top;
        }
        if (moved) {
            app.saved = 0;
            SetTimer(app.window, SAVE_TIMER, 350, NULL);
        }
        if (first) {
            app.open_ms = app.frame->open_ms;
            app.render_ms = app.frame->render_ms;
            if (app.sidebar) request_outline();
            if (app.searching) queue_search();
        }
        if (app.verify_stage == 1 && app.turn_start) {
            app.turn_ms = ir_now() - app.turn_start;
            app.verify_cached = reply->cached;
        }
        update_status();
        InvalidateRect(app.canvas, NULL, FALSE);
        if (!ir_same_view(app.frame->view, app.view)) refresh_frame();
    } else if (reply->kind == IR_COUNT_REPLY && reply->serial == app.serial) {
        app.number = reply->number;
        app.total = reply->total;
        update_status();
    } else if (reply->kind == IR_OUTLINE_REPLY) {
        tree_fill(&reply->outline);
        if (reply->status != EXR_OK) SetWindowTextW(app.toc_label, L"Outline unavailable");
    } else if (reply->kind == IR_SEARCH_REPLY && reply->serial == app.search_serial) {
        ir_search_free(&app.matches);
        app.matches = reply->search;
        reply->search = (IrSearch){0};
        if (reply->status != EXR_OK) {
            SetWindowTextW(app.result, reply->status == EXR_LIMIT ? L"Too many matches" : L"Search unavailable");
        } else if (app.matches.count) {
            size_t pos = 0, page = app.frame->position.page;
            while (pos + 1 < app.matches.count) {
                IrHit hit = app.matches.hits[pos];
                if (hit.page != SIZE_MAX ? hit.page >= page :
                    (hit.part > app.frame->position.part ||
                     (hit.part == app.frame->position.part && hit.end > app.frame->position.offset))) break;
                ++pos;
            }
            show_hit(pos);
        } else {
            SetWindowTextW(app.result, app.matches.unreadable ? L"No matches (partial)" : L"No matches");
        }
    }
}

static void dropped_file(HDROP drop)
{
    UINT size = DragQueryFileW(drop, 0, NULL, 0);
    wchar_t *path = size && size < 32768 ? calloc((size_t)size + 1, sizeof(wchar_t)) : NULL;
    if (path && DragQueryFileW(drop, 0, path, size + 1)) open_path(path);
    free(path);
    DragFinish(drop);
}

static int verify_file_drop(HWND window, const wchar_t *path)
{
    size_t length = wcslen(path) + 1;
    HGLOBAL drop = GlobalAlloc(GHND, sizeof(DROPFILES) + (length + 1) * sizeof(wchar_t));
    DROPFILES *spec = drop ? GlobalLock(drop) : NULL;
    if (!spec) { if (drop) GlobalFree(drop); return 0; }
    spec->pFiles = sizeof(*spec);
    spec->fWide = TRUE;
    memcpy(spec + 1, path, length * sizeof(wchar_t));
    GlobalUnlock(drop);
    if (PostMessageW(window, WM_DROPFILES, (WPARAM)drop, 0)) return 1;
    GlobalFree(drop);
    return 0;
}

static LRESULT CALLBACK canvas_proc(HWND window, UINT message, WPARAM wparam, LPARAM lparam)
{
    switch (message) {
    case WM_PAINT: {
        PAINTSTRUCT ps;
        HDC dc = BeginPaint(window, &ps);
        RECT r;
        GetClientRect(window, &r);
        paint_page(dc, r);
        EndPaint(window, &ps);
        if (!app.shell_ms) {
            app.shell_ms = ir_now() - app.entry_ms;
            if (app.verify_path) {
                FILETIME created, exited, kernel, user, now;
                GetSystemTimePreciseAsFileTime(&now);
                if (GetProcessTimes(GetCurrentProcess(), &created, &exited, &kernel, &user)) {
                    ULARGE_INTEGER start = {{created.dwLowDateTime, created.dwHighDateTime}};
                    ULARGE_INTEGER end = {{now.dwLowDateTime, now.dwHighDateTime}};
                    app.process_to_shell = (double)(end.QuadPart - start.QuadPart) / 10000.0;
                }
            }
        }
        if (app.frame && !app.first_ms) app.first_ms = ir_now() - app.opened_ms;
        return 0;
    }
    case WM_ERASEBKGND: return 1;
    case WM_COMMAND: SendMessageW(app.window, message, wparam, lparam); return 0;
    case WM_DRAWITEM: draw_button((const DRAWITEMSTRUCT *)lparam); return TRUE;
    case WM_DROPFILES: dropped_file((HDROP)wparam); return 0;
    case WM_LBUTTONDOWN:
        SetFocus(window);
        if (app.frame) {
            app.dragging = 1; SetCapture(window);
            app.drag_x = GET_X_LPARAM(lparam); app.drag_y = GET_Y_LPARAM(lparam);
        }
        return 0;
    case WM_MOUSEMOVE:
        if (app.dragging && app.frame) {
            int x = GET_X_LPARAM(lparam), y = GET_Y_LPARAM(lparam);
            app.pan_x += x - app.drag_x; app.pan_y += y - app.drag_y;
            app.drag_x = x; app.drag_y = y;
            SetCursor(LoadCursorW(NULL, IDC_SIZEALL));
            InvalidateRect(window, NULL, FALSE);
        }
        return 0;
    case WM_LBUTTONUP: if (app.dragging) ReleaseCapture(); return 0;
    case WM_CAPTURECHANGED: app.dragging = 0; return 0;
    }
    return DefWindowProcW(window, message, wparam, lparam);
}

static void wheel(WPARAM wparam)
{
    app.wheel += GET_WHEEL_DELTA_WPARAM(wparam);
    int steps = app.wheel / WHEEL_DELTA;
    if (!steps) return;
    app.wheel -= steps * WHEEL_DELTA;
    if (GET_KEYSTATE_WPARAM(wparam) & MK_CONTROL) { zoom_by(steps); return; }
    if (!app.frame) return;
    RECT r = paper();
    if (r.bottom - r.top + px(40) > app.view.height &&
        (steps > 0 ? app.pan_y < 0 : r.bottom + px(20) > app.view.height)) {
        app.pan_y += steps * px(72);
        InvalidateRect(app.canvas, NULL, FALSE);
    } else {
        command(steps > 0 ? PREVIOUS : NEXT);
    }
}

static void verify_tick(void)
{
    if (!app.shell_ms || app.busy) return;
    if (app.path && (!app.frame || !app.first_ms || !app.total)) return;
    if (app.path && app.verify_stage == 0) {
        if (app.frame->position.part != app.verify_part) {
            fprintf(stderr, "Restored section %zu, expected %zu.\n", app.frame->position.part, app.verify_part);
            PostQuitMessage(4);
            return;
        }
        ++app.verify_stage;
        if (app.total > 1) {
            app.turn_start = ir_now();
            command(app.number == app.total ? PREVIOUS : NEXT);
            return;
        }
    }
    if (app.path && app.verify_stage == 1) {
        ++app.verify_stage;
        command(TOC);
        command(HUD);
        if (app.verify_query && *app.verify_query) {
            command(FIND);
            SetWindowTextW(app.search, app.verify_query);
        }
        return;
    }
    if (app.path && app.verify_stage == 2) {
        if (app.verify_query && *app.verify_query &&
            (!app.matches.count || !app.frame->mark_count)) return;
        if (app.frame->format == EXR_EPUB && !app.outline_count) return;
        app.verify_stage = 3;
        command(DARK);
        return;
    }
    if (app.path && app.verify_stage == 3) {
        app.verify_stage = 4;
        command(FIT_WIDTH);
        return;
    }
    int dpi_ok = AreDpiAwarenessContextsEqual(GetWindowDpiAwarenessContext(app.window),
        DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    FILE *out = _wfopen(app.verify_path, L"wb");
    if (!out || !dpi_ok) {
        if (out) fclose(out);
        PostQuitMessage(6);
        return;
    }
    fprintf(out, "startup_ms=%.3f\nprocess_to_paint_ms=%.3f\nopen_ms=%.3f\nrender_ms=%.3f\nopen_to_paint_ms=%.3f\n"
        "turn_ms=%.3f\nturn_cached=%d\npeak_mib=%.3f\npage=%zu\npages=%zu\nmatches=%zu\n"
        "outline=%zu\nper_monitor_v2=%d\n", app.shell_ms, app.process_to_shell, app.open_ms, app.render_ms, app.first_ms,
        app.turn_ms, app.verify_cached, ir_peak_mib(), app.number, app.total, app.matches.count, app.outline_count, dpi_ok);
    fclose(out);
    SendMessageW(app.window, WM_CLOSE, 0, 0);
}

static int controls(HWND window)
{
    app.canvas = child(window, L"InstantReader.Canvas", L"Document page", WS_CLIPCHILDREN | WS_TABSTOP, 0);
    app.open = button(window, L"Open", OPEN);
    app.contents = button(window, L"Contents", TOC);
    app.find = button(window, L"Find", FIND);
    app.previous = button(window, L"‹", PREVIOUS);
    app.next = button(window, L"›", NEXT);
    app.smaller = button(window, L"−", ZOOM_OUT);
    app.zoom = button(window, L"Zoom  ▾", ZOOM_MENU);
    app.larger = button(window, L"+", ZOOM_IN);
    app.status = child(window, L"STATIC", L"", SS_NOPREFIX | SS_ENDELLIPSIS, 0);
    app.page = button(window, L"Go to page", JUMP);
    app.hud_button = button(window, L"Engine", HUD);
    app.empty = button(app.canvas, L"Open a document", EMPTY_OPEN);
    app.toc_label = child(window, L"STATIC", L"Contents", SS_NOPREFIX, 0);
    app.tree = child(window, WC_TREEVIEWW, L"Contents", WS_TABSTOP | TVS_HASBUTTONS | TVS_HASLINES | TVS_LINESATROOT, 0);
    app.search = child(window, L"EDIT", L"", WS_BORDER | WS_TABSTOP | ES_AUTOHSCROLL, FIND_EDIT);
    app.result = child(window, L"STATIC", L"", SS_NOPREFIX, 0);
    app.find_previous = button(window, L"↑", FIND_PREVIOUS);
    app.find_next = button(window, L"↓", FIND_NEXT);
    app.find_close = button(window, L"×", FIND_CLOSE);
    SendMessageW(app.search, EM_SETLIMITTEXT, 256, 0);
    SendMessageW(app.search, EM_SETCUEBANNER, TRUE, (LPARAM)L"Find exact text");
    SendMessageW(app.search, EM_SETMARGINS, EC_LEFTMARGIN | EC_RIGHTMARGIN, MAKELPARAM(6, 6));
    SetWindowTheme(app.tree, L"Explorer", NULL);
    DragAcceptFiles(window, TRUE);
    DragAcceptFiles(app.canvas, TRUE);
    app.worker = ir_worker_start(window);
    return app.worker && app.canvas && app.tree && app.search;
}

static LRESULT CALLBACK window_proc(HWND window, UINT message, WPARAM wparam, LPARAM lparam)
{
    switch (message) {
    case WM_CREATE:
        app.window = window;
        app.view.dpi = (int)GetDpiForWindow(window);
        if (!app.view.dpi) app.view.dpi = 96;
        if (!controls(window)) return -1;
        menus();
        style_controls();
        layout();
        update_result();
        update_status();
        return 0;
    case WM_GETMINMAXINFO: {
        MINMAXINFO *info = (MINMAXINFO *)lparam;
        int dpi = app.view.dpi ? app.view.dpi : 96;
        info->ptMinTrackSize = (POINT){MulDiv(640, dpi, 96), MulDiv(420, dpi, 96)};
        return 0;
    }
    case WM_SIZE:
        if (app.canvas && wparam != SIZE_MINIMIZED) {
            layout();
            if (app.frame) SetTimer(window, RESIZE_TIMER, 90, NULL);
        }
        return 0;
    case WM_DPICHANGED: {
        app.view.dpi = (int)LOWORD(wparam);
        const RECT *r = (const RECT *)lparam;
        SetWindowPos(window, NULL, r->left, r->top, r->right - r->left, r->bottom - r->top, SWP_NOZORDER | SWP_NOACTIVATE);
        style_controls();
        layout();
        refresh_frame();
        return 0;
    }
    case WM_ERASEBKGND: return 1;
    case WM_PAINT: {
        PAINTSTRUCT ps;
        HDC dc = BeginPaint(window, &ps);
        RECT r;
        GetClientRect(window, &r);
        fill(dc, &r, colors()->chrome);
        RECT line = {0, px(46), r.right, px(47)};
        fill(dc, &line, colors()->line);
        line = (RECT){0, r.bottom - px(33), r.right, r.bottom - px(33) + 1};
        fill(dc, &line, colors()->line);
        EndPaint(window, &ps);
        return 0;
    }
    case WM_CTLCOLORSTATIC:
    case WM_CTLCOLOREDIT:
        SetTextColor((HDC)wparam, (HWND)lparam == app.status ? colors()->muted : colors()->text);
        SetBkColor((HDC)wparam, colors()->chrome);
        return (LRESULT)app.chrome;
    case WM_DRAWITEM: draw_button((const DRAWITEMSTRUCT *)lparam); return TRUE;
    case WM_DROPFILES: dropped_file((HDROP)wparam); return 0;
    case WM_MOUSEWHEEL: wheel(wparam); return 0;
    case WM_OPEN_ARGUMENT: open_path((const wchar_t *)lparam); return 0;
    case WM_INITMENUPOPUP: menu_state((HMENU)wparam); return 0;
    case WM_COMMAND:
        if (LOWORD(wparam) == FIND_EDIT && HIWORD(wparam) == EN_CHANGE && app.worker) queue_search();
        else command(LOWORD(wparam));
        return 0;
    case WM_NOTIFY: {
        const NMHDR *notification = (const NMHDR *)lparam;
        const NMTREEVIEWW *tree = (const NMTREEVIEWW *)lparam;
        if (notification->hwndFrom == app.tree && notification->code == TVN_SELCHANGEDW &&
            tree->action != TVC_UNKNOWN && (size_t)tree->itemNew.lParam != SIZE_MAX)
            move_page(IR_OUTLINE, (size_t)tree->itemNew.lParam);
        return 0;
    }
    case WM_TIMER:
        if (wparam == RESIZE_TIMER) { KillTimer(window, RESIZE_TIMER); refresh_frame(); }
        if (wparam == SEARCH_TIMER) { KillTimer(window, SEARCH_TIMER); start_search(); }
        if (wparam == SAVE_TIMER) { KillTimer(window, SAVE_TIMER); save_position(); }
        if (wparam == HUD_TIMER) update_status();
        if (wparam == VERIFY_TIMER) verify_tick();
        return 0;
    case IR_REPLY:
        accept((IrReply *)lparam);
        ir_reply_free((IrReply *)lparam);
        return 0;
    case WM_CLOSE:
        ir_worker_stop(app.worker);
        app.worker = NULL;
        DestroyWindow(window);
        return 0;
    case WM_DESTROY:
        save_position();
        PostQuitMessage(0);
        return 0;
    }
    return DefWindowProcW(window, message, wparam, lparam);
}

static int keys(WPARAM key)
{
    if (pressed(VK_MENU)) return 0;
    if (key == VK_F12) { command(HUD); return 1; }
    if (key == VK_F9) { command(TOC); return 1; }
    if (key == VK_F3) { command(pressed(VK_SHIFT) ? FIND_PREVIOUS : FIND_NEXT); return 1; }
    if (pressed(VK_CONTROL)) {
        switch (key) {
        case 'O': command(OPEN); return 1;
        case 'F': command(FIND); return 1;
        case '0': case VK_NUMPAD0: command(ACTUAL); return 1;
        case VK_ADD: case VK_OEM_PLUS: command(ZOOM_IN); return 1;
        case VK_SUBTRACT: case VK_OEM_MINUS: command(ZOOM_OUT); return 1;
        }
        return 0;
    }
    if (key == VK_ESCAPE && app.searching) { command(FIND_CLOSE); return 1; }
    if (GetFocus() == app.search) {
        if (key != VK_RETURN) return 0;
        if (app.matches.count) command(pressed(VK_SHIFT) ? FIND_PREVIOUS : FIND_NEXT);
        else { KillTimer(app.window, SEARCH_TIMER); start_search(); }
        return 1;
    }
    if (GetFocus() == app.tree && key == VK_RETURN) {
        TVITEMW item = {0};
        item.mask = TVIF_PARAM;
        item.hItem = TreeView_GetSelection(app.tree);
        if (item.hItem && TreeView_GetItem(app.tree, &item) && (size_t)item.lParam != SIZE_MAX)
            move_page(IR_OUTLINE, (size_t)item.lParam);
        return 1;
    }
    switch (key) {
    case 'G': command(JUMP); return 1;
    case 'J': case VK_NEXT: command(NEXT); return 1;
    case 'K': case VK_PRIOR: command(PREVIOUS); return 1;
    case VK_HOME: command(FIRST); return 1;
    case VK_END: command(LAST); return 1;
    }
    return 0;
}

int WINAPI wWinMain(HINSTANCE instance, HINSTANCE previous, PWSTR arguments, int show)
{
    app.entry_ms = ir_now();
    (void)previous;
    (void)arguments;
    app.instance = instance;
    app.view = (IrView){960, 720, 96, 100, IR_LIGHT, IR_FIT_PAGE};
    int argc;
    wchar_t **argv = CommandLineToArgvW(GetCommandLineW(), &argc);
    if (!argv) return 2;
    const wchar_t *path = argc > 1 ? argv[1] : NULL;
    if (argc > 2 && (!wcscmp(argv[1], L"--verify") || !wcscmp(argv[1], L"--verify-drop"))) {
        app.verify_drop = !wcscmp(argv[1], L"--verify-drop");
        app.verify_path = argv[2];
        path = argc > 3 ? argv[3] : NULL;
        app.verify_query = argc > 4 ? argv[4] : NULL;
        app.verify_part = argc > 5 ? (size_t)_wcstoui64(argv[5], NULL, 10) : 0;
    }
    INITCOMMONCONTROLSEX common = {sizeof(common), ICC_TREEVIEW_CLASSES | ICC_STANDARD_CLASSES};
    InitCommonControlsEx(&common);
    ir_history_load(&app.history);
    WNDCLASSW window = {0};
    window.hInstance = instance;
    window.hCursor = LoadCursorW(NULL, IDC_ARROW);
    window.hIcon = LoadIconW(NULL, IDI_APPLICATION);
    window.lpszClassName = L"InstantReader";
    window.lpfnWndProc = window_proc;
    RegisterClassW(&window);
    window.lpszClassName = L"InstantReader.Canvas";
    window.lpfnWndProc = canvas_proc;
    RegisterClassW(&window);
    int width = 1000, height = 790;
    if (!app.verify_path) {
        int dpi = (int)GetDpiForSystem();
        RECT work;
        if (dpi && SystemParametersInfoW(SPI_GETWORKAREA, 0, &work, 0)) {
            width = min(MulDiv(width, dpi, 96), work.right - work.left);
            height = min(MulDiv(height, dpi, 96), work.bottom - work.top);
        }
    }
    HWND main = CreateWindowExW(app.verify_path ? WS_EX_NOACTIVATE : WS_EX_CONTROLPARENT,
        L"InstantReader", APP_TITLE, WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
        app.verify_path ? -16000 : CW_USEDEFAULT, app.verify_path ? -16000 : CW_USEDEFAULT,
        width, height, NULL, NULL, instance, NULL);
    int result = 2;
    if (main) {
        ShowWindow(main, app.verify_path ? SW_SHOWNOACTIVATE : (show ? show : SW_SHOWNORMAL));
        UpdateWindow(main);
        UpdateWindow(app.canvas);
        if (!app.verify_path) SetFocus(app.canvas);
        if (path && app.verify_drop) {
            if (!verify_file_drop(main, path)) PostQuitMessage(7);
        } else if (path) {
            PostMessageW(main, WM_OPEN_ARGUMENT, 0, (LPARAM)path);
        }
        if (app.verify_path) SetTimer(main, VERIFY_TIMER, 50, NULL);
        MSG message;
        int status;
        while ((status = GetMessageW(&message, NULL, 0, 0)) > 0) {
            if (message.message == WM_KEYDOWN && keys(message.wParam)) continue;
            if (message.message == WM_KEYDOWN && message.wParam == VK_TAB && IsDialogMessageW(main, &message)) continue;
            TranslateMessage(&message);
            DispatchMessageW(&message);
        }
        result = status < 0 ? 2 : (int)message.wParam;
        if (IsWindow(main)) SendMessageW(main, WM_CLOSE, 0, 0);
    }
    ir_worker_stop(app.worker);
    ir_frame_free(app.frame);
    ir_search_free(&app.matches);
    ir_history_free(&app.history);
    free(app.path);
    if (app.font) DeleteObject(app.font);
    if (app.title_font) DeleteObject(app.title_font);
    if (app.chrome) DeleteObject(app.chrome);
    LocalFree(argv);
    return result;
}
