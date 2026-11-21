/* SPDX-License-Identifier: MIT */
#include "base_internal.h"
#include "exr/presentation_pdf.h"
#include <miniz.h>

#define PDF_MAX_BYTES ((size_t)200*1024*1024)
#define PDF_MAX_OBJECTS 200000
#define PDF_MAX_CODES 65534
#define PDF_TEXT_FONT 3

typedef struct {
  exr_buffer file, paint, images, states;
  size_t *offsets, capacity, object_count, depth;
  uint16_t *char_ids;
  uint32_t *characters;
  size_t char_count, char_capacity;
  exr_status failure;
} pdf_writer;

static int append(pdf_writer *w,exr_buffer *out,const void *data,size_t size) {
  if(w->failure) return 0;
  if(size>PDF_MAX_BYTES-out->size) { w->failure=EXR_LIMIT; return 0; }
  if(!size) return 1;
  if(!exr_grow((void **)&out->data,&out->capacity,out->size+size,1)) { w->failure=EXR_MEMORY; return 0; }
  memcpy(out->data+out->size,data,size);
  out->size+=size;
  return 1;
}
static int literal(pdf_writer *w,exr_buffer *out,const char *text) {
  return append(w,out,text,strlen(text));
}
static int format(pdf_writer *w,exr_buffer *out,const char *fmt,...) {
  char text[384];
  int length;
  va_list args;
  va_start(args,fmt);
  length=vsnprintf(text,sizeof(text),fmt,args);
  va_end(args);
  if(length<0 || (size_t)length>=sizeof(text)) { w->failure=EXR_LIMIT; return 0; }
  return append(w,out,text,(size_t)length);
}
static int number(pdf_writer *w,exr_buffer *out,double value) {
  char text[48];
  int length;
  if(!isfinite(value) || fabs(value)>1e9) { w->failure=EXR_LIMIT; return 0; }
  if(value==0.0) return literal(w,out,"0 ");
  length=exr_format_number(text,sizeof(text),"%.6f",value);
  if(length<=0 || (size_t)length>=sizeof(text)) { w->failure=EXR_LIMIT; return 0; }
  while(length>1 && text[length-1]=='0') length--;
  if(text[length-1]=='.') length--;
  return append(w,out,text,(size_t)length) && literal(w,out," ");
}
static int matrix(pdf_writer *w,exr_buffer *out,const double value[6]) {
  size_t i;
  for(i=0;i<6;i++) if(!number(w,out,value[i])) return 0;
  return 1;
}
static exr_status writer_error(pdf_writer *w,exr_error *e) {
  return exr_fail(e,w->failure ? w->failure : EXR_FORMAT,"Unable to serialize presentation as PDF");
}

static size_t reserve_object(pdf_writer *w) {
  size_t ordinal=w->object_count+1;
  if(w->failure) return 0;
  if(ordinal>PDF_MAX_OBJECTS) { w->failure=EXR_LIMIT; return 0; }
  if(!exr_grow((void **)&w->offsets,&w->capacity,ordinal,sizeof(*w->offsets))) { w->failure=EXR_MEMORY; return 0; }
  w->offsets[ordinal-1]=0;
  w->object_count=ordinal;
  return ordinal;
}
static int begin_object(pdf_writer *w,size_t id) {
  if(!id || id>w->object_count || w->offsets[id-1]) { w->failure=EXR_FORMAT; return 0; }
  w->offsets[id-1]=w->file.size;
  return format(w,&w->file,"%zu 0 obj\n",id);
}
static int end_object(pdf_writer *w) { return literal(w,&w->file,"endobj\n"); }
static int stream(pdf_writer *w,size_t id,const char *dict,const void *data,size_t size) {
  mz_ulong bound;
  unsigned char *encoded;
  int ok;
  if(w->failure) return 0;
  if(size>PDF_MAX_BYTES) { w->failure=EXR_LIMIT; return 0; }
  bound=mz_compressBound((mz_ulong)size);
  encoded=malloc((size_t)bound);
  if(!encoded) { w->failure=EXR_MEMORY; return 0; }
  if(mz_compress2(encoded,&bound,data,(mz_ulong)size,MZ_BEST_SPEED)!=MZ_OK) {
    free(encoded);
    w->failure=EXR_MEMORY;
    return 0;
  }
  ok=begin_object(w,id) &&
    format(w,&w->file,"<< %s /Filter /FlateDecode /Length %zu >>\nstream\n",dict,(size_t)bound) &&
    append(w,&w->file,encoded,(size_t)bound) &&
    literal(w,&w->file,"\nendstream\n") && end_object(w);
  free(encoded);
  return ok;
}

