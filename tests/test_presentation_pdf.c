/* SPDX-License-Identifier: MIT */
#include "exreader.h"
#include "exr/presentation_pdf.h"
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static exr_error error;
#define CHECK(condition) do { if(!(condition)) { \
  fprintf(stderr,"line %d: %s (%d: %s)\n",__LINE__,#condition,error.code,error.message); exit(1); \
} } while(0)
#define OK(expression) CHECK((expression)==EXR_OK)

static const char text[]="A\xC3\xA9\xE6\xBC\xA2\xF0\x9F\x8D\x8E";
static const exr_fixed_page pages[]={
  {"rotated","Rotated clipped page",{{10,20,110,100},2,90,1}},
  {"blank","Blank page",{{0,0,60,40},1,0,1}}
};
static const exr_path_segment outline[]={
  {EXR_PATH_MOVE,{{0,8}}},
  {EXR_PATH_QUAD,{{0,0},{10,0}}},
  {EXR_PATH_LINE,{{20,0}}},
  {EXR_PATH_CUBIC,{{32,0},{32,24},{20,24}}},
  {EXR_PATH_LINE,{{0,24}}},
  {EXR_PATH_CLOSE,{{0,0}}}
};
static const exr_text_region label={0,sizeof(text)-1,{18,93,38,93,38,85,18,85},0};

static void placement(const double m[6],double sx,double sy,double x,double y,double out[6]) {
  out[0]=m[0]*sx; out[1]=m[1]*sx;
  out[2]=m[2]*sy; out[3]=m[3]*sy;
  out[4]=m[0]*x+m[2]*y+m[4]; out[5]=m[1]*x+m[3]*y+m[5];
}
static exr_status draw(void *context,size_t page,const double matrix[6],
  const exr_draw_sink *sink,const exr_control *control,exr_error *e) {
  static unsigned char rgba[]={
    240,24,48,255, 240,24,48,128, 17,18,19,20,
    40,80,232,255, 40,80,232,0, 21,22,23,24
  };
  exr_image_layer image={0};
  exr_draw_style style=exr_draw_style_defaults();
  exr_status status;
  double local[6];
  (void)control;
  if(page) return EXR_OK;
  placement(matrix,1,1,14,24,local);
  if(context && *(const int *)context) {
    return sink->clip ? sink->clip(sink->context,outline,sizeof(outline)/sizeof(outline[0]),local,EXR_FILL_NONZERO,1,e) : EXR_OK;
  }
  style.flags=EXR_DRAW_FILL; style.fill=0x1cad6bff;
  if(sink->path) {
    status=sink->path(sink->context,outline,sizeof(outline)/sizeof(outline[0]),local,&style,e);
    if(status!=EXR_OK) return status;
  }
  placement(matrix,44,40,54,32,local);
  image.bitmap=(exr_bitmap){.width=2,.height=2,.stride=12,.channels=4,.pixels=rgba};
  return sink->image ? sink->image(sink->context,&image,local,1.0,e) : EXR_OK;
}

static exr_status labels(void *context,size_t page,const exr_control *control,exr_fixed_text **out,exr_error *e) {
  (void)context;
  if(page) return exr_fixed_text_create("",0,NULL,0,control,out,e);
  return exr_fixed_text_create(text,sizeof(text)-1,&label,1,control,out,e);
}

static const unsigned char *pixel(const exr_bitmap *bitmap,const exr_viewport *view,double x,double y) {
  size_t u=(size_t)(view->matrix[0]*x+view->matrix[2]*y+view->matrix[4]);
  size_t v=(size_t)(view->matrix[1]*x+view->matrix[3]*y+view->matrix[5]);
  CHECK(u<bitmap->width && v<bitmap->height && bitmap->channels==4);
  return bitmap->pixels+v*bitmap->stride+u*4;
}
static void color(const unsigned char *p,unsigned r,unsigned g,unsigned b,unsigned tolerance) {
  if(abs((int)p[0]-(int)r)>(int)tolerance || abs((int)p[1]-(int)g)>(int)tolerance ||
     abs((int)p[2]-(int)b)>(int)tolerance || p[3]!=255) {
    fprintf(stderr,"pixel (%u,%u,%u,%u), expected (%u,%u,%u,255)\n",p[0],p[1],p[2],p[3],r,g,b);
    exit(1);
  }
}
static void art(const exr_bitmap *bitmap,const exr_viewport *view) {
  color(pixel(bitmap,view,28,35),28,173,107,1);
  color(pixel(bitmap,view,65,42),240,24,48,1);
  color(pixel(bitmap,view,87,42),247,139,151,2);
  color(pixel(bitmap,view,65,62),40,80,232,1);
  color(pixel(bitmap,view,87,62),255,255,255,1);
}

