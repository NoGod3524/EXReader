/* SPDX-License-Identifier: MIT. Each module instance owns one document. */
#ifdef __EMSCRIPTEN__
#include <emscripten/emscripten.h>
#define WEB EMSCRIPTEN_KEEPALIVE
#else
#define WEB
#endif
#include <math.h>
#include <stdio.h>
#include <exr/pdf.h>
#include <exr/text.h>

WEB void web_release_result(void);
static exr_fixed_document *doc;
static exr_font *fallback;
static exr_bitmap bitmap;
static exr_fixed_text *snapshot;
static exr_error error;
static exr_control operation;

#ifdef __EMSCRIPTEN__
/* Only range reads and the SDK's progress checkpoints can suspend. In
   particular, codec callbacks can poll cancellation synchronously without
   unwinding through FreeType, OpenJPEG, LittleCMS or the raster loops. */
EM_ASYNC_JS(int, fetch_range, (size_t offset,unsigned char *dest,size_t length), {
    return await Module['exrRead'](offset,dest,length);
});
EM_JS(int, poll_signal, (void), { return Module['exrPoll'](); });
EM_ASYNC_JS(void, yield_worker, (void), {
    await new Promise(resolve => setTimeout(resolve,0));
});
static int cancelled;
static int interrupted(void *context) {
    (void)context;
    return cancelled;
}
static void progress(void *context,exr_stage stage,uint64_t completed,uint64_t total) {
    (void)context; (void)stage; (void)completed; (void)total;
    int state=poll_signal();
    if (state==2) { yield_worker(); state=poll_signal(); }
    cancelled=state==1;
}
WEB void web_set_control(int enabled) {
    cancelled=0;
    operation.cancelled=enabled ? interrupted : NULL;
    operation.progress=enabled ? progress : NULL;
}
static exr_status read_source(void *context,uint64_t offset,void *dest,size_t length,size_t *got) {
    (void)context;
    int status=fetch_range((size_t)offset,dest,length);
    *got=status ? 0 : length;
    return status==1 ? EXR_CANCELLED : status ? EXR_IO : EXR_OK;
}
#endif

WEB const char *web_error(void) { return error.message; }
WEB void web_release_pixels(void) { exr_bitmap_free(&bitmap); }
WEB void web_release_text(void) { exr_fixed_text_free(snapshot); snapshot = NULL; }
WEB void web_close(void) {
    web_release_result();
    web_release_pixels();
    web_release_text();
    exr_fixed_free(doc);
    doc = NULL;
}
WEB int web_fonts(const exr_font_input *inputs,size_t count) {
    exr_font *next=NULL;
    int status=exr_font_create(inputs,count,&next,&error);
    if(!status) { exr_font_free(fallback);fallback=next; }
    return status;
}
WEB int web_font(const void *bytes, size_t size) {
    exr_font_input input = {bytes, size, 0};
#if defined(__EMSCRIPTEN__) && !defined(__EMSCRIPTEN_PTHREADS__)
    extern void exr_web_release_display(void);
    if (!size) exr_web_release_display();
#endif
    exr_font_free(fallback);
    fallback = NULL;
    return size ? exr_font_create(&input, 1, &fallback, &error) : EXR_OK;
}
WEB int web_open_password(const void *bytes,size_t size,const void *password,size_t length) {
    exr_fixed_open_options options = {.struct_size=sizeof(options),.fallback_font=fallback,
                                       .control=operation,.pdf_password=password,.pdf_password_size=length};
    exr_fixed_document *next=NULL;
    int status=exr_fixed_open_memory(EXR_PDF,bytes,size,&options,&next,&error);
    if (!status) { web_close(); doc=next; }
    return status;
}
WEB int web_linearized(const void *prefix,size_t length,size_t total) {
    exr_pdf_linearized_info info;
    return exr_pdf_inspect_linearized(prefix,length,&info,NULL)==EXR_OK &&
           info.linearized && info.file_length==total;
}
#ifdef __EMSCRIPTEN__
WEB int web_open_source(size_t size,size_t chunk,const void *password,size_t length) {
    exr_byte_source source={read_source,NULL,size,chunk,0};
    exr_fixed_open_options options={.struct_size=sizeof(options),.fallback_font=fallback,
                                    .control=operation,.pdf_password=password,.pdf_password_size=length};
    exr_fixed_document *next=NULL;
    int status=exr_fixed_open_source(EXR_PDF,&source,&options,&next,&error);
    if (!status) { web_close(); doc=next; }
    return status;
}
#endif
WEB int web_layer(unsigned object,int visible) {
    return exr_pdf_set_layer_visibility(doc,object,visible,&error);
}
WEB int web_open(const void *bytes, size_t size) {
    return web_open_password(bytes,size,NULL,0);
}
WEB int web_tile(size_t page,double scale,unsigned x,unsigned y,unsigned width,unsigned height) {
    exr_fixed_render_options options={.background=0xffffffffu,.control=operation};
    web_release_pixels();
    if (width>4096 || height>4096) {
        snprintf(error.message,sizeof(error.message),"Tile exceeds 4096 pixels per edge");
        return EXR_LIMIT;
    }
    return exr_fixed_render_tile(doc,page,scale,x,y,width,height,&options,&bitmap,&error);
}
WEB size_t web_pages(void) {
    return exr_fixed_page_count(doc);
}
WEB int web_render(size_t index, unsigned width) {
    const exr_fixed_page *page;
    exr_fixed_render_options options={.background=0xffffffffu,.control=operation};
    if (index >= web_pages() || !width || width > 4096) {
        snprintf(error.message, sizeof(error.message), "Invalid page index or render width");
        return EXR_ARGUMENT;
    }
    int status=exr_fixed_page_at(doc,index,&operation,&page,&error);
    if (status) return status;
    const exr_page_geometry *g = &page->geometry;
    double w = g->bounds[2] - g->bounds[0], h = g->bounds[3] - g->bounds[1];
    if (g->rotation % 180) { double t = w; w = h; h = t; }
    if (!(w > 0 && h > 0 && ceil(width * h / w) <= 16384)) {
        snprintf(error.message, sizeof(error.message), "Page exceeds the SDK bitmap height limit");
        return EXR_LIMIT;
    }
    web_release_pixels();
    return exr_fixed_render(doc, index, width / (w * g->unit_scale), &options, &bitmap, &error);
}
WEB const void *web_pixels(void) { return bitmap.pixels; }
WEB unsigned web_width(void) { return bitmap.width; }
WEB unsigned web_height(void) { return bitmap.height; }
WEB unsigned web_stride(void) { return bitmap.stride; }
WEB int web_text(size_t index) {
    web_release_text();
    return exr_fixed_load_text(doc, index, &operation, &snapshot, &error);
}
WEB const char *web_text_data(void) { return exr_fixed_text_string(snapshot, NULL); }
WEB size_t web_text_size(void) {
    size_t size = 0;
    exr_fixed_text_string(snapshot, &size);
    return size;
}

#include "snapshots.h"