static exr_path_point point(const double m[6],exr_path_point p) {
  if(m) return (exr_path_point){m[0]*p.x+m[2]*p.y+m[4],m[1]*p.x+m[3]*p.y+m[5]};
  return p;
}
static int position(pdf_writer *w,const double m[6],exr_path_point p) {
  p=point(m,p);
  return number(w,&w->paint,p.x) && number(w,&w->paint,p.y);
}
static int path_geometry(pdf_writer *w,const exr_path_segment *path,size_t count,const double m[6]) {
  exr_path_point current={0},start={0};
  size_t i;
  for(i=0;i<count;i++) {
    const exr_path_segment *segment=path+i;
    const exr_path_point *p=segment->points;
    switch(segment->verb) {
      case EXR_PATH_MOVE:
        current=start=p[0];
        if(!position(w,m,current) || !literal(w,&w->paint,"m\n")) return 0;
        break;
      case EXR_PATH_LINE:
        current=p[0];
        if(!position(w,m,current) || !literal(w,&w->paint,"l\n")) return 0;
        break;
      case EXR_PATH_QUAD: {
        exr_path_point a={(current.x+2*p[0].x)/3,(current.y+2*p[0].y)/3};
        exr_path_point b={(p[1].x+2*p[0].x)/3,(p[1].y+2*p[0].y)/3};
        current=p[1];
        if(!position(w,m,a) || !position(w,m,b) || !position(w,m,current) || !literal(w,&w->paint,"c\n")) return 0;
        break;
      }
      case EXR_PATH_CUBIC:
        current=p[2];
        if(!position(w,m,p[0]) || !position(w,m,p[1]) || !position(w,m,p[2]) || !literal(w,&w->paint,"c\n")) return 0;
        break;
      case EXR_PATH_CLOSE:
        current=start;
        if(!literal(w,&w->paint,"h\n")) return 0;
        break;
      default: w->failure=EXR_UNSUPPORTED; return 0;
    }
  }
  return 1;
}
static int color(pdf_writer *w,uint32_t rgba,const char *operator) {
  return number(w,&w->paint,(rgba>>24)/255.0) &&
    number(w,&w->paint,((rgba>>16)&255)/255.0) &&
    number(w,&w->paint,((rgba>>8)&255)/255.0) && literal(w,&w->paint,operator);
}
static int opacity(pdf_writer *w,double fill,double stroke) {
  size_t id;
  if(fill==1 && stroke==1) return 1;
  id=reserve_object(w);
  return begin_object(w,id) && literal(w,&w->file,"<< /Type /ExtGState /ca ") &&
    number(w,&w->file,fill) && literal(w,&w->file,"/CA ") && number(w,&w->file,stroke) &&
    literal(w,&w->file,">>\n") && end_object(w) &&
    format(w,&w->states,"/G%zu %zu 0 R ",id,id) && format(w,&w->paint,"/G%zu gs\n",id);
}