static void geometry_and_text(exr_fixed_document *pdf,const exr_viewport *view) {
  const exr_fixed_page *p;
  exr_fixed_text *snapshot=NULL;
  const exr_text_region *regions;
  const char *string;
  size_t count,size;
  p=exr_fixed_pages(pdf,&count);
  CHECK(p && count==2);
  CHECK(p[0].geometry.bounds[0]==0 && p[0].geometry.bounds[1]==0);
  CHECK(p[0].geometry.bounds[2]==160 && p[0].geometry.bounds[3]==200 && p[0].geometry.rotation==0);
  CHECK(p[1].geometry.bounds[2]==60 && p[1].geometry.bounds[3]==40);
  OK(exr_fixed_load_text(pdf,0,NULL,&snapshot,&error));
  string=exr_fixed_text_string(snapshot,&size);
  CHECK(string && size==sizeof(text)-1 && !memcmp(string,text,size));
  regions=exr_fixed_text_regions(snapshot,&count);
  CHECK(regions && count==4 && (regions[0].flags&EXR_REGION_INVISIBLE));
  CHECK(fabs(regions[0].quad[0]-(view->matrix[0]*label.quad[0]+view->matrix[2]*label.quad[1]+view->matrix[4]))<0.001);
  CHECK(fabs(view->height-regions[0].quad[1]-(view->matrix[1]*label.quad[0]+view->matrix[3]*label.quad[1]+view->matrix[5]))<0.001);
  exr_fixed_text_free(snapshot);
  OK(exr_fixed_load_text(pdf,1,NULL,&snapshot,&error));
  (void)exr_fixed_text_string(snapshot,&size);
  CHECK(!size);
  exr_fixed_text_free(snapshot);
}

typedef struct { size_t curves, images; } drawing_count;
static exr_status count_paths(void *context,const exr_path_segment *path,size_t count,const double matrix[6],
  const exr_draw_style *style,exr_error *e) {
  drawing_count *drawing=context;
  size_t i;
  (void)matrix; (void)e;
  if(style->flags&EXR_DRAW_FILL)
    for(i=0;i<count;i++) if(path[i].verb==EXR_PATH_CUBIC) drawing->curves++;
  return EXR_OK;
}
static exr_status count_images(void *context,const exr_image_layer *image,const double matrix[6],double alpha,exr_error *e) {
  drawing_count *drawing=context;
  (void)matrix; (void)alpha; (void)e;
  CHECK(image->bitmap.width==2 && image->bitmap.height==2);
  drawing->images++;
  return EXR_OK;
}
int main(void) {
  exr_fixed_input input={0};
  exr_fixed_document *source=NULL,*pdf=NULL;
  exr_bitmap original={0},reopened={0};
  exr_viewport view;
  void *output=NULL;
  size_t size,x,y,changed=0;
  drawing_count drawing={0};
  exr_draw_sink count={.path=count_paths,.image=count_images,.context=&drawing};
  int unsupported=0;
  input.struct_size=sizeof(input);
  input.pages=pages; input.page_count=sizeof(pages)/sizeof(pages[0]);
  input.draw=draw; input.text=labels; input.context=&unsupported;
  OK(exr_fixed_create(&input,&source,&error));
  OK(exr_viewport_create(&pages[0].geometry,1.0,&view,&error));
  OK(exr_presentation_write_pdf(source,NULL,&output,&size,&error));
  CHECK(output && size>8 && !memcmp(output,"%PDF-1.7",8));
  OK(exr_fixed_open_memory(EXR_PDF,output,size,NULL,&pdf,&error));
  geometry_and_text(pdf,&view);
  OK(exr_fixed_draw(pdf,0,NULL,&count,NULL,&error));
  CHECK(drawing.curves==2 && drawing.images==1);
  OK(exr_fixed_render(source,0,1,NULL,&original,&error));
  OK(exr_fixed_render(pdf,0,1,NULL,&reopened,&error));
  CHECK(original.width==160 && original.height==200 && reopened.width==160 && reopened.height==200);
  art(&original,&view);
  art(&reopened,&view);
  for(y=0;y<200;y++) for(x=0;x<160*4;x+=4) {
    const unsigned char *a=original.pixels+y*original.stride+x,*b=reopened.pixels+y*reopened.stride+x;
    if(abs(a[0]-b[0])>8 || abs(a[1]-b[1])>8 || abs(a[2]-b[2])>8 || a[3]!=b[3]) changed++;
  }
  CHECK(changed<60); /* Allow minor edge coverage differences from cubic path conversion. */
  exr_bitmap_free(&reopened); exr_bitmap_free(&original); exr_fixed_free(pdf); exr_free(output);
  unsupported=1; output=(void *)1; size=1;
  CHECK(exr_presentation_write_pdf(source,NULL,&output,&size,&error)==EXR_UNSUPPORTED);
  CHECK(!output && !size);
  exr_fixed_free(source);
  puts("Presentation PDF round trip preserves vector paint, image alpha and Unicode text.");
  return 0;
}
