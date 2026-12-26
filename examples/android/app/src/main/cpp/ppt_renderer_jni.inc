/* SPDX-License-Identifier: MIT */
/* App-local public C SDK wrapper for fixed-layout PowerPoint documents (EXR_PPT / EXR_PPTX). */
#include <math.h>

typedef struct {
  exr_fixed_document *document;
  exr_font *font;
} host_fixed;

typedef struct {
  JNIEnv *env;
  jobject task;
  jmethodID check;
} host_fixed_cancel;

static int host_fixed_cancelled(void *opaque) {
  host_fixed_cancel *ctx = (host_fixed_cancel *)opaque;
  if (!ctx || !ctx->env || !ctx->task || !ctx->check) return 0;
  if ((*ctx->env)->ExceptionCheck(ctx->env)) return 1;
  (*ctx->env)->CallVoidMethod(ctx->env, ctx->task, ctx->check);
  return (*ctx->env)->ExceptionCheck(ctx->env) ? 1 : 0;
}

static int host_fixed_bind_cancel(JNIEnv *env, jobject task, host_fixed_cancel *ctx, exr_control *control) {
  jclass cls;
  memset(ctx, 0, sizeof(*ctx));
  memset(control, 0, sizeof(*control));
  if (!task) return 1;
  cls = (*env)->GetObjectClass(env, task);
  if (!cls) return 0;
  ctx->env = env;
  ctx->task = task;
  ctx->check = (*env)->GetMethodID(env, cls, "check", "()V");
  (*env)->DeleteLocalRef(env, cls);
  if (!ctx->check) return 0;
  control->cancelled = host_fixed_cancelled;
  control->context = ctx;
  return 1;
}

static void host_fixed_free(host_fixed *reader) {
  if (!reader) return;
  if (reader->document) exr_fixed_free(reader->document);
  if (reader->font) exr_font_free(reader->font);
  free(reader);
}

JNIEXPORT jlong JNICALL Java_org_exreader_host_NativeFixed_nativeOpen(
    JNIEnv *env, jclass type, jint format, jbyteArray bytes, jbyteArray font_bytes, jobject task) {
  host_fixed *reader = NULL;
  exr_fixed_open_options options;
  host_fixed_cancel cancel_ctx;
  exr_control control;
  exr_error error;
  exr_status status = EXR_ARGUMENT;
  jbyte *input = NULL;
  jbyte *font_data = NULL;
  jsize size = bytes ? (*env)->GetArrayLength(env, bytes) : 0;
  jsize font_size = font_bytes ? (*env)->GetArrayLength(env, font_bytes) : 0;
  size_t page_count = 0;
  (void)type;
  memset(&options, 0, sizeof(options));
  memset(&error, 0, sizeof(error));
  if ((format != EXR_PPT && format != EXR_PPTX) || size <= 0 || size > 32 * 1024 * 1024) {
    throw_argument(env, "Invalid PowerPoint format or byte size (limit 32 MiB)");
    return 0;
  }
  if (!host_fixed_bind_cancel(env, task, &cancel_ctx, &control)) return 0;
  reader = (host_fixed *)calloc(1, sizeof(*reader));
  if (!reader) {
    throw_status(env, EXR_MEMORY, NULL, "Cannot allocate PowerPoint reader");
    return 0;
  }
  if (font_bytes && font_size > 0 && font_size <= 64 * 1024 * 1024) {
    font_data = (*env)->GetByteArrayElements(env, font_bytes, NULL);
    if (!font_data) goto done;
    {
      exr_font_input fin;
      fin.data = font_data;
      fin.size = (size_t)font_size;
      fin.face_index = 0;
      status = exr_font_create(&fin, 1, &reader->font, &error);
    }
    (*env)->ReleaseByteArrayElements(env, font_bytes, font_data, JNI_ABORT);
    font_data = NULL;
    if (status != EXR_OK) {
      /* Fallback font is optional for ASCII-only slides; clear error and proceed. */
      reader->font = NULL;
      memset(&error, 0, sizeof(error));
    }
  }
  input = (*env)->GetByteArrayElements(env, bytes, NULL);
  if (!input) goto done;
  options.struct_size = sizeof(options);
  options.fallback_font = reader->font;
  options.control = control;
  status = exr_fixed_open_memory((exr_format)format, input, (size_t)size, &options,
                                 &reader->document, &error);
  if (status == EXR_OK) {
    (void)exr_fixed_pages(reader->document, &page_count);
    if (page_count == 0 || page_count > 10000) {
      status = page_count == 0 ? EXR_FORMAT : EXR_LIMIT;
      snprintf(error.message, sizeof(error.message),
               page_count == 0 ? "PowerPoint document has no slides"
                               : "PowerPoint document exceeds slide limit");
    }
  }
done:
  if (font_data) (*env)->ReleaseByteArrayElements(env, font_bytes, font_data, JNI_ABORT);
  if (input) (*env)->ReleaseByteArrayElements(env, bytes, input, JNI_ABORT);
  if (status != EXR_OK && !(*env)->ExceptionCheck(env)) {
    throw_status(env, status, &error, "Cannot open PowerPoint document");
  }
  if (status != EXR_OK || (*env)->ExceptionCheck(env)) {
    host_fixed_free(reader);
    return 0;
  }
  return (jlong)(intptr_t)reader;
}