static exr_status paint_path(void *context,const exr_path_segment *segments,size_t count,
                             const double m[6],const exr_draw_style *style,exr_error *e) {
  pdf_writer *w=context;
  int fill=!!(style->flags&EXR_DRAW_FILL),stroke=!!(style->flags&EXR_DRAW_STROKE);
  const char *op;
  size_t i;
  if(!count || (!fill && !stroke)) return EXR_OK;
  if(stroke && style->stroke_matrix) return exr_fail(e,EXR_UNSUPPORTED,"Presentation uses independent stroke and path transforms");
  if(!literal(w,&w->paint,"q\n") || !matrix(w,&w->paint,m) || !literal(w,&w->paint,"cm\n")) return writer_error(w,e);
  if(!opacity(w,fill ? (style->fill&255)/255.0 : 1,stroke ? (style->stroke&255)/255.0 : 1)) return writer_error(w,e);
  if(fill && !color(w,style->fill,"rg\n")) return writer_error(w,e);
  if(stroke) {
    if(!color(w,style->stroke,"RG\n") || !number(w,&w->paint,style->line.width) ||
       !format(w,&w->paint,"w %d J %d j ",(int)style->line.cap,(int)style->line.join) ||
       !number(w,&w->paint,fmax(1,style->line.miter_limit)) || !literal(w,&w->paint,"M\n[")) return writer_error(w,e);
    for(i=0;i<style->dash_count;i++) if(!number(w,&w->paint,style->dashes[i])) return writer_error(w,e);
    if(!literal(w,&w->paint,"] ") || !number(w,&w->paint,style->dash_phase) || !literal(w,&w->paint,"d\n")) return writer_error(w,e);
  }
  if(!path_geometry(w,segments,count,NULL)) return writer_error(w,e);
  if(!fill) op="S\n";
  else if(style->rule==EXR_FILL_EVENODD) op=stroke ? "B*\n" : "f*\n";
  else op=stroke ? "B\n" : "f\n";
  return literal(w,&w->paint,op) && literal(w,&w->paint,"Q\n") ? EXR_OK : writer_error(w,e);
}

static exr_status paint_clip(void *context,const exr_path_segment *segments,size_t count,
                             const double m[6],exr_fill_rule rule,unsigned accumulate,exr_error *e) {
  pdf_writer *w=context;
  if(accumulate) return exr_fail(e,EXR_UNSUPPORTED,"Presentation uses a compound clipping region");
  return path_geometry(w,segments,count,m) &&
    literal(w,&w->paint,rule==EXR_FILL_EVENODD ? "W* n\n" : "W n\n") ? EXR_OK : writer_error(w,e);
}
static exr_status paint_state(void *context,exr_draw_state state,exr_error *e) {
  pdf_writer *w=context;
  if(state==EXR_DRAW_SAVE) {
    w->depth++;
    return literal(w,&w->paint,"q\n") ? EXR_OK : writer_error(w,e);
  }
  if(state!=EXR_DRAW_RESTORE || !w->depth) return exr_fail(e,EXR_UNSUPPORTED,"Unsupported presentation graphics state");
  w->depth--;
  return literal(w,&w->paint,"Q\n") ? EXR_OK : writer_error(w,e);
}

static exr_status paint_image(void *context,const exr_image_layer *image,const double m[6],double alpha,exr_error *e) {
  pdf_writer *w=context;
  const exr_bitmap *bitmap=&image->bitmap;
  unsigned char *planes,*colors,*mask;
  size_t total,x,y,n,components,mask_id=0,id;
  int has_alpha=0;
  char dict[240],soft_mask[60]="";
  double placement[6]={m[0],m[1],-m[2],-m[3],m[4]+m[2],m[5]+m[3]};
  if(image->mask || image->has_matte || !bitmap->pixels ||
     (bitmap->channels!=1 && bitmap->channels!=4) || !bitmap->width || !bitmap->height ||
     bitmap->width>16384 || bitmap->height>16384 || bitmap->stride<(size_t)bitmap->width*bitmap->channels)
    return exr_fail(e,EXR_UNSUPPORTED,"Unsupported presentation image layout");
  total=(size_t)bitmap->width*bitmap->height;
  if(total>32000000) return exr_fail(e,EXR_LIMIT,"Presentation image exceeds the export pixel budget");
  components=bitmap->channels==4 ? 3 : 1;
  planes=malloc(total*bitmap->channels);
  if(!planes) return exr_fail(e,EXR_MEMORY,"Presentation image export allocation failed");
  colors=planes;mask=planes+total*components;
  for(y=0;y<bitmap->height;y++) {
    const unsigned char *row=bitmap->pixels+y*bitmap->stride;
    if(components==1) { memcpy(colors+y*bitmap->width,row,bitmap->width); continue; }
    for(x=0;x<bitmap->width;x++) {
      n=y*bitmap->width+x;
      memcpy(colors+n*3,row+x*4,3);
      mask[n]=row[x*4+3];
      has_alpha|=mask[n]!=255;
    }
  }
  if(has_alpha) {
    mask_id=reserve_object(w);
    snprintf(dict,sizeof(dict),"/Type /XObject /Subtype /Image /BitsPerComponent 8 /Width %u /Height %u /ColorSpace /DeviceGray",bitmap->width,bitmap->height);
    if(!stream(w,mask_id,dict,mask,total)) { free(planes); return writer_error(w,e); }
    snprintf(soft_mask,sizeof(soft_mask)," /SMask %zu 0 R",mask_id);
  }
  id=reserve_object(w);
  snprintf(dict,sizeof(dict),"/Type /XObject /Subtype /Image /BitsPerComponent 8 /Width %u /Height %u /ColorSpace /Device%s /Interpolate %s%s",
           bitmap->width,bitmap->height,components==1 ? "Gray" : "RGB",image->interpolate ? "true" : "false",soft_mask);
  if(!stream(w,id,dict,colors,total*components)) { free(planes); return writer_error(w,e); }
  free(planes);
  if(!format(w,&w->images,"/I%zu %zu 0 R ",id,id) || !literal(w,&w->paint,"q\n") ||
     !opacity(w,alpha,alpha) || !matrix(w,&w->paint,placement) ||
     !format(w,&w->paint,"cm /I%zu Do\nQ\n",id)) return writer_error(w,e);
  return EXR_OK;
}

