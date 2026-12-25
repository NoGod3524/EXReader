/* SPDX-License-Identifier: MIT */
#include "large_docs2.h"
#include <exr/pdf.h>

typedef struct {
  exr2_large_document *doc;
  exr_font *font;
} large_reader;

static void large_release(large_reader *reader) {
  if (!reader) return;
  exr2_large_close(reader->doc);
  if (reader->font) exr_font_free(reader->font);
  free(reader);
}

JNIEXPORT jlongArray JNICALL Java_org_exreader_host_NativeLarge_nativeImport(
    JNIEnv *env, jclass cls, jlong db, jstring path, jint format, jstring title, jobject task) {
  (void)cls;
  exr_library *lib = library(env, db);
  host_fixed_cancel cancel;
  exr_control control;
  exr_error error = {0};
  exr2_large_result result = {0};
  if (!lib || !host_fixed_bind_cancel(env, task, &cancel, &control)) return NULL;
  jlongArray out = (*env)->NewLongArray(env, 2);
  if (!out) return NULL;
  char *file = input_string(env, path);
  char *name = file ? input_string(env, title) : NULL;
  exr_status status = file && name ? exr2_large_import(lib, (exr_format)format, file, name,
      &control, &result, &error) : EXR_ARGUMENT;
  free(file);
  free(name);
  if ((*env)->ExceptionCheck(env)) return NULL;
  if (status != EXR_OK) {
    throw_status(env, status, &error, "Large document import failed");
    return NULL;
  }
  jlong values[] = {result.id, result.created};
  (*env)->SetLongArrayRegion(env, out, 0, 2, values);
  return out;
}

JNIEXPORT void JNICALL Java_org_exreader_host_NativeLarge_nativeCache(
    JNIEnv *env, jclass cls, jstring root, jint format, jstring path, jlong size,
    jstring sha, jobject task) {
  (void)cls;
  host_fixed_cancel cancel;
  exr_control control;
  if (!root || !sha || !host_fixed_bind_cancel(env, task, &cancel, &control)) return;
  char *dir = input_string(env, root);
  char *digest = dir ? input_string(env, sha) : NULL;
  char *file = digest && path ? input_string(env, path) : NULL;
  if (digest && file) {
    exr_error ignored = {0};
    exr2_large_cache_store(dir, (exr_format)format, file, size, digest, &control, &ignored);
  } else if (digest && !path) {
    exr2_large_cache_remove(dir, (exr_format)format, digest);
  }
  free(file);
  free(digest);
  free(dir);
}

JNIEXPORT jlong JNICALL Java_org_exreader_host_NativeLarge_nativeOpen(
    JNIEnv *env, jclass cls, jlong db, jlong book, jint format, jbyteArray font, jobject task,
    jintArray info, jstring root, jlong size, jstring sha) {
  (void)cls;
  exr_library *lib = library(env, db);
  host_fixed_cancel cancel;
  exr_fixed_open_options options = {0};
  exr_error error = {0};
  if (!lib || !host_fixed_bind_cancel(env, task, &cancel, &options.control)) return 0;
  large_reader *reader = calloc(1, sizeof(*reader));
  if (!reader) { throw_status(env, EXR_MEMORY, NULL, "Reader allocation failed"); return 0; }
  exr_status status = EXR_OK;
  if (format == EXR_PDF && font) {
    jsize size = (*env)->GetArrayLength(env, font);
    jbyte *bytes = (*env)->GetByteArrayElements(env, font, NULL);
    if (!bytes) { large_release(reader); return 0; }
    exr_font_input input = {0};
    input.data = bytes;
    input.size = (size_t)size;
    status = exr_font_create(&input, 1, &reader->font, &error);
    (*env)->ReleaseByteArrayElements(env, font, bytes, JNI_ABORT);
  }
  options.struct_size = sizeof(options);
  options.fallback_font = reader->font;
  char *dir = root ? input_string(env, root) : NULL;
  char *digest = dir && sha ? input_string(env, sha) : NULL;
  if (status == EXR_OK && !(*env)->ExceptionCheck(env)) {
    status = exr2_large_open_cached(lib, book, (exr_format)format, &options,
                                   dir, size, digest, &reader->doc, &error);
    if (status == EXR_OK && dir && digest && !exr2_large_cache_hit(reader->doc)
        && !(*env)->ExceptionCheck(env)) {
      exr_error ignored = {0};
      exr2_large_cache_restore(dir, (exr_format)format, lib, book, size,
                               digest, &options.control, &ignored);
    }
  }
  free(digest);
  free(dir);
  if (status == EXR_OK && !(*env)->ExceptionCheck(env)) {
    size_t count = exr_fixed_page_count(exr2_large_handle(reader->doc));
    if (!count || count > INT_MAX) status = EXR_LIMIT;
    else {
      jint values[] = {(jint)count, exr2_large_permits(reader->doc, EXR_PDF_PERMIT_COPY),
                       exr2_large_permits(reader->doc, EXR_PDF_PERMIT_ANNOTATE),
                       exr2_large_cache_hit(reader->doc)};
      (*env)->SetIntArrayRegion(env, info, 0, 4, values);
    }
  }
  if (status != EXR_OK || (*env)->ExceptionCheck(env)) {
    large_release(reader);
    if (!(*env)->ExceptionCheck(env)) throw_status(env, status, &error, "Large document open failed");
    return 0;
  }
  return (jlong)(intptr_t)reader;
}

