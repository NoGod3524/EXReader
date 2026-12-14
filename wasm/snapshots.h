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
static int inspect_text(size_t page,unsigned flags) {
    size_t count=0;
    exr_text_region *words=NULL;
    exr_reading_item *order=NULL;
    int status=web_text(page);
    if (status) return status;
    const exr_text_region *glyphs=exr_fixed_text_regions(snapshot,&count);
    emit("{\"spans\":"); regions(glyphs,count);
    if (!json.status) status=exr_fixed_text_words(snapshot,&words,&count,&error);
    if (!status && !json.status) { emit(",\"words\":"); regions(words,count); }
    exr_free(words);
    if (!status && !json.status) status=exr_fixed_text_reading_order(snapshot,flags,&order,&count,&error);
    if (status) return status;
    emit(",\"readingOrder\":[");
    for (size_t i=0;i<count && !json.status;i++) {
        emit("%s{\"word\":%zu,\"line\":%zu,\"column\":",i?",":"",order[i].word,order[i].line);
        page_index(order[i].column); append("}",1);
    }
    exr_free(order);
    const exr_pdf_mcid_range *ranges=exr_pdf_text_mcids(snapshot,&count);
    emit("],\"mcids\":[");
    for (size_t i=0;i<count && !json.status;i++) {
        const exr_pdf_mcid_range *r=ranges+i;
        emit("%s{\"mcid\":%u,\"stream\":%u,\"start\":%zu,\"end\":%zu}",i?",":"",
            (unsigned)r->mcid,(unsigned)r->stream,r->start,r->end);
    }
    emit("]}");
    return EXR_OK;
}
static int inspect_navigation(void) {
    exr_pdf_navigation_item *items=NULL;
    exr_pdf_mcid_ref *refs=NULL;
    size_t count=0,n=0,*heads=NULL,*next=NULL;
    int status=exr_pdf_document_navigation(doc,&operation,&items,&count,&refs,&n,&error);
    if (status) return status;
    /* Children can intervene between two /K references to the same item.
       Group them in linear time without disturbing their relative order. */
    if (n) {
        heads=calloc(count,sizeof(*heads)); next=malloc(n*sizeof(*next));
        if (!heads || !next) json.status=EXR_MEMORY;
        else for (size_t k=n;k;k--) {
            size_t item=refs[k-1].item;
            next[k-1]=heads[item]; heads[item]=k;
        }
    }
    append("[",1);
    for (size_t i=0;i<count && !json.status;i++) {
        emit("%s{\"title\":",i?",":""); quote(items[i].title);
        emit(",\"alt\":"); quote(items[i].alt); emit(",\"role\":"); quote(items[i].role);
        emit(",\"tagged\":%s,\"page\":",items[i].tagged?"true":"false"); page_index(items[i].page);
        emit(",\"parent\":"); page_index(items[i].parent);
        if (items[i].tagged) {
            emit(",\"mcids\":[");
            for (size_t k=n ? heads[i] : 0;k && !json.status;k=next[k-1]) {
                const exr_pdf_mcid_ref *r=refs+k-1;
                emit("%s{\"mcid\":%u,\"stream\":%u,\"page\":",k==heads[i]?"":",",
                    (unsigned)r->mcid,(unsigned)r->stream);
                page_index(r->page); append("}",1);
            }
            append("]",1);
        }
        append("}",1);
    }
    append("]",1);
    free(heads); free(next); exr_free(refs);
    exr_pdf_navigation_free(items,count);
    return EXR_OK;
}
static int inspect_forms(size_t page) {
    exr_pdf_form_field *fields=NULL;
    size_t n=0,count=0;
    exr_pdf_form_options options=exr_pdf_form_defaults();
    options.control=operation;
    int status=exr_pdf_document_forms(doc,&options,&fields,&n,&error);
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
static int inspect_layers(void) {
    exr_pdf_ocg_item *items=NULL;size_t count=0;
    int status=exr_pdf_document_ocgs(doc,&operation,&items,&count,&error);
    if(status) return status;
    append("[",1);
    for(size_t i=0;i<count && !json.status;i++) {
        const exr_pdf_ocg_item *v=items+i;
        int current=v->visible;
        if(v->object_number) {
            status=exr_pdf_get_layer_visibility(doc,v->object_number,&current,&error);
            if(status) break;
        }
        emit("%s{\"objectNumber\":%u,\"parent\":",i?",":"",v->object_number);
        page_index(v->parent); emit(",\"name\":");quote(v->name);
        emit(",\"intent\":");quote(v->intent);
        emit(",\"visible\":%s,\"defaultVisible\":%s,\"locked\":%s}",current?"true":"false",
             v->visible?"true":"false",v->locked?"true":"false");
    }
    append("]",1);exr_pdf_ocg_free(items,count);
    return status;
}
static int inspect_signatures(void) {
    exr_pdf_signature_info *items=NULL;size_t count=0;
    int status=exr_pdf_document_signatures(doc,&operation,&items,&count,&error);
    if(status) return status;
    append("[",1);
    for(size_t i=0;i<count && !json.status;i++) {
        const exr_pdf_signature_info *v=items+i;
        emit("%s{\"fieldName\":",i?",":"");quote(v->field_name);
        emit(",\"filter\":");quote(v->filter);emit(",\"subFilter\":");quote(v->sub_filter);
        emit(",\"signerName\":");quote(v->signer_name);emit(",\"reason\":");quote(v->reason);
        emit(",\"location\":");quote(v->location);emit(",\"signingTime\":");quote(v->signing_time);
        emit(",\"page\":");page_index(v->page);emit(",\"bounds\":");numbers(v->bounds,4);
        emit(",\"byteRange\":[");
        for(unsigned k=0;k<4;k++) emit("%s%llu",k?",":"",(unsigned long long)v->byte_range[k]);
        emit("],\"contentsSize\":%zu,\"hasValue\":%s,\"coversDocument\":%s}",v->contents_size,
             v->has_value?"true":"false",v->covers_document?"true":"false");
    }
    append("]",1);exr_pdf_signatures_free(items,count);
    return EXR_OK;
}
static int inspect_xfa(void) {
    exr_metadata_entry *items=NULL;size_t count=0;
    int status=exr_pdf_document_xfa(doc,&operation,&items,&count,&error);
    if(status) return status;
    entries(items,count);
    exr_metadata_free(items,count);
    return EXR_OK;
}
static int inspect_xfa_layout(const exr_pdf_form_change *changes,size_t edits) {
    static const char *const kinds[]={"text","numeric","date","check","choice","button","signature","other"};
    static const char *const calc[]={"plain","computed","unsupported","unresolved","invalid"};
    exr_pdf_xfa_field *items=NULL;size_t count=0;
    int status=exr_pdf_document_xfa_preview(doc,changes,edits,&operation,&items,&count,&error);
    if(status) return status;
    append("[",1);
    for(size_t i=0;i<count && !json.status;i++) {
        const exr_pdf_xfa_field *v=items+i;
        emit("%s{\"name\":",i?",":"");quote(v->name);
        emit(",\"templatePath\":");quote(v->template_path);
        emit(",\"fromWidget\":%s",v->flags&EXR_PDF_XFA_WIDGET?"true":"false");
        emit(",\"path\":");quote(v->path);
        emit(",\"value\":");quote(v->value);
        emit(",\"caption\":");quote(v->caption);
        emit(",\"onValue\":");quote(v->on_value);
        emit(",\"offValue\":");quote(v->off_value);
        emit(",\"kind\":\"%s\",\"calculation\":\"%s\",\"page\":%zu,\"maxLength\":%zu,\"bounds\":",
             kinds[v->kind],calc[v->calculation],v->page,v->max_length);
        numbers(v->bounds,4);
        emit(",\"readOnly\":%s,\"required\":%s,\"hidden\":%s,\"approximate\":%s,\"multiline\":%s}",
            v->flags&EXR_PDF_XFA_READ_ONLY?"true":"false",v->flags&EXR_PDF_XFA_REQUIRED?"true":"false",
            v->flags&EXR_PDF_XFA_HIDDEN?"true":"false",v->flags&EXR_PDF_XFA_APPROXIMATE?"true":"false",
            v->flags&EXR_PDF_XFA_MULTILINE?"true":"false");
    }
    append("]",1);exr_pdf_xfa_layout_free(items,count);
    return EXR_OK;
}
static int inspect_verification(size_t index,const exr_pdf_trust_options *policy) {
    static const char *const states[]={"unsigned","incomplete-coverage","unsupported","malformed",
                                      "digest-mismatch","invalid-signature","valid"};
    static const char *const paths[]={"unchecked","valid","untrusted","expired","not-yet-valid","wrong-usage","invalid"};
    static const char *const rev[]={"unchecked","unknown","clear","revoked"};
    exr_pdf_signature_report report;
    int status=exr_pdf_document_verify_signature_ex(doc,index,policy,&operation,&report,&error);
    if(status) return status;
    exr_pdf_signature_check result=report.integrity;
    emit("{\"status\":\"%s\",\"digestBits\":%u,\"rsaBits\":%u,\"padding\":%s,\"certificateSha256\":",
         states[result.state],result.digest_bits,result.rsa_bits,
         !result.rsa_bits ? "null" : result.pss ? "\"PSS\"" : "\"PKCS1-v1_5\"");
    if(result.has_certificate) {
        char hex[65];
        for(unsigned i=0;i<32;i++) snprintf(hex+2*i,3,"%02x",(unsigned)result.certificate_sha256[i]);
        quote(hex);
    } else append("null",4);
    if(report.ec_bits) emit(",\"ecBits\":%u",report.ec_bits);
    if(report.timestamp_utc[0]) {
        emit(",\"imprintBits\":%u,\"timestampUtc\":",report.imprint_bits);
        quote(report.timestamp_utc);
    }
    if(policy) emit(",\"chainStatus\":\"%s\",\"chainLength\":%u,\"revocationStatus\":\"%s\"",
                    paths[report.chain],report.chain_length,rev[report.revocation]);
    append("}",1);
    return EXR_OK;
}
/* The input contains a little-endian anchor length, 15 UTC bytes, then
   concatenated DER anchors and CRLs. All borrowed bytes live through resume. */
static int inspect_trust(size_t index,const unsigned char *p,size_t len) {
    exr_pdf_trust_options trust={.struct_size=sizeof(trust)};
    if(!p || len<19) return EXR_ARGUMENT;
    trust.anchors_size=p[0]|(unsigned)p[1]<<8|(unsigned)p[2]<<16|(unsigned)p[3]<<24;
    if(trust.anchors_size>len-19) return EXR_ARGUMENT;
    memcpy(trust.time_utc,p+4,15);
    trust.anchors=p+19;
    trust.crls=p+19+trust.anchors_size;
    trust.crls_size=len-19-trust.anchors_size;
    return inspect_verification(index,&trust);
}
static int field_batch(const void *data,size_t len,int mode,const char *list,size_t size,size_t count);
WEB int web_document_snapshots(void) { return 1; }
WEB int web_inspect(int kind,size_t page,const void *bytes,size_t len) {
    size_t count=0;
    int status=EXR_OK;
    web_release_result();
    if (!doc || (kind!=8 && kind!=10 && kind!=12 && page>=web_pages())) {
        snprintf(error.message,sizeof(error.message),"Invalid page");
        return EXR_ARGUMENT;
    }
    if (kind==0) {
        exr_viewport v;
        const exr_fixed_page *entry;
        status=exr_fixed_page_at(doc,page,&operation,&entry,&error);
        if (status) return status;
        const exr_page_geometry *g=&entry->geometry;
        status=exr_viewport_create(g,1,&v,&error);
        if (!status) {
            emit("{\"width\":%.17g,\"height\":%.17g,\"rotation\":%u,\"matrix\":",v.width,v.height,g->rotation);
            numbers(v.matrix,6); emit(",\"bounds\":"); numbers(g->bounds,4);
            emit(",\"label\":"); quote(entry->label); append("}",1);
        }
    } else if (kind==1) {
        /* Older modules ignore the optional single-byte reading flags. */
        status=inspect_text(page,bytes && len==1 ? *(const unsigned char *)bytes : 0);
        /* The JS decoder reads the length-delimited text before release_text. */
    } else if (kind==2) {
        exr_page_annotation *a=NULL;
        status=exr_fixed_load_annotations(doc,page,&operation,&a,&count,&error);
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
        status=exr_fixed_load_metadata(doc,&operation,&items,&count,&error);
        if (!status) entries(items,count);
        exr_metadata_free(items,count);
    } else if (kind==4) status=inspect_forms(page);
    else if (kind==5) status=inspect_navigation();
    else if (kind==6) status=inspect_layers();
    else if (kind==7) status=inspect_signatures();
    else if (kind==8) status=inspect_verification(page,NULL);
    else if (kind==9) status=inspect_xfa();
    else if (kind==10) status=inspect_trust(page,bytes,len);
    else if (kind==11) status=inspect_xfa_layout(NULL,0);
    else if (kind==12) status=field_batch(NULL,0,3,bytes,len,page);
    else return EXR_ARGUMENT;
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
/* NUL-separated name/value pairs. The complete batch is validated before
   the SDK emits a revision and before the JS engine swaps the open PDF. */
WEB int web_edit_fields(const void *data,size_t len,int xfa,const char *list,size_t size,size_t count) {
    web_release_result();
    if(xfa<0 || xfa>2) return EXR_ARGUMENT;
    return field_batch(data,len,xfa,list,size,count);
}
static int field_batch(const void *data,size_t len,int xfa,const char *list,size_t size,size_t count) {
    if(!count || count>4096 || size>8u*1024*1024 || !list) return EXR_ARGUMENT;
    exr_pdf_form_change *changes=calloc(count,sizeof(*changes));
    const char **values=calloc(count,sizeof(*values));
    int status=EXR_ARGUMENT;
    if(!changes || !values) { status=EXR_MEMORY;goto done; }
    size_t pos=0;
    for(size_t i=0;i<count;i++) {
        const char *name=list+pos,*end=memchr(name,0,size-pos);
        if(!end) goto done;
        pos=(size_t)(end-list)+1;
        values[i]=list+pos;
        end=memchr(values[i],0,size-pos);
        if(!end) goto done;
        pos=(size_t)(end-list)+1;
        changes[i]=(exr_pdf_form_change){name,values+i,1};
    }
    if(pos!=size) goto done;
    if(xfa==3) { status=inspect_xfa_layout(changes,count);goto done; }
    exr_pdf_form_write_options options=exr_pdf_form_write_defaults();
    options.font=fallback;
    if(xfa==2) status=exr_pdf_xfa_write_calculated(data,len,changes,count,&options,&edited,&edited_size,&error);
    else if(xfa) status=exr_pdf_xfa_write(data,len,changes,count,&options,&edited,&edited_size,&error);
    else status=exr_pdf_form_write_calculated(data,len,changes,count,&options,&edited,&edited_size,&error);
done:
    free(values);free(changes);
    return status;
}
