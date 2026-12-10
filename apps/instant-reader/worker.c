/* SPDX-License-Identifier: MIT */
#include "worker.h"

#include <process.h>
#include <stdlib.h>
#include <string.h>
#include <wchar.h>

typedef struct {
    LONG serial, book;
    wchar_t *path;
    char *query;
} SearchRequest;

struct IrWorker {
    HWND target;
    HANDLE event, thread, search_event, search_thread;
    CRITICAL_SECTION mutex;
    volatile LONG stopping, book_serial, view_serial, search_serial;
    IrRequest request;
    LONG outline_book;
    SearchRequest search;
};

typedef struct {
    IrWorker *worker;
    LONG serial;
    volatile LONG *wanted;
} Cancellation;

typedef struct {
    IrBook *book;
    exr_font *font[2];
    IrFrame *cache[3];
    IrPosition position;
    IrView view;
    LONG book_id, serial;
    int visible, prefetch, counting;
} Display;

static LONG read_long(volatile LONG *value)
{
    return InterlockedCompareExchange(value, 0, 0);
}

static int stop_operation(void *context)
{
    Cancellation *operation = context;
    return read_long(&operation->worker->stopping) ||
        read_long(operation->wanted) != operation->serial;
}

void ir_reply_free(IrReply *reply)
{
    if (!reply) return;
    ir_frame_free(reply->frame);
    ir_outline_free(&reply->outline);
    ir_search_free(&reply->search);
    free(reply);
}

static IrReply *new_reply(IrReplyKind kind, LONG book, LONG serial)
{
    IrReply *reply = calloc(1, sizeof(*reply));
    if (reply) {
        reply->kind = kind;
        reply->book = book;
        reply->serial = serial;
    }
    return reply;
}

static void post(IrWorker *worker, IrReply *reply)
{
    if (reply && !PostMessageW(worker->target, IR_REPLY, 0, (LPARAM)reply))
        ir_reply_free(reply);
}

static void clear_cache(Display *display)
{
    for (size_t i = 0; i < ARRAYSIZE(display->cache); ++i) {
        ir_frame_free(display->cache[i]);
        display->cache[i] = NULL;
    }
}

static IrFrame *take_cached(Display *display, IrPosition position)
{
    for (size_t i = 0; i < ARRAYSIZE(display->cache); ++i) {
        IrFrame *frame = display->cache[i];
        if (frame && frame->position.part == position.part && frame->position.page == position.page) {
            memmove(display->cache + 1, display->cache, i * sizeof(*display->cache));
            display->cache[0] = frame;
            return ir_frame_ref(frame);
        }
    }
    return NULL;
}

static void cache_frame(Display *display, IrFrame *frame)
{
    size_t bytes = (size_t)frame->pixels.height * frame->pixels.stride;
    ir_frame_free(display->cache[ARRAYSIZE(display->cache) - 1]);
    memmove(display->cache + 1, display->cache, (ARRAYSIZE(display->cache) - 1) * sizeof(*display->cache));
    display->cache[0] = ir_frame_ref(frame);
    for (size_t i = 1; i < ARRAYSIZE(display->cache); ++i) {
        IrFrame *old = display->cache[i];
        if (!old) continue;
        bytes += (size_t)old->pixels.height * old->pixels.stride;
        if (bytes > 40u * 1024 * 1024) {
            ir_frame_free(old);
            display->cache[i] = NULL;
        }
    }
}

