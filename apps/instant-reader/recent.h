/* SPDX-License-Identifier: MIT */
#ifndef INSTANT_READER_RECENT_H
#define INSTANT_READER_RECENT_H

#include "engine.h"

#define IR_RECENT_COUNT 8

typedef struct {
    wchar_t *path;
    IrPosition position;
} IrRecent;

typedef struct {
    wchar_t *file, *temporary;
    HANDLE mutex;
    IrRecent *items;
    size_t count, capacity;
} IrHistory;

void ir_history_load(IrHistory *history);
void ir_history_save(IrHistory *history, const wchar_t *path, IrPosition position);
void ir_history_free(IrHistory *history);
const IrRecent *ir_history_find(const IrHistory *history, const wchar_t *path);

#endif