JNIEXPORT jdoubleArray JNICALL Java_org_exreader_host_NativeLarge_nativeViewport(
    JNIEnv *env, jclass cls, jlong handle, jint page, jobject task) {
  (void)cls;
  large_reader *r = (large_reader *)(intptr_t)handle;
  host_fixed_cancel cancel;
  exr_control control;
  exr_error error = {0};
  exr_viewport viewport = {0};
  if (!r || !host_fixed_bind_cancel(env, task, &cancel, &control)) return NULL;
  exr_status status = exr2_large_viewport(r->doc, page, 1, &control, &viewport, &error);
  if ((*env)->ExceptionCheck(env)) return NULL;
  if (status != EXR_OK) {
    throw_status(env, status, &error, "Cannot read page dimensions");
    return NULL;
  }
  jdouble values[8] = {0};
  memcpy(values, viewport.matrix, sizeof(viewport.matrix));
  values[6] = viewport.width;
  values[7] = viewport.height;
  jdoubleArray out = (*env)->NewDoubleArray(env, 8);
  if (out) (*env)->SetDoubleArrayRegion(env, out, 0, 8, values);
  return out;
}

JNIEXPORT jbyteArray JNICALL Java_org_exreader_host_NativeLarge_nativeRender(
    JNIEnv *env, jclass cls, jlong handle, jint page, jdouble scale, jobject task, jintArray meta) {
  (void)cls;
  large_reader *r = (large_reader *)(intptr_t)handle;
  host_fixed_cancel cancel;
  exr_control control;
  exr_error error = {0};
  exr_bitmap bitmap = {0};
  if (!r || !host_fixed_bind_cancel(env, task, &cancel, &control)) return NULL;
  exr_status status = exr2_large_render(r->doc, page, scale, &control, &bitmap, &error);
  jbyteArray pixels = NULL;
  if (status == EXR_OK && !(*env)->ExceptionCheck(env)) {
    uint64_t size = (uint64_t)bitmap.height * bitmap.stride;
    if (size && size <= 32u * 1024 * 1024 && bitmap.channels == 4 && bitmap.pixels) {
      jint values[] = {(jint)bitmap.width, (jint)bitmap.height, (jint)bitmap.stride, 4};
      (*env)->SetIntArrayRegion(env, meta, 0, 4, values);
      pixels = (*env)->NewByteArray(env, (jsize)size);
      if (pixels) (*env)->SetByteArrayRegion(env, pixels, 0, (jsize)size, (jbyte *)bitmap.pixels);
    } else status = EXR_LIMIT;
  }
  exr_bitmap_free(&bitmap);
  if (status != EXR_OK && !(*env)->ExceptionCheck(env))
    throw_status(env, status, &error, "Large page render failed");
  return pixels;
}

static exr_fixed_text *large_page_text(JNIEnv *env, large_reader *r, jint page,
                                       const exr_control *control) {
  if (!r || page < 0 || !exr2_large_permits(r->doc, EXR_PDF_PERMIT_COPY)) return NULL;
  exr_fixed_text *text = NULL;
  exr_error error = {0};
  exr_status status = exr2_large_text(r->doc, page, control, &text, &error);
  if (status == EXR_OK && !(*env)->ExceptionCheck(env)) return text;
  if (text) exr_fixed_text_free(text);
  if (status != EXR_UNSUPPORTED && !(*env)->ExceptionCheck(env))
    throw_status(env, status, &error, "Cannot read PDF page text");
  return NULL;
}