static void render_request(IrWorker *worker, Display *display, const IrRequest *request,
                           const exr_control *control)
{
    IrReply *reply = new_reply(IR_FRAME_REPLY, request->book, request->serial);
    if (!reply) return;
    display->serial = request->serial;
    if (request->path) {
        clear_cache(display);
        ir_close(display->book);
        display->book = NULL;
        display->book_id = request->book;
        display->visible = 0;
        int reflow = ir_reflow_path(request->path);
        if (!display->font[reflow])
            reply->status = ir_font(reflow, &display->font[reflow], &reply->error);
        if (reply->status == EXR_OK)
            reply->status = ir_open(request->path, display->font[reflow], control, &display->book, &reply->error);
    }
    if (reply->status == EXR_OK && display->book && display->book_id == request->book) {
        int changed = !ir_same_view(display->view, request->view);
        if (changed) clear_cache(display);
        display->view = request->view;
        ir_set_view(display->book, request->view);
        IrPosition base = request->position, position;
        if (changed && (request->move == IR_NEXT || request->move == IR_PREVIOUS))
            reply->status = ir_go(display->book, IR_POSITION, base, 0, &base, &reply->error);
        if (reply->status == EXR_OK)
            reply->status = ir_go(display->book, request->move, base, request->target, &position, &reply->error);
        if (reply->status == EXR_OK && !request->marked) {
            reply->frame = take_cached(display, position);
            reply->cached = reply->frame != NULL;
        }
        if (reply->status == EXR_OK && !reply->frame) {
            reply->status = ir_render(display->book, position, request->marked ? &request->hit : NULL,
                &reply->frame, &reply->error);
            if (reply->frame && !request->marked) cache_frame(display, reply->frame);
        }
        if (reply->frame) {
            display->position = reply->frame->position;
            display->visible = 1;
            display->prefetch = 2;
            display->counting = 1;
            ir_numbers(display->book, display->position, &reply->number, &reply->total);
            if (reply->total) display->counting = 0;
        }
    }
    if (stop_operation(control->context)) ir_reply_free(reply);
    else post(worker, reply);
}

static void prefetch(Display *display)
{
    exr_error error = {0};
    IrPosition position;
    IrMove move = display->prefetch-- == 2 ? IR_NEXT : IR_PREVIOUS;
    if (ir_go(display->book, move, display->position, 0, &position, &error) != EXR_OK ||
        (position.part == display->position.part && position.page == display->position.page)) return;
    IrFrame *frame = take_cached(display, position);
    if (!frame && ir_render(display->book, position, NULL, &frame, &error) == EXR_OK)
        cache_frame(display, frame);
    ir_frame_free(frame);
}

static unsigned __stdcall display_loop(void *context)
{
    IrWorker *worker = context;
    Cancellation operation = {worker, 0, &worker->view_serial};
    exr_control control = {stop_operation, NULL, &operation};
    Display display = {0};
    while (!read_long(&worker->stopping)) {
        EnterCriticalSection(&worker->mutex);
        IrRequest request = worker->request;
        worker->request = (IrRequest){0};
        LONG outline_book = worker->outline_book;
        if (!request.serial && outline_book) worker->outline_book = 0;
        LeaveCriticalSection(&worker->mutex);
        if (request.serial) {
            operation.serial = request.serial;
            render_request(worker, &display, &request, &control);
            free(request.path);
            continue;
        }
        if (outline_book && display.visible && display.book_id == outline_book) {
            IrReply *reply = new_reply(IR_OUTLINE_REPLY, outline_book, display.serial);
            if (reply) {
                /* An outline remains valid through view changes. */
                operation.serial = outline_book;
                operation.wanted = &worker->book_serial;
                reply->status = ir_outline(display.book, &reply->outline, &reply->error);
                operation.wanted = &worker->view_serial;
                operation.serial = display.serial;
                post(worker, reply);
            }
            continue;
        }
        if (display.visible && !stop_operation(&operation)) {
            if (display.prefetch) { prefetch(&display); continue; }
            if (display.counting) {
                int done;
                exr_status status = ir_count_step(display.book, &done, NULL);
                if (done || status != EXR_OK) {
                    display.counting = 0;
                    if (done) {
                        IrReply *reply = new_reply(IR_COUNT_REPLY, display.book_id, display.serial);
                        if (reply) {
                            ir_numbers(display.book, display.position, &reply->number, &reply->total);
                            post(worker, reply);
                        }
                    }
                }
                continue;
            }
        }
        WaitForSingleObject(worker->event, INFINITE);
    }
    clear_cache(&display);
    ir_close(display.book);
    exr_font_free(display.font[0]);
    exr_font_free(display.font[1]);
    return 0;
}

static void free_search(SearchRequest request)
{
    free(request.path);
    free(request.query);
}