JNIEXPORT jobjectArray JNICALL Java_org_exreader_host_NativeFixed_nativePages(
    JNIEnv *env, jclass type, jlong handle) {
  host_fixed *reader = (host_fixed *)(intptr_t)handle;
  const exr_fixed_page *pages;
  size_t count = 0, i;
  jobjectArray out;
  (void)type;
  if (!reader || !reader->document) {
    throw_argument(env, "PowerPoint reader closed");
    return NULL;
  }
  pages = exr_fixed_pages(reader->document, &count);
  if (!count || count > 10000) {
    throw_argument(env, "Invalid PowerPoint page directory");
    return NULL;
  }
  out = new_row(env, (jsize)count);
  for (i = 0; out && i < count; i++) {
    if (!set_cell(env, out, (jsize)i, pages[i].id ? pages[i].id : "")) break;
  }
  return (*env)->ExceptionCheck(env) ? NULL : out;
}

JNIEXPORT jobject JNICALL Java_org_exreader_host_NativeFixed_nativeRender(
    JNIEnv *env, jclass type, jlong handle, jint page, jdouble scale, jobject task) {
  host_fixed *reader = (host_fixed *)(intptr_t)handle;
  exr_bitmap bitmap;
  exr_fixed_render_options options;
  host_fixed_cancel cancel_ctx;
  exr_control control;
  exr_error error;
  exr_status status = EXR_ARGUMENT;
  size_t count = 0;
  const exr_fixed_page *pages;
  jint values[4];
  jintArray meta = NULL;
  jbyteArray pixels = NULL;
  jstring id = NULL;
  jclass target = NULL;
  jmethodID ctor;
  jobject result = NULL;
  size_t byte_len;
  (void)type;
  memset(&bitmap, 0, sizeof(bitmap));
  memset(&options, 0, sizeof(options));
  memset(&error, 0, sizeof(error));
  if (!reader || !reader->document || page < 0 || !isfinite(scale) || scale <= 0 || scale > 80) {
    throw_argument(env, "Invalid PowerPoint render request");
    return NULL;
  }
  pages = exr_fixed_pages(reader->document, &count);
  if ((size_t)page >= count) {
    throw_argument(env, "PowerPoint slide index out of range");
    return NULL;
  }
  if (!host_fixed_bind_cancel(env, task, &cancel_ctx, &control)) return NULL;
  options.channels = 4;
  options.background = 0xffffffffu;
  options.control = control;
  status = exr_fixed_render(reader->document, (size_t)page, scale, &options, &bitmap, &error);
  if (status != EXR_OK) goto done;
  if (!bitmap.pixels || bitmap.width == 0 || bitmap.height == 0 || bitmap.channels != 4) {
    status = EXR_FORMAT;
    snprintf(error.message, sizeof(error.message), "Empty PowerPoint render bitmap");
    goto done;
  }
  if (bitmap.stride > 64u * 1024u * 1024u ||
      (size_t)bitmap.height > (64u * 1024u * 1024u) / bitmap.stride) {
    status = EXR_LIMIT;
    snprintf(error.message, sizeof(error.message), "PowerPoint render frame exceeds byte limit");
    goto done;
  }
  byte_len = (size_t)bitmap.stride * (size_t)bitmap.height;
  values[0] = (jint)bitmap.width;
  values[1] = (jint)bitmap.height;
  values[2] = (jint)bitmap.stride;
  values[3] = (jint)bitmap.channels;
  meta = (*env)->NewIntArray(env, 4);
  pixels = (*env)->NewByteArray(env, (jsize)byte_len);
  id = output_string(env, pages[page].id ? pages[page].id : "");
  if (!meta || !pixels || !id) goto done;
  (*env)->SetIntArrayRegion(env, meta, 0, 4, values);
  (*env)->SetByteArrayRegion(env, pixels, 0, (jsize)byte_len, (const jbyte *)bitmap.pixels);
  target = (*env)->FindClass(env, "org/exreader/host/NativeFixed$Frame");
  if (!target) goto done;
  ctor = (*env)->GetMethodID(env, target, "<init>", "([I[BLjava/lang/String;)V");
  if (ctor) result = (*env)->NewObject(env, target, ctor, meta, pixels, id);
done:
  exr_bitmap_free(&bitmap);
  if (meta) (*env)->DeleteLocalRef(env, meta);
  if (pixels) (*env)->DeleteLocalRef(env, pixels);
  if (id) (*env)->DeleteLocalRef(env, id);
  if (target) (*env)->DeleteLocalRef(env, target);
  if (status != EXR_OK && !(*env)->ExceptionCheck(env)) {
    throw_status(env, status, &error, "Cannot render PowerPoint slide");
  }
  return (*env)->ExceptionCheck(env) ? NULL : result;
}

JNIEXPORT void JNICALL Java_org_exreader_host_NativeFixed_nativeClose(
    JNIEnv *env, jclass type, jlong handle) {
  (void)env;
  (void)type;
  host_fixed_free((host_fixed *)(intptr_t)handle);
}
