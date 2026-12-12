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
WEB int web_font(const void *bytes, size_t size) {
    exr_font_input input = {bytes, size, 0};
    exr_font_free(fallback);
    fallback = NULL;
    return size ? exr_font_create(&input, 1, &fallback, &error) : EXR_OK;
}
WEB int web_open_password(const void *bytes,size_t size,const void *password,size_t length) {
    exr_fixed_open_options options = {.struct_size=sizeof(options),.fallback_font=fallback,
                                       .pdf_password=password,.pdf_password_size=length};
    exr_fixed_document *next=NULL;
    int status=exr_fixed_open_memory(EXR_PDF,bytes,size,&options,&next,&error);
    if (!status) { web_close(); doc=next; }
    return status;
}
WEB int web_open(const void *bytes, size_t size) {
    return web_open_password(bytes,size,NULL,0);
}
WEB int web_tile(size_t page,double scale,unsigned x,unsigned y,unsigned width,unsigned height) {
    web_release_pixels();
    if (width>4096 || height>4096) {
        snprintf(error.message,sizeof(error.message),"Tile exceeds 4096 pixels per edge");
        return EXR_LIMIT;
    }
    return exr_fixed_render_tile(doc,page,scale,x,y,width,height,NULL,&bitmap,&error);
}
WEB size_t web_pages(void) {
    size_t count = 0;
    if (doc) exr_fixed_pages(doc, &count);
    return count;
}
WEB int web_render(size_t index, unsigned width) {
    size_t count;
    const exr_fixed_page *pages = exr_fixed_pages(doc, &count);
    if (!pages || index >= count || !width || width > 4096) {
        snprintf(error.message, sizeof(error.message), "Invalid page index or render width");
        return EXR_ARGUMENT;
    }
    const exr_page_geometry *g = &pages[index].geometry;
    double w = g->bounds[2] - g->bounds[0], h = g->bounds[3] - g->bounds[1];
    if (g->rotation % 180) { double t = w; w = h; h = t; }
    if (!(w > 0 && h > 0 && ceil(width * h / w) <= 16384)) {
        snprintf(error.message, sizeof(error.message), "Page exceeds the SDK bitmap height limit");
        return EXR_LIMIT;
    }
    web_release_pixels();
    return exr_fixed_render(doc, index, width / (w * g->unit_scale), NULL, &bitmap, &error);
}
WEB const void *web_pixels(void) { return bitmap.pixels; }
WEB unsigned web_width(void) { return bitmap.width; }
WEB unsigned web_height(void) { return bitmap.height; }
WEB unsigned web_stride(void) { return bitmap.stride; }
WEB int web_text(size_t index) {
    web_release_text();
    return exr_fixed_load_text(doc, index, NULL, &snapshot, &error);
}
WEB const char *web_text_data(void) { return exr_fixed_text_string(snapshot, NULL); }
WEB size_t web_text_size(void) {
    size_t size = 0;
    exr_fixed_text_string(snapshot, &size);
    return size;
}

#include "snapshots.h"