static unsigned character_id(pdf_writer *w,uint32_t code) {
  unsigned id;
  if(code>0x10ffff) { w->failure=EXR_ENCODING; return 0; }
  if(!w->char_ids) {
    w->char_ids=calloc(0x110000,sizeof(*w->char_ids));
    if(!w->char_ids) { w->failure=EXR_MEMORY; return 0; }
  }
  id=w->char_ids[code];
  if(id) return id;
  if(w->char_count==PDF_MAX_CODES) { w->failure=EXR_LIMIT; return 0; }
  if(!exr_grow((void **)&w->characters,&w->char_capacity,w->char_count+1,sizeof(*w->characters))) {
    w->failure=EXR_MEMORY; return 0;
  }
  w->characters[w->char_count++]=code;
  w->char_ids[code]=(uint16_t)w->char_count;
  return (unsigned)w->char_count;
}

/* Outlined glyphs are visible. Invisible PDF text uses the SDK's source-space quads
   and a ToUnicode CMap, retaining search and copy without distributing a font. */
static exr_status text_layer(pdf_writer *w,exr_fixed_document *doc,size_t at,const double m[6],const exr_control *control,exr_error *e) {
  exr_fixed_text *snapshot=NULL;
  const char *source;
  const exr_text_region *regions;
  size_t length,count,i;
  exr_status status=exr_fixed_load_text(doc,at,control,&snapshot,e);
  if(status!=EXR_OK) return status;
  source=exr_fixed_text_string(snapshot,&length);
  regions=exr_fixed_text_regions(snapshot,&count);
  for(i=0;i<count;i++) {
    const exr_text_region *r=regions+i;
    exr_path_point from,advance,top;
    double placement[6];
    size_t cursor,characters=0;
    uint32_t code;
    if((status=exr_control_cancel(control,e))!=EXR_OK) break;
    if(r->start>=r->end || r->end>length) continue;
    cursor=r->start;
    while(cursor<r->end && exr_next(source,r->end,&cursor,&code)) if(code>=32) characters++;
    if(!characters) continue;
    from=point(m,(exr_path_point){r->quad[0],r->quad[1]});
    advance=point(m,(exr_path_point){r->quad[2],r->quad[3]});
    top=point(m,(exr_path_point){r->quad[6],r->quad[7]});
    placement[0]=(advance.x-from.x)/(double)characters; placement[1]=(advance.y-from.y)/(double)characters;
    placement[2]=top.x-from.x; placement[3]=top.y-from.y;
    placement[4]=from.x; placement[5]=from.y;
    if(!literal(w,&w->paint,"BT /DeckText 1 Tf 3 Tr ") || !matrix(w,&w->paint,placement) ||
       !literal(w,&w->paint,"Tm <")) { status=writer_error(w,e); break; }
    cursor=r->start;
    while(cursor<r->end && exr_next(source,r->end,&cursor,&code)) {
      unsigned id;
      if(code<32) continue;
      id=character_id(w,code);
      if(!id || !format(w,&w->paint,"%04X",id)) { status=writer_error(w,e); break; }
    }
    if(status!=EXR_OK || !literal(w,&w->paint,"> Tj ET\n")) { status=writer_error(w,e); break; }
  }
  exr_fixed_text_free(snapshot);
  return status;
}