JNIEXPORT jobject JNICALL Java_org_exreader_host_NativeLarge_nativeText(
    JNIEnv *env, jclass cls, jlong handle, jint page, jobject task) {
  (void)cls;
  host_fixed_cancel cancel;
  exr_control control;
  if (!host_fixed_bind_cancel(env, task, &cancel, &control)) return NULL;
  exr_fixed_text *text = large_page_text(env, (large_reader *)(intptr_t)handle, page, &control);
  if (!text) return NULL;
  jobject out = NULL;
  size_t size = 0, count = 0;
  const char *bytes = exr_fixed_text_string(text, &size);
  const exr_text_region *regions = exr_fixed_text_regions(text, &count);
  // Bound both JNI arrays and the host's per-region layout objects independently
  // of file size. A graphics-only or overly dense page can still be rendered.
  if (!size || size > 4u * 1024 * 1024 || count > 65536) goto done;
  jbyteArray utf8 = (*env)->NewByteArray(env, (jsize)size);
  if (!utf8) goto done;
  (*env)->SetByteArrayRegion(env, utf8, 0, (jsize)size, (const jbyte *)bytes);
  if ((*env)->ExceptionCheck(env)) goto done;
  jlongArray ranges = (*env)->NewLongArray(env, (jsize)(count * 2));
  if (!ranges) goto done;
  jdoubleArray quads = (*env)->NewDoubleArray(env, (jsize)(count * 8));
  if (!quads) goto done;
  jintArray flags = (*env)->NewIntArray(env, (jsize)count);
  if (!flags) goto done;
  for (size_t begin = 0; begin < count; begin += 128) {
    if (host_fixed_cancelled(&cancel)) goto done;
    jlong offsets[256];
    jdouble points[1024];
    jint attributes[128];
    size_t n = count - begin < 128 ? count - begin : 128;
    for (size_t i = 0; i < n; ++i) {
      const exr_text_region *region = regions + begin + i;
      offsets[2*i] = (jlong)region->start;
      offsets[2*i+1] = (jlong)region->end;
      memcpy(points + i*8, region->quad, sizeof(region->quad));
      attributes[i] = (jint)region->flags;
    }
    (*env)->SetLongArrayRegion(env, ranges, (jsize)(2*begin), (jsize)(2*n), offsets);
    if ((*env)->ExceptionCheck(env)) goto done;
    (*env)->SetDoubleArrayRegion(env, quads, (jsize)(8*begin), (jsize)(8*n), points);
    if ((*env)->ExceptionCheck(env)) goto done;
    (*env)->SetIntArrayRegion(env, flags, (jsize)begin, (jsize)n, attributes);
    if ((*env)->ExceptionCheck(env)) goto done;
  }
  jclass type = (*env)->FindClass(env, "org/exreader/EXReader$TextPage");
  if (!type) goto done;
  jmethodID ctor = (*env)->GetMethodID(env, type, "<init>", "([B[J[D[I)V");
  if (ctor) out = (*env)->NewObject(env, type, ctor, utf8, ranges, quads, flags);
done:
  exr_fixed_text_free(text);
  return out;
}

JNIEXPORT jlongArray JNICALL Java_org_exreader_host_NativeLarge_nativeFind(
    JNIEnv *env, jclass cls, jlong handle, jint page, jlong from, jbyteArray query, jobject task) {
  (void)cls;
  host_fixed_cancel cancel;
  exr_control control;
  if (!host_fixed_bind_cancel(env, task, &cancel, &control)) return NULL;
  jsize length = (*env)->GetArrayLength(env, query);
  if (length <= 0 || length > 16384 || from < 0 || (uint64_t)from > SIZE_MAX) {
    throw_argument(env, "Invalid search selector");
    return NULL;
  }
  exr_fixed_text *text = large_page_text(env, (large_reader *)(intptr_t)handle, page, &control);
  if (!text) return NULL;
  jbyte *needle = (*env)->GetByteArrayElements(env, query, NULL);
  if (!needle) { exr_fixed_text_free(text); return NULL; }
  exr_error error = {0};
  exr_status status = EXR_OK;
  jlong results[64];
  jsize found = 0;
  size_t offset = (size_t)from;
  while (found < 64) {
    size_t start, end;
    status = exr_fixed_text_find(text, (const char *)needle, (size_t)length, offset,
                                 &control, &start, &end, &error);
    if (status != EXR_OK || start == SIZE_MAX || end <= start) break;
    results[found++] = (jlong)start;
    results[found++] = (jlong)end;
    offset = end;
  }
  (*env)->ReleaseByteArrayElements(env, query, needle, JNI_ABORT);
  exr_fixed_text_free(text);
  if ((*env)->ExceptionCheck(env)) return NULL;
  if (status != EXR_OK) {
    throw_status(env, status, &error, "PDF text search failed");
    return NULL;
  }
  jlongArray out = (*env)->NewLongArray(env, found);
  if (out && found) (*env)->SetLongArrayRegion(env, out, 0, found, results);
  return out;
}

JNIEXPORT void JNICALL Java_org_exreader_host_NativeLarge_nativeClose(
    JNIEnv *env, jclass cls, jlong handle) {
  (void)env;
  (void)cls;
  large_release((large_reader *)(intptr_t)handle);
}
