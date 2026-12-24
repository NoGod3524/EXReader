/* SPDX-License-Identifier: MIT */
#include <exr_android_import_entry.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>

static exr_status refuse(exr_error *error, exr_status code, const char *message) {
  if (error) {
    error->code = code;
    strncpy(error->message, message, sizeof(error->message) - 1);
    error->message[sizeof(error->message) - 1] = 0;
  }
  return code;
}

static uint64_t ceiling(exr_format format) {
  return format == EXR_EPUB || format == EXR_CBZ || format == EXR_PDF ? EXR_SIDELOAD_STREAM_LIMIT
                                                                       : EXR_SIDELOAD_MEMORY_LIMIT;
}

static exr_status poll_control(const exr_control *control, uint64_t done, uint64_t total,
    exr_error *error) {
  if (!control) return EXR_OK;
  if (control->cancelled && control->cancelled(control->context))
    return refuse(error, EXR_CANCELLED, "Import cancelled before committing");
  if (control->progress) control->progress(control->context, EXR_STAGE_READ, done, total);
  if (control->cancelled && control->cancelled(control->context))
    return refuse(error, EXR_CANCELLED, "Import cancelled before committing");
  return EXR_OK;
}

static exr_status import_bounded_memory(exr_library *library, const exr_android_import_request *request,
    exr_sideload_result *result, exr_error *error) {
  FILE *file = NULL;
  unsigned char *bytes = NULL;
  size_t total = (size_t)request->size;
  size_t at = 0;
  exr_status status = EXR_OK;
  status = poll_control(&request->control, 0, request->size, error);
  if (status != EXR_OK) return status;
  file = fopen(request->path, "rb");
  if (!file) return refuse(error, EXR_IO, "Cannot open staged file");
  bytes = (unsigned char *)malloc(total);
  if (!bytes) {
    fclose(file);
    return refuse(error, EXR_MEMORY, "Cannot allocate bounded import buffer");
  }
  while (at < total) {
    size_t want = total - at < 65536 ? total - at : 65536;
    size_t got;
    status = poll_control(&request->control, (uint64_t)at, request->size, error);
    if (status != EXR_OK) break;
    got = fread(bytes + at, 1, want, file);
    if (got == 0) {
      status = refuse(error, EXR_IO, "Staged file ended early or failed to read");
      break;
    }
    at += got;
  }
  if (status == EXR_OK && fgetc(file) != EOF)
    status = refuse(error, EXR_IO, "Staged file grew while reading");
  fclose(file);
  if (status == EXR_OK) status = poll_control(&request->control, request->size, request->size, error);
  if (status == EXR_OK)
    status = exr_library_import_unique(library, request->format, bytes, total, request->title,
        &result->book_id, &result->created, error);
  free(bytes);
  return status;
}

exr_status exr_android_import_commit(exr_library *library, const exr_android_import_request *request,
    exr_sideload_result *result, exr_error *error) {
  struct stat st;
  exr_sideload_options options;
  if (result) memset(result, 0, sizeof(*result));
  if (!library || !request || !result || request->struct_size < sizeof(*request))
    return refuse(error, EXR_ARGUMENT, "Invalid import request");
  if (request->format < EXR_TXT || request->format > EXR_PPTX)
    return refuse(error, EXR_ARGUMENT, "Unsupported format code");
  if (!request->path || request->path[0] != '/') return refuse(error, EXR_ARGUMENT, "A staged absolute path is required");
  if (request->size == 0 || request->size > ceiling(request->format))
    return refuse(error, EXR_LIMIT, "Staged size is outside the format ceiling");
  if (lstat(request->path, &st) != 0 || !S_ISREG(st.st_mode)) return refuse(error, EXR_IO, "Staged file is not a regular file");
  if ((uint64_t)st.st_size != request->size) return refuse(error, EXR_IO, "Staged file size changed");
  memset(&options, 0, sizeof(options));
  options.struct_size = sizeof(options);
  options.control = request->control;
  result->struct_size = sizeof(*result);
  if (request->format == EXR_PPT || request->format == EXR_PPTX)
    return import_bounded_memory(library, request, result, error);
  return exr_sideload_import_file(library, request->format, request->path, request->title, &options, result, error);
}
