/* SPDX-License-Identifier: MIT */
#include "exreader.h"
#include "../src/pdf_internal.h"
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static exr_error error;
static unsigned checks;
#define CHECK(x) do { checks++; if(!(x)) { fprintf(stderr,"line %d: %s (%d: %s)\n",__LINE__,#x,error.code,error.message); exit(1); } } while(0)
#define OK(x) CHECK((x)==EXR_OK)
static char pdf[4096];
static size_t length;
static void source(void) {
  static const char *objects[]={
    "<< /Type /Catalog /Pages 2 0 R >>",
    "<< /Type /Pages /Count 1 /Kids [3 0 R] >>",
    "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 64 64] >>"
  };
  size_t offsets[4]={0},xref; unsigned i;
  length=(size_t)snprintf(pdf,sizeof(pdf),"%%PDF-1.7\n");
  for(i=1;i<4;i++) { offsets[i]=length; length+=(size_t)snprintf(pdf+length,sizeof(pdf)-length,"%u 0 obj\n%s\nendobj\n",i,objects[i-1]); }
  xref=length; length+=(size_t)snprintf(pdf+length,sizeof(pdf)-length,"xref\n0 4\n0000000000 65535 f \n");
  for(i=1;i<4;i++) length+=(size_t)snprintf(pdf+length,sizeof(pdf)-length,"%010zu 00000 n \n",offsets[i]);
  length+=(size_t)snprintf(pdf+length,sizeof(pdf)-length,"trailer\n<< /Size 4 /Root 1 0 R >>\nstartxref\n%zu\n%%%%EOF\n",xref);
  CHECK(length<sizeof(pdf));
}
static exr_page_annotation annotation(const char *kind,const double *quad) {
  exr_page_annotation a={0}; a.id="line-markup"; a.kind=kind; a.bounds[0]=8; a.bounds[1]=8; a.bounds[2]=56; a.bounds[3]=32;
  a.quads=quad; a.quad_count=1; return a;
}
static exr_bitmap render_with_font(const void *bytes,size_t size,const char *font_path) {
  exr_fixed_document *document=NULL; exr_bitmap bitmap={0}; exr_fixed_open_options options={0};
  options.struct_size=sizeof(options);
  if(font_path) OK(exr_font_open(font_path,&options.fallback_font,&error));
  OK(exr_fixed_open_memory(EXR_PDF,bytes,size,font_path ? &options : NULL,&document,&error));
  exr_font_free(options.fallback_font);
  OK(exr_fixed_render(document,0,4,NULL,&bitmap,&error)); CHECK(bitmap.width==256 && bitmap.height==256 && bitmap.channels==4);
  exr_fixed_free(document); return bitmap;
}
static exr_bitmap render(const void *bytes,size_t size) { return render_with_font(bytes,size,NULL); }
static unsigned color_bounds(const exr_bitmap *bitmap,double bounds[4]) {
  size_t x,y; unsigned count=0,solid=0; bounds[0]=bounds[1]=64; bounds[2]=bounds[3]=0;
  for(y=0;y<bitmap->height;y++) for(x=0;x<bitmap->width;x++) {
    const unsigned char *pixel=bitmap->pixels+y*bitmap->stride+x*4;
    if(pixel[1]>=250) continue;
    CHECK(pixel[0]==255 && pixel[1]>=126 && pixel[2]==pixel[1]);
    if(pixel[1]<=129) solid++;
    { double px=((double)x+.5)/4,py=64-((double)y+.5)/4;
      if(px<bounds[0]) bounds[0]=px;
      if(py<bounds[1]) bounds[1]=py;
      if(px>bounds[2]) bounds[2]=px;
      if(py>bounds[3]) bounds[3]=py;
    }
    count++;
  }
  CHECK(!count || solid>10); return count;
}
static void roundtrip(const void *data,size_t size,const exr_page_annotation *expected) {
  exr_fixed_document *document=NULL; exr_page_annotation *loaded=NULL; size_t count=0;
  OK(exr_fixed_open_memory(EXR_PDF,data,size,NULL,&document,&error));
  OK(exr_fixed_load_annotations(document,0,NULL,&loaded,&count,&error));
  CHECK(count==1 && !strcmp(loaded[0].id,expected->id) && !strcmp(loaded[0].kind,expected->kind));
  CHECK(loaded[0].quad_count==expected->quad_count);
  if(expected->quad_count) CHECK(!memcmp(loaded[0].quads,expected->quads,expected->quad_count*8*sizeof(double)));
  CHECK(!memcmp(loaded[0].bounds,expected->bounds,sizeof(expected->bounds)));
  CHECK(loaded[0].property_count==expected->property_count);
  for(size_t i=0;i<expected->property_count;i++) {
    size_t j=0;
    while(j<loaded[0].property_count && strcmp(loaded[0].properties[j].key,expected->properties[i].key)) j++;
    CHECK(j<loaded[0].property_count && !strcmp(loaded[0].properties[j].value,expected->properties[i].value));
  }
  exr_page_annotations_free(loaded,count); exr_fixed_free(document);
}
static void save(const char *directory,const char *kind,const void *bytes,size_t size) {
  char path[4096]; FILE *f; if(!directory) return;
  snprintf(path,sizeof(path),"%s/pdf-markup-%s.pdf",directory,kind); f=fopen(path,"wb"); CHECK(f);
  CHECK(fwrite(bytes,1,size,f)==size); CHECK(!fclose(f));
}
static void markup(const char *kind,const char *directory) {
  static const double z[]={8,32,56,32,8,8,56,8};
  static const double perimeter[]={8,32,56,32,56,8,8,8};
  static const double reverse[]={56,32,8,32,56,8,8,8};
  static const double vertical[]={20,8,20,56,44,8,44,56};
  double duplicate[16],bounds[4]; exr_page_annotation a=annotation(kind,z); exr_bitmap first={0},second={0};
  exr_pdf_annotation_write_options options=exr_pdf_annotation_write_defaults(); void *bytes=NULL,*other=NULL; size_t size=0,other_size=0;
  options.color=0xff0000; options.opacity=.5;
  OK(exr_pdf_annotation_write(pdf,length,0,&a,&options,&bytes,&size,&error));
  CHECK(size>length && !memcmp(bytes,pdf,length)); roundtrip(bytes,size,&a); first=render(bytes,size);
  CHECK(color_bounds(&first,bounds)>300);
  CHECK(bounds[0]>=8 && bounds[2]<=56);
  if(!strcmp(kind,"StrikeOut")) CHECK(bounds[1]>18 && bounds[3]<22);
  else CHECK(bounds[1]>=8 && bounds[3]<13);
  if(!strcmp(kind,"Squiggly")) CHECK(bounds[3]-bounds[1]>2);
  save(directory,kind,bytes,size);
  /* Both accepted corner orders produce the same appearance and retain their
     original bytes in QuadPoints when read back. */
  a.quads=perimeter;
  OK(exr_pdf_annotation_write(pdf,length,0,&a,&options,&other,&other_size,&error)); roundtrip(other,other_size,&a); second=render(other,other_size);
  CHECK(second.stride==first.stride && !memcmp(first.pixels,second.pixels,first.stride*first.height));
  exr_bitmap_free(&second); exr_free(other); other=NULL;
  a.quads=reverse;
  OK(exr_pdf_annotation_write(pdf,length,0,&a,&options,&other,&other_size,&error)); second=render(other,other_size);
  CHECK(!memcmp(first.pixels,second.pixels,first.stride*first.height));
  exr_bitmap_free(&second); exr_free(other); other=NULL;
  /* A second opposite-winding polygon must neither cancel nor darken alpha. */
  memcpy(duplicate,z,sizeof(z)); memcpy(duplicate+8,reverse,sizeof(reverse)); a.quads=duplicate; a.quad_count=2;
  OK(exr_pdf_annotation_write(pdf,length,0,&a,&options,&other,&other_size,&error)); second=render(other,other_size);
  CHECK(!memcmp(first.pixels,second.pixels,first.stride*first.height));
  exr_bitmap_free(&second); exr_free(other); other=NULL; exr_bitmap_free(&first);
  a.quads=vertical; a.quad_count=1; a.bounds[0]=20; a.bounds[1]=8; a.bounds[2]=44; a.bounds[3]=56;
  OK(exr_pdf_annotation_write(pdf,length,0,&a,&options,&other,&other_size,&error)); second=render(other,other_size);
  CHECK(color_bounds(&second,bounds)>300 && bounds[1]>=8 && bounds[3]<=56);
  if(!strcmp(kind,"StrikeOut")) CHECK(bounds[0]>30 && bounds[2]<34);
  else CHECK(bounds[0]>39 && bounds[2]<=44);
  exr_bitmap_free(&second); exr_free(other); other=NULL;
  /* Upsert to another markup subtype, then removal, survives a revision chain. */
  a=annotation(!strcmp(kind,"Underline") ? "StrikeOut" : "Underline",perimeter);
  OK(exr_pdf_annotation_write(bytes,size,0,&a,&options,&other,&other_size,&error)); roundtrip(other,other_size,&a); exr_free(bytes); bytes=NULL;
  OK(exr_pdf_annotation_remove(other,other_size,0,a.id,NULL,&bytes,&size,&error)); second=render(bytes,size);
  CHECK(!color_bounds(&second,bounds)); exr_bitmap_free(&second); exr_free(bytes); exr_free(other);
}
/* Search only the newest revision, including bytes following binary streams. */
typedef struct { void *bytes; size_t size,start; } revision;
static int contains(const revision *r,const char *key) {
  size_t n=strlen(key);
  for(size_t i=r->start;i+n<=r->size;i++) if(!memcmp((const char *)r->bytes+i,key,n)) return 1;
  return 0;
}
static void upsert(revision *r,const exr_page_annotation *a,const exr_pdf_annotation_write_options *options,
  const exr_pdf_annotation_appearance *style) {
  void *next=NULL; size_t size=0;
  OK(exr_pdf_annotation_write_ex(r->bytes,r->size,0,a,options,style,&next,&size,&error));
  CHECK(size>r->size && !memcmp(next,r->bytes,r->size));
  if(r->bytes!=pdf) exr_free(r->bytes);
  r->bytes=next; r->start=r->size; r->size=size;
  CHECK(contains(r,"/AP << /N ") && contains(r,"/Subtype /Form") && contains(r,"/Resources << /ExtGState"));
  roundtrip(next,size,a);
}
static void remove_check(const revision *r,const char *id) {
  void *out=NULL; size_t size=0,n=0; exr_bitmap b; exr_fixed_document *d=NULL; exr_page_annotation *loaded=NULL;
  OK(exr_pdf_annotation_remove(r->bytes,r->size,0,id,NULL,&out,&size,&error));
  CHECK(size>r->size && !memcmp(out,r->bytes,r->size));
  OK(exr_fixed_open_memory(EXR_PDF,out,size,NULL,&d,&error));
  OK(exr_fixed_load_annotations(d,0,NULL,&loaded,&n,&error)); CHECK(!n);
  exr_page_annotations_free(loaded,n); exr_fixed_free(d);
  b=render(out,size);
  for(unsigned y=0;y<b.height;y++) for(unsigned x=0;x<b.width;x++) {
    const unsigned char *p=b.pixels+b.stride*y+4*x;
    CHECK(p[0]==255 && p[1]==255 && p[2]==255);
  }
  exr_bitmap_free(&b); exr_free(out);
}
static void pixel(const exr_bitmap *b,unsigned x,unsigned y,int r,int g,int blue) {
  const unsigned char *p=b->pixels+(64-y)*4*b->stride+x*16;
  CHECK(abs(p[0]-r)<=5 && abs(p[1]-g)<=5 && abs(p[2]-blue)<=5 && p[3]==255);
}
static const char description[]="http://purl.org/dc/terms/description";
static const char chinese[]="\xe7\x94\xb2\xe4\xb9\x99"; /* U+7532 U+4E59 in fallback.ttf */
static void extended(const char *directory,const char *font_path,const char *host) {
  static const exr_path_point h[]={{12,16},{40,16}},v[]={{24,12},{24,28}},dot[]={{48,18}};
  static const exr_pdf_ink_stroke strokes[]={{h,2},{v,2},{dot,1}};
  static unsigned char rgba[]={255,0,0,255,0,255,0,128,1,2,3,4,0,0,255,0,0,0,255,255,5,6,7,8};
  exr_bitmap image={2,2,12,rgba,4},b;
  exr_metadata_entry props[]={{description,"Crossing"},{"http://purl.org/dc/terms/creator","Yinuo Xu"}};
  exr_pdf_annotation_appearance style=exr_pdf_annotation_appearance_defaults();
  exr_pdf_annotation_write_options options=exr_pdf_annotation_write_defaults();
  exr_page_annotation a=annotation("Ink",NULL); revision r={pdf,length,0}; double bounds[4];
  CHECK(style.struct_size==sizeof(style) && style.stroke_width==1 && !style.font && !style.stamp_bitmap);
  a.quad_count=0; a.properties=props; a.property_count=2; options.color=0xff0000; options.opacity=.5;
  style.strokes=strokes; style.stroke_count=3; style.stroke_width=3;
  upsert(&r,&a,&options,&style);
  CHECK(contains(&r,"/InkList [[12.0 16.0 40.0 16.0][24.0 12.0 24.0 28.0][48.0 18.0]]"));
  CHECK(contains(&r,"/BS << /Type /Border /S /S /W 3.0"));
  b=render(r.bytes,r.size); pixel(&b,24,16,255,127,127); pixel(&b,48,18,255,127,127); pixel(&b,40,24,255,255,255);
  CHECK(color_bounds(&b,bounds)>700 && bounds[0]>=8 && bounds[2]<=56);
  exr_bitmap_free(&b); save(directory,"Ink",r.bytes,r.size); remove_check(&r,a.id);
  style=exr_pdf_annotation_appearance_defaults(); style.font_size=7; style.alignment=2;
  a.kind="FreeText"; props[0].value="Hi)\r\nQ (/Oops"; a.property_count=1;
  upsert(&r,&a,&options,&style);
  CHECK(contains(&r,"/DA (/Helv ") && contains(&r,"/Q 2") && contains(&r,"/Contents <FEFF"));
  CHECK(!contains(&r,"/InkList") && !contains(&r,"/Oops") && !contains(&r," /T <"));
  b=render_with_font(r.bytes,r.size,contains(&r,"BT /Helv ") ? host : NULL);
  CHECK(color_bounds(&b,bounds)>100 && bounds[0]>18 && bounds[2]<=56 && bounds[3]-bounds[1]>11);
  exr_bitmap_free(&b); save(directory,"FreeText",r.bytes,r.size); remove_check(&r,a.id);
  if(font_path) {
    props[0].value=chinese; style.font_size=11; style.alignment=1;
    OK(exr_font_open(font_path,&style.font,&error)); upsert(&r,&a,&options,&style);
    exr_font_free(style.font); style.font=NULL;
    CHECK(!contains(&r," Tj") && contains(&r,"/Contents <FEFF75324E59>"));
    b=render(r.bytes,r.size); CHECK(color_bounds(&b,bounds)>100 && bounds[0]>8 && bounds[2]<56);
    exr_bitmap_free(&b); save(directory,"FreeText-UTF8",r.bytes,r.size);
  }
  a.kind="Stamp"; a.property_count=0; style=exr_pdf_annotation_appearance_defaults(); style.stamp_name="OK /#A";
  upsert(&r,&a,&options,&style);
  CHECK(contains(&r,"/Name /OK#20#2F#23A") && !contains(&r,"/DA ") && !contains(&r,"/Contents "));
  b=render_with_font(r.bytes,r.size,contains(&r,"BT /Helv ") ? host : NULL);
  CHECK(color_bounds(&b,bounds)>1800 && bounds[0]>=8 && bounds[2]<=56);
  exr_bitmap_free(&b); save(directory,"Stamp",r.bytes,r.size);
  style.stamp_bitmap=&image; style.stamp_name=NULL;
  upsert(&r,&a,&options,&style);
  CHECK(contains(&r,"/Name /Draft") && contains(&r,"/SMask ") && contains(&r,"/DeviceGray") && !contains(&r,"/Helv "));
  b=render(r.bytes,r.size);
  pixel(&b,20,26,255,127,127); pixel(&b,44,26,191,255,191);
  pixel(&b,20,14,255,255,255); pixel(&b,44,14,127,127,255); pixel(&b,6,14,255,255,255);
  exr_bitmap_free(&b); save(directory,"Stamp-RGBA",r.bytes,r.size); remove_check(&r,a.id);
  image.width=1; image.height=1;
  upsert(&r,&a,&options,&style); CHECK(!contains(&r,"/SMask ") && contains(&r,"/DeviceRGB"));
  b=render(r.bytes,r.size); pixel(&b,44,14,255,127,127); exr_bitmap_free(&b);
  /* Switch back through the old entry point. No obsolete stamp fields survive. */
  a.kind="Text";
  { void *next=NULL; size_t size=0;
    OK(exr_pdf_annotation_write(r.bytes,r.size,0,&a,&options,&next,&size,&error));
    CHECK(size>r.size && !memcmp(next,r.bytes,r.size)); exr_free(r.bytes);
    r=(revision){next,size,r.size}; CHECK(!contains(&r,"/Name ") && !contains(&r,"/SMask ")); roundtrip(next,size,&a);
  }
  exr_free(r.bytes);
}
static int cancelled(void *context) { return *(unsigned *)context>=2; }
static void progress(void *context,exr_stage stage,uint64_t done,uint64_t total) { (void)stage; (void)done; (void)total; (*(unsigned *)context)++; }
static void invalid(void) {
  static const double diagonal[]={8,32,56,8,56,32,8,8};
  static const double valid[]={8,32,56,32,8,8,56,8};
  static const char *const kinds[]={"Underline","StrikeOut","Squiggly"};
  exr_pdf_annotation_write_options options=exr_pdf_annotation_write_defaults(); exr_page_annotation a;
  void *out; size_t size; unsigned i,stops=0;
  for(i=0;i<3;i++) {
    a=annotation(kinds[i],diagonal); out=(void *)(uintptr_t)1; size=123;
    CHECK(exr_pdf_annotation_write(pdf,length,0,&a,NULL,&out,&size,&error)==EXR_ARGUMENT && !out && !size);
    a.quads=NULL; a.quad_count=0; out=(void *)(uintptr_t)1; size=123;
    CHECK(exr_pdf_annotation_write(pdf,length,0,&a,NULL,&out,&size,&error)==EXR_ARGUMENT && !out && !size);
  }
  a=annotation("Squiggly",valid); options.control=(exr_control){cancelled,progress,&stops}; out=(void *)(uintptr_t)1; size=123;
  CHECK(exr_pdf_annotation_write(pdf,length,0,&a,&options,&out,&size,&error)==EXR_CANCELLED && !out && !size);
  { static const double tiny[]={8,8.00000001,56,8.00000001,8,8,56,8};
    a.quads=tiny; out=(void *)(uintptr_t)1; size=123;
    CHECK(exr_pdf_annotation_write(pdf,length,0,&a,NULL,&out,&size,&error)==EXR_LIMIT && !out && !size);
  }
}
static void rejected(exr_status expected,const exr_page_annotation *a,const exr_pdf_annotation_appearance *style,
  const exr_pdf_annotation_write_options *options) {
  void *out=(void *)(uintptr_t)1; size_t size=123;
  CHECK(exr_pdf_annotation_write_ex(pdf,length,0,a,options,style,&out,&size,&error)==expected && !out && !size);
}
static void invalid_extended(void) {
  exr_pdf_annotation_write_options options=exr_pdf_annotation_write_defaults(); unsigned stops=0;
  exr_pdf_annotation_appearance style=exr_pdf_annotation_appearance_defaults();
  exr_page_annotation a=annotation("Ink",NULL); exr_path_point point={8,32};
  exr_pdf_ink_stroke stroke={&point,1}; exr_metadata_entry prop={description,chinese};
  unsigned char p[4]={1,2,3,4}; exr_bitmap bitmap={1,1,4,p,4};
  /* Exercise the last few operators without allocating a million-segment font. */
  { size_t used=1048576-10;
    CHECK(!exr_pdf_annotation_charge_glyph(&used,SIZE_MAX) && used==1048576-10);
    CHECK(!exr_pdf_annotation_charge_glyph(&used,7) && used==1048576-10);
    CHECK(exr_pdf_annotation_charge_glyph(&used,6) && used==1048576);
    CHECK(!exr_pdf_annotation_charge_glyph(&used,0) && used==1048576);
  }
  a.quad_count=0;
  rejected(EXR_ARGUMENT,&a,NULL,NULL);
  style.strokes=&stroke; style.stroke_count=1; style.struct_size--; rejected(EXR_ARGUMENT,&a,&style,NULL);
  style.struct_size=sizeof(style);
  { struct { exr_pdf_annotation_appearance style; unsigned char next; } extra={style,1};
    extra.style.struct_size=sizeof(extra); rejected(EXR_ARGUMENT,&a,&extra.style,NULL);
  }
  style.stroke_count=4097; rejected(EXR_LIMIT,&a,&style,NULL); style.stroke_count=1;
  stroke.point_count=65537; rejected(EXR_LIMIT,&a,&style,NULL);
  stroke.point_count=0; rejected(EXR_ARGUMENT,&a,&style,NULL); stroke.point_count=1;
  style.stroke_width=NAN; rejected(EXR_ARGUMENT,&a,&style,NULL); style.stroke_width=1;
  point.x=7; rejected(EXR_ARGUMENT,&a,&style,NULL); point.x=8;
  point.y=INFINITY; rejected(EXR_ARGUMENT,&a,&style,NULL); point.y=32;
  a.kind="FreeText"; rejected(EXR_ARGUMENT,&a,&style,NULL);
  a.property_count=1; a.properties=&prop; rejected(EXR_UNSUPPORTED,&a,NULL,NULL);
  prop.value="Hi"; style.alignment=3; rejected(EXR_ARGUMENT,&a,&style,NULL); style.alignment=0;
  style.font_size=-1; rejected(EXR_ARGUMENT,&a,&style,NULL); style.font_size=0;
  { char lines[4100]; memset(lines,'\n',sizeof(lines)); lines[0]='X'; lines[sizeof(lines)-1]=0;
    prop.value=lines; rejected(EXR_LIMIT,&a,&style,NULL); prop.value="Hi";
  }
  a.kind="Stamp"; style.stamp_name="/Draft"; rejected(EXR_ARGUMENT,&a,&style,NULL);
  style.stamp_name="\xff"; rejected(EXR_ENCODING,&a,&style,NULL); style.stamp_name=NULL;
  style.stamp_bitmap=&bitmap; bitmap.stride=3; rejected(EXR_ARGUMENT,&a,&style,NULL); bitmap.stride=4;
  bitmap.channels=1; rejected(EXR_ARGUMENT,&a,&style,NULL); bitmap.channels=4;
  bitmap.height=16385; rejected(EXR_LIMIT,&a,&style,NULL); bitmap.height=1;
  bitmap.stride=UINT32_MAX; rejected(EXR_LIMIT,&a,&style,NULL); bitmap.stride=4;
  options.control=(exr_control){cancelled,progress,&stops}; rejected(EXR_CANCELLED,&a,&style,&options);
  pdf[7]='3'; rejected(EXR_FORMAT,&a,&style,NULL); pdf[7]='7';
}
int main(int argc,char **argv) {
  const char *directory=argc>=2 ? argv[1] : NULL; CHECK(argc<=4); source();
  markup("Underline",directory); markup("StrikeOut",directory); markup("Squiggly",directory); invalid();
  extended(directory,argc>=3 ? argv[2] : NULL,argc>=4 ? argv[3] : NULL); invalid_extended();
  printf("PDF annotation markup passed (%u checks)\n",checks); return 0;
}
