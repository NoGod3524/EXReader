// SPDX-License-Identifier: MIT
#include "large_docs2.h"
#include <algorithm>
#include <cmath>
#include <cstdio>
#include <cstring>
#include <filesystem>
#include <memory>
#include <mutex>
#include <new>
#include <string>
#include <string_view>
#include <sys/stat.h>
#ifdef _WIN32
#ifndef NOMINMAX
#define NOMINMAX
#endif
#include <windows.h>
#include <fcntl.h>
#include <io.h>
#else
#include <fcntl.h>
#include <unistd.h>
#endif

namespace {
#include "../original-export/src/sha256.inc"

exr_status fail(exr_error *error, exr_status code, const char *message) {
    if (error) {
        error->code = code;
        std::snprintf(error->message, sizeof(error->message), "%s", message);
    }
    return code;
}

bool cancelled(const exr_control *c) {
    return c && c->cancelled && c->cancelled(c->context);
}

FILE *open_regular(const char *path, uint64_t &length) {
#ifdef _WIN32
    wchar_t wide[32768];
    if (!MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, path, -1, wide, 32768) ||
        wide[1] != ':' || (wide[2] != '\\' && wide[2] != '/')) return nullptr;
    HANDLE h = CreateFileW(wide, GENERIC_READ, FILE_SHARE_READ, nullptr, OPEN_EXISTING,
                           FILE_FLAG_OPEN_REPARSE_POINT, nullptr);
    if (h == INVALID_HANDLE_VALUE) return nullptr;
    BY_HANDLE_FILE_INFORMATION info{};
    if (GetFileType(h) != FILE_TYPE_DISK || !GetFileInformationByHandle(h, &info) ||
        (info.dwFileAttributes & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT))) {
        CloseHandle(h);
        return nullptr;
    }
    length = (uint64_t(info.nFileSizeHigh) << 32) | info.nFileSizeLow;
    int fd = _open_osfhandle(reinterpret_cast<intptr_t>(h), _O_RDONLY | _O_BINARY);
    if (fd < 0) { CloseHandle(h); return nullptr; }
    FILE *file = _fdopen(fd, "rb");
    if (!file) _close(fd);
#else
    if (*path != '/') return nullptr;
    int fd = open(path, O_RDONLY | O_CLOEXEC | O_NOFOLLOW | O_NONBLOCK);
    if (fd < 0) return nullptr;
    struct stat st{};
    if (fstat(fd, &st) || !S_ISREG(st.st_mode) || st.st_size < 0) {
        close(fd);
        return nullptr;
    }
    length = static_cast<uint64_t>(st.st_size);
    FILE *file = fdopen(fd, "rb");
    if (!file) close(fd);
#endif
    return file;
}

size_t file_read(void *ctx, uint64_t offset, void *dest, size_t size) {
    FILE *file = static_cast<FILE *>(ctx);
    if (offset > EXR2_LARGE_MAX_BYTES || fseek(file, static_cast<long>(offset), SEEK_SET)) return 0;
    return fread(dest, 1, size, file);
}
} // namespace