static unsigned __stdcall search_loop(void *context)
{
    IrWorker *worker = context;
    while (WaitForSingleObject(worker->search_event, INFINITE) == WAIT_OBJECT_0 &&
           !read_long(&worker->stopping)) {
        EnterCriticalSection(&worker->mutex);
        SearchRequest request = worker->search;
        worker->search = (SearchRequest){0};
        LeaveCriticalSection(&worker->mutex);
        if (!request.path) continue;
        Cancellation operation = {worker, request.serial, &worker->search_serial};
        exr_control control = {stop_operation, NULL, &operation};
        IrReply *reply = new_reply(IR_SEARCH_REPLY, request.book, request.serial);
        if (reply) {
            reply->status = ir_search(request.path, request.query, &control, &reply->search, &reply->error);
            if (stop_operation(&operation)) ir_reply_free(reply);
            else post(worker, reply);
        }
        free_search(request);
    }
    return 0;
}

IrWorker *ir_worker_start(HWND target)
{
    IrWorker *worker = calloc(1, sizeof(*worker));
    if (!worker) return NULL;
    worker->target = target;
    InitializeCriticalSection(&worker->mutex);
    worker->event = CreateEventW(NULL, FALSE, FALSE, NULL);
    if (worker->event)
        worker->thread = (HANDLE)_beginthreadex(NULL, 0, display_loop, worker, 0, NULL);
    if (!worker->thread) {
        ir_worker_stop(worker);
        return NULL;
    }
    return worker;
}

void ir_worker_stop(IrWorker *worker)
{
    if (!worker) return;
    InterlockedExchange(&worker->stopping, 1);
    if (worker->event) SetEvent(worker->event);
    if (worker->search_event) SetEvent(worker->search_event);
    if (worker->thread) { WaitForSingleObject(worker->thread, INFINITE); CloseHandle(worker->thread); }
    if (worker->search_thread) { WaitForSingleObject(worker->search_thread, INFINITE); CloseHandle(worker->search_thread); }
    if (worker->event) CloseHandle(worker->event);
    if (worker->search_event) CloseHandle(worker->search_event);
    free(worker->request.path);
    free_search(worker->search);
    DeleteCriticalSection(&worker->mutex);
    free(worker);
    MSG message;
    while (PeekMessageW(&message, NULL, IR_REPLY, IR_REPLY, PM_REMOVE))
        ir_reply_free((IrReply *)message.lParam);
}

void ir_worker_view(IrWorker *worker, IrRequest request)
{
    EnterCriticalSection(&worker->mutex);
    free(worker->request.path);
    worker->request = request;
    InterlockedExchange(&worker->book_serial, request.book);
    InterlockedExchange(&worker->view_serial, request.serial);
    LeaveCriticalSection(&worker->mutex);
    SetEvent(worker->event);
}

void ir_worker_outline(IrWorker *worker, LONG book)
{
    EnterCriticalSection(&worker->mutex);
    worker->outline_book = book;
    LeaveCriticalSection(&worker->mutex);
    SetEvent(worker->event);
}

int ir_worker_search(IrWorker *worker, LONG book, LONG serial, const wchar_t *path, const char *query)
{
    SearchRequest request = {serial, book, _wcsdup(path), _strdup(query)};
    if (!worker->search_event) worker->search_event = CreateEventW(NULL, FALSE, FALSE, NULL);
    if (!worker->search_thread && worker->search_event)
        worker->search_thread = (HANDLE)_beginthreadex(NULL, 0, search_loop, worker, 0, NULL);
    if (!request.path || !request.query || !worker->search_thread) {
        free_search(request);
        return 0;
    }
    EnterCriticalSection(&worker->mutex);
    free_search(worker->search);
    worker->search = request;
    InterlockedExchange(&worker->search_serial, serial);
    LeaveCriticalSection(&worker->mutex);
    SetEvent(worker->search_event);
    return 1;
}

void ir_worker_cancel_search(IrWorker *worker, LONG serial)
{
    EnterCriticalSection(&worker->mutex);
    free_search(worker->search);
    worker->search = (SearchRequest){0};
    InterlockedExchange(&worker->search_serial, serial);
    LeaveCriticalSection(&worker->mutex);
}