static int write_font(pdf_writer *w) {
  exr_buffer cmap={0};
  size_t first,i,last;
  int ok=0;
  literal(w,&cmap,"/CIDInit /ProcSet findresource begin\n12 dict begin\nbegincmap\n"
      "/CIDSystemInfo << /Registry (Adobe) /Ordering (UCS) /Supplement 0 >> def\n"
      "/CMapName /EXReader-Unicode def\n/CMapType 2 def\n"
      "1 begincodespacerange\n<0000> <FFFF>\nendcodespacerange\n");
  for(first=0;first<w->char_count;first=last) {
    last=w->char_count-first>100 ? first+100 : w->char_count;
    format(w,&cmap,"%zu beginbfchar\n",last-first);
    for(i=first;i<last;i++) {
      uint32_t code=w->characters[i];
      format(w,&cmap,"<%04X> <", (unsigned)i+1);
      if(code<=0xffff) format(w,&cmap,"%04X",code);
      else {
        code-=0x10000;
        format(w,&cmap,"%04X%04X",0xd800+(code>>10),0xdc00+(code&1023));
      }
      literal(w,&cmap,">\n");
    }
    literal(w,&cmap,"endbfchar\n");
  }
  literal(w,&cmap,"endcmap\nCMapName currentdict /CMap defineresource pop\nend end\n");
  if(stream(w,6,"",cmap.data,cmap.size) &&
     begin_object(w,PDF_TEXT_FONT) &&
     literal(w,&w->file,"<< /Type /Font /Subtype /Type0 /BaseFont /EXReaderText /Encoding /Identity-H "
             "/DescendantFonts [4 0 R] /ToUnicode 6 0 R >>\n") && end_object(w) &&
     begin_object(w,4) &&
     literal(w,&w->file,"<< /Type /Font /Subtype /CIDFontType2 /BaseFont /EXReaderText "
             "/CIDSystemInfo << /Registry (Adobe) /Ordering (Identity) /Supplement 0 >> "
             "/FontDescriptor 5 0 R /DW 1000 /CIDToGIDMap /Identity >>\n") && end_object(w) &&
     begin_object(w,5) &&
     literal(w,&w->file,"<< /Type /FontDescriptor /FontName /EXReaderText /Flags 4 "
             "/FontBBox [0 0 1000 1000] /ItalicAngle 0 /Ascent 1000 /Descent 0 /CapHeight 1000 /StemV 80 >>\n") &&
     end_object(w)) ok=1;
  free(cmap.data);
  return ok;
}

static int write_page(pdf_writer *w,size_t id,double width,double height) {
  size_t content=reserve_object(w);
  return stream(w,content,"",w->paint.data,w->paint.size) &&
    begin_object(w,id) && literal(w,&w->file,"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 ") &&
    number(w,&w->file,width) && number(w,&w->file,height) &&
    format(w,&w->file,"] /Contents %zu 0 R /Resources << /Font << /DeckText %d 0 R >> /XObject << ",content,PDF_TEXT_FONT) &&
    append(w,&w->file,w->images.data,w->images.size) && literal(w,&w->file,">> /ExtGState << ") &&
    append(w,&w->file,w->states.data,w->states.size) && literal(w,&w->file,">> >> >>\n") && end_object(w);
}

