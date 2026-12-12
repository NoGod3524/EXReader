/* SPDX-License-Identifier: MIT */
#include <stdarg.h>
#include <stdlib.h>
#include <string.h>
#include <exr/pdf_edit.h>

/* Values are copied before freeing the SDK snapshot. Never expose a C struct
   layout (including size_t width or padding) to the JS consumer. */
typedef struct { char *data; size_t used,cap; int status; } json_buffer;
static json_buffer json;
static void *edited;
static size_t edited_size;
WEB void web_release_result(void) {
    free(json.data);
    json = (json_buffer){0};
    exr_free(edited);
    edited = NULL;
    edited_size = 0;
}
WEB const void *web_result(void) { return edited ? edited : json.data; }
WEB size_t web_result_size(void) { return edited ? edited_size : json.used; }

static void append(const char *data,size_t n) {
    const size_t max = 32u*1024*1024;
    if (json.status) return;
    if (n > max-json.used) { json.status=EXR_LIMIT; return; }
    if (json.used+n > json.cap) {
        size_t next = json.cap ? json.cap : 2048;
        while (next < json.used+n) next *= 2;
        char *p = realloc(json.data,next);
        if (!p) { json.status=EXR_MEMORY; return; }
        json.data=p; json.cap=next;
    }
    memcpy(json.data+json.used,data,n);
    json.used+=n;
}
static void emit(const char *format,...) {
    char buf[256]; va_list args;
    if (json.status) return;
    va_start(args,format);
    int n=vsnprintf(buf,sizeof(buf),format,args);
    va_end(args);
    if (n<0 || (size_t)n>=sizeof(buf)) json.status=EXR_LIMIT;
    else append(buf,(size_t)n);
}
static void quote(const char *s) {
    if (!s) { emit("null"); return; }
    append("\"",1);
    for (const char *p=s;*p && !json.status;p++) {
        if (*p=='\\' || *p=='"') append("\\",1);
        if ((unsigned char)*p<32) emit("\\u%04x",(unsigned)(unsigned char)*p);
        else append(p,1);
    }
    append("\"",1);
}
static void numbers(const double *q,size_t n) {
    append("[",1);
    for (size_t i=0;i<n && !json.status;i++) emit("%s%.17g",i?",":"",q[i]);
    append("]",1);
}
static void entries(const exr_metadata_entry *items,size_t count) {
    append("[",1);
    for (size_t i=0;i<count && !json.status;i++) {
        emit("%s[",i?",":""); quote(items[i].key); append(",",1); quote(items[i].value); append("]",1);
    }
    append("]",1);
}
static void regions(const exr_text_region *items,size_t count) {
    append("[",1);
    for (size_t i=0;i<count && !json.status;i++) {
        const exr_text_region *r=&items[i];
        emit("%s{\"start\":%zu,\"end\":%zu,\"flags\":%u,\"quad\":",i?",":"",r->start,r->end,r->flags);
        numbers(r->quad,8); append("}",1);
    }
    append("]",1);
}
static void page_index(size_t index) {
    if (index==SIZE_MAX) emit("null");
    else emit("%zu",index);
}
static int inspect_forms(const void *data,size_t len,size_t page) {
    exr_pdf_form_field *fields=NULL;
    size_t n=0,count=0;
    int status=exr_pdf_form_read(data,len,NULL,&fields,&n,&error);
    if (status) return status;
    append("[",1);
    for (size_t i=0;i<n && !json.status;i++) {
        const exr_pdf_form_field *f=&fields[i];
        size_t j;
        for (j=0;j<f->widget_count && f->widgets[j].page!=page;j++) {}
        if (j==f->widget_count) continue;
        emit("%s{\"name\":",count++?",":""); quote(f->name);
        emit(",\"kind\":%d,\"flags\":%u,\"issues\":%u,\"maxLength\":%zu,\"values\":[",
             (int)f->kind,(unsigned)f->flags,f->issues,f->max_length);
        for (j=0;j<f->value_count;j++) { if (j) append(",",1); quote(f->values[j]); }
        emit("],\"options\":[");
        for (j=0;j<f->option_count;j++) {
            emit("%s{\"value\":",j?",":""); quote(f->options[j].value);
            emit(",\"label\":"); quote(f->options[j].label); append("}",1);
        }
        emit("],\"widgets\":[");
        size_t k=0;
        for (j=0;j<f->widget_count;j++) if (f->widgets[j].page==page) {
            emit("%s{\"bounds\":",k++?",":""); numbers(f->widgets[j].bounds,4);
            emit(",\"onState\":"); quote(f->widgets[j].on_state); append("}",1);
        }
        emit("]}");
    }
    append("]",1);
    exr_pdf_form_free(fields,n);
    return EXR_OK;
}
WEB int web_inspect(int kind,size_t page,const void *bytes,size_t len) {
    size_t count=0;
    const exr_fixed_page *pages=exr_fixed_pages(doc,&count);
    int status=EXR_OK;
    web_release_result();
    if (!doc || page>=count) {
        snprintf(error.message,sizeof(error.message),"Invalid page");
        return EXR_ARGUMENT;
    }
    if (kind==0) {
        exr_viewport v;
        const exr_page_geometry *g=&pages[page].geometry;
        status=exr_viewport_create(g,1,&v,&error);
        if (!status) {
            emit("{\"width\":%.17g,\"height\":%.17g,\"rotation\":%u,\"matrix\":",v.width,v.height,g->rotation);
            numbers(v.matrix,6); emit(",\"bounds\":"); numbers(g->bounds,4);
            emit(",\"label\":"); quote(pages[page].label); append("}",1);
        }
    } else if (kind==1) {
        exr_text_region *words=NULL;
        status=web_text(page);
        if (!status) {
            const exr_text_region *glyphs=exr_fixed_text_regions(snapshot,&count);
            emit("{\"spans\":"); regions(glyphs,count);
            if (!json.status) status=exr_fixed_text_words(snapshot,&words,&count,&error);
            if (!status && !json.status) { emit(",\"words\":"); regions(words,count); append("}",1); }
            exr_free(words);
        }
        /* The JS decoder reads the length-delimited text before release_text. */
    } else if (kind==2) {
        exr_page_annotation *a=NULL;
        status=exr_fixed_load_annotations(doc,page,NULL,&a,&count,&error);
        append("[",1);
        for (size_t i=0;!status && i<count && !json.status;i++) {
            emit("%s{\"id\":",i?",":""); quote(a[i].id); emit(",\"kind\":"); quote(a[i].kind);
            emit(",\"bounds\":"); numbers(a[i].bounds,4); emit(",\"quads\":[");
            for (size_t j=0;j<a[i].quad_count && !json.status;j++) {
                if (j) append(",",1);
                numbers(a[i].quads+8*j,8);
            }
            emit("],\"properties\":"); entries(a[i].properties,a[i].property_count); append("}",1);
        }
        append("]",1);
        exr_page_annotations_free(a,count);
    } else if (kind==3) {
        exr_metadata_entry *items=NULL;
        status=exr_fixed_load_metadata(doc,NULL,&items,&count,&error);
        if (!status) entries(items,count);
        exr_metadata_free(items,count);
    } else if (kind==4) status=inspect_forms(bytes,len,page);
    else if (kind==5) {
        exr_pdf_navigation_item *items=NULL;
        status=exr_pdf_navigation_read(bytes,len,&items,&count,&error);
        append("[",1);
        for (size_t i=0;!status && i<count && !json.status;i++) {
            emit("%s{\"title\":",i?",":""); quote(items[i].title);
            emit(",\"alt\":"); quote(items[i].alt); emit(",\"role\":"); quote(items[i].role);
            emit(",\"tagged\":%s,\"page\":",items[i].tagged?"true":"false"); page_index(items[i].page);
            emit(",\"parent\":"); page_index(items[i].parent); append("}",1);
        }
        append("]",1);
        exr_pdf_navigation_free(items,count);
    } else return EXR_ARGUMENT;
    if (!status && json.status) {
        snprintf(error.message,sizeof(error.message),"Cannot allocate reader snapshot (32 MiB maximum)");
        status=json.status;
    }
    return status;
}
WEB int web_edit(const void *data,size_t len,const char *name,const char *list,size_t size,size_t count) {
    const char **values=NULL;
    size_t pos=0;
    web_release_result();
    if (count>4096 || size>8u*1024*1024 || !name || (size && !list)) return EXR_ARGUMENT;
    if (count && !(values=calloc(count,sizeof(*values)))) return EXR_MEMORY;
    for (size_t i=0;i<count;i++) {
        const char *end=pos<size ? memchr(list+pos,0,size-pos) : NULL;
        if (!end) { free(values); return EXR_ARGUMENT; }
        values[i]=list+pos;
        pos=(size_t)(end-list)+1;
    }
    if (pos!=size) { free(values); return EXR_ARGUMENT; }
    exr_pdf_form_change change={name,values,count};
    exr_pdf_form_write_options options=exr_pdf_form_write_defaults();
    options.font=fallback;
    int status=exr_pdf_form_write_ex(data,len,&change,1,&options,&edited,&edited_size,&error);
    free(values);
    return status;
}
