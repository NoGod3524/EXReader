/* SPDX-License-Identifier: MIT */
#include "recent.h"

#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <wchar.h>

static int same_path(const wchar_t *a, const wchar_t *b)
{
    return CompareStringOrdinal(a, -1, b, -1, TRUE) == CSTR_EQUAL;
}

enum { HISTORY_LIMIT = 2048 };

static int grow(IrHistory *history)
{
    if (history->count < history->capacity) return 1;
    size_t capacity = history->capacity ? history->capacity * 2 : 16;
    if (capacity > HISTORY_LIMIT) return 0;
    IrRecent *items = realloc(history->items, capacity * sizeof(*items));
    if (!items) return 0;
    history->items = items;
    history->capacity = capacity;
    return 1;
}

static void clear(IrHistory *history)
{
    for (size_t i = 0; i < history->count; ++i) free(history->items[i].path);
    history->count = 0;
}

static void read_history(IrHistory *history)
{
    FILE *file = _wfopen(history->file, L"rb");
    if (!file) return;
    enum { LINE_SIZE = 32768 * 4 + 64 };
    char *line = malloc(LINE_SIZE);
    if (line) {
        clear(history);
        while (history->count < HISTORY_LIMIT && fgets(line, LINE_SIZE, file)) {
            size_t length = strlen(line);
            if (!length || line[length - 1] != '\n') break;
            line[--length] = 0;
            char *end;
            unsigned long long part = strtoull(line, &end, 10);
            if (end == line || *end != '\t' || part > SIZE_MAX) continue;
            const char *field = end + 1;
            unsigned long long page = strtoull(field, &end, 10);
            if (end == field || *end != '\t' || page > SIZE_MAX || !end[1]) continue;
            field = end + 1;
            unsigned long long offset = strtoull(field, &end, 10);
            if (end == field || *end != '\t' || offset > SIZE_MAX || !end[1]) continue;
            if (!grow(history)) break;
            wchar_t *path = ir_wide(end + 1, strlen(end + 1));
            if (path) history->items[history->count++] = (IrRecent){
                path, {(size_t)part, (size_t)page, (size_t)offset}};
        }
        free(line);
    }
    fclose(file);
}

void ir_history_load(IrHistory *history)
{
    DWORD count = GetEnvironmentVariableW(L"LOCALAPPDATA", NULL, 0);
    if (!count || count > 32700) return;
    size_t capacity = (size_t)count + 64;
    wchar_t *directory = calloc(capacity, sizeof(wchar_t));
    history->file = calloc(capacity, sizeof(wchar_t));
    history->temporary = calloc(capacity, sizeof(wchar_t));
    DWORD length = directory ? GetEnvironmentVariableW(L"LOCALAPPDATA", directory, count) : 0;
    if (length && length < count && history->file && history->temporary) {
        wcscat(directory, L"\\EXReader\\");
        CreateDirectoryW(directory, NULL);
        swprintf(history->file, capacity, L"%lsInstantReader.tsv", directory);
        swprintf(history->temporary, capacity, L"%lsInstantReader.tmp", directory);
        history->mutex = CreateMutexW(NULL, FALSE, L"Local\\EXReader.InstantReader.History");
        read_history(history);
    }
    free(directory);
}

const IrRecent *ir_history_find(const IrHistory *history, const wchar_t *path)
{
    for (size_t i = 0; i < history->count; ++i)
        if (same_path(history->items[i].path, path)) return &history->items[i];
    return NULL;
}

void ir_history_save(IrHistory *history, const wchar_t *path, IrPosition position)
{
    if (!history->mutex || !path) return;
    wchar_t *copy = _wcsdup(path);
    if (!copy) return;
    DWORD result = WaitForSingleObject(history->mutex, 60);
    if (result != WAIT_OBJECT_0 && result != WAIT_ABANDONED) { free(copy); return; }
    read_history(history);
    size_t index = 0;
    while (index < history->count && !same_path(history->items[index].path, path)) ++index;
    if (index == history->count) {
        if (history->count == HISTORY_LIMIT) {
            free(history->items[--index].path);
        } else if (grow(history)) {
            ++history->count;
        } else {
            free(copy);
            ReleaseMutex(history->mutex);
            return;
        }
    } else {
        free(history->items[index].path);
    }
    memmove(history->items + 1, history->items, index * sizeof(*history->items));
    history->items[0] = (IrRecent){copy, position};
    FILE *file = _wfopen(history->temporary, L"wb");
    if (file) {
        int ok = 1;
        for (size_t i = 0; ok && i < history->count; ++i) {
            const IrRecent *item = &history->items[i];
            char *utf8 = ir_utf8(item->path);
            ok = utf8 && fprintf(file, "%zu\t%zu\t%zu\t%s\n", item->position.part,
                item->position.page, item->position.offset, utf8) > 0;
            free(utf8);
        }
        if (fclose(file) == 0 && ok)
            MoveFileExW(history->temporary, history->file, MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH);
        DeleteFileW(history->temporary);
    }
    ReleaseMutex(history->mutex);
}

void ir_history_free(IrHistory *history)
{
    clear(history);
    free(history->items);
    if (history->mutex) CloseHandle(history->mutex);
    free(history->file);
    free(history->temporary);
    *history = (IrHistory){0};
}