static int finish(pdf_writer *w,size_t count) {
  size_t i,xref;
  if(!begin_object(w,1) || !literal(w,&w->file,"<< /Type /Catalog /Pages 2 0 R >>\n") ||
     !end_object(w) || !begin_object(w,2) ||
     !format(w,&w->file,"<< /Type /Pages /Count %zu /Kids [",count)) return 0;
  for(i=0;i<count;i++) if(!format(w,&w->file,"%zu 0 R ",8+i)) return 0;
  if(!literal(w,&w->file,"] >>\n") || !end_object(w) || !begin_object(w,7) ||
     !literal(w,&w->file,"<< /Producer (EXReader Presentation) >>\n") || !end_object(w) ||
     !write_font(w)) return 0;
  xref=w->file.size;
  if(!format(w,&w->file,"xref\n0 %zu\n0000000000 65535 f \n",w->object_count+1)) return 0;
  for(i=0;i<w->object_count;i++) {
    if(!w->offsets[i] || !format(w,&w->file,"%010zu 00000 n \n",w->offsets[i])) return 0;
  }
  return format(w,&w->file,"trailer\n<< /Size %zu /Root 1 0 R /Info 7 0 R >>\nstartxref\n%zu\n%%%%EOF\n",w->object_count+1,xref);
}

exr_status exr_presentation_write_pdf(exr_fixed_document *doc,const exr_control *control,void **out,size_t *out_size,exr_error *e) {
  const exr_fixed_page *pages;
  pdf_writer writer={0};
  exr_draw_sink sink={paint_path,paint_image,paint_clip,paint_state,&writer};
  exr_status status=EXR_OK;
  size_t count=0,i;
  if(out) *out=NULL;
  if(out_size) *out_size=0;
  if(!doc || !out || !out_size) return exr_fail(e,EXR_ARGUMENT,"Missing presentation export input");
  pages=exr_fixed_pages(doc,&count);
  if(!pages || !count || count>10000) return exr_fail(e,EXR_LIMIT,"Presentation export requires 1–10000 pages");
  if(!literal(&writer,&writer.file,"%PDF-1.7\n%\xE2\xE3\xCF\xD3\n")) { status=writer_error(&writer,e); goto done; }
  for(i=0;i<7+count;i++) if(!reserve_object(&writer)) { status=writer_error(&writer,e); goto done; }
  for(i=0;i<count;i++) {
    exr_viewport view;
    double m[6];
    status=exr_control_poll(control,EXR_STAGE_EXPORT,i,count,e);
    if(status!=EXR_OK) goto done;
    status=exr_viewport_create(&pages[i].geometry,1.0,&view,e);
    if(status!=EXR_OK) goto done;
    if(view.width>16384 || view.height>16384) { status=exr_fail(e,EXR_LIMIT,"Presentation PDF page is too large"); goto done; }
    m[0]=view.matrix[0]; m[1]=-view.matrix[1]; m[2]=view.matrix[2]; m[3]=-view.matrix[3];
    m[4]=view.matrix[4]; m[5]=view.height-view.matrix[5];
    writer.paint.size=writer.images.size=writer.states.size=0;
    if(!literal(&writer,&writer.paint,"q 0 0 ") || !number(&writer,&writer.paint,view.width) ||
       !number(&writer,&writer.paint,view.height) || !literal(&writer,&writer.paint,"re W n\n")) {
      status=writer_error(&writer,e); goto done;
    }
    status=exr_fixed_draw(doc,i,m,&sink,control,e);
    if(status!=EXR_OK) goto done;
    if(writer.depth) { status=exr_fail(e,EXR_FORMAT,"Unbalanced presentation graphics state"); goto done; }
    status=text_layer(&writer,doc,i,m,control,e);
    if(status!=EXR_OK) goto done;
    if(!literal(&writer,&writer.paint,"Q\n") || !write_page(&writer,8+i,view.width,view.height)) {
      status=writer_error(&writer,e); goto done;
    }
  }
  if(!finish(&writer,count)) { status=writer_error(&writer,e); goto done; }
  status=exr_control_poll(control,EXR_STAGE_EXPORT,count,count,e);
  if(status==EXR_OK) {
    *out=writer.file.data;
    *out_size=writer.file.size;
    writer.file.data=NULL;
  }
done:
  free(writer.file.data);
  free(writer.paint.data);
  free(writer.images.data);
  free(writer.states.data);
  free(writer.offsets);
  free(writer.characters);
  free(writer.char_ids);
  return status;
}