exr_status exr2_large_import(exr_library *library, exr_format format, const char *path,
                             const char *title, const exr_control *control,
                             exr2_large_result *out, exr_error *error) {
    if (out) *out = {};
    if (!library || !out || !path || (format != EXR_PDF && format != EXR_CBZ))
        return fail(error, EXR_ARGUMENT, "Invalid fixed import");
    exr2_large_result result{};
    std::unique_ptr<FILE, decltype(&fclose)> file(open_regular(path, result.bytes), fclose);
    if (!file) return fail(error, EXR_IO, "Cannot read staged document");
    if (!result.bytes) return fail(error, EXR_FORMAT, "Empty document");
    if (result.bytes > EXR2_LARGE_MAX_BYTES) return fail(error, EXR_LIMIT, "Document exceeds 128 MiB");

    Sha256 hash;
    hash.init();
    unsigned char buffer[32768];
    for (uint64_t at = 0; at < result.bytes;) {
        if (cancelled(control)) return fail(error, EXR_CANCELLED, "Import cancelled");
        size_t n = std::min<uint64_t>(sizeof(buffer), result.bytes - at);
        if (fread(buffer, 1, n, file.get()) != n) return fail(error, EXR_IO, "Short document read");
        hash.update(buffer, n);
        at += n;
        if (control && control->progress)
            control->progress(control->context, EXR_STAGE_READ, at, result.bytes);
    }
    if (fgetc(file.get()) != EOF || ferror(file.get()))
        return fail(error, EXR_IO, "Staged document changed");
    unsigned char digest[32];
    hash.finish(digest);
    constexpr char hex[] = "0123456789abcdef";
    for (size_t i = 0; i < sizeof(digest); ++i) {
        result.sha256[i * 2] = hex[digest[i] >> 4];
        result.sha256[i * 2 + 1] = hex[digest[i] & 15];
    }
    if (cancelled(control)) return fail(error, EXR_CANCELLED, "Import cancelled");
    exr_status status;
    if (format == EXR_PDF) {
        // The SDK freezes this private path into a disk-backed snapshot.
        status = exr_library_import_file_unique(library, format, path, title, &result.id,
                                                &result.created, error);
    } else {
        exr_source source{result.bytes, file_read, nullptr, file.get(), {}};
        if (control) source.control = *control;
        status = exr_library_import_source_unique(library, format, &source, title, &result.id,
                                                  &result.created, error);
    }
    if (status == EXR_OK) *out = result;
    return status;
}

struct exr2_large_document {
    exr_fixed_document *fixed{};
    exr_source source{};
    uint64_t bytes_read{};
    uint32_t permissions{UINT32_MAX};
    bool cached{};
    ~exr2_large_document() {
        exr_fixed_free(fixed);
        if (source.release) source.release(source.context);
    }
};

static exr_status pdf_read(void *ctx, uint64_t offset, void *buffer, size_t length, size_t *read) {
    auto &doc = *static_cast<exr2_large_document *>(ctx);
    auto &src = doc.source;
    *read = 0;
    if (offset > src.size || length > src.size - offset) return EXR_IO;
    *read = src.read_at(src.context, offset, buffer, length);
    doc.bytes_read += *read;
    return *read == length ? EXR_OK : EXR_IO;
}

#include "read_cache.inc"

exr_status exr2_large_open_cached(exr_library *library, int64_t book, exr_format format,
                                  const exr_fixed_open_options *options, const char *root,
                                  uint64_t bytes, const char *sha256,
                                  exr2_large_document **out, exr_error *error) {
    if (out) *out = nullptr;
    if (!out || !library || book <= 0 || (format != EXR_PDF && format != EXR_CBZ) ||
        (options && options->struct_size != sizeof(*options)))
        return fail(error, EXR_ARGUMENT, "Invalid fixed open");
    exr_fixed_open_options opts{};
    opts.struct_size = sizeof(opts);
    if (options) opts = *options;
    if (cancelled(&opts.control)) return fail(error, EXR_CANCELLED, "Open cancelled");
    std::unique_ptr<exr2_large_document> doc(new (std::nothrow) exr2_large_document);
    if (!doc) return fail(error, EXR_MEMORY, "Document allocation failed");
    auto status = exr_library_source(library, book, &doc->source, error);
    if (status != EXR_OK) return status;
    if (doc->source.size > EXR2_LARGE_MAX_BYTES)
        return fail(error, EXR_LIMIT, "Stored document exceeds 128 MiB");
    const bool check_cache = root && bytes == doc->source.size && cache_size(bytes);
    // Check the stored format before the SDK streaming call. Passing a PDF
    // to its CBZ branch would otherwise allocate a full anonymous mapping.
    if (check_cache || format == EXR_CBZ) {
        exr_book *books = nullptr;
        size_t count = 0;
        status = exr_library_books(library, nullptr, &books, &count, error);
        if (status != EXR_OK) return status;
        bool matches = false;
        for (size_t i = 0; i < count; ++i)
            if (books[i].id == book) matches = books[i].format == format;
        exr_books_free(books, count);
        if (!matches) return fail(error, EXR_FORMAT, "Stored format mismatch");
    }
    if (check_cache) {
        attach_cache(*doc, root, format, bytes, sha256, opts);
        if (cancelled(&opts.control)) return fail(error, EXR_CANCELLED, "Open cancelled");
    }
    if (format == EXR_PDF) {
        exr_pdf_security_info security{};
        security.struct_size = sizeof(security);
        if (!opts.pdf_security) opts.pdf_security = &security;
        exr_byte_source bytes{pdf_read, doc.get(), doc->source.size, 65536, 2 * 1024 * 1024};
        status = exr_fixed_open_source(format, &bytes, &opts, &doc->fixed, error);
        if (status == EXR_OK && !opts.pdf_security->owner_authenticated)
            doc->permissions = opts.pdf_security->permissions;
    } else if (!doc->cached) {
        doc->source.release(doc->source.context);
        doc->source = {};
        status = exr_library_fixed_source(library, book, &opts, &doc->fixed, error);
    }
    if (status != EXR_OK) return status;
    if (!exr_fixed_page_count(doc->fixed)) return fail(error, EXR_FORMAT, "Empty page directory");
    *out = doc.release();
    return EXR_OK;
}

