/* SPDX-License-Identifier: MIT */
#ifndef INSTANT_READER_WORKER_H
#define INSTANT_READER_WORKER_H

#include "engine.h"

#define IR_REPLY (WM_APP + 1)

typedef enum { IR_FRAME_REPLY, IR_COUNT_REPLY, IR_OUTLINE_REPLY, IR_SEARCH_REPLY } IrReplyKind;

typedef struct {
    IrReplyKind kind;
    LONG book, serial;
    exr_status status;
    exr_error error;
    IrFrame *frame;
    size_t number, total;
    int cached;
    IrOutline outline;
    IrSearch search;
} IrReply;

typedef struct {
    LONG book, serial;
    IrMove move;
    IrView view;
    IrPosition position;
    size_t target;
    IrHit hit;
    int marked;
    wchar_t *path; /* Transferred to the worker when opening a new document. */
} IrRequest;

typedef struct IrWorker IrWorker;

IrWorker *ir_worker_start(HWND target);
void ir_worker_stop(IrWorker *worker);
void ir_worker_view(IrWorker *worker, IrRequest request);
void ir_worker_outline(IrWorker *worker, LONG book);
int ir_worker_search(IrWorker *worker, LONG book, LONG serial, const wchar_t *path, const char *query);
void ir_worker_cancel_search(IrWorker *worker, LONG serial);
void ir_reply_free(IrReply *reply);

#endif