exr_status exr2_large_open(exr_library *library, int64_t book, exr_format format,
                           const exr_fixed_open_options *options,
                           exr2_large_document **out, exr_error *error) {
    return exr2_large_open_cached(library, book, format, options, nullptr, 0, nullptr, out, error);
}

int exr2_large_cache_hit(const exr2_large_document *doc) { return doc && doc->cached; }
void exr2_large_close(exr2_large_document *doc) { delete doc; }
exr_fixed_document *exr2_large_handle(exr2_large_document *doc) { return doc ? doc->fixed : nullptr; }
int exr2_large_permits(const exr2_large_document *doc, uint32_t flags) {
    return doc && (doc->permissions & flags) == flags;
}
uint64_t exr2_large_pdf_bytes_read(const exr2_large_document *doc) { return doc ? doc->bytes_read : 0; }

exr_status exr2_large_text(exr2_large_document *doc, size_t page, const exr_control *control,
                           exr_fixed_text **out, exr_error *error) {
    if (out) *out = nullptr;
    if (!doc || !out) return fail(error, EXR_ARGUMENT, "Invalid text request");
    if (!exr2_large_permits(doc, EXR_PDF_PERMIT_COPY))
        return fail(error, EXR_UNSUPPORTED, "PDF text extraction restricted");
    return exr_fixed_load_text(doc->fixed, page, control, out, error);
}

exr_status exr2_large_viewport(exr2_large_document *doc, size_t page, double scale,
                               const exr_control *control, exr_viewport *out, exr_error *error) {
    if (out) *out = {};
    if (!doc || !out || !std::isfinite(scale) || scale <= 0)
        return fail(error, EXR_ARGUMENT, "Invalid viewport");
    if (cancelled(control)) return fail(error, EXR_CANCELLED, "Page cancelled");
    const exr_fixed_page *p = nullptr;
    auto status = exr_fixed_page_at(doc->fixed, page, control, &p, error);
    return status == EXR_OK ? exr_viewport_create(&p->geometry, scale, out, error) : status;
}

exr_status exr2_large_render(exr2_large_document *doc, size_t page, double scale,
                             const exr_control *control, exr_bitmap *out, exr_error *error) {
    if (!out) return fail(error, EXR_ARGUMENT, "Missing bitmap");
    *out = {};
    exr_viewport view{};
    auto status = exr2_large_viewport(doc, page, scale, control, &view, error);
    if (status != EXR_OK) return status;
    if (view.width > 4096 || view.height > 4096 || ceil(view.width) * ceil(view.height) > 8000000)
        return fail(error, EXR_LIMIT, "Reduce page scale");
    exr_fixed_render_options opts{};
    opts.channels = 4;
    opts.background = 0xffffffff;
    if (control) opts.control = *control;
    return exr_fixed_render_ex(doc->fixed, page, scale, &opts, out, error);
}
