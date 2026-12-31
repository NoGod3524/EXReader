/* SPDX-License-Identifier: MIT */
#include "exreader.h"
#include "../src/pdf_raster_internal.h"
#include "../src/canvas_internal.h"
#include "../src/pdf_function_internal.h"
#include "cmyk_reference.h"
#if defined(EXR_ENABLE_PDF_JPX) && EXR_ENABLE_PDF_JPX
#include <openjpeg.h>
#endif
#ifdef EXR_ENABLE_ICC
#include <lcms2.h>
#endif
#if defined(__SSE2__) || defined(_M_X64)
#include <emmintrin.h>
#endif
static exr_error error; static unsigned checks;
#define CHECK(x) do { checks++; if(!(x)) { fprintf(stderr,"line %d: %s (%d: %s)\n",__LINE__,#x,error.code,error.message); exit(1); } } while(0)
#define OK(x) CHECK((x)==EXR_OK)
#include "pdf_sample.h"
static void sample_binary_stream(unsigned id,const char *dict,const unsigned char *data,size_t size);
static unsigned char *load(const char *dir,const char *name,size_t *size) {
  char path[4096]; FILE *f; long n; unsigned char *data;
  snprintf(path,sizeof(path),"%s/%s",dir,name); f=fopen(path,"rb"); CHECK(f && !fseek(f,0,SEEK_END)); n=ftell(f); CHECK(n>0); rewind(f);
  *size=(size_t)n; data=malloc(*size); CHECK(data && fread(data,1,*size,f)==*size); fclose(f); return data;
}
static uint32_t resources(exr_pdf_file *file) { uint32_t id; OK(exr_pdf_resolve(file,exr_pdf_get(file,exr_pdf_root(file),"Resources"),&id,&error)); return id; }
static uint32_t image(exr_pdf_file *file,const char *name) { uint32_t dict; OK(exr_pdf_resolve(file,exr_pdf_get(file,resources(file),"XObject"),&dict,&error)); return exr_pdf_get(file,dict,name); }
static void pixel(const exr_bitmap *b,unsigned x,unsigned y,unsigned red,unsigned green,unsigned blue,unsigned alpha) {
  const unsigned char *p=b->pixels+(size_t)y*b->stride+x*4; if(p[0]!=red || p[1]!=green || p[2]!=blue || p[3]!=alpha) fprintf(stderr,"image pixel got %u,%u,%u,%u expected %u,%u,%u,%u\n",p[0],p[1],p[2],p[3],red,green,blue,alpha);CHECK(p[0]==red && p[1]==green && p[2]==blue && p[3]==alpha);
}
static exr_bitmap decode(exr_pdf_file *file,const char *name) {
  exr_bitmap b={0}; int interpolate=0; OK(exr_pdf_image_decode(file,image(file,name),resources(file),0x0000ffff,&b,&interpolate,NULL,NULL,&error)); CHECK(!interpolate); return b;
}
static exr_bitmap render(exr_pdf_file *file,const char *content) {
  exr_pdf_raster_config c={0}; exr_bitmap b={0}; c.width=c.height=8; c.channels=4; c.background=0xffffffff;
  OK(exr_pdf_raster_content(file,resources(file),content,strlen(content),NULL,&c,NULL,&b,&error)); return b;
}
static void offpage_metadata(void) {
  const char *text[]={"<latexit test>data</latexit>","visible","<latexit test>data</latexit>","<latexit test>missing"};
  sample_begin();
  sample_object(1,"<< /Type /Catalog /Resources << /Font << /F << /Type /Font /Subtype /Type1 /BaseFont /Helvetica >> >> >> >>");
  sample_end();
  for(unsigned i=0;i<4;i++) {
    char ops[256]; exr_pdf_file *file=NULL; exr_bitmap b={0}; exr_pdf_raster_config c={0};
    c.width=c.height=8; c.channels=4; c.background=0xffffffff;
    snprintf(ops,sizeof(ops),"BT %u Tr .000001 0 0 .000001 0 999999999999999999999999 Tm "
      "/F 1 Tf (%s) Tj ET 1 0 0 rg 0 0 8 8 re f",i==2 ? 0 : 3,text[i]);
    OK(exr_pdf_open(sample_pdf,sample_length,&file,&error));
    exr_status status=exr_pdf_raster_content(file,resources(file),ops,strlen(ops),NULL,&c,NULL,&b,&error);
    if(i) { CHECK(status!=EXR_OK && !b.pixels); }
    else { CHECK(status==EXR_OK); pixel(&b,3,3,255,0,0,255); free(b.pixels); }
    exr_pdf_close(file);
  }
}
static void repeated_font_subsets(void) {
  const char *map="begincmap /CMapType 2 def 1 begincodespacerange <00> <FF> endcodespacerange "
    "1 beginbfchar <20> <0020> endbfchar endcmap";
  for(unsigned distinct=0;distinct<2;distinct++) {
    char ops[4096]="BT ";
    exr_pdf_file *file=NULL; exr_pdf_raster_config c={0}; exr_bitmap b={0};
    c.width=c.height=8; c.channels=4; c.background=0xffffffff;
    sample_begin(); sample_offsets[1]=sample_length;
    sample_print("1 0 obj\n<< /Type /Catalog /Resources << /Font << ");
    for(unsigned i=0;i<129;i++) {
      sample_print("/F%u << /Type /Font /Subtype /TrueType /BaseFont /Helvetica /FirstChar 32 "
        "/LastChar 32 /Widths [%u] /ToUnicode %u 0 R >> ",i,300+(distinct ? i : 0),2+i%2);
      size_t n=strlen(ops);
      snprintf(ops+n,sizeof(ops)-n,"/F%u 12 Tf ",i);
    }
    strcat(ops,"ET");
    sample_print(">> >> >>\nendobj\n");
    sample_stream(2,"",map); sample_stream(3,"",map); sample_end();
    OK(exr_pdf_open(sample_pdf,sample_length,&file,&error));
    exr_status status=exr_pdf_raster_content(file,resources(file),ops,strlen(ops),NULL,&c,NULL,&b,&error);
    if(distinct) { CHECK(status==EXR_LIMIT && !b.pixels); }
    else { CHECK(status==EXR_OK); free(b.pixels); }
    exr_pdf_close(file);
  }
}
static void covering_form_clip(void) {
  const char *ops[]={
    "-200000000 -200000000 400000000 400000000 re W n 1 0 0 rg 0 0 8 8 re f",
    "-200000000 -200000000 400000000 400000000 re f",
    "-200000000 -200000000 200000003 400000000 re W n",
    "-200000000 -200000000 400000000 400000000 re W S"
  };
  for(unsigned i=0;i<4;i++) {
    exr_pdf_file *file=NULL; exr_bitmap b={0}; exr_pdf_raster_config c={0};
    c.width=c.height=8; c.channels=4; c.background=0xffffffff;
    sample_begin();
    sample_object(1,"<< /Type /Catalog /Resources << /XObject << /F 2 0 R >> >> >>");
    sample_stream(2,"/Type /XObject /Subtype /Form /BBox [1 1 7 7]",ops[i]); sample_end();
    OK(exr_pdf_open(sample_pdf,sample_length,&file,&error));
    const char *paint=".75 0 0 .75 0 0 cm /F Do";
    exr_status status=exr_pdf_raster_content(file,resources(file),paint,strlen(paint),NULL,&c,NULL,&b,&error);
    if(i) { CHECK(status==EXR_LIMIT && !b.pixels); }
    else {
      CHECK(status==EXR_OK); pixel(&b,7,7,255,255,255,255); pixel(&b,3,3,255,0,0,255);
      free(b.pixels);
    }
    exr_pdf_close(file);
  }
}
static void decoded(exr_pdf_file *file) {
  exr_bitmap b=decode(file,"RGB"); CHECK(b.width==2 && b.height==2); pixel(&b,0,0,255,0,0,255); pixel(&b,1,0,0,255,0,255); pixel(&b,0,1,0,0,255,255); free(b.pixels);
  b=decode(file,"Gray"); pixel(&b,0,0,255,255,255,255); pixel(&b,1,0,0,0,0,255); free(b.pixels);
  b=decode(file,"Gray16"); pixel(&b,0,0,0,0,0,255); pixel(&b,1,0,255,255,255,255); free(b.pixels);
  b=decode(file,"RGB4"); pixel(&b,0,0,255,0,136,255); free(b.pixels);
  b=decode(file,"CMYK2"); { unsigned rgb[3];cmyk_reference((const double[4]){0,1,0,0},rgb);pixel(&b,0,0,rgb[0],rgb[1],rgb[2],255); } free(b.pixels);
  b=decode(file,"Stencil"); pixel(&b,0,0,0,0,255,255); pixel(&b,1,0,0,0,255,0); free(b.pixels);
  b=decode(file,"Rows1"); pixel(&b,0,0,255,255,255,255); pixel(&b,1,0,0,0,0,255); pixel(&b,1,1,255,255,255,255); pixel(&b,0,1,0,0,0,255); free(b.pixels);
  b=decode(file,"Alias"); pixel(&b,0,0,255,0,0,255); free(b.pixels);
  b=decode(file,"Indexed"); pixel(&b,0,0,255,0,0,255); pixel(&b,1,0,0,255,0,255); pixel(&b,2,0,0,0,255,255); pixel(&b,3,0,0,0,255,255); free(b.pixels);
  b=decode(file,"IndexedReverse"); pixel(&b,0,0,0,0,255,255); pixel(&b,2,0,0,255,0,255); pixel(&b,3,0,255,0,0,255); free(b.pixels);
  b=decode(file,"PaletteStream"); pixel(&b,0,0,0,0,0,255); pixel(&b,1,0,255,255,255,255); free(b.pixels);
  b=decode(file,"Key"); pixel(&b,0,0,255,0,0,0); pixel(&b,1,0,0,255,0,255); free(b.pixels);
  b=decode(file,"IndexKey"); pixel(&b,0,0,0,0,255,255); pixel(&b,1,0,0,0,255,0); pixel(&b,3,0,255,0,0,255); free(b.pixels);
  b=decode(file,"Explicit"); pixel(&b,0,0,255,0,0,255); pixel(&b,1,0,0,0,0,0); pixel(&b,0,1,0,0,255,255); free(b.pixels);
  b=decode(file,"Soft"); pixel(&b,0,0,255,0,0,128); pixel(&b,1,0,0,255,0,128); free(b.pixels);
  b=decode(file,"SoftInterp"); pixel(&b,0,0,0,0,0,0); pixel(&b,1,0,255,0,0,64); pixel(&b,2,0,255,0,0,191); pixel(&b,3,0,255,0,0,255); free(b.pixels);
  b=decode(file,"Matte"); pixel(&b,0,0,255,0,0,128); free(b.pixels);
  b=decode(file,"SoftInvert"); pixel(&b,0,0,255,0,0,255); pixel(&b,1,0,0,0,0,0); free(b.pixels);
  b=decode(file,"GrayMatte"); pixel(&b,0,0,255,255,255,128); free(b.pixels);
}
static void wide_identity_rows(void) {
  /* Raw 8-bit identity images bypass the ICC batch path and expand each row
     directly to RGBA. Cover widths on both sides of the SSSE3 loop and every
     scalar tail, with multiple rows so each row advances its source pointer. */
  unsigned char samples[20*3*3];
  uint32_t seed=0x12345678u;
  for(unsigned gray=0;gray<2;gray++) for(unsigned width=1;width<=20;width++) {
    unsigned channels=gray ? 1 : 3,height=3;
    for(unsigned i=0;i<width*height*channels;i++) {
      seed=1664525u*seed+1013904223u;
      samples[i]=(unsigned char)(seed>>24);
    }
    char dict[256];
    snprintf(dict,sizeof(dict),"/Type /XObject /Subtype /Image /Width %u /Height %u "
      "/BitsPerComponent 8 /ColorSpace %s",width,height,gray ? "/DeviceGray" : "/DeviceRGB");
    sample_begin();
    sample_object(1,"<< /Type /Catalog /Resources << /XObject << /Rows 2 0 R >> >> >>");
    sample_binary_stream(2,dict,samples,width*height*channels);
    sample_end();
    exr_pdf_file *file=NULL; exr_bitmap b={0}; int interp=0; exr_raster_work work={0};
    OK(exr_pdf_open(sample_pdf,sample_length,&file,&error));
    OK(exr_pdf_image_decode(file,image(file,"Rows"),resources(file),0,&b,&interp,&work,NULL,&error));
    CHECK(!interp && b.width==width && b.height==height && b.channels==4 && work.used>0);
    for(unsigned y=0;y<height;y++) for(unsigned x=0;x<width;x++) {
      const unsigned char *s=samples+(y*width+x)*channels;
      const unsigned char *p=b.pixels+(size_t)y*b.stride+x*4;
      if(gray) {
        CHECK(p[0]==s[0] && p[1]==s[0] && p[2]==s[0] && p[3]==255);
      } else {
        CHECK(p[0]==s[0] && p[1]==s[1] && p[2]==s[2] && p[3]==255);
      }
    }
    free(b.pixels); exr_pdf_close(file);
  }
}
static void rasterized(exr_pdf_file *file) {
  exr_bitmap b=render(file,"4 0 0 4 0 0 cm /RGB Do"); pixel(&b,0,3,255,0,0,255); pixel(&b,3,3,0,255,0,255); pixel(&b,0,0,0,0,255,255); pixel(&b,6,6,255,255,255,255); free(b.pixels);
  b=render(file,"0 0 1 rg 4 0 0 2 0 0 cm /Stencil Do"); pixel(&b,0,0,0,0,255,255); pixel(&b,3,0,255,255,255,255); free(b.pixels);
  b=render(file,"0 0 1 4 re W n 4 0 0 4 0 0 cm /RGB Do"); pixel(&b,0,3,255,0,0,255); pixel(&b,3,3,255,255,255,255); free(b.pixels);
  b=render(file,"/Form Do"); pixel(&b,1,1,0,0,0,255); pixel(&b,5,5,255,255,255,255); free(b.pixels);
  b=render(file,"4 0 0 4 0 0 cm /Soft Do"); pixel(&b,0,3,255,127,127,255); pixel(&b,3,3,127,255,127,255); free(b.pixels);
  b=render(file,"4 0 0 4 0 0 cm /Explicit Do"); pixel(&b,0,3,255,0,0,255); pixel(&b,3,3,255,255,255,255); free(b.pixels);
  b=render(file,"8 0 0 2 0 0 cm /HighMask Do"); pixel(&b,0,0,255,255,255,255); pixel(&b,2,0,255,170,170,255); pixel(&b,4,0,255,85,85,255); pixel(&b,6,0,255,0,0,255); free(b.pixels);
}
static int cancel(void *context) { (void)context; return 1; }
static int cancel_after_image_work(void *context) { return ((const exr_raster_work *)context)->used!=0; }
static void affine(void) {
  unsigned char pixels[16]={255,0,0,255,0,255,0,255,0,0,255,255,255,255,255,255},target[256],mask[64];
  exr_bitmap src={0},dst={0},clip={0}; double matrix[6]={4,0,0,4,0,0}; exr_raster_work work={0};
  src.width=src.height=2; src.channels=4; src.stride=8; src.pixels=pixels;
  dst.width=dst.height=8; dst.channels=4; dst.stride=32; dst.pixels=target;
  clip.width=clip.height=clip.stride=8; clip.channels=1; clip.pixels=mask; memset(mask,128,64);
  /* A wrapped caller bitmap has no bounds. A canvas can skip the area
     outside the same mask's conservative rectangle, even under a tight limit. */
  {
    unsigned char clipped[64]={0},expected[256];
    exr_bitmap ref=dst,full=clip;ref.pixels=expected;full.pixels=clipped;
    exr_vector_texture t={0};t.bitmap=src;
    exr_clip_mask bounds={.bitmap=full,.dirty_left=2,.dirty_top=1,.dirty_right=4,.dirty_bottom=4};
    for(unsigned y=1;y<4;y++) { clipped[8*y+2]=128;clipped[8*y+3]=255; }
    for(unsigned turn=0;turn<2;turn++) {
      double m[6]={8,0,0,8,0,0};
      if(turn) { m[0]=m[3]=0;m[1]=8;m[2]=-8;m[4]=8; }
      exr_raster_work tight={.limit=6*12};
      memset(target,255,sizeof(target));memset(expected,255,sizeof(expected));
      OK(exr_vector_texture_paint(&ref,&t,m,1,&full,NULL,NULL,&error));
      OK(exr_vector_texture_blend_inks(&dst,&t,NULL,m,1,&bounds,EXR_BLEND_NORMAL,NULL,NULL,0,NULL,&tight,NULL,&error));
      CHECK(tight.used==tight.limit && !memcmp(target,expected,sizeof(target)));
      tight.used=0;tight.limit--;
      CHECK(exr_vector_texture_blend_inks(&dst,&t,NULL,m,1,&bounds,EXR_BLEND_NORMAL,NULL,NULL,0,NULL,&tight,NULL,&error)==EXR_LIMIT);
    }
  }
  memset(target,255,sizeof(target)); OK(exr_vector_image(&dst,&src,matrix,.5,0,&clip,&work,NULL,&error)); pixel(&dst,0,0,255,191,191,255);
  memset(target,0,sizeof(target)); OK(exr_vector_image(&dst,&src,matrix,1,1,NULL,&work,NULL,&error)); pixel(&dst,0,0,255,0,0,255); CHECK(target[1*32+1*4]>target[1*32+1*4+1]);
  matrix[0]=0; matrix[1]=4; matrix[2]=-4; matrix[3]=0; matrix[4]=4;
  memset(target,255,sizeof(target)); OK(exr_vector_image(&dst,&src,matrix,1,0,NULL,&work,NULL,&error)); pixel(&dst,3,0,255,0,0,255); pixel(&dst,0,0,0,0,255,255);
  CHECK(exr_vector_image(&dst,&dst,matrix,1,0,NULL,NULL,NULL,&error)==EXR_ARGUMENT);
  matrix[0]=NAN; CHECK(exr_vector_image(&dst,&src,matrix,1,0,NULL,NULL,NULL,&error)==EXR_ARGUMENT); matrix[0]=0;
  work.used=(size_t)256*1024*1024; CHECK(exr_vector_image(&dst,&src,matrix,1,0,NULL,&work,NULL,&error)==EXR_LIMIT);
  { exr_control control={0}; control.cancelled=cancel; CHECK(exr_vector_image(&dst,&src,matrix,1,0,NULL,NULL,&control,&error)==EXR_CANCELLED); }
  /* A transparent red neighbor must not tint bilinear sampling of blue. */
  src.width=2; src.height=1; src.stride=8; pixels[3]=0; pixels[4]=0; pixels[5]=0; pixels[6]=255; pixels[7]=255;
  matrix[0]=4; matrix[1]=matrix[2]=0; matrix[3]=4; matrix[4]=0; memset(target,0,sizeof(target));
  OK(exr_vector_image(&dst,&src,matrix,1,1,NULL,NULL,NULL,&error)); CHECK(target[1*4]==0 && target[1*4+2]==255 && target[1*4+3]>0);
  { unsigned char red[4]={255,0,0,255},alphas[16]={0,0,0,255,85,85,85,255,170,170,170,255,255,255,255,255};
    exr_vector_texture color={0},opacity={0};
    color.bitmap.width=color.bitmap.height=1; color.bitmap.channels=color.bitmap.stride=4; color.bitmap.pixels=red;
    opacity.bitmap.width=4; opacity.bitmap.height=1; opacity.bitmap.channels=4; opacity.bitmap.stride=16; opacity.bitmap.pixels=alphas;
    color.mask=&opacity; color.mask_mode=1; matrix[0]=8; matrix[3]=2; memset(target,255,sizeof(target));
    OK(exr_vector_texture_paint(&dst,&color,matrix,1,NULL,NULL,NULL,&error)); pixel(&dst,2,0,255,170,170,255); pixel(&dst,6,0,255,0,0,255);
    color.has_matte=1; color.matte[0]=NAN; CHECK(exr_vector_texture_paint(&dst,&color,matrix,1,NULL,NULL,NULL,&error)==EXR_ARGUMENT);
    color.has_matte=0; color.mask=&color; CHECK(exr_vector_texture_paint(&dst,&color,matrix,1,NULL,NULL,NULL,&error)==EXR_ARGUMENT);
    color.mask=&opacity; opacity.bitmap=dst; CHECK(exr_vector_texture_paint(&dst,&color,matrix,1,NULL,NULL,NULL,&error)==EXR_ARGUMENT);
  }
  { unsigned char colors[16],masks[16],white[4]={255,255,255,255},reference[256],initial[256];unsigned trial,i;
    exr_vector_texture color={0},opacity={0},unit={0};exr_bitmap other=dst;
    color.bitmap=src;color.bitmap.width=color.bitmap.height=2;color.bitmap.stride=8;color.bitmap.pixels=colors;
    opacity.bitmap=color.bitmap;opacity.bitmap.pixels=masks;color.mask=&opacity;
    unit.bitmap=color.bitmap;unit.bitmap.width=unit.bitmap.height=1;unit.bitmap.stride=4;unit.bitmap.pixels=white;
    other.pixels=reference;matrix[0]=6.5;matrix[1]=.3;matrix[2]=.25;matrix[3]=6.8;matrix[4]=-.2;matrix[5]=.1;
    for(trial=0;trial<64;trial++) {
      double alpha=trial<32 ? .63 : 1;
      for(i=0;i<16;i++) { colors[i]=(unsigned char)(i*29+trial*17);masks[i]=(unsigned char)(i*41+trial*11); }
      for(i=0;i<256;i++) initial[i]=(unsigned char)(i*13+trial);
      color.mask_mode=trial&1 ? 1 : 2;
      if(trial>=32) {
        /* Constant opaque color and a varying soft mask with fractional
           edges, horizontal/vertical reflection and partially covered pixels. */
        matrix[0]=trial&1 ? -6.5 : 6.5; matrix[4]=trial&1 ? 6.3 : -.2;
        matrix[3]=trial&4 ? -6.8 : 6.8; matrix[5]=trial&4 ? 6.9 : .1;
        matrix[1]=matrix[2]=0; colors[3]=255; color.mask_mode=1;
        for(i=4;i<16;i+=4) memcpy(colors+i,colors,4);
        for(i=3;i<16;i+=4) masks[i]=255;
        for(i=0;i<64;i++) mask[i]=(unsigned char)(i*17);
      }
      memcpy(target,initial,256);memcpy(reference,initial,256);
      opacity.mask=NULL;
      OK(exr_vector_texture_paint(&dst,&color,matrix,alpha,trial&2 ? &clip : NULL,NULL,NULL,&error));
      /* An opaque identity child forces the generic sampler without changing
         the mask samples, providing an independent path for comparison. */
      opacity.mask=&unit;opacity.mask_mode=2;
      OK(exr_vector_texture_paint(&other,&color,matrix,alpha,trial&2 ? &clip : NULL,NULL,NULL,&error));
      CHECK(!memcmp(target,reference,256));
    }
  }
  /* Solid-mask SIMD blending into an opaque RGBA destination must match the
     generic sampler across every mask byte and source channel byte, with
     varying destination colors and clip coverage. */
  { unsigned char rgb[4],gray[1024],initial[1024],drawn[1024],reference[1024],cover[256],white[4]={255,255,255,255};
    exr_vector_texture color={0},opacity={0},unit={0};exr_bitmap out={0},other,coverage={0};
    const double m[6]={256,0,0,1,0,0};
    color.bitmap=(exr_bitmap){.width=1,.height=1,.channels=4,.stride=4,.pixels=rgb};
    opacity.bitmap=(exr_bitmap){.width=256,.height=1,.channels=4,.stride=1024,.pixels=gray};
    unit.bitmap=(exr_bitmap){.width=1,.height=1,.channels=4,.stride=4,.pixels=white};color.mask=&opacity;color.mask_mode=1;opacity.mask_mode=2;
    out=(exr_bitmap){.width=256,.height=1,.channels=4,.stride=1024,.pixels=drawn};other=out;other.pixels=reference;
    coverage=(exr_bitmap){.width=256,.height=1,.channels=1,.stride=256,.pixels=cover};
    for(unsigned trial=0;trial<256;trial++) {
      rgb[0]=(unsigned char)trial;rgb[1]=(unsigned char)(255-trial);rgb[2]=(unsigned char)(trial*37);rgb[3]=255;
      for(unsigned x=0;x<256;x++) {
        gray[x*4]=gray[x*4+1]=gray[x*4+2]=(unsigned char)x;gray[x*4+3]=255;
        initial[x*4]=(unsigned char)x;initial[x*4+1]=(unsigned char)(x*17+trial);initial[x*4+2]=(unsigned char)(trial*31+x*7);initial[x*4+3]=255;
        cover[x]=(unsigned char)(x*53+trial);
      }
      memcpy(drawn,initial,sizeof(drawn));memcpy(reference,initial,sizeof(reference));
      opacity.mask=NULL;OK(exr_vector_texture_paint(&out,&color,m,1,trial&1 ? &coverage : NULL,NULL,NULL,&error));
      opacity.mask=&unit;OK(exr_vector_texture_paint(&other,&color,m,1,trial&1 ? &coverage : NULL,NULL,NULL,&error));
      CHECK(!memcmp(drawn,reference,sizeof(drawn)));
    }
  }
  /* Axis-aligned unmasked nearest images take a tabulated fast path. An opaque
     unit mask multiplies every sample by exactly 1 and forces the generic
     sampler, so both renders must match byte for byte: flipped and fractional
     scales, partly off-target placement, transparent texels and destinations,
     varied clip coverage, constant alpha and a separable blend mode. */
  { /* {4,4,-.75,-.75} puts samples exactly on the far image edge, u=v=1. */
    static const double placements[][4]={{4,4,0,0},{-3.5,2.25,7.9,-.3},{1.7,-5.2,.4,7.6},{.6,.45,1.2,2.6},{9,9,-.5,-.5},{4,4,-.75,-.75}};
    unsigned char colors[48],white[4]={255,255,255,255},reference[256],initial[256];unsigned trial,i;
    exr_vector_texture color={0},unit={0};exr_bitmap other=dst;
    color.bitmap.width=4;color.bitmap.height=3;color.bitmap.channels=4;color.bitmap.stride=16;color.bitmap.pixels=colors;
    unit.bitmap.width=unit.bitmap.height=1;unit.bitmap.channels=unit.bitmap.stride=4;unit.bitmap.pixels=white;
    other.pixels=reference;
    for(i=0;i<64;i++) mask[i]=(unsigned char)(i*53);
    for(trial=0;trial<96;trial++) {
      const double *p=placements[trial%6],m[6]={p[0],0,0,p[1],p[2],p[3]};const exr_bitmap *cover=(trial/6)&4 ? NULL : &clip;
      double alpha=(trial/6)&1 ? 1 : .63;exr_blend_mode mode=(trial/6)&2 ? EXR_BLEND_MULTIPLY : EXR_BLEND_NORMAL;
      for(i=0;i<48;i++) colors[i]=(unsigned char)(i*37+trial*23);
      colors[3]=0;colors[7]=255;
      if(trial>=48) for(i=3;i<48;i+=4) colors[i]=255;
      for(i=0;i<256;i++) initial[i]=(unsigned char)(i*13+trial);
      for(i=3;i<256;i+=12) initial[i]=0;
      memcpy(target,initial,256);memcpy(reference,initial,256);
      color.mask=NULL;
      OK(exr_vector_texture_blend(&dst,&color,m,alpha,cover,mode,NULL,NULL,NULL,&error));
      color.mask=&unit;color.mask_mode=2;
      OK(exr_vector_texture_blend(&other,&color,m,alpha,cover,mode,NULL,NULL,NULL,&error));
      CHECK(memcmp(target,initial,256) && !memcmp(target,reference,256));
    }
  }
  /* Axis-aligned interpolated images, unmasked or with an image soft mask,
     take the converted-row axis path. A nested opaque unit mask forces the
     generic sampler and scales by exactly 1, so both renders must match byte
     for byte: up- and downscales, flips, fractional and off-target placement,
     mask grids unlike the image's, nearest and interpolated masks, both mask
     modes, transparent texels and destinations, clip coverage and alpha. */
  { static const double placements[][4]={{24,20,0,0},{-17.5,9.25,20.9,-.3},{6.7,-21.2,3.4,19.6},{30.5,26,-3.1,-2.7},{3.3,2.9,10.2,8.6},{11,13,-.5,6.25}};
    static const unsigned sizes[][4]={{5,4,5,4},{7,3,4,6},{9,8,3,2},{2,2,6,5}};
    unsigned char colors[288],masks[144],white[4]={255,255,255,255},drawn[1920],reference[1920],initial[1920],cover[480];
    exr_vector_texture color={0},opacity={0},unit={0},child={0};exr_bitmap out={0},other,coverage={0};unsigned trial,i;
    out.width=24;out.height=20;out.channels=4;out.stride=96;out.pixels=drawn;other=out;other.pixels=reference;
    coverage.width=24;coverage.height=20;coverage.channels=1;coverage.stride=24;coverage.pixels=cover;
    for(i=0;i<sizeof(cover);i++) cover[i]=(unsigned char)(i*53);
    unit.bitmap.width=unit.bitmap.height=1;unit.bitmap.channels=unit.bitmap.stride=4;unit.bitmap.pixels=white;
    child=unit;child.mask=&unit;child.mask_mode=2;
    color.bitmap.channels=opacity.bitmap.channels=4;color.bitmap.pixels=colors;opacity.bitmap.pixels=masks;color.interpolate=1;
    for(trial=0;trial<384;trial++) {
      const double *p=placements[trial%6],m[6]={p[0],0,0,p[1],p[2],p[3]};const unsigned *z=sizes[(trial/6)%4],variant=trial/24;
      double alpha=variant&1 ? 1 : .63;const exr_bitmap *clip_used=variant&2 ? &coverage : NULL;
      color.bitmap.width=z[0];color.bitmap.height=z[1];color.bitmap.stride=z[0]*4;
      opacity.bitmap.width=z[2];opacity.bitmap.height=z[3];opacity.bitmap.stride=z[2]*4;opacity.interpolate=(variant&4)!=0;
      for(i=0;i<sizeof(colors);i++) colors[i]=(unsigned char)(i*37+trial*23);
      for(i=0;i<sizeof(masks);i++) masks[i]=(unsigned char)(i*41+trial*11);
      colors[3]=0;colors[7]=255;
      for(i=0;i<sizeof(initial);i++) initial[i]=(unsigned char)(i*13+trial);
      for(i=3;i<sizeof(initial);i+=12) initial[i]=0;
      /* Soft-masked. */
      color.mask=&opacity;color.mask_mode=variant&8 ? 2 : 1;
      memcpy(drawn,initial,sizeof(drawn));memcpy(reference,initial,sizeof(reference));
      opacity.mask=NULL;OK(exr_vector_texture_paint(&out,&color,m,alpha,clip_used,NULL,NULL,&error));
      opacity.mask=&unit;opacity.mask_mode=2;OK(exr_vector_texture_paint(&other,&color,m,alpha,clip_used,NULL,NULL,&error));
      CHECK(memcmp(drawn,initial,sizeof(drawn)) && !memcmp(drawn,reference,sizeof(drawn)));
      /* Unmasked. */
      memcpy(drawn,initial,sizeof(drawn));memcpy(reference,initial,sizeof(reference));
      color.mask=NULL;OK(exr_vector_texture_paint(&out,&color,m,alpha,clip_used,NULL,NULL,&error));
      color.mask=&child;color.mask_mode=2;OK(exr_vector_texture_paint(&other,&color,m,alpha,clip_used,NULL,NULL,&error));
      CHECK(memcmp(drawn,initial,sizeof(drawn)) && !memcmp(drawn,reference,sizeof(drawn)));
    }
  }
  /* Minified images with flat 8x8 opaque blocks take the uniform-span path
     up to two texels per pixel. A nested unit mask forces the generic sampler,
     so both renders must match byte for byte across scales, flips, fractional
     placement, a noisy strip, transparent texels and clip coverage. */
  { enum { W=160,H=140,TW=132,TH=124 };
    static const double placements[][4]={{128,112,0,0},{100,87.5,1.3,.7},{80.4,70.1,.5,2.25},{84.2,-73.7,3.6,90.4},{128.6,-112.2,-.4,118.9},{80,70,40,40}};
    static unsigned char colors[W*H*4],drawn[TW*TH*4],reference[TW*TH*4],initial[TW*TH*4],cover[TW*TH];
    unsigned char white[4]={255,255,255,255};
    exr_vector_texture color={0},unit={0},child={0};exr_bitmap out={0},other,coverage={0};unsigned trial,i,x,y;
    out.width=TW;out.height=TH;out.channels=4;out.stride=TW*4;out.pixels=drawn;other=out;other.pixels=reference;
    coverage.width=TW;coverage.height=TH;coverage.channels=1;coverage.stride=TW;coverage.pixels=cover;
    for(i=0;i<sizeof(cover);i++) cover[i]=i%7 ? 255 : (unsigned char)(i*53);
    unit.bitmap.width=unit.bitmap.height=1;unit.bitmap.channels=unit.bitmap.stride=4;unit.bitmap.pixels=white;
    child=unit;child.mask=&unit;child.mask_mode=2;
    color.bitmap.width=W;color.bitmap.height=H;color.bitmap.channels=4;color.bitmap.stride=W*4;color.bitmap.pixels=colors;color.interpolate=1;
    for(trial=0;trial<24;trial++) {
      const double *p=placements[trial%6],m[6]={p[0],0,0,p[1],p[2],p[3]};
      const exr_bitmap *clip_used=(trial/6)&1 ? &coverage : NULL;
      for(y=0;y<H;y++) for(x=0;x<W;x++) {
        unsigned char *q=colors+((size_t)y*W+x)*4;unsigned block=(x/8)*7+(y/8)*13+trial*5;
        q[0]=(unsigned char)(block*37);q[1]=(unsigned char)(block*59);q[2]=(unsigned char)(block*83);q[3]=255;
        if(x>=140) { q[0]=(unsigned char)(x*31+y*17);q[1]=(unsigned char)(x*7+y*3);q[3]=(unsigned char)((trial/12) ? 255 : x*y); }
      }
      colors[3]=0;colors[7]=128;
      for(i=0;i<sizeof(initial);i++) initial[i]=(unsigned char)(i*13+trial);
      for(i=3;i<sizeof(initial);i+=12) initial[i]=0;
      memcpy(drawn,initial,sizeof(drawn));memcpy(reference,initial,sizeof(reference));
      color.mask=NULL;OK(exr_vector_texture_paint(&out,&color,m,1,clip_used,NULL,NULL,&error));
      color.mask=&child;color.mask_mode=2;OK(exr_vector_texture_paint(&other,&color,m,1,clip_used,NULL,NULL,&error));
      CHECK(memcmp(drawn,initial,sizeof(drawn)) && !memcmp(drawn,reference,sizeof(drawn)));
    }
  }
  /* Flat opaque and soft-masked 8x8 blocks exercising full-coverage interior
     clip spans, non-convex clips with interior holes, zero-alpha runs, opaque
     direct stores, and constant/piecewise/varying destination spans against
     the independent generic sampler. */
  { enum { W=160,H=140,TW=132,TH=124 };
    static const double placements[][4]={{128,112,0,0},{120,104,5.3,6.7},{84.2,-73.7,3.6,90.4}};
    static unsigned char colors[W*H*4],masks[W*H*4],drawn[TW*TH*4],reference[TW*TH*4],initial[TW*TH*4],cover[TW*TH];
    unsigned char white[4]={255,255,255,255};
    exr_vector_texture color={0},opacity={0},unit={0},child={0};exr_bitmap out={0},other,coverage={0};unsigned trial,i,x,y;
    out.width=TW;out.height=TH;out.channels=4;out.stride=TW*4;out.pixels=drawn;other=out;other.pixels=reference;
    coverage.width=TW;coverage.height=TH;coverage.channels=1;coverage.stride=TW;coverage.pixels=cover;
    unit.bitmap.width=unit.bitmap.height=1;unit.bitmap.channels=unit.bitmap.stride=4;unit.bitmap.pixels=white;
    child=unit;child.mask=&unit;child.mask_mode=2;
    color.bitmap.width=W;color.bitmap.height=H;color.bitmap.channels=4;color.bitmap.stride=W*4;color.bitmap.pixels=colors;color.interpolate=1;
    opacity.bitmap.width=W;opacity.bitmap.height=H;opacity.bitmap.channels=4;opacity.bitmap.stride=W*4;opacity.bitmap.pixels=masks;opacity.interpolate=0;
    /* Compare separable opaque sampling to the generic path, including
       half-byte ties, reflections, clipped edges and an alpha transition
       that falls back to the ordinary converted-row storage. */
    for(trial=0;trial<33;trial++) {
      /* Include each scalar tail after a four-texel group, with stride
         padding and a transverse alpha transition in the last pixels. */
      color.bitmap.width=trial>=25 ? W-(trial%4) : W;
      double m[6]={trial&1 ? -132 : 132,0,0,trial&2 ? -113 : 113,
                   (trial&1 ? 132 : 0)+(trial%3)*.125,(trial&2 ? 113 : 0)+.5};
      if(trial>=17) {
        /* Keep width above the separable threshold while halving height. */
        m[3]=trial&2 ? -70 : 70;
        m[5]=(trial&2 ? 70 : 0)+.25;
      }
#if defined(__SSE2__) || defined(_M_X64)
      unsigned mode=_MM_GET_ROUNDING_MODE();
      if(trial==16) _MM_SET_ROUNDING_MODE(_MM_ROUND_UP);
#endif
      for(i=0;i<W*H;i++) {
        colors[4*i]=(unsigned char)(i*17+trial);
        colors[4*i+1]=(unsigned char)(i*83+7);
        colors[4*i+2]=(unsigned char)((i&1) ? 255 : 0);
        colors[4*i+3]=(trial&4) && i/W==H/2 &&
          (trial<25 || i%W+1==color.bitmap.width) ? 127 : 255;
      }
      for(i=0;i<TW*TH;i++) cover[i]=(unsigned char)(i%11 ? 255 : i);
      for(i=0;i<sizeof(drawn);i++) drawn[i]=reference[i]=(unsigned char)(i*37);
      const exr_bitmap *clip_used=trial&8 ? &coverage : NULL;
      color.mask=NULL;
      OK(exr_vector_texture_paint(&out,&color,m,1,clip_used,NULL,NULL,&error));
      color.mask=&child;color.mask_mode=2;
      OK(exr_vector_texture_paint(&other,&color,m,1,clip_used,NULL,NULL,&error));
#if defined(__SSE2__) || defined(_M_X64)
      _MM_SET_ROUNDING_MODE(mode);
#endif
      CHECK(!memcmp(drawn,reference,sizeof(drawn)));
    }
    color.bitmap.width=W;
    for(trial=0;trial<30;trial++) {
      const double *p=placements[trial%3],m[6]={p[0],0,0,p[1],p[2],p[3]};
      unsigned dst_mode=(trial/3)%5,clip_mode=(trial/15)%2;
      const exr_bitmap *clip_used=clip_mode==0 ? &coverage : NULL;
      for(y=0;y<H;y++) for(x=0;x<W;x++) {
        size_t off=((size_t)y*W+x)*4; unsigned block=(x/8)*7+(y/8)*13+trial*5;
        colors[off]=(unsigned char)(block*37); colors[off+1]=(unsigned char)(block*59);
        colors[off+2]=(unsigned char)(block*83); colors[off+3]=255;
        unsigned mv=(block%5==0) ? 0 : (block%5==1) ? 255 : (unsigned)(31+(block*29)%220);
        masks[off]=masks[off+1]=masks[off+2]=(unsigned char)mv; masks[off+3]=255;
      }
      for(y=0;y<TH;y++) for(x=0;x<TW;x++) {
        unsigned char cv=255;
        if(x<4 || x>=TW-4 || y<4 || y>=TH-4) cv=0;
        else if(x==4 || x==TW-5 || y==4 || y==TH-5) cv=170;
        else if(trial%6==0 && x>=50 && x<62 && y>=40 && y<70) cv=100;
        cover[(size_t)y*TW+x]=cv;
      }
      for(y=0;y<TH;y++) for(x=0;x<TW;x++) {
        unsigned char *q=initial+((size_t)y*TW+x)*4;
        if(dst_mode==0) { q[0]=242; q[1]=245; q[2]=250; q[3]=255; }
        else if(dst_mode==1) { q[0]=0; q[1]=0; q[2]=0; q[3]=0; }
        else if(dst_mode==2) { q[0]=90; q[1]=140; q[2]=200; q[3]=137; }
        else if(dst_mode==3) { unsigned b=(x/11)+(y/9); q[0]=(unsigned char)(b*41); q[1]=(unsigned char)(b*73); q[2]=(unsigned char)(b*19); q[3]=(b&1) ? 255 : 180; }
        else { i=(y*TW+x)*4; q[0]=(unsigned char)(i*13+trial); q[1]=(unsigned char)(i*29+1); q[2]=(unsigned char)(i*47+3); q[3]=(x%3==0) ? 0 : (x%3==1) ? 255 : 111; }
      }
      /* Soft-masked with nearest gray SMask. */
      color.mask=&opacity; color.mask_mode=1;
      memcpy(drawn,initial,sizeof(drawn)); memcpy(reference,initial,sizeof(reference));
      opacity.mask=NULL; OK(exr_vector_texture_paint(&out,&color,m,1,clip_used,NULL,NULL,&error));
      opacity.mask=&unit; opacity.mask_mode=2; OK(exr_vector_texture_paint(&other,&color,m,1,clip_used,NULL,NULL,&error));
      CHECK(!memcmp(drawn,reference,sizeof(drawn)));
      /* Unmasked opaque flat blocks. */
      memcpy(drawn,initial,sizeof(drawn)); memcpy(reference,initial,sizeof(reference));
      color.mask=NULL; OK(exr_vector_texture_paint(&out,&color,m,1,clip_used,NULL,NULL,&error));
      color.mask=&child; color.mask_mode=2; OK(exr_vector_texture_paint(&other,&color,m,1,clip_used,NULL,NULL,&error));
      CHECK(memcmp(drawn,initial,sizeof(drawn)) && !memcmp(drawn,reference,sizeof(drawn)));
    }
  }
  /* A unit opacity mask forces the independent generic sampler. Exercise the
     sheared bilinear row cache, row crossings and image edges with reflections,
     transparent texels/destinations, fractional opacity and clip coverage. */
  {
    static const double placements[][6]={
      {6.5,.0000005,0,6.8,-.2,.1},{6.5,.3,0,6.8,-.2,.1},
      {-6.5,-.3,0,6.8,6.3,.1},{6.5,.3,0,-6.8,-.2,6.9},
      {9,2,0,9,-.5,-.5},{.6,.01,0,.45,1.2,2.6}};
    unsigned char colors[48],white[4]={255,255,255,255},reference[256],initial[256];
    exr_vector_texture color={0},unit={0};exr_bitmap other=dst;
    color.bitmap=(exr_bitmap){.width=4,.height=3,.stride=16,.pixels=colors,.channels=4};color.interpolate=1;
    unit.bitmap=(exr_bitmap){1,1,4,white,4};other.pixels=reference;
    for(unsigned trial=0;trial<96;trial++) {
      const double *m=placements[trial%6];double alpha=trial&1 ? .63 : 1;
      const exr_bitmap *cover=trial&2 ? &clip : NULL;exr_raster_work a_work={0},b_work={0};
      for(unsigned i=0;i<48;i++) colors[i]=(unsigned char)(i*37+trial*23);
      colors[3]=0;colors[7]=255;
      for(unsigned i=0;i<64;i++) mask[i]=(unsigned char)(i*53+trial);
      for(unsigned i=0;i<256;i++) initial[i]=(unsigned char)(i*13+trial);
      for(unsigned i=3;i<256;i+=12) initial[i]=0;
      memcpy(target,initial,256);memcpy(reference,initial,256);color.mask=NULL;
      error.code=EXR_FORMAT;
      OK(exr_vector_texture_paint(&dst,&color,m,alpha,cover,&a_work,NULL,&error));
      CHECK(error.code==EXR_OK);
      color.mask=&unit;color.mask_mode=2;
      OK(exr_vector_texture_paint(&other,&color,m,alpha,cover,&b_work,NULL,&error));
      CHECK(!memcmp(target,reference,256));
      /* The identity mask adds twelve work units per destination pixel. */
      CHECK(b_work.used>=a_work.used && (b_work.used-a_work.used)%12==0);
    }
  }

}
#ifdef EXR_ENABLE_ICC
/* Reuse both JPEGs below. The colour key never occurs, so it disables
   batching but leaves the scalar reference fully opaque. */
static void icc_jpeg_uniform_blocks(const unsigned char *payload,size_t length,unsigned w,unsigned h,int dim) {
  cmsUInt32Number size=0;
  cmsHPROFILE profile=cmsCreate_sRGBProfile();
  CHECK(profile && cmsSaveProfileToMem(profile,NULL,&size) && size);
  unsigned char *data=malloc(size);
  CHECK(data && cmsSaveProfileToMem(profile,data,&size));
  cmsCloseProfile(profile);
  sample_begin();
  sample_object(1,"<< /Type /Catalog /Resources << /XObject << /Batch 2 0 R /Scalar 3 0 R >> >> >>");
  for(unsigned i=0;i<2;i++) {
    char dict[256];
    snprintf(dict,sizeof(dict),"/Subtype /Image /Width %u /Height %u /BitsPerComponent 8 "
      "/ColorSpace [/ICCBased 4 0 R] /Filter /DCTDecode %s %s",w,h,
      dim ? "/Decode [0 .5 0 .5 0 .5]" : "",i ? "/Mask [201 201 201 201 201 201]" : "");
    sample_binary_stream(2+i,dict,payload,length);
  }
  sample_binary_stream(4,"/N 3",data,size);
  sample_end();free(data);
  exr_pdf_file *file=NULL;
  OK(exr_pdf_open(sample_pdf,sample_length,&file,&error));
  exr_pdf_image_cache_limits(file,0,0);
  uint32_t res=resources(file),id=image(file,"Batch");
  exr_bitmap a={0},b={0};int interp=0;
  exr_raster_work fast={0},slow={0};
  OK(exr_pdf_image_decode(file,id,res,0,&a,&interp,&fast,NULL,&error));
  OK(exr_pdf_image_decode(file,image(file,"Scalar"),res,0,&b,&interp,&slow,NULL,&error));
  CHECK(a.width==w && b.width==w && a.height==h && b.height==h && a.channels==4 && b.channels==4);
  CHECK(fast.used>=w*h*3 && fast.used<slow.used);
  for(unsigned y=0;y<h;y++) CHECK(!memcmp(a.pixels+y*a.stride,b.pixels+y*b.stride,w*4));
  if(dim) CHECK(a.pixels[0]!=128);
  free(a.pixels);free(b.pixels);
  exr_raster_work limit={.limit=fast.used-1};
  CHECK(exr_pdf_image_decode(file,id,res,0,&a,&interp,&limit,NULL,&error)==EXR_LIMIT && !a.pixels);
  limit=(exr_raster_work){.limit=fast.used};
  OK(exr_pdf_image_decode(file,id,res,0,&a,&interp,&limit,NULL,&error));
  CHECK(limit.used==fast.used);
  free(a.pixels);exr_pdf_close(file);
}
#endif
static void check_reduced_jpeg(const unsigned char *data,size_t size,const exr_bitmap *ref,exr_jpeg_transform transform) {
  const unsigned steps[]={3,4,8};
  for(unsigned i=0;i<sizeof(steps)/sizeof(*steps);i++) {
    unsigned step=steps[i];
    unsigned char *rgb=NULL;uint32_t w,h;
    OK(exr_pdf_jpeg_reduce_rgb(data,size,ref->width,ref->height,step,transform,NULL,&rgb,&w,&h,&error));
    CHECK(rgb && w==(ref->width+step-1)/step && h==(ref->height+step-1)/step);
    for(unsigned y=0;y<h;y++) for(unsigned x=0;x<w;x++) for(unsigned c=0;c<3;c++) {
      unsigned sum=0,count=0;
      for(unsigned j=y*step;j<(y+1)*step && j<ref->height;j++)
        for(unsigned k=x*step;k<(x+1)*step && k<ref->width;k++) {
          sum+=ref->pixels[j*ref->stride+k*4+c]; count++;
        }
      CHECK(rgb[3*(y*w+x)+c]==(sum+count/2)/count);
    }
    free(rgb);
  }
}
static void dc_preview_cases(const unsigned char *payload,size_t length) {
  /* Keep the fixture's baseline tables. Each 4:2:0 MCU encodes four
     zero luma blocks (00 1010) and two zero chroma blocks (00 00). */
  static const unsigned char interval[]={255,221,0,4,0,1};
  static const unsigned char scan[]={0x28,0xa2,0x8a,0,255,208,0x28,0xa2,0x8a,0,255,217};
  unsigned char jpeg[2048],*rgb=NULL;
  size_t frame=0,sos=0;
  CHECK(length<sizeof(jpeg)-32);
  for(size_t i=0;i+1<length;i++) {
    if(payload[i]==255 && payload[i+1]==192) frame=i;
    if(payload[i]==255 && payload[i+1]==218) { sos=i;break; }
  }
  CHECK(frame && frame+19<=sos && sos+14<=length);
  /* Keep the same block grid and leave partial groups on both axes. */
  memcpy(jpeg,payload,length);
  jpeg[frame+6]=13; jpeg[frame+8]=15;
  exr_bitmap ref;
  OK(exr_image_decode(jpeg,length,&ref,&error));
  CHECK(ref.width==15 && ref.height==13);
  check_reduced_jpeg(jpeg,length,&ref,EXR_JPEG_YCC);
  free(ref.pixels);
  memcpy(jpeg,payload,sos);
  jpeg[frame+6]=9; jpeg[frame+8]=17; jpeg[frame+11]=0x22;
  memcpy(jpeg+sos,interval,sizeof(interval));
  memcpy(jpeg+sos+sizeof(interval),payload+sos,14);
  size_t at=sos+sizeof(interval)+14;
  memcpy(jpeg+at,scan,sizeof(scan));
  size_t n=at+sizeof(scan);
#ifdef EXR_ENABLE_ICC
  /* Four 8x8 colour quadrants, then an odd row of two equal blocks
     and a single-pixel tail with a non-identity Decode. */
  icc_jpeg_uniform_blocks(payload,length,16,16,0);
  icc_jpeg_uniform_blocks(jpeg,n,17,9,1);
#endif
  OK(exr_pdf_jpeg_dc_preview(jpeg,n,17,9,3,EXR_JPEG_YCC,NULL,&rgb,&error));
  CHECK(rgb);
  for(unsigned i=0;i<3*2*3;i++) { CHECK(rgb[i]==128); }
  free(rgb); rgb=NULL;
  jpeg[n]=0x55;
  CHECK(exr_pdf_jpeg_dc_preview(jpeg,n+1,17,9,3,EXR_JPEG_YCC,NULL,&rgb,&error)!=EXR_OK && !rgb);
  CHECK(exr_pdf_jpeg_dc_preview(jpeg,n-2,17,9,3,EXR_JPEG_YCC,NULL,&rgb,&error)!=EXR_OK && !rgb);
  CHECK(exr_pdf_jpeg_dc_preview(jpeg,n,16,9,3,EXR_JPEG_YCC,NULL,&rgb,&error)!=EXR_OK && !rgb);
  jpeg[at+5]=209;
  CHECK(exr_pdf_jpeg_dc_preview(jpeg,n,17,9,3,EXR_JPEG_YCC,NULL,&rgb,&error)!=EXR_OK && !rgb);
  jpeg[at+5]=208; jpeg[at+6]=255; jpeg[at+7]=217;
  CHECK(exr_pdf_jpeg_dc_preview(jpeg,at+8,17,9,3,EXR_JPEG_YCC,NULL,&rgb,&error)!=EXR_OK && !rgb);
  /* One MCU with Cb DC=32. The direct and converted previews must differ. */
  static const unsigned char tinted[]={0x28,0xa2,0x8a,0xfa,0x00,0x3f,255,217};
  jpeg[frame+8]=16;
  memcpy(jpeg+at,tinted,sizeof(tinted));
  OK(exr_pdf_jpeg_dc_preview(jpeg,at+sizeof(tinted),16,9,3,EXR_JPEG_DIRECT,NULL,&rgb,&error));
  CHECK(rgb && rgb[0]==128 && rgb[1]==132 && rgb[2]==128);free(rgb);rgb=NULL;
  OK(exr_pdf_jpeg_dc_preview(jpeg,at+sizeof(tinted),16,9,3,EXR_JPEG_YCC,NULL,&rgb,&error));
  CHECK(rgb && rgb[0]==128 && rgb[1]==127 && rgb[2]==135);free(rgb);rgb=NULL;
  /* A one-component baseline frame has one block per MCU. Retain the
     original luma tables and encode a single neutral block. */
  memcpy(jpeg,payload,frame+13);
  jpeg[frame+3]=11;jpeg[frame+6]=8;jpeg[frame+8]=8;
  jpeg[frame+9]=1;jpeg[frame+11]=0x11;
  memcpy(jpeg+frame+13,payload+frame+19,sos-frame-19);
  static const unsigned char mono[]={255,218,0,8,1,1,0,0,63,0,0x2b,255,217};
  memcpy(jpeg+sos-6,mono,sizeof(mono));
  n=sos-6+sizeof(mono);
  OK(exr_pdf_jpeg_dc_preview(jpeg,n,8,8,1,EXR_JPEG_DIRECT,NULL,&rgb,&error));
  CHECK(rgb && rgb[0]==128);free(rgb);rgb=NULL;
  CHECK(exr_pdf_jpeg_dc_preview(jpeg,n,8,8,3,EXR_JPEG_YCC,NULL,&rgb,&error)!=EXR_OK && !rgb);
}
static void jpeg_matte(const unsigned char *jpeg,size_t length,const exr_bitmap *decoded,unsigned n) {
  unsigned char alpha[256];
  unsigned w=decoded->width,h=decoded->height;
  CHECK(w*h<=sizeof(alpha));
  /* Include transparent, fully opaque and partially covered JPEG samples. */
  for(unsigned i=0;i<w*h;i++) alpha[i]=i%5==0 ? 0 : i%5==1 ? 255 : (unsigned char)(73*i);
  for(unsigned reverse=0;reverse<=1;reverse++) {
    char dict[256];
    sample_begin();
    sample_object(1,"<< /Type /Catalog /Resources << /XObject << /J 2 0 R >> >> >>");
    snprintf(dict,sizeof(dict),"/Subtype /Image /Width %u /Height %u /BitsPerComponent 8 "
      "/ColorSpace %s /Filter /DCTDecode /SMask 3 0 R %s",w,h,n==1 ? "/DeviceGray" : "/DeviceRGB",
      !reverse ? "" : n==1 ? "/Decode [1 0]" : "/Decode [1 0 0 1 1 0]");
    sample_binary_stream(2,dict,jpeg,length);
    snprintf(dict,sizeof(dict),"/Subtype /Image /Width %u /Height %u /BitsPerComponent 8 "
      "/ColorSpace /DeviceGray /Matte %s",w,h,n==1 ? "[.5]" : "[.5 0 1]");
    sample_binary_stream(3,dict,alpha,w*h);
    sample_end();
    exr_pdf_file *file=NULL;exr_vector_texture *tex=NULL;exr_raster_work work={0};
    OK(exr_pdf_open(sample_pdf,sample_length,&file,&error));
    exr_pdf_image_cache_limits(file,0,0);
    uint32_t id=image(file,"J"),res=resources(file);
    OK(exr_pdf_image_load(file,id,res,0,&tex,&work,NULL,&error));
    CHECK(tex && tex->mask && tex->bitmap.channels==4 && !tex->has_matte);
    for(unsigned y=0;y<h;y++) for(unsigned x=0;x<w;x++) {
      double a=alpha[y*w+x]/255.,bg[3]={.5,0,1};
      unsigned rgb[3];
      for(unsigned k=0;k<3;k++) {
        unsigned c=n==1 ? 0 : k;
        double v=decoded->pixels[y*decoded->stride+4*x+c]/255.;
        if(reverse && c!=1) v=1-v;
        v=a ? fmin(1,fmax(0,bg[c]+(v-bg[c])/a)) : 0;
        rgb[k]=(unsigned)floor(v*255+.5);
      }
      pixel(&tex->bitmap,x,y,rgb[0],rgb[1],rgb[2],255);
    }
    exr_pdf_image_release(tex);tex=NULL;
    exr_raster_work limit={.limit=work.used-1};
    CHECK(exr_pdf_image_load(file,id,res,0,&tex,&limit,NULL,&error)==EXR_LIMIT && !tex);
    exr_pdf_close(file);
  }
}
/* Compare the same unmarked stream with both legal transforms, including
   array DecodeParms. For YCCK the independent reference has Adobe APP14=2. */
static void jpeg_transforms(const unsigned char *data,size_t size,const exr_bitmap *reference,int ycck) {
  static const char *params[]={"","0","1","-1","2","/One"};
  unsigned char *unmarked=NULL;
  if(ycck) {
    CHECK(size>18 && data[2]==255 && data[3]==238 && data[4]==0 && data[5]==14 &&
          !memcmp(data+6,"Adobe",5) && data[17]==2);
    unmarked=malloc(size-16);CHECK(unmarked);
    memcpy(unmarked,data,2);memcpy(unmarked+2,data+18,size-18);
    data=unmarked;size-=16;
  }
  sample_begin();
  sample_object(1,"<< /Type /Catalog /Resources << /XObject << /Plain 2 0 R /Raw 3 0 R /Ycc 4 0 R "
                  "/Negative 5 0 R /Range 6 0 R /Type 7 0 R >> >> >>");
  for(unsigned i=0;i<sizeof(params)/sizeof(*params);i++) {
    char dict[256],parms[80]="";
    if(i) snprintf(parms,sizeof(parms),"/DecodeParms [<< /ColorTransform %s >>]",params[i]);
    snprintf(dict,sizeof(dict),"/Subtype /Image /Width %u /Height %u /BitsPerComponent 8 /ColorSpace %s "
             "/Filter [/DCTDecode] %s",reference->width,reference->height,
             ycck ? "/DeviceCMYK /Decode [1 0 1 0 1 0 1 0]" : "/DeviceRGB",parms);
    sample_binary_stream(i+2,dict,data,size);
  }
  sample_end();
  exr_pdf_file *file=NULL;
  OK(exr_pdf_open(sample_pdf,sample_length,&file,&error));
  exr_bitmap plain=decode(file,"Plain"),raw=decode(file,"Raw"),ycc=decode(file,"Ycc");
  size_t n=(size_t)reference->stride*reference->height;
  CHECK(plain.stride==reference->stride && raw.stride==reference->stride && ycc.stride==reference->stride &&
        plain.height==reference->height && raw.height==reference->height && ycc.height==reference->height);
  CHECK(!memcmp(reference->pixels,ycc.pixels,n) && memcmp(raw.pixels,ycc.pixels,n));
  CHECK(!memcmp(plain.pixels,ycck ? raw.pixels : ycc.pixels,n));
  if(!ycck) {
    pixel(&raw,0,0,76,85,255,255);
    check_reduced_jpeg(data,size,&raw,EXR_JPEG_DIRECT);
  }
  const char *bad[]={"Negative","Range","Type"};
  for(unsigned i=0;i<sizeof(bad)/sizeof(*bad);i++) {
    exr_bitmap b;int interp=1;
    CHECK(exr_pdf_image_decode(file,image(file,bad[i]),resources(file),0,&b,&interp,NULL,NULL,&error)==EXR_FORMAT);
    CHECK(!b.pixels && !interp);
  }
  free(plain.pixels);free(raw.pixels);free(ycc.pixels);free(unmarked);exr_pdf_close(file);
}
static void jpeg_cases(const char *dir) {
  const char *bad[]={"dimensions","channels","not-jpeg","truncated","middle"};
  const char *names[]={"Baseline","Progressive","Wrapped","Gray"};
  unsigned char *data; size_t size,i; exr_pdf_file *file=NULL; exr_bitmap b;
  data=load(dir,"pdf-jpeg.pdf",&size); OK(exr_pdf_open(data,size,&file,&error));
  for(i=0;i<sizeof(names)/sizeof(*names);i++) {
    const unsigned char *payload;size_t length;exr_pdf_stream_codec codec;uint32_t parameters;exr_bitmap expected;
    b=decode(file,names[i]);
    OK(exr_pdf_image_payload(file,image(file,names[i]),&payload,&length,&codec,&parameters,&error));
    CHECK(codec==EXR_PDF_STREAM_JPEG);
    OK(exr_image_decode(payload,length,&expected,&error));
    if(i<2) jpeg_transforms(payload,length,&expected,0);
    if(!i) dc_preview_cases(payload,length);
    if(!i || i==3) jpeg_matte(payload,length,&expected,i==3 ? 1 : 3);
    CHECK(b.width==expected.width && b.height==expected.height && b.stride==expected.stride && b.channels==4);
    CHECK(!memcmp(b.pixels,expected.pixels,(size_t)b.stride*b.height));
    if(i==3) { CHECK(b.width==8 && b.height==8);pixel(&b,0,0,64,64,64,255); }
    else {
      CHECK(b.width==16 && b.height==16);
      unsigned char *rgb=NULL; uint32_t w,h;
      check_reduced_jpeg(payload,length,&expected,EXR_JPEG_YCC);
      CHECK(exr_pdf_jpeg_reduce_rgb(payload,length,15,16,3,EXR_JPEG_YCC,NULL,&rgb,&w,&h,&error)==EXR_FORMAT);
      CHECK(!rgb && !w && !h);
      CHECK(b.pixels[0]>250 && b.pixels[1]<5 && b.pixels[2]<5 && b.pixels[3]==255);
      CHECK(b.pixels[15*4]<5 && b.pixels[15*4+1]>250);
      /* The last scanline shares space with packed JPEG samples. Verify
         both ends against the original blue and white quadrants. */
      pixel(&b,0,15,0,0,254,255);
      pixel(&b,15,15,255,255,255,255);
    }
    free(expected.pixels);free(b.pixels);
  }
  b=decode(file,"Inverted"); pixel(&b,0,0,191,191,191,255); free(b.pixels);
  b=render(file,"4 0 0 4 0 0 cm /Baseline Do"); CHECK(b.pixels[3*b.stride]>250 && b.pixels[3*b.stride+1]<5 && b.pixels[0]<5 && b.pixels[2]>250); free(b.pixels);
  { exr_raster_work work={.limit=16*3};exr_control control={0};int interpolate=1;
    uint32_t id=image(file,"Baseline"),res=resources(file);
    exr_pdf_image_cache_limits(file,0,0);
    CHECK(exr_pdf_image_decode(file,id,res,0,&b,&interpolate,&work,NULL,&error)==EXR_LIMIT);
    CHECK(!b.pixels && !interpolate && work.used==16*3);
    memset(&work,0,sizeof(work));control.cancelled=cancel_after_image_work;control.context=&work;interpolate=1;
    CHECK(exr_pdf_image_decode(file,id,res,0,&b,&interpolate,&work,&control,&error)==EXR_CANCELLED);
    CHECK(!b.pixels && !interpolate && work.used==16*16*3);
  }
  { const unsigned char *plain,*wrapped,*again; size_t n,m,repeat; exr_pdf_stream_codec codec; uint32_t parameters;
    OK(exr_pdf_image_payload(file,image(file,"Baseline"),&plain,&n,&codec,&parameters,&error)); CHECK(codec==EXR_PDF_STREAM_JPEG);
    OK(exr_pdf_image_payload(file,image(file,"Wrapped"),&wrapped,&m,&codec,&parameters,&error)); CHECK(codec==EXR_PDF_STREAM_JPEG && n==m && !memcmp(plain,wrapped,n));
    OK(exr_pdf_image_payload(file,image(file,"Wrapped"),&again,&repeat,&codec,&parameters,&error)); CHECK(again==wrapped && repeat==m);
    CHECK(exr_pdf_stream_data(file,image(file,"Wrapped"),&again,&repeat,&error)==EXR_FORMAT && !again && !repeat);
  }
  exr_pdf_close(file); free(data);
  /* The historical negative fixture is a valid JFIF with a direct transform. */
  data=load(dir,"pdf-jpeg-bad-color-transform.pdf",&size);OK(exr_pdf_open(data,size,&file,&error));
  b=decode(file,"Baseline");pixel(&b,0,0,76,85,255,255);free(b.pixels);
  exr_pdf_close(file);free(data);
  for(i=0;i<sizeof(bad)/sizeof(*bad);i++) {
    char name[128]; int interp=1; snprintf(name,sizeof(name),"pdf-jpeg-bad-%s.pdf",bad[i]); data=load(dir,name,&size); OK(exr_pdf_open(data,size,&file,&error));
    CHECK(exr_pdf_image_decode(file,image(file,"Baseline"),resources(file),0,&b,&interp,NULL,NULL,&error)==EXR_FORMAT && !b.pixels && !interp); exr_pdf_close(file); free(data);
  }
}
static void cmyk_jpeg_cases(const char *dir) {
  const char *names[]={"CMYK","Progressive","YCCK","YCCKProgressive","NoAdobe","ICC","Wrapped"};
  const char *bad[]={"dimensions","channels","truncated","decode"};
  unsigned char *data; size_t size,i,j; exr_pdf_file *file=NULL; exr_bitmap b;
  unsigned reference[3];cmyk_reference((const double[4]){40/255.,80/255.,120/255.,32/255.},reference);
  data=load(dir,"pdf-jpeg-cmyk.pdf",&size); OK(exr_pdf_open(data,size,&file,&error));
  for(i=0;i<sizeof(names)/sizeof(*names);i++) {
    b=decode(file,names[i]); CHECK(b.width==17 && b.height==9);
    if(i==2 || i==3) {
      const unsigned char *payload;size_t length;exr_pdf_stream_codec codec;uint32_t parameters;
      OK(exr_pdf_image_payload(file,image(file,names[i]),&payload,&length,&codec,&parameters,&error));
      jpeg_transforms(payload,length,&b,1);
      exr_vector_texture *preview=NULL;double matrix[6]={16,0,0,16,0,0};
      OK(exr_pdf_image_load_preview(file,image(file,names[i]),file,resources(file),0,matrix,1,&preview,NULL,NULL,&error));
      CHECK(preview->bitmap.stride==b.stride && preview->bitmap.height==b.height &&
            !memcmp(preview->bitmap.pixels,b.pixels,(size_t)b.stride*b.height));
      exr_pdf_image_release(preview);
    }
    /* Expected inks C=40 M=80 Y=120 K=32, converted by DeviceCMYK.
       YCCK has a lossy YCbCr round trip: allow two byte values. */
    for(j=0;j<(size_t)b.width*b.height;j++) {
      CHECK(abs((int)b.pixels[j*4]-(int)reference[0])<=2);
      CHECK(abs((int)b.pixels[j*4+1]-(int)reference[1])<=2);
      CHECK(abs((int)b.pixels[j*4+2]-(int)reference[2])<=2 && b.pixels[j*4+3]==255);
    }
    free(b.pixels);
  }
  b=decode(file,"Default"); { unsigned black[3];cmyk_reference((const double[4]){215/255.,175/255.,135/255.,223/255.},black);pixel(&b,0,0,black[0],black[1],black[2],255); } free(b.pixels);
  b=decode(file,"Key"); pixel(&b,0,0,reference[0],reference[1],reference[2],0); free(b.pixels);
  b=decode(file,"Soft"); pixel(&b,0,0,reference[0],reference[1],reference[2],128); free(b.pixels);
  for(i=0;i<2;i++) {
    const double inks[4][4]={{0,1,1,0},{1,0,1,0},{1,1,0,0},{0,0,0,128/255.}};unsigned expected[4][3];
    for(j=0;j<4;j++) cmyk_reference(inks[j],expected[j]);
    if(i) { /* Independent libjpeg/Pillow decoded inks of this lossy YCCK fixture. */
      cmyk_reference((const double[4]){0,1,254/255.,0},expected[0]);
      cmyk_reference((const double[4]){254/255.,0,254/255.,0},expected[1]);
      cmyk_reference((const double[4]){253/255.,1,0,0},expected[2]);
    }
    b=decode(file,i ? "YQuad" : "Quad"); CHECK(b.width==32 && b.height==32);
    for(j=0;j<4;j++) {
      const unsigned char *p=b.pixels+(8+(j/2)*16)*b.stride+(8+(j%2)*16)*4; unsigned k;
      for(k=0;k<3;k++) { if(abs((int)p[k]-(int)expected[j][k])>2) fprintf(stderr,"quad %zu/%zu channel %u got %u expected %u\n",i,j,k,p[k],expected[j][k]);CHECK(abs((int)p[k]-(int)expected[j][k])<=2); }
      CHECK(p[3]==255);
    }
    free(b.pixels);
  }
  { exr_vector_texture *batch=NULL,*scalar=NULL;exr_bitmap inks={0};uint32_t id=image(file,"Quad"),res=resources(file);
    OK(exr_pdf_image_load_from(file,id,file,res,0,1,&batch,NULL,NULL,&error));
    OK(exr_pdf_image_load_inks(file,id,file,res,0,1,&scalar,&inks,NULL,NULL,&error));
    CHECK(batch!=scalar && inks.pixels && !memcmp(batch->bitmap.pixels,scalar->bitmap.pixels,
      (size_t)batch->bitmap.stride*batch->bitmap.height));
    exr_pdf_image_release(scalar);exr_pdf_image_release(batch);free(inks.pixels);
  }
  b=render(file,"8 0 0 8 0 0 cm /CMYK Do"); pixel(&b,4,4,reference[0],reference[1],reference[2],255); free(b.pixels);
  { exr_control control={0}; int interpolate=1; control.cancelled=cancel;
    CHECK(exr_pdf_image_decode(file,image(file,"CMYK"),resources(file),0,&b,&interpolate,NULL,&control,&error)==EXR_CANCELLED && !b.pixels && !interpolate);
  }
  exr_pdf_close(file); free(data);
  /* APP14 overrides either legal value. Invalid values remain errors. */
  data=load(dir,"pdf-jpeg-cmyk-bad-transform.pdf",&size);
  {
    const char marker[]="/ColorTransform 0";
    for(i=0;i+sizeof(marker)-1<=size;i++) if(!memcmp(data+i,marker,sizeof(marker)-1)) break;
    CHECK(i+sizeof(marker)-1<=size);
    for(j=0;j<3;j++) {
      data[i+sizeof(marker)-2]=(unsigned char)('0'+j);
      OK(exr_pdf_open(data,size,&file,&error));
      if(j<2) {
        exr_bitmap plain=decode(file,"Default");
        b=decode(file,"CMYK");
        CHECK(b.height==plain.height && b.width==plain.width && b.stride==plain.stride &&
              !memcmp(b.pixels,plain.pixels,(size_t)b.height*b.stride));
        free(plain.pixels); free(b.pixels);
      } else {
        int interpolate=1;
        CHECK(exr_pdf_image_decode(file,image(file,"CMYK"),resources(file),0,&b,&interpolate,NULL,NULL,&error)==EXR_FORMAT && !b.pixels && !interpolate);
      }
      exr_pdf_close(file);
    }
  }
  free(data);
  for(i=0;i<sizeof(bad)/sizeof(*bad);i++) {
    char name[128]; int interpolate=1; snprintf(name,sizeof(name),"pdf-jpeg-cmyk-bad-%s.pdf",bad[i]);
    data=load(dir,name,&size); OK(exr_pdf_open(data,size,&file,&error));
    CHECK(exr_pdf_image_decode(file,image(file,"CMYK"),resources(file),0,&b,&interpolate,NULL,NULL,&error)==EXR_FORMAT && !b.pixels && !interpolate);
    exr_pdf_close(file); free(data);
  }
}
#if defined(EXR_ENABLE_PDF_JPX) && EXR_ENABLE_PDF_JPX
typedef struct { unsigned char data[2048];size_t at,size; } jp2_output;
static OPJ_SIZE_T jp2_write(void *src,OPJ_SIZE_T n,void *context) {
  jp2_output *dst=context;
  if(n>sizeof(dst->data)-dst->at) return (OPJ_SIZE_T)-1;
  memcpy(dst->data+dst->at,src,n);dst->at+=n;
  if(dst->at>dst->size) dst->size=dst->at;
  return n;
}
static OPJ_BOOL jp2_seek(OPJ_OFF_T offset,void *context) {
  jp2_output *dst=context;
  if(offset<0 || (uint64_t)offset>sizeof(dst->data)) return OPJ_FALSE;
  dst->at=(size_t)offset;return OPJ_TRUE;
}
static OPJ_OFF_T jp2_skip(OPJ_OFF_T count,void *context) {
  jp2_output *dst=context;
  if(count<0 || (uint64_t)count>sizeof(dst->data)-dst->at) return -1;
  dst->at+=(size_t)count;return count;
}
/* Build a lossless RGBA JP2 in memory. The first sample is red preblended
   against green, the last red preblended against black at the same opacity. */
static void jp2_rgba(jp2_output *dst) {
  static const unsigned char rgba[4][4]={{128,127,0,128},{0,255,0,0},{0,0,200,255},{128,0,0,128}};
  opj_image_cmptparm_t channels[4]={0};
  opj_cparameters_t params;
  for(unsigned k=0;k<4;k++) {
    channels[k].dx=channels[k].dy=channels[k].h=1;
    channels[k].w=4;channels[k].prec=8;
  }
  opj_image_t *image=opj_image_create(4,channels,OPJ_CLRSPC_SRGB);
  CHECK(image);image->x1=4;image->y1=1;image->comps[3].alpha=1;
  for(unsigned c=0;c<4;c++) for(unsigned x=0;x<4;x++) image->comps[c].data[x]=rgba[x][c];
  opj_set_default_encoder_parameters(&params);
  params.tcp_numlayers=1;params.cp_disto_alloc=1;params.tcp_rates[0]=0;params.numresolution=1;params.tcp_mct=0;
  opj_codec_t *codec=opj_create_compress(OPJ_CODEC_JP2);
  opj_stream_t *stream=opj_stream_create(512,OPJ_FALSE);
  CHECK(codec && stream && opj_setup_encoder(codec,&params,image));
  opj_stream_set_user_data(stream,dst,NULL);opj_stream_set_write_function(stream,jp2_write);
  opj_stream_set_skip_function(stream,jp2_skip);opj_stream_set_seek_function(stream,jp2_seek);
  CHECK(opj_start_compress(codec,image,stream) && opj_encode(codec,stream) && opj_end_compress(codec,stream));
  opj_stream_destroy(stream);opj_destroy_codec(codec);opj_image_destroy(image);
}
#endif
static void jpx_opacity_cases(void) {
  static const char *entries[]={
    "/Filter /JPXDecode /ColorSpace /DeviceRGB /BitsPerComponent 8 /SMaskInData 1",
    "/Filter /JPXDecode /ColorSpace /DeviceRGB /BitsPerComponent 8 /SMaskInData 2",
    "/Filter /JPXDecode /SMaskInData 2 /Matte [0 1 0]",
    "/Filter /JPXDecode /ColorSpace /DeviceRGB /BitsPerComponent 8 /SMaskInData 2 /Matte [0 1 0] /Interpolate true",
    "/Filter /JPXDecode /ColorSpace /DeviceRGB /BitsPerComponent 8 /SMaskInData 3",
    "/Filter /JPXDecode /ColorSpace /DeviceRGB /BitsPerComponent 8 /SMaskInData 1 /SMask 2 0 R",
    "/Filter /JPXDecode /ColorSpace /DeviceRGB /BitsPerComponent 8 /SMaskInData 2 /Matte [0 1]",
    "/ColorSpace /DeviceRGB /BitsPerComponent 8 /SMaskInData 1",
    "/Filter /JPXDecode /ColorSpace /DeviceGray /BitsPerComponent 8 /SMaskInData 1"
  };
  const char *bad[]={"Mode","Mask","Short","Raw"};
  exr_pdf_file *file=NULL;exr_bitmap b;int interp=1;
#if defined(EXR_ENABLE_PDF_JPX) && EXR_ENABLE_PDF_JPX
  jp2_output jp2={0};
  jp2_rgba(&jp2);
#else
  struct { unsigned char data[1];size_t size; } jp2={{0},1};
#endif
  sample_begin();
  sample_object(1,"<< /Type /Catalog /Resources << /XObject << /Straight 2 0 R /Premul 3 0 R /Matte 4 0 R /Edge 5 0 R "
                  "/Mode 6 0 R /Mask 7 0 R /Short 8 0 R /Raw 9 0 R /Mismatch 10 0 R >> >> >>");
  for(unsigned i=0;i<sizeof(entries)/sizeof(*entries);i++) {
    char dict[256];
    snprintf(dict,sizeof(dict),"/Subtype /Image /Width 4 /Height 1 %s",entries[i]);
    sample_binary_stream(i+2,dict,jp2.data,jp2.size);
  }
  sample_end();
  OK(exr_pdf_open(sample_pdf,sample_length,&file,&error));
  uint32_t res=resources(file);
  for(unsigned i=0;i<sizeof(bad)/sizeof(*bad);i++) {
    CHECK(exr_pdf_image_decode(file,image(file,bad[i]),res,0,&b,&interp,NULL,NULL,&error)==EXR_FORMAT);
    CHECK(!b.pixels && !interp);
  }
#if defined(EXR_ENABLE_PDF_JPX) && EXR_ENABLE_PDF_JPX
  CHECK(exr_pdf_image_decode(file,image(file,"Mismatch"),res,0,&b,&interp,NULL,NULL,&error)==EXR_FORMAT && !b.pixels);
  b=decode(file,"Straight");pixel(&b,0,0,128,127,0,128);pixel(&b,1,0,0,255,0,0);free(b.pixels);
  b=decode(file,"Premul");pixel(&b,3,0,255,0,0,128);pixel(&b,2,0,0,0,200,255);free(b.pixels);
  b=decode(file,"Matte");pixel(&b,0,0,255,0,0,128);pixel(&b,1,0,0,0,0,0);free(b.pixels);
  b=render(file,"8 0 0 8 0 0 cm /Matte Do");pixel(&b,0,3,255,127,127,255);pixel(&b,3,3,255,255,255,255);free(b.pixels);
  b=render(file,"8 0 0 8 0 0 cm /Edge Do");
  const unsigned char *edge=b.pixels+3*b.stride+4;
  CHECK(edge[0]==255 && edge[1]==edge[2] && edge[1]>127 && edge[1]<255 && edge[3]==255);
  free(b.pixels);
  exr_pdf_image_cache_limits(file,0,0);
  exr_raster_work limited={.limit=15};
  CHECK(exr_pdf_image_decode(file,image(file,"Premul"),res,0,&b,&interp,&limited,NULL,&error)==EXR_LIMIT && !b.pixels);
#else
  CHECK(exr_pdf_image_decode(file,image(file,"Straight"),res,0,&b,&interp,NULL,NULL,&error)==EXR_UNSUPPORTED && !b.pixels);
  CHECK(exr_pdf_image_decode(file,image(file,"Matte"),res,0,&b,&interp,NULL,NULL,&error)==EXR_UNSUPPORTED && !b.pixels);
#endif
  exr_pdf_close(file);
}
static void cache_cases(const char *dir) {
  unsigned char *data;size_t size,cost;exr_raster_work work={0};exr_pdf_file *file=NULL,*other=NULL;
  exr_vector_texture *a=NULL,*b=NULL,*c=NULL;exr_pdf_image_cache_stats stats,before;
  data=load(dir,"pdf-images.pdf",&size);OK(exr_pdf_open(data,size,&file,&error));
  OK(exr_pdf_open(data,size,&other,&error));
  OK(exr_pdf_image_load(file,image(file,"Soft"),resources(file),0,&a,&work,NULL,&error));cost=work.used;
  exr_pdf_operation_end(file);
  OK(exr_pdf_image_load(file,image(file,"Soft"),resources(file),0,&b,&work,NULL,&error));
  CHECK(a==b && a->mask && work.used==2*cost);exr_pdf_image_release(b);
  exr_pdf_image_cache_report(file,&stats);CHECK(stats.hits==1 && stats.misses==1 && stats.entries==1 && stats.bytes>0);
  OK(exr_pdf_image_load(other,image(other,"Soft"),resources(other),0,&b,NULL,NULL,&error));CHECK(b!=a);
  exr_pdf_image_release(b);exr_pdf_close(other);
  /* Eviction must not invalidate a layer still held by a caller. */
  exr_pdf_image_cache_limits(file,1024,1);
  OK(exr_pdf_image_load(file,image(file,"RGB"),resources(file),0,&b,NULL,NULL,&error));
  OK(exr_pdf_image_load(file,image(file,"Gray"),resources(file),0,&c,NULL,NULL,&error));
  pixel(&a->bitmap,0,0,255,0,0,255);pixel(&b->bitmap,0,0,255,0,0,255);
  exr_pdf_image_release(a);exr_pdf_image_release(b);exr_pdf_image_release(c);
  exr_pdf_image_cache_report(file,&stats);CHECK(stats.entries==1 && stats.bytes<=1024 && stats.evictions==1);
  exr_pdf_image_cache_limits(file,0,0);before=stats;
  OK(exr_pdf_image_load(file,image(file,"RGB"),resources(file),0,&a,NULL,NULL,&error));
  OK(exr_pdf_image_load(file,image(file,"RGB"),resources(file),0,&b,NULL,NULL,&error));CHECK(a!=b);
  exr_pdf_image_release(a);exr_pdf_image_release(b);
  exr_pdf_image_cache_report(file,&stats);CHECK(!stats.bytes && !stats.entries && stats.hits==before.hits);
  exr_pdf_image_cache_limits(file,1,128);
  a=NULL;OK(exr_pdf_image_load(file,image(file,"RGB"),resources(file),0,&a,NULL,NULL,&error));exr_pdf_image_release(a);
  exr_pdf_image_cache_report(file,&stats);CHECK(!stats.bytes);
  exr_pdf_image_cache_limits(file,1024*1024,2);
  OK(exr_pdf_image_load(file,image(file,"RGB"),resources(file),0,&a,NULL,NULL,&error));
  OK(exr_pdf_image_load(file,image(file,"Gray"),resources(file),0,&b,NULL,NULL,&error));
  OK(exr_pdf_image_load(file,image(file,"RGB"),resources(file),0,&c,NULL,NULL,&error));CHECK(c==a);exr_pdf_image_release(c);
  OK(exr_pdf_image_load(file,image(file,"Rows1"),resources(file),0,&c,NULL,NULL,&error));exr_pdf_image_release(c);
  /* The intervening RGB hit makes Gray the least recently used entry. */
  OK(exr_pdf_image_load(file,image(file,"RGB"),resources(file),0,&c,NULL,NULL,&error));CHECK(c==a);exr_pdf_image_release(c);
  OK(exr_pdf_image_load(file,image(file,"Gray"),resources(file),0,&c,NULL,NULL,&error));CHECK(c!=b);
  exr_pdf_image_release(a);exr_pdf_image_release(b);exr_pdf_image_release(c);
  exr_pdf_image_cache_limits(file,1024*1024,128);
  OK(exr_pdf_image_load(file,image(file,"Matte"),resources(file),0,&a,NULL,NULL,&error));
  exr_pdf_operation_end(file);
  OK(exr_pdf_image_load_from(file,image(file,"Matte"),file,EXR_PDF_NONE,0xff00ffff,3,&b,NULL,NULL,&error));CHECK(a==b && a->mask && !a->has_matte);
  exr_pdf_image_release(a);exr_pdf_image_release(b);exr_pdf_image_cache_report(file,&stats);CHECK(stats.entries==1 && !stats.matte_bypasses);
  OK(exr_pdf_image_load(file,image(file,"Stencil"),resources(file),0xff0000ff,&a,NULL,NULL,&error));
  OK(exr_pdf_image_load(file,image(file,"Stencil"),resources(file),0x00ff00ff,&b,NULL,NULL,&error));
  pixel(&a->bitmap,0,0,255,0,0,255);pixel(&b->bitmap,0,0,0,255,0,255);
  exr_pdf_image_release(a);exr_pdf_image_release(b);
  /* Resource aliases must be resolved again in the caller's resource scope. */
  OK(exr_pdf_image_load(file,image(file,"Alias"),resources(file),0,&a,NULL,NULL,&error));
  OK(exr_pdf_image_load(file,image(file,"Alias"),resources(file),0,&b,NULL,NULL,&error));CHECK(a!=b);
  exr_pdf_image_release(a);exr_pdf_image_release(b);b=NULL;
  CHECK(exr_pdf_image_load_from(file,image(file,"Alias"),file,EXR_PDF_NONE,0,1,&b,NULL,NULL,&error)==EXR_FORMAT && !b);
  { exr_bitmap ink_a={0},ink_b={0};uint32_t id=image(file,"CMYK2"),res=resources(file);
    OK(exr_pdf_image_load_inks(file,id,file,res,0,1,&a,&ink_a,NULL,NULL,&error));
    OK(exr_pdf_image_load_inks(file,id,file,res,0,1,&b,&ink_b,NULL,NULL,&error));
    CHECK(a==b && ink_a.pixels && ink_b.pixels && ink_a.pixels!=ink_b.pixels);
    CHECK(!memcmp(ink_a.pixels,ink_b.pixels,(size_t)ink_a.stride*ink_a.height));
    free(ink_a.pixels);free(ink_b.pixels);exr_pdf_image_release(a);exr_pdf_image_release(b);
    OK(exr_pdf_image_load_from(file,id,file,res,0,0,&a,NULL,NULL,&error));
    OK(exr_pdf_image_load_from(file,id,file,res,0,1,&b,NULL,NULL,&error));
#ifdef EXR_ENABLE_ICC
    CHECK(a!=b);
#else
    CHECK(a==b);
#endif
    OK(exr_pdf_image_load_from(file,id,file,EXR_PDF_NONE,0,1,&c,NULL,NULL,&error));CHECK(c==b);
    exr_pdf_image_release(a);exr_pdf_image_release(b);exr_pdf_image_release(c);
  }
  { const char *content="q 4 0 0 4 0 0 cm /RGB Do Q q 4 0 0 4 4 4 cm /Soft Do Q q 0 1 0 rg 4 0 0 2 0 4 cm /Stencil Do Q q 2 0 0 2 4 0 cm /Matte Do Q";
    exr_bitmap baseline,warm,hit;
    exr_pdf_image_cache_limits(file,0,0);baseline=render(file,content);
    exr_pdf_image_cache_limits(file,1024*1024,128);warm=render(file,content);exr_pdf_image_cache_report(file,&before);
    exr_pdf_operation_end(file);hit=render(file,content);exr_pdf_image_cache_report(file,&stats);CHECK(stats.hits==before.hits+3);
    CHECK(!memcmp(baseline.pixels,warm.pixels,(size_t)baseline.stride*baseline.height));
    CHECK(!memcmp(baseline.pixels,hit.pixels,(size_t)baseline.stride*baseline.height));
    free(baseline.pixels);free(warm.pixels);free(hit.pixels);
  }
  exr_pdf_close(file);free(data);
}
static int cancel_function_step(void *context) {
  unsigned *remaining=context;
  return --*remaining==0;
}
static void shared_sample_tables(const char *dir) {
  exr_pdf_file *file=NULL;exr_pdf_function *fn=NULL,*scalar=NULL;double out[4];
  {
    size_t n,count;
    unsigned char *data=load(dir,"pdf-color/shading-function-47.pdf",&n);
    exr_pdf_page_info *pages=NULL;exr_bitmap b={0};
    OK(exr_pdf_open(data,n,&file,&error));OK(exr_pdf_pages(file,&pages,&count,&error));CHECK(count==1);
    OK(exr_pdf_raster_page(file,pages,1,NULL,NULL,&b,&error));
    CHECK(b.width==16 && b.height==16 && b.channels==4);
    for(unsigned y=0;y<b.height;y++) for(unsigned x=0;x<b.width;x++) pixel(&b,x,y,128,128,128,255);
    free(b.pixels);
    exr_raster_work work={.limit=1};
    exr_pdf_raster_config config={.width=16,.height=16,.channels=4,.work=&work};
    CHECK(exr_pdf_raster_content(file,pages[0].resources,"/Sh sh",6,NULL,&config,NULL,&b,&error)==EXR_LIMIT && !b.pixels);
    free(pages);exr_pdf_close(file);free(data);
  }
  /* Both 512 KiB tables have a nonconstant interior. Only their final
     sample differs. Three references fit, two distinct tables do not. */
  const char *dict="/FunctionType 0 /Domain [0 1] /Range [0 1] /BitsPerSample 8 /Size [524288] /Filter /RunLengthDecode";
  unsigned char encoded[8195];
  for(unsigned i=0;i<4096;i++) { encoded[i*2]=129;encoded[i*2+1]=i==2048 ? 20 : 128; }
  encoded[8192]=128;
  sample_begin();
  sample_object(1,"<< /Type /Catalog /Table 2 0 R /Shared [2 0 R 2 0 R 2 0 R] /Different [2 0 R 2 0 R 3 0 R] "
                  "/Stitched 4 0 R /Heavy [5 0 R 5 0 R 5 0 R] /Oversize 6 0 R /Truncated 7 0 R >>");
  sample_binary_stream(2,dict,encoded,8193);
  encoded[8190]=130;encoded[8192]=0;encoded[8193]=129;encoded[8194]=128;
  sample_binary_stream(3,dict,encoded,sizeof(encoded));
  sample_object(4,"<< /FunctionType 3 /Domain [0 1] /Functions [2 0 R 2 0 R] /Bounds [.5] /Encode [0 1 1 0] >>");
  sample_offsets[5]=sample_length;
  sample_print("5 0 obj\n<< /FunctionType 3 /Domain [0 256] /Functions [");
  for(unsigned i=0;i<256;i++) sample_print("2 0 R ");
  sample_print("] /Bounds [");
  for(unsigned i=1;i<256;i++) sample_print("%u ",i);
  sample_print("] /Encode [");
  for(unsigned i=0;i<256;i++) sample_print("0 1 ");
  sample_print("] >>\nendobj\n");
  sample_stream(6,"/FunctionType 0 /Domain [0 1] /Range [0 1] /BitsPerSample 8 /Size [1048576]","X");
  sample_stream(7,"/FunctionType 0 /Domain [0 1] /Range [0 1] /BitsPerSample 8 /Size [524288]","X");
  sample_end();
  OK(exr_pdf_open(sample_pdf,sample_length,&file,&error));
  uint32_t root=exr_pdf_root(file),shared=exr_pdf_get(file,root,"Shared");
  OK(exr_pdf_function_open(file,exr_pdf_get(file,root,"Table"),1,NULL,&scalar,&error));
  unsigned remaining=3;
  exr_control control={.cancelled=cancel_function_step,.context=&remaining};
  CHECK(exr_pdf_function_open_components(file,shared,1,3,&control,&fn,&error)==EXR_CANCELLED && !fn && !remaining);
  remaining=100;
  OK(exr_pdf_function_open_components(file,shared,1,3,&control,&fn,&error));
  CHECK(exr_pdf_function_memory(fn)>exr_pdf_function_memory(scalar) && exr_pdf_function_memory(fn)<600*1024);
  CHECK(exr_pdf_function_cost(fn)==3+3*exr_pdf_function_cost(scalar));
  remaining=2;
  CHECK(exr_pdf_function_eval(fn,.5,out,&error)==EXR_CANCELLED && !remaining);
  exr_pdf_function_free(fn);exr_pdf_function_free(scalar);
  const char *limits[]={"Different","Heavy"};
  for(unsigned i=0;i<2;i++) {
    CHECK(exr_pdf_function_open_components(file,exr_pdf_get(file,root,limits[i]),1,3,NULL,&fn,&error)==EXR_LIMIT && !fn);
    CHECK(strstr(error.message,"payload exceeds 1 MiB"));
  }
  CHECK(exr_pdf_function_open(file,exr_pdf_get(file,root,"Oversize"),1,NULL,&fn,&error)==EXR_LIMIT && !fn);
  CHECK(exr_pdf_function_open(file,exr_pdf_get(file,root,"Truncated"),1,NULL,&fn,&error)==EXR_FORMAT && !fn);
  OK(exr_pdf_function_open(file,exr_pdf_get(file,root,"Stitched"),1,NULL,&fn,&error));
  OK(exr_pdf_function_open_components(file,shared,1,3,NULL,&scalar,&error));
  exr_pdf_close(file);
  /* Both trees own their own copies and outlive the decoded stream. */
  OK(exr_pdf_function_eval(fn,.75,out,&error));CHECK(fabs(out[0]-74./255)<1e-12);
  exr_pdf_function_free(fn);
  OK(exr_pdf_function_eval(scalar,.5,out,&error));
  for(unsigned i=0;i<3;i++) CHECK(fabs(out[i]-74./255)<1e-12);
  exr_pdf_function_free(scalar);
}
static void gradient_segments(void) {
  {
    exr_pdf_file *file=NULL; exr_pdf_function *fn=NULL; double out[4];
    sample_begin();
    sample_object(1,"<< /Type /Catalog /Edge 2 0 R /Table 4 0 R >>");
    sample_object(2,"<< /FunctionType 3 /Domain [0 1] /Functions [3 0 R 3 0 R 3 0 R] "
      "/Bounds [.5 .5] /Encode [0 0 .5 .5 1 1] >>");
    sample_object(3,"<< /FunctionType 2 /Domain [0 1] /N 1 >>");
    sample_stream(4,"/FunctionType 0 /Domain [0 1] /Range [0 1] /Size [2] /BitsPerSample 8","AB\n");
    sample_end();
    OK(exr_pdf_open(sample_pdf,sample_length,&file,&error));
    OK(exr_pdf_function_open(file,exr_pdf_get(file,exr_pdf_root(file),"Edge"),1,NULL,&fn,&error));
    OK(exr_pdf_function_eval(fn,.499,out,&error)); CHECK(out[0]==0);
    OK(exr_pdf_function_eval(fn,.5,out,&error)); CHECK(out[0]==1);
    exr_pdf_function_free(fn);
    OK(exr_pdf_function_open(file,exr_pdf_get(file,exr_pdf_root(file),"Table"),1,NULL,&fn,&error));
    OK(exr_pdf_function_eval(fn,1,out,&error)); CHECK(out[0]==66./255);
    exr_pdf_function_free(fn); exr_pdf_close(file);
  }
  for(unsigned n=255;n<=257;n++) {
    exr_pdf_file *file=NULL; exr_pdf_function *fn=NULL; double out[4];
    sample_begin();
    sample_object(1,"<< /Type /Catalog /Gradient 2 0 R >>");
    sample_offsets[2]=sample_length;
    sample_print("2 0 obj\n<< /FunctionType 3 /Domain [0 %u] /Functions [",n);
    for(unsigned i=0;i<n;i++) sample_print("3 0 R ");
    sample_print("] /Bounds [");
    for(unsigned i=1;i<n;i++) sample_print("%u ",i);
    sample_print("] /Encode [");
    for(unsigned i=0;i<n;i++) sample_print("0 1 ");
    sample_print("] >>\nendobj\n");
    sample_object(3,"<< /FunctionType 2 /Domain [0 1] /N 1 >>");
    sample_end();
    OK(exr_pdf_open(sample_pdf,sample_length,&file,&error));
    uint32_t id=exr_pdf_get(file,exr_pdf_root(file),"Gradient");
    exr_status status=exr_pdf_function_open(file,id,1,NULL,&fn,&error);
    if(n>256) { CHECK(status==EXR_LIMIT && !fn); }
    else {
      CHECK(status==EXR_OK);
      OK(exr_pdf_function_eval(fn,n-.25,out,&error)); CHECK(out[0]==.75);
      OK(exr_pdf_function_eval(fn,128,out,&error)); CHECK(out[0]==0);
      exr_pdf_function_free(fn);
    }
    exr_pdf_close(file);
  }
}
static void raster_delimiter(void) {
  const char *dict="/Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceRGB /BitsPerComponent 8";
  const char *payload[]={"AB\n","ABC\n","ABC!","ABC\n\n","AB"};
  for(unsigned i=0;i<5;i++) {
    exr_pdf_file *file=NULL; exr_bitmap b={0}; int interpolate=0;
    sample_begin();
    sample_object(1,"<< /Type /Catalog /Resources << /XObject << /I 2 0 R >> >> >>");
    sample_stream(2,dict,payload[i]); sample_end();
    OK(exr_pdf_open(sample_pdf,sample_length,&file,&error));
    exr_status status=exr_pdf_image_decode(file,image(file,"I"),resources(file),0,&b,&interpolate,NULL,NULL,&error);
    if(i<2) {
      CHECK(status==EXR_OK); pixel(&b,0,0,'A','B',i ? 'C' : 10,255); free(b.pixels);
    } else { CHECK(status==EXR_FORMAT && !b.pixels); }
    exr_pdf_close(file);
  }
}
static void stencil_delimiter(void) {
  exr_pdf_file *file=NULL; exr_bitmap b={0}; int interpolate=0;
  const char *dict="/Type /XObject /Subtype /Image /Width 8 /Height 1 /ImageMask true";
  sample_begin();
  sample_object(1,"<< /Type /Catalog /Resources << /XObject << /I 2 0 R /Bad 3 0 R >> >> >>");
  sample_stream(2,dict,"U\n"); sample_stream(3,dict,"UX"); sample_end();
  OK(exr_pdf_open(sample_pdf,sample_length,&file,&error));
  b=decode(file,"I");
  CHECK(b.width==8 && b.height==1 && b.pixels[3]==255 && b.pixels[7]==0);
  free(b.pixels);
  CHECK(exr_pdf_image_decode(file,image(file,"Bad"),resources(file),0,&b,&interpolate,NULL,NULL,&error)==EXR_FORMAT);
  exr_pdf_close(file);
}
static void palette_delimiter(void) {
  for(unsigned i=0;i<2;i++) {
    exr_pdf_file *file=NULL; exr_bitmap b={0}; int interpolate=0;
    sample_begin();
    sample_object(1,"<< /Type /Catalog /Resources << /XObject << /I 2 0 R >> >> >>");
    sample_stream(2,"/Type /XObject /Subtype /Image /Width 1 /Height 1 /BitsPerComponent 8 "
      "/ColorSpace [/Indexed /DeviceRGB 1 3 0 R]","\001");
    sample_stream(3,"",i ? "ABCDEF!" : "ABCDEF\n"); sample_end();
    OK(exr_pdf_open(sample_pdf,sample_length,&file,&error));
    exr_status status=exr_pdf_image_decode(file,image(file,"I"),resources(file),0,&b,&interpolate,NULL,NULL,&error);
    if(i) { CHECK(status==EXR_FORMAT && !b.pixels); }
    else { CHECK(status==EXR_OK); pixel(&b,0,0,'D','E','F',255); free(b.pixels); }
    exr_pdf_close(file);
  }
}
static void sample_binary_stream(unsigned id,const char *dict,const unsigned char *data,size_t size) {
  CHECK(id && id<128 && !sample_offsets[id]);
  sample_offsets[id]=sample_length;
  sample_print("%u 0 obj\n<< %s /Length %zu >>\nstream\n",id,dict,size);
  CHECK(size<sizeof(sample_pdf)-sample_length);
  if(size) memcpy(sample_pdf+sample_length,data,size);
  sample_length+=size;
  sample_print("\nendstream\nendobj\n");
}
/* Compare the packed scan accumulator to a common integer subpixel
   grid. Neighboring rows repeat and both axes have fractional edges. */
static void partial_scan_pixels(void) {
  enum { W=127,H=73,DW=61,DH=17,ROW=(W+7)/8 };
  unsigned char bytes[H][ROW];
  for(unsigned y=0;y<H;y++) for(unsigned j=0;j<ROW;j++) {
    unsigned band=y/5;
    bytes[y][j]=(unsigned char)(band%3==0 ? 255 : band%3==1 ? 0 : 31*j+13*band);
  }
  /* The low bit of the last byte is outside the image. */
  for(unsigned y=0;y<H;y+=7) bytes[y][ROW-1]^=1;
  sample_begin();
  sample_object(1,"<< /Type /Catalog /Resources << /XObject << /A 2 0 R /B 3 0 R >> >> >>");
  for(unsigned i=0;i<2;i++) {
    char fields[200];
    snprintf(fields,sizeof(fields),"/Subtype /Image /Width %d /Height %d /BitsPerComponent 1 "
      "/ColorSpace /DeviceGray /Decode %s",W,H,i ? "[1 0]" : "[0 1]");
    sample_binary_stream(2+i,fields,&bytes[0][0],sizeof(bytes));
  }
  sample_end();
  exr_pdf_file *file=NULL;
  OK(exr_pdf_open(sample_pdf,sample_length,&file,&error));
  exr_pdf_image_cache_limits(file,0,0);
  double matrix[6]={DW,0,0,DH,0,0};
  for(unsigned invert=0;invert<2;invert++) {
    exr_vector_texture *texture=NULL;
    exr_raster_work w={0};
    uint32_t id=image(file,invert ? "B" : "A");
    OK(exr_pdf_image_load_preview(file,id,file,resources(file),0,matrix,1,&texture,&w,NULL,&error));
    CHECK(texture->bitmap.width==DW && texture->bitmap.height==DH);
    for(unsigned y=0;y<DH;y++) for(unsigned x=0;x<DW;x++) {
      unsigned white=0;
      for(unsigned j=0;j<H;j++) for(unsigned k=0;k<W;k++) {
        unsigned sy=(y*H+j)/DH,sx=(x*W+k)/DW;
        white+=((bytes[sy][sx/8]>>(7-sx%8))&1u)^invert;
      }
      unsigned gray=(white*255+W*H/2)/(W*H);
      pixel(&texture->bitmap,x,y,gray,gray,gray,255);
    }
    exr_pdf_image_release(texture);texture=NULL;
    CHECK(w.used>1);
    w.limit=w.used-1;w.used=0;
    CHECK(exr_pdf_image_load_preview(file,id,file,resources(file),0,matrix,1,&texture,&w,NULL,&error)==EXR_LIMIT);
    CHECK(!texture);
  }
  exr_pdf_close(file);
}
static void stencil_samples(void) {
  enum { W=23,H=131,ROW=(W+7)/8 };
  unsigned char src[ROW*H];
  for(unsigned y=0;y<H;y++) {
    src[y*ROW]=(unsigned char)(y&1 ? 255 : 0);
    src[y*ROW+1]=(unsigned char)(y*53);
    src[y*ROW+2]=(unsigned char)(y*31+1);
  }
  sample_begin();
  sample_object(1,"<< /Type /Catalog /Resources << /XObject << /Pos 2 0 R /Neg 3 0 R >> >> >>");
  for(unsigned i=0;i<2;i++) {
    char dict[200];
    snprintf(dict,sizeof(dict),"/Subtype /Image /Width %d /Height %d /ImageMask true /Decode %s",
      W,H,i ? "[1 0]" : "[0 1]");
    sample_binary_stream(2+i,dict,src,sizeof(src));
  }
  sample_end();
  exr_pdf_file *file=NULL;
  OK(exr_pdf_open(sample_pdf,sample_length,&file,&error));
  exr_pdf_image_cache_limits(file,0,0);
  for(unsigned invert=0;invert<2;invert++) {
    uint32_t id=image(file,invert ? "Neg" : "Pos"),res=resources(file);
    int interp=0;exr_bitmap b={0};exr_raster_work work={0};
    OK(exr_pdf_image_decode(file,id,res,0x71aa4380,&b,&interp,&work,NULL,&error));
    CHECK(b.width==W && b.height==H && b.channels==4 && work.used>=W*H);
    for(unsigned y=0;y<H;y++) for(unsigned x=0;x<W;x++) {
      unsigned code=(src[y*ROW+x/8]>>(7-x%8))&1u;
      pixel(&b,x,y,113,170,67,(code^invert) ? 0 : 255);
    }
    free(b.pixels);
    work.limit=work.used-1;work.used=0;
    CHECK(exr_pdf_image_decode(file,id,res,0x71aa4380,&b,&interp,&work,NULL,&error)==EXR_LIMIT && !b.pixels);
    exr_control c={.context=&work,.cancelled=cancel_after_image_work};
    work=(exr_raster_work){0};
    CHECK(exr_pdf_image_decode(file,id,res,0x71aa4380,&b,&interp,&work,&c,&error)==EXR_CANCELLED && !b.pixels);
  }
  exr_pdf_close(file);
}
/* A reused stencil allocation must be wholly overwritten, even in rows
   with odd widths and pixels whose output alpha is zero. */
static void stencil_buffers(void) {
  enum { W=2007,H=72,ROW=(W+7)/8,SIZE=W*H*4 };
  unsigned char src[ROW*H];
  for(unsigned y=0;y<H;y++) for(unsigned x=0;x<ROW;x++)
    src[y*ROW+x]=(unsigned char)(x*37u+(y%8u)*91u);
  src[55*ROW+ROW-1]^=2;
  sample_begin();
  sample_object(1,"<< /Type /Catalog /Resources << /XObject << /Pos 2 0 R /Neg 3 0 R >> >> >>");
  for(unsigned i=0;i<2;i++) {
    char dict[128];
    snprintf(dict,sizeof(dict),"/Subtype /Image /Width %d /Height %d /ImageMask true /Decode %s",
             W,H,i ? "[1 0]" : "[0 1]");
    sample_binary_stream(2+i,dict,src,sizeof(src));
  }
  sample_end();
  exr_pdf_file *file=NULL;
  OK(exr_pdf_open(sample_pdf,sample_length,&file,&error));
  exr_buffer_pool *pool=exr_pdf_buffer_pool(file);
  uint32_t res=resources(file),pos=image(file,"Pos"),neg=image(file,"Neg");
  exr_vector_texture *a=NULL,*b=NULL;
  double matrix[6]={480,0,0,20,3.5,6.5};
  exr_raster_work work={0};
  /* Keep a live consumer across two releases of a second texture. */
  OK(exr_pdf_image_load_preview(file,pos,file,res,0xe14132ff,matrix,1,&a,&work,NULL,&error));
  CHECK(work.used==W*H && a->bitmap.stride==W*4);
  for(unsigned invert=0;invert<2;invert++) {
    uint32_t paint=invert ? 0x5ca13e6b : 0x8273abff;
    work=(exr_raster_work){.limit=W*H};
    OK(exr_pdf_image_load_preview(file,invert ? neg : pos,file,res,paint,matrix,1,&b,&work,NULL,&error));
    CHECK(work.used==W*H && a!=b && a->bitmap.pixels!=b->bitmap.pixels);
    CHECK(b->bitmap.width==W && b->bitmap.height==H && b->bitmap.stride==W*4 && b->bitmap.channels==4);
    for(unsigned y=0;y<H;y++) for(unsigned x=0;x<W;x++) {
      unsigned code=(src[y*ROW+x/8]>>(7-x%8))&1u;
      const unsigned char *p=b->bitmap.pixels+y*b->bitmap.stride+x*4;
      CHECK(p[0]==(paint>>24) && p[1]==((paint>>16)&255) && p[2]==((paint>>8)&255));
      CHECK(p[3]==((code^invert) ? 0 : 255));
    }
    exr_pdf_image_release_painted(file,b); b=NULL;
    CHECK(pool->bytes==(pool->disabled ? 0 : SIZE));
  }
  CHECK(pool->disabled || (pool->reuses==1 && pool->allocations==2));
  work=(exr_raster_work){.limit=W*H-1};
  CHECK(exr_pdf_image_load_preview(file,neg,file,res,0,matrix,1,&b,&work,NULL,&error)==EXR_LIMIT && !b);
  CHECK(work.used==(H-1)*W && pool->bytes==0);
  work=(exr_raster_work){0};
  exr_control ctl={.context=&work,.cancelled=cancel_after_image_work};
  CHECK(exr_pdf_image_load_preview(file,pos,file,res,0,matrix,1,&b,&work,&ctl,&error)==EXR_CANCELLED && !b);
  CHECK(work.used==64*W);
  OK(exr_pdf_image_load_preview(file,pos,file,res,0,matrix,1,&b,NULL,NULL,&error));
  exr_pdf_image_release_painted(file,b);
  exr_pdf_operation_end(file);
  CHECK(!pool->bytes && !pool->reuses);
  exr_pdf_close(file);
  CHECK(!memcmp(a->bitmap.pixels,"\xe1\x41\x32\xff",4));
  exr_pdf_image_release(a);
}
/* A tiled stencil must keep its RGB even beneath zero alpha. A
   different paint, a callback and a short budget cannot use a stale
   result. A live consumer can also outlast cache replacement. */
static void stencil_preview(void) {
  sample_begin();
  sample_object(1,"<< /Type /Catalog /Resources << /XObject << /Tile 2 0 R /Gray 3 0 R /Large 4 0 R >> >> >>");
  const unsigned char src[]={0x80,0, 0x55,0, 0xff,0x80};
  sample_binary_stream(2,"/Subtype /Image /Width 9 /Height 3 /ImageMask true /Decode [1 0]",src,sizeof(src));
  sample_binary_stream(3,"/Subtype /Image /Width 2 /Height 3 /ColorSpace /DeviceGray /BitsPerComponent 8",src,sizeof(src));
  unsigned char pattern[512];
  memset(pattern,0x5a,sizeof(pattern));
  sample_binary_stream(4,"/Subtype /Image /Width 64 /Height 64 /ImageMask true",pattern,sizeof(pattern));
  sample_end();
  exr_pdf_file *file=NULL;
  OK(exr_pdf_open(sample_pdf,sample_length,&file,&error));
  uint32_t id=image(file,"Tile"),res=resources(file),gray=image(file,"Gray");
  double matrix[6]={3,0,0,2,4.25,5.125};
  exr_pdf_image_cache_limits(file,4096,1);
  exr_raster_work first={0},again={0};
  exr_vector_texture *a=NULL,*b=NULL,*c=NULL;
  const uint32_t red=0xb4102080,blue=0x2536eaff;
  OK(exr_pdf_image_load_preview(file,id,file,res,red,matrix,1,&a,&first,NULL,&error));
  CHECK(first.used==27);
  matrix[4]+=7.125;
  OK(exr_pdf_image_load_preview(file,id,file,res,red,matrix,1,&b,&again,NULL,&error));
  CHECK(again.used==first.used && b->bitmap.width==9 && b->bitmap.height==3);
  CHECK(!memcmp(a->bitmap.pixels,b->bitmap.pixels,9*3*4));
  uint32_t stream;
  OK(exr_pdf_resolve(file,id,&stream,&error));
  size_t before=exr_pdf_ready_image_work(file,stream,NULL);
  again=(exr_raster_work){0};
  matrix[0]=9;matrix[1]=.25;
  OK(exr_pdf_image_load_preview(file,id,file,res,red,matrix,1,&c,&again,NULL,&error));
  CHECK(c==b && again.used==first.used && exr_pdf_ready_image_work(file,stream,NULL)>before);
  exr_pdf_image_release(c);
  exr_pdf_image_release(b);
  again=(exr_raster_work){.limit=first.used-1};
  CHECK(exr_pdf_image_load_preview(file,id,file,res,red,matrix,1,&b,&again,NULL,&error)==EXR_LIMIT);
  CHECK(!b && again.used==18);
  again=(exr_raster_work){0};
  exr_control ctl={.context=&again,.cancelled=cancel_after_image_work};
  CHECK(exr_pdf_image_load_preview(file,id,file,res,red,matrix,1,&b,&again,&ctl,&error)==EXR_CANCELLED);
  CHECK(!b && again.used==first.used);
  OK(exr_pdf_image_load_preview(file,id,file,res,blue,matrix,1,&b,NULL,NULL,&error));
  pixel(&b->bitmap,0,0,37,54,234,255);pixel(&b->bitmap,1,0,37,54,234,0);
  pixel(&a->bitmap,0,0,180,16,32,255);pixel(&a->bitmap,1,0,180,16,32,0);
  exr_pdf_image_release(a);exr_pdf_image_release(b);
  OK(exr_pdf_image_load_preview(file,gray,file,res,0,matrix,1,&a,NULL,NULL,&error));
  OK(exr_pdf_image_load_preview(file,id,file,res,red,matrix,1,&b,NULL,NULL,&error));
  OK(exr_pdf_image_load_preview(file,gray,file,res,0,matrix,1,&c,NULL,NULL,&error));
  CHECK(a==c);
  exr_pdf_image_cache_stats stats;
  exr_pdf_image_cache_report(file,&stats);
  CHECK(stats.entries==1 && stats.bytes<=4096);
  exr_pdf_image_cache_limits(file,0,0);
  exr_pdf_image_cache_report(file,&stats);CHECK(!stats.entries && !stats.bytes);
  pixel(&b->bitmap,0,0,180,16,32,255);
  exr_pdf_image_release(a);exr_pdf_image_release(b);exr_pdf_image_release(c);
  /* A 64x64 stencil is never scan-filtered. Even when the preview
     grid changes, the cached and cold textures must agree. */
  uint32_t large=image(file,"Large");
  matrix[0]=64;matrix[1]=0;matrix[3]=64;
  exr_pdf_image_cache_limits(file,65536,3);
  OK(exr_pdf_image_load_preview(file,large,file,res,red,matrix,1,&a,NULL,NULL,&error));
  OK(exr_pdf_image_load_preview(file,large,file,res,red,matrix,1,&b,NULL,NULL,&error));
  exr_pdf_image_cache_report(file,&stats);
  CHECK(stats.entries==1);
  size_t capacity=stats.bytes;
  matrix[0]=8;matrix[3]=8;
  OK(exr_pdf_image_load_preview(file,large,file,res,red,matrix,1,&c,NULL,NULL,&error));
  CHECK(c==b && c->bitmap.width==64 && c->bitmap.height==64);
  exr_pdf_image_release(c);
  exr_pdf_image_cache_limits(file,0,0);
  OK(exr_pdf_image_load_preview(file,large,file,res,red,matrix,1,&c,NULL,NULL,&error));
  CHECK(c->bitmap.width==64 && c->bitmap.height==64 && !memcmp(b->bitmap.pixels,c->bitmap.pixels,64*64*4));
  exr_pdf_image_release(a);exr_pdf_image_release(b);exr_pdf_image_release(c);
  /* The large stencil fits by itself, but cannot displace an ordinary
     image. A previously cached tile should survive that failed insert. */
  exr_pdf_image_cache_limits(file,capacity,3);
  OK(exr_pdf_image_load_preview(file,gray,file,res,red,matrix,1,&a,NULL,NULL,&error));
  OK(exr_pdf_image_load_preview(file,id,file,res,red,matrix,1,&b,NULL,NULL,&error));
  OK(exr_pdf_image_load_preview(file,large,file,res,red,matrix,1,&c,NULL,NULL,&error));
  exr_pdf_image_release(c);
  OK(exr_pdf_image_load_preview(file,id,file,res,red,matrix,1,&c,NULL,NULL,&error));
  exr_pdf_image_cache_report(file,&stats);
  CHECK(c==b && stats.entries==2 && stats.bytes<=capacity);
  exr_pdf_operation_end(file);
  CHECK(exr_pdf_ready_image_work(file,stream,NULL)==SIZE_MAX);
  exr_pdf_image_release(a);exr_pdf_image_release(b);exr_pdf_image_release(c);
  exr_pdf_close(file);
}
static void large_fax_preview(void) {
  /* Eight thousand white rows, each a single G4 vertical-zero code.
     This source must never become a full 320 MiB RGBA allocation. */
  unsigned char fax[1024];memset(fax,255,sizeof(fax));
  sample_begin();
  sample_object(1,"<< /Type /Catalog /Resources << /XObject << /A 2 0 R /B 3 0 R /C 4 0 R /D 5 0 R >> >> >>");
  sample_binary_stream(2,"/Subtype /Image /Width 10240 /Height 8192 /BitsPerComponent 1 "
    "/ColorSpace /DeviceGray /Decode [1 0] /Filter /CCITTFaxDecode "
    "/DecodeParms << /K -1 /Columns 10240 /Rows 8192 /EndOfBlock false >>",fax,sizeof(fax));
  sample_binary_stream(3,"/Subtype /Image /Width 8 /Height 1 /BitsPerComponent 1 "
    "/ColorSpace /DeviceGray /Filter /CCITTFaxDecode",fax,1);
  sample_binary_stream(4,"/Subtype /Image /Width 10240 /Height 8192 /BitsPerComponent 1 "
    "/ColorSpace /DeviceGray /Filter [/CCITTFaxDecode] "
    "/DecodeParms [<< /K -1 /Columns 10240 /Rows 8192 /EndOfBlock false >>]",fax,sizeof(fax));
  sample_binary_stream(5,"/Subtype /Image /Width 10240 /Height 8192 /BitsPerComponent 1 "
    "/ColorSpace /DeviceGray /Filter /FlateDecode",fax,1);
  sample_end();
  exr_pdf_file *file=NULL;exr_vector_texture *texture=NULL;
  OK(exr_pdf_open(sample_pdf,sample_length,&file,&error));
  exr_pdf_image_cache_limits(file,0,0);
  uint32_t id=image(file,"A"),res=resources(file);
  double m[6]={0,2048,-1280,0,.1,0};
  CHECK(exr_pdf_image_use_preview(file,id,m));
  CHECK(!exr_pdf_image_use_preview(file,image(file,"B"),m));
  CHECK(exr_pdf_image_use_preview(file,image(file,"C"),m));
  CHECK(!exr_pdf_image_use_preview(file,image(file,"D"),m));
  m[1]=2049;
  CHECK(!exr_pdf_image_use_preview(file,id,m));
  m[1]=2048;
  CHECK(exr_pdf_image_load_inks(file,id,file,res,0,1,&texture,NULL,NULL,NULL,&error)==EXR_LIMIT && !texture);
  exr_raster_work w={0};
  OK(exr_pdf_image_load_preview(file,id,file,res,0,m,1,&texture,&w,NULL,&error));
  CHECK(texture->bitmap.width==2048 && texture->bitmap.height==1280 && m[4]==0);
  pixel(&texture->bitmap,0,0,0,0,0,255);
  pixel(&texture->bitmap,2047,1279,0,0,0,255);
  exr_pdf_image_release(texture);texture=NULL;
  CHECK(w.used>1);
  w.limit=w.used-1;w.used=0;
  CHECK(exr_pdf_image_load_preview(file,id,file,res,0,m,1,&texture,&w,NULL,&error)==EXR_LIMIT && !texture);
  w.limit=w.used=0;
  OK(exr_pdf_image_load_preview(file,image(file,"C"),file,res,0,m,1,&texture,&w,NULL,&error));
  pixel(&texture->bitmap,2047,1279,255,255,255,255);
  exr_pdf_image_release(texture);texture=NULL;
  w.used=0;
  exr_control ctl={.context=&w,.cancelled=cancel_after_image_work};
  CHECK(exr_pdf_image_load_preview(file,id,file,res,0,m,1,&texture,&w,&ctl,&error)==EXR_CANCELLED && !texture);
  exr_pdf_close(file);
}
static void packed_scan_preview(void) {
  /* One Group 4 vertical-zero code per white row. The source is large
     enough to overflow a 32-bit area times 255. */
  char rows[421]; exr_pdf_file *file=NULL; exr_vector_texture *texture=NULL;
  double matrix[6]={10,0,0,10,0,0};
  memset(rows,255,sizeof(rows)-1); rows[sizeof(rows)-1]=0;
  sample_begin();
  sample_object(1,"<< /Type /Catalog /Resources << /XObject << /I 2 0 R /S 3 0 R /P 4 0 R /M 5 0 R /F 6 0 R >> >> >>");
  /* Flate stream containing 638 zero bytes for each of 3360 rows. */
  unsigned char zeros[2100]={120,218,237,193,1,13,0,0,0,194,160,247,79,109,15,7,20};
  zeros[2093]=192; zeros[2094]=167; zeros[2095]=1; zeros[2096]=183; zeros[2097]=160; zeros[2099]=1;
  sample_binary_stream(6,"/Subtype /Image /Width 5104 /Height 3360 /BitsPerComponent 1 "
    "/ColorSpace /DeviceGray /Filter [/FlateDecode]",zeros,sizeof(zeros));
  sample_stream(5,"/Type /XObject /Subtype /Image /Width 1 /Height 1 /BitsPerComponent 8 "
    "/ColorSpace /DeviceGray /Mask 3 0 R","A");
  sample_stream(2,"/Type /XObject /Subtype /Image /Width 5100 /Height 3360 /BitsPerComponent 1 "
    "/ColorSpace /DeviceGray /Filter /CCITTFaxDecode /DecodeParms << /K -1 /Columns 5100 /Rows 3360 /EndOfBlock false >>",rows);
  sample_stream(3,"/Type /XObject /Subtype /Image /Width 5100 /Height 3360 /ImageMask true /Decode [1 0] "
    "/Filter /CCITTFaxDecode /DecodeParms << /K -1 /Columns 5100 /Rows 3360 /EndOfBlock false >>",rows);
  sample_stream(4,"/Type /XObject /Subtype /Image /Width 5100 /Height 3360 /BitsPerComponent 1 "
    "/ColorSpace [/Indexed /DeviceRGB 1 <FF000000FF00>] /Filter /CCITTFaxDecode "
    "/DecodeParms << /K -1 /Columns 5100 /Rows 3360 /EndOfBlock false >>",rows);
  sample_end();
  OK(exr_pdf_open(sample_pdf,sample_length,&file,&error));
  OK(exr_pdf_image_load_preview(file,image(file,"I"),file,resources(file),0,matrix,1,&texture,NULL,NULL,&error));
  CHECK(texture->bitmap.width==10 && texture->bitmap.height==10);
  pixel(&texture->bitmap,9,9,255,255,255,255);
  exr_pdf_image_release(texture);
  OK(exr_pdf_image_load_preview(file,image(file,"F"),file,resources(file),0,matrix,1,&texture,NULL,NULL,&error));
  CHECK(texture->bitmap.width==10 && texture->bitmap.height==10);
  pixel(&texture->bitmap,9,9,0,0,0,255);
  exr_pdf_image_release(texture);
  OK(exr_pdf_image_load_preview(file,image(file,"S"),file,resources(file),0x123456ff,matrix,1,&texture,NULL,NULL,&error));
  pixel(&texture->bitmap,0,0,18,52,86,255);
  exr_pdf_image_release(texture);
  OK(exr_pdf_image_load_preview(file,image(file,"P"),file,resources(file),0,matrix,1,&texture,NULL,NULL,&error));
  pixel(&texture->bitmap,9,9,0,255,0,255);
  exr_pdf_image_release(texture);
  for(unsigned i=0;i<2;i++) {
    matrix[0]=10.3+i; matrix[4]=.1;
    OK(exr_pdf_image_load_preview(file,image(file,"M"),file,resources(file),0,matrix,1,&texture,NULL,NULL,&error));
    CHECK(matrix[0]==10+i && matrix[4]==0 && texture->bitmap.width==1);
    CHECK(texture->mask && texture->mask_mode==2 && texture->mask->bitmap.width==10+i);
    pixel(&texture->mask->bitmap,9+i,9,255,255,255,255);
    if(!i) exr_pdf_image_release(texture);
  }
  exr_pdf_image_release(texture);
  double tilted[6]={10,.25,-.25,10,.1,-.1},original[6];
  memcpy(original,tilted,sizeof(tilted));
  OK(exr_pdf_image_load_preview(file,image(file,"M"),file,resources(file),0,tilted,1,&texture,NULL,NULL,&error));
  CHECK(!memcmp(original,tilted,sizeof(tilted)) && texture->mask && texture->mask->bitmap.width==10);
  pixel(&texture->mask->bitmap,0,0,255,255,255,255);
  exr_pdf_image_release(texture); exr_pdf_close(file);
}

static void duplicate_masked_preview(void) {
  static const unsigned char rgb[]={120,156,115,116,114,6,0,1,141,0,199};
  static const unsigned char gray[]={120,156,115,0,0,0,65,0,65};
  static const unsigned char other[]={120,156,83,0,0,0,33,0,33};
  const char *mask="/Subtype /Image /Width 1 /Height 1 /BitsPerComponent 8 /ColorSpace /DeviceGray /Filter /FlateDecode";
  exr_pdf_file *file=NULL; exr_vector_texture *textures[4]={0};
  const char *names[]={"A","B","C","D"};
  sample_begin();
  sample_object(1,"<< /Type /Catalog /Resources << /XObject << /A 2 0 R /B 3 0 R /C 4 0 R /D 5 0 R >> >> >>");
  for(unsigned i=0;i<4;i++) {
    char dict[200];
    snprintf(dict,sizeof(dict),"/Subtype /Image /Width 1 /Height 1 /BitsPerComponent 8 "
      "/ColorSpace /DeviceRGB /Filter /FlateDecode /Interpolate %s /SMask %u 0 R",i==3 ? "true" : "false",6+i);
    sample_binary_stream(2+i,dict,rgb,sizeof(rgb));
    sample_binary_stream(6+i,mask,i==2 ? other : gray,sizeof(gray));
  }
  sample_end(); OK(exr_pdf_open(sample_pdf,sample_length,&file,&error));
  for(unsigned i=0;i<4;i++) {
    double matrix[6]={1,0,0,1,0,0};
    OK(exr_pdf_image_load_preview(file,image(file,names[i]),file,resources(file),0,matrix,1,textures+i,NULL,NULL,&error));
    CHECK(textures[i]->mask && textures[i]->mask->bitmap.pixels[0]==(i==2 ? 32 : 64));
  }
  CHECK(textures[0]==textures[1] && textures[0]!=textures[2] && textures[0]!=textures[3]);
  for(unsigned i=0;i<4;i++) exr_pdf_image_release(textures[i]);
  exr_pdf_close(file);
}
static int stop_in_glyph(void *data) { return ++*(int *)data==4; }
/* A fully covered clip with no solid bounds forces the normal pixel
   loop. Repeated draws cross from clear pixels to overlapping glyphs. */
static void glyph_rows(void) {
  exr_canvas *fast=NULL,*ref=NULL;
  exr_canvas_config config={.width=8,.height=8,.background=0xffffffff};
  OK(exr_canvas_create(&config,&fast,&error));
  OK(exr_canvas_create(&config,&ref,&error));
  unsigned char image[13*19+1],lut[256],white[9*8];
  exr_clip_mask all={.bitmap={8,8,9,white,1}};
  memset(white,255,sizeof(white));ref->clip=&all;
  for(unsigned i=0;i<sizeof(image);i++) image[i]=i%5 ? (unsigned char)(37*i) : 0;
  for(unsigned i=0;i<256;i++) lut[i]=(unsigned char)(i%11 ? 17*i : 0);
  for(unsigned trial=0;trial<768;trial++) {
    exr_bitmap mask={1+trial%13,1+(trial/13)%13,19,image+1,1};
    unsigned type=(trial/5)%6;
    uint32_t color=trial%4==1 ? 0x035ba2ffu : trial%4==2 ? 0x1937a289u : 255u;
    int x=(int)(trial%7)-3,y=(int)((trial/7)%7)-2;
    fast->opaque_background=ref->opaque_background=(trial>>1)&1;
    for(int j=0;j<8;j++) for(int i=0;i<8;i++) {
      unsigned char *p=fast->bitmap.pixels+j*fast->bitmap.stride+4*i;
      for(unsigned k=0;k<4;k++) p[k]=(unsigned char)(trial+17*k+31*i+53*j);
      if(type<2) memset(p,type ? 255 : 0,4);
      else if(type<4) p[3]=type==2 ? 0 : 255;
      else if(i!=4) memset(p,type==4 ? 255 : 0,4);
    }
    size_t size=fast->bitmap.stride*8;
    memcpy(ref->bitmap.pixels,fast->bitmap.pixels,size);
    lut[0]=trial%17 ? 0 : 99;
    for(int repeat=0;repeat<2;repeat++) {
      const unsigned char *curve=trial%3 ? lut : NULL;
      OK(exr_canvas_glyph_mask(fast,&mask,x+repeat,y,color,curve,&error));
      OK(exr_canvas_glyph_mask(ref,&mask,x+repeat,y,color,curve,&error));
      CHECK(fast->work.used==ref->work.used && !memcmp(fast->bitmap.pixels,ref->bitmap.pixels,size));
    }
  }
  exr_bitmap mask={8,8,19,image+1,1};
  int a=0,b=0;
  fast->control=(exr_control){.cancelled=stop_in_glyph,.context=&a};
  ref->control=(exr_control){.cancelled=stop_in_glyph,.context=&b};
  CHECK(exr_canvas_glyph_mask(fast,&mask,0,0,255,NULL,&error)==EXR_CANCELLED);
  CHECK(exr_canvas_glyph_mask(ref,&mask,0,0,255,NULL,&error)==EXR_CANCELLED);
  CHECK(a==4 && b==4 && fast->work.used==ref->work.used &&
        !memcmp(fast->bitmap.pixels,ref->bitmap.pixels,fast->bitmap.stride*8));
  ref->clip=NULL;exr_canvas_free(ref);exr_canvas_free(fast);
}
#ifdef EXR_ENABLE_ICC
static int count_rgb_checks(void *context) {
  ++*(unsigned *)context;return 0;
}
static void rgb_matrix_bytes(void) {
  /* A tabulated input curve and a tiny primary shift make a few
     channel levels depend on their neighbors at byte precision. */
  cmsCIExyY white={.3127,.329,1};
  cmsCIExyYTRIPLE primaries={{.64,.33,1},{.30008,.60,1},{.15,.06,1}};
  cmsHPROFILE reference=cmsCreate_sRGBProfile();
  CHECK(reference);
  cmsToneCurve *red=cmsReadTag(reference,cmsSigRedTRCTag);
  CHECK(red);
  cmsUInt16Number table[1024];
  for(unsigned i=0;i<1024;i++) table[i]=cmsEvalToneCurve16(red,(cmsUInt16Number)((65535u*i+511)/1023));
  cmsCloseProfile(reference);
  cmsToneCurve *curve=cmsBuildTabulatedToneCurve16(NULL,1024,table);
  cmsToneCurve *curves[3]={curve,curve,curve};
  CHECK(curve);
  cmsHPROFILE profile=cmsCreateRGBProfile(&white,&primaries,curves);
  cmsFreeToneCurve(curve);
  cmsUInt32Number length=0;
  CHECK(profile && cmsSaveProfileToMem(profile,NULL,&length) && length);
  unsigned char *data=malloc(length),*samples=malloc(256*256*3);
  CHECK(data && samples && cmsSaveProfileToMem(profile,data,&length));
  cmsCloseProfile(profile);
  for(unsigned y=0;y<256;y++) for(unsigned x=0;x<256;x++) {
    unsigned char *p=samples+(y*256+x)*3;
    p[0]=(unsigned char)x;p[1]=(unsigned char)y;p[2]=(unsigned char)(x^y);
  }
  sample_begin();
  sample_object(1,"<< /Type /Catalog /Resources << /XObject << /Grid 2 0 R /Ordinary 3 0 R >> >> >>");
  sample_binary_stream(2,"/Subtype /Image /Width 256 /Height 256 /BitsPerComponent 8 "
    "/ColorSpace [/ICCBased 4 0 R]",samples,256*256*3);
  sample_binary_stream(3,"/Subtype /Image /Width 256 /Height 256 /BitsPerComponent 8 "
    "/ColorSpace [/ICCBased 4 0 R] /Mask [0 0 0 0 1 1]",samples,256*256*3);
  sample_binary_stream(4,"/N 3",data,length);
  sample_end();free(data);free(samples);
  exr_pdf_file *file=NULL;
  OK(exr_pdf_open(sample_pdf,sample_length,&file,&error));
  exr_pdf_image_cache_limits(file,0,0);
  uint32_t id=image(file,"Grid"),res=resources(file),obj;
  OK(exr_pdf_resolve(file,id,&obj,&error));
  uint32_t space=exr_pdf_get(file,obj,"ColorSpace");
  exr_pdf_colorspace *cs=NULL;
  OK(exr_pdf_colorspace_open_image(file,space,file,res,1,NULL,&cs,&error));
  double decode[]={0,1,0,1,0,1};
  exr_rgb8_levels levels;
  CHECK(exr_pdf_colorspace_rgb8_levels(cs,decode,1,&levels));
  unsigned trusted=0;
  for(unsigned i=0;i<3;i++) for(unsigned k=0;k<256;k++) trusted+=levels.byte[i][k]<256;
  CHECK(trusted>=3*192 && trusted<3*256);
  decode[0]=1;decode[1]=0;
  CHECK(!exr_pdf_colorspace_rgb8_levels(cs,decode,1,&levels));
  exr_pdf_colorspace_free(cs);
  exr_bitmap a={0},b={0},c={0};int interp=0;
  exr_raster_work fast={0},ordinary={0},scalar={0};
  unsigned calls=0;
  exr_control control={.context=&calls,.cancelled=count_rgb_checks};
  OK(exr_pdf_image_decode(file,id,res,0,&a,&interp,&fast,NULL,&error));
  OK(exr_pdf_image_decode(file,id,res,0,&b,&interp,&ordinary,&control,&error));
  OK(exr_pdf_image_decode(file,image(file,"Ordinary"),res,0,&c,&interp,&scalar,NULL,&error));
  CHECK(a.width==256 && b.width==256 && c.width==256 && a.height==256 && b.height==256 && c.height==256);
  CHECK(calls && fast.used==ordinary.used && fast.used>0);
  for(unsigned y=0;y<256;y++) {
    CHECK(!memcmp(a.pixels+y*a.stride,b.pixels+y*b.stride,256*4));
    CHECK(!memcmp(a.pixels+y*a.stride,c.pixels+y*c.stride,256*4));
  }
  free(a.pixels);free(b.pixels);free(c.pixels);
  fast.limit=fast.used-1;fast.used=0;
  CHECK(exr_pdf_image_decode(file,id,res,0,&a,&interp,&fast,NULL,&error)==EXR_LIMIT && !a.pixels);
  exr_pdf_close(file);
}
/* The color key is absent from the samples. It disables batching and
   provides an independent scalar reference for the repeated rows. */
static void repeated_icc_rows(unsigned n) {
  enum { W=193,H=12 };
  cmsUInt32Number length=0;
  cmsToneCurve *gamma=cmsBuildGamma(NULL,2);
  CHECK(gamma);
  cmsHPROFILE profile=n==1 ? cmsCreateGrayProfile(cmsD50_xyY(),gamma) : cmsCreate_sRGBProfile();
  cmsFreeToneCurve(gamma);
  CHECK(profile && cmsSaveProfileToMem(profile,NULL,&length) && length);
  unsigned char *data=malloc(length),samples[W*H*3];
  CHECK(data && cmsSaveProfileToMem(profile,data,&length));
  cmsCloseProfile(profile);
  for(unsigned y=0;y<H;y++) for(unsigned x=0;x<W;x++) {
    /* Repeat whole rows, then change a boundary within a long run.
       Include key zero, a full batch of pending misses and an odd tail. */
    unsigned v=y<4 ? (x<95 ? 0 : 255) : y<7 ? (x<96 ? 0 : 255) : x%127;
    unsigned char *p=samples+n*(y*W+x);
    p[0]=(unsigned char)v;
    if(n==3) {
      p[1]=(unsigned char)(v*13);p[2]=(unsigned char)(v*71);
      if(y>=7 && y<10) {
        /* Hit runs start after five or eight pixels. Vary only the last
           byte of a block and then only green at the very end of a row. */
        if(x<(y==9 ? 8u : 5u)) memcpy(p,samples+3*95,3);
        else memset(p,0,3);
        if(y==8 && x==45) p[2]=1;
        if(y==9 && x==W-1) p[1]=1;
      }
      /* Keys 0 and 610 share a primary bucket in the small table. */
      if(y>=10 && x<80) { p[0]=0;p[1]=x&1 ? 2 : 0;p[2]=x&1 ? 98 : 0; }
    }
  }
  char dict[256];
  sample_begin();
  sample_object(1,"<< /Type /Catalog /Resources << /XObject << /Batch 2 0 R /Scalar 3 0 R >> >> >>");
  for(unsigned i=0;i<2;i++) {
    snprintf(dict,sizeof(dict),"/Subtype /Image /Width %d /Height %d /BitsPerComponent 8 "
      "/ColorSpace [/ICCBased 4 0 R] /Decode %s %s",W,H,n==1 ? "[1 0]" : "[1 0 0 1 1 0]",
      !i ? "" : n==1 ? "/Mask [201 201]" : "/Mask [201 201 201 201 201 201]");
    sample_binary_stream(2+i,dict,samples,W*H*n);
  }
  sample_binary_stream(4,n==1 ? "/N 1" : "/N 3",data,length);
  sample_end();free(data);
  exr_pdf_file *file=NULL;
  OK(exr_pdf_open(sample_pdf,sample_length,&file,&error));
  exr_pdf_image_cache_limits(file,0,0);
  exr_bitmap a={0},b={0};int interp=0;
  exr_raster_work fast={0},slow={0};
  uint32_t id=image(file,"Batch"),res=resources(file);
  OK(exr_pdf_image_decode(file,id,res,0,&a,&interp,&fast,NULL,&error));
  OK(exr_pdf_image_decode(file,image(file,"Scalar"),res,0,&b,&interp,&slow,NULL,&error));
  CHECK(a.width==W && b.width==W && a.height==H && b.height==H && a.channels==4 && b.channels==4);
  CHECK(fast.used>=W*H*n && fast.used<slow.used);
  for(unsigned y=0;y<H;y++) CHECK(!memcmp(a.pixels+y*a.stride,b.pixels+y*b.stride,W*4));
  free(a.pixels);free(b.pixels);
  exr_raster_work limit={.limit=fast.used-1};
  CHECK(exr_pdf_image_decode(file,id,res,0,&a,&interp,&limit,NULL,&error)==EXR_LIMIT && !a.pixels);
  limit=(exr_raster_work){.limit=fast.used};
  OK(exr_pdf_image_decode(file,id,res,0,&a,&interp,&limit,NULL,&error));
  CHECK(limit.used==fast.used);
  free(a.pixels);exr_pdf_close(file);
}
static size_t test_cmyk_primary(uint32_t key) {
  return (size_t)(((uint64_t)key*UINT64_C(0x9E3779B97F4A7C15))>>54);
}
static int stop_after_cmyk_checks(void *context) {
  return ++*(unsigned *)context>=20;
}
/* Cycle 64 keys that share one primary bucket across a 256x256 DeviceCMYK
   image so repeated primary misses exercise the secondary table, including
   boundary keys 0x00000000 and 0xFFFFFFFF and a reversed Decode array. */
static void cmyk_secondary_cache(void) {
  enum { W=256,H=256 };
  uint32_t colliding[64];
  unsigned found=0;
  size_t target=test_cmyk_primary(0);
  colliding[found++]=0;
  for(uint32_t step=0;found<64 && step<256;step++) {
    uint32_t base=step*0x070B0000u;
    for(uint32_t lo=0;lo<65536u;lo++) {
      uint32_t k=base|lo;
      if(k && test_cmyk_primary(k)==target) {
        colliding[found++]=k;
        break;
      }
    }
  }
  CHECK(found==64);
  unsigned char *samples=malloc((size_t)W*H*4);
  CHECK(samples);
  for(unsigned y=0;y<H;y++) for(unsigned x=0;x<W;x++) {
    uint32_t k=y<H-2 ? colliding[x&63] :
      y==H-2 ? (x<128 ? 0xffffffffu : 0u) :
      ((x&1) ? 0xffffffffu : colliding[x&63]);
    unsigned char *p=samples+((size_t)y*W+x)*4;
    p[0]=(unsigned char)(k>>24);p[1]=(unsigned char)(k>>16);
    p[2]=(unsigned char)(k>>8);p[3]=(unsigned char)k;
  }
  unsigned char first0[4]={0};
  for(unsigned rev=0;rev<2;rev++) {
    sample_begin();
    sample_object(1,"<< /Type /Catalog /Resources << /XObject << /CMYK 2 0 R >> >> >>");
    sample_binary_stream(2,rev
      ? "/Subtype /Image /Width 256 /Height 256 /BitsPerComponent 8 /ColorSpace /DeviceCMYK /Decode [1 0 0 1 1 0 0 1]"
      : "/Subtype /Image /Width 256 /Height 256 /BitsPerComponent 8 /ColorSpace /DeviceCMYK",
      samples,(size_t)W*H*4);
    sample_end();
    exr_pdf_file *file=NULL;
    OK(exr_pdf_open(sample_pdf,sample_length,&file,&error));
    exr_pdf_image_cache_limits(file,0,0);
    uint32_t id=image(file,"CMYK"),res=resources(file);
    exr_vector_texture *batch=NULL,*scalar=NULL;
    exr_bitmap inks={0};
    exr_raster_work fast={0},slow={0};
    unsigned calls=0;
    exr_control control={.context=&calls,.cancelled=count_rgb_checks};
    OK(exr_pdf_image_load_from(file,id,file,res,0,1,&batch,&fast,&control,&error));
    OK(exr_pdf_image_load_inks(file,id,file,res,0,1,&scalar,&inks,&slow,NULL,&error));
    CHECK(batch && scalar && inks.pixels);
    CHECK(batch->bitmap.width==W && batch->bitmap.height==H &&
          scalar->bitmap.width==W && scalar->bitmap.height==H);
    CHECK(fast.used>=(size_t)W*H*4 && fast.used<slow.used);
    CHECK(calls>=(H-1)*(W/EXR_PDF_COLOR_BATCH));
    for(unsigned y=0;y<H;y++)
      CHECK(!memcmp(batch->bitmap.pixels+y*batch->bitmap.stride,
                    scalar->bitmap.pixels+y*scalar->bitmap.stride,W*4));
    if(!rev) memcpy(first0,batch->bitmap.pixels,4);
    else CHECK(memcmp(first0,batch->bitmap.pixels,4)!=0);
    exr_pdf_image_release(scalar);
    exr_pdf_image_release(batch);
    free(inks.pixels);
    if(!rev) {
      exr_raster_work limit={.limit=fast.used-1};
      batch=NULL;
      CHECK(exr_pdf_image_load_from(file,id,file,res,0,1,&batch,&limit,NULL,&error)==EXR_LIMIT && !batch);
      limit=(exr_raster_work){.limit=fast.used};
      OK(exr_pdf_image_load_from(file,id,file,res,0,1,&batch,&limit,NULL,&error));
      CHECK(limit.used==fast.used);
      exr_pdf_image_release(batch);
      calls=0;
      control.cancelled=stop_after_cmyk_checks;
      batch=NULL;
      CHECK(exr_pdf_image_load_from(file,id,file,res,0,1,&batch,NULL,&control,&error)==EXR_CANCELLED && !batch);
    }
    exr_pdf_close(file);
  }
  free(samples);
}
#endif
static void repeated_palette_rows(void) {
  unsigned char indices[4][81]={0};
  memset(indices[2]+32,255,49);memcpy(indices[3],indices[2],81);
  sample_begin();
  sample_object(1,"<< /Type /Catalog /Resources << /XObject << /I 2 0 R >> >> >>");
  sample_binary_stream(2,"/Subtype /Image /Width 81 /Height 4 /BitsPerComponent 8 "
    "/ColorSpace [/Indexed /DeviceRGB 1 <FF000000FF00>] /Decode [1 0]",(const unsigned char *)indices,sizeof(indices));
  sample_end();
  exr_pdf_file *file=NULL;exr_bitmap image_data={0};int interpolate=1;
  OK(exr_pdf_open(sample_pdf,sample_length,&file,&error));
  OK(exr_pdf_image_decode(file,image(file,"I"),resources(file),0,&image_data,&interpolate,NULL,NULL,&error));
  for(unsigned y=0;y<4;y++) for(unsigned x=0;x<81;x++) {
    unsigned red=indices[y][x];
    pixel(&image_data,x,y,red,255-red,0,255);
  }
  free(image_data.pixels);exr_pdf_close(file);
}
/* Compare the compact nearest pair against a separately expanded RGBA
   source and mask. Include partial masks, padding, clipped edges, flips,
   a rotated fallback, and a budget failure on the last affected row. */
static void nearest_pairs(void) {
  static const double matrix[][6]={
    {19,0,0,13,0,0},{-17,0,0,-11,18.25,12.5},{14.5,0,0,8.75,-.5,3.25},
    {7.9,0,0,4.7,2.5,2.75},{0,10,-8,0,12,1},{11,1,-2,8,1,1}
  };
  unsigned char samples[31*97],mask[31*36],rgb[31*131],alpha[31*131],doubled[31*253];
  unsigned char a[13*79],b[sizeof(a)],plain[sizeof(a)],coverage[13*22];
  exr_vector_texture compact={0},packed_mask={0},full={0},full_mask={0},wide_mask={0};
  compact.mask=&packed_mask;compact.mask_mode=1;
  full.mask=&full_mask;full.mask_mode=1;
  packed_mask.bitmap=(exr_bitmap){31,31,36,mask,1};
  full_mask.bitmap=(exr_bitmap){31,31,131,alpha,4};
  full.bitmap=(exr_bitmap){31,31,131,rgb,4};
  /* Duplicating mask columns preserves every nearest tap while the
     differing layer sizes force the general sampling loop. */
  wide_mask.bitmap=(exr_bitmap){62,31,253,doubled,4};
  exr_clip_mask clip={.bitmap={19,13,22,coverage,1},.dirty_right=19,.dirty_bottom=13};
  for(unsigned i=0;i<sizeof(coverage);i++) coverage[i]=i%3 ? (unsigned char)(17*i) : 255;
  for(unsigned n=1;n<=3;n+=2) for(unsigned pattern=0;pattern<4;pattern++) {
    compact.bitmap=(exr_bitmap){31,31,97,samples,n};
    compact.has_matte=pattern!=0;
    compact.matte[0]=.3;compact.matte[1]=.7;compact.matte[2]=1;
    for(unsigned y=0;y<31;y++) for(unsigned x=0;x<31;x++) {
      unsigned g=pattern==0 ? 255 : pattern==1 ? 0 : pattern==2 ? 255*((x+y)%2) : (x*71+y*23)%256;
      mask[y*36+x]=(unsigned char)g;
      unsigned char *q=alpha+y*131+4*x,*p=rgb+y*131+4*x,*s=samples+y*97+n*x;
      q[0]=q[1]=q[2]=(unsigned char)g;q[3]=p[3]=255;
      memcpy(doubled+y*253+x*8,q,4);memcpy(doubled+y*253+x*8+4,q,4);
      for(unsigned k=0;k<n;k++) s[k]=(unsigned char)(x*173+y*101+k*71);
      for(unsigned k=0;k<3;k++) {
        double v=s[n==1 ? 0 : k]/255.,bg=compact.matte[k];
        if(compact.has_matte) v=g ? bg+(v-bg)/(g/255.) : 0;
        p[k]=(unsigned char)floor(fmax(0,fmin(1,v))*255+.5);
      }
    }
    for(unsigned j=0;j<sizeof(matrix)/sizeof(*matrix);j++) for(unsigned test=0;test<6;test++) {
      exr_bitmap dst={19,13,79,a,4},ref=dst,expanded=dst;ref.pixels=b;expanded.pixels=plain;
      exr_vector_texture slow=full;slow.mask=&wide_mask;
      exr_raster_work wa={0},wb={0};
      exr_composite_state gray={.gray=1};
      exr_composite_state *state=test==4 ? &gray : NULL;
      exr_control ca={.cancelled=cancel_after_image_work,.context=&wa};
      exr_control cb={.cancelled=cancel_after_image_work,.context=&wb};
      double opacity=test==2 ? .65 : 1;
      const exr_clip_mask *m=test==1 ? &clip : NULL;
      for(unsigned i=0;i<sizeof(a);i++) a[i]=b[i]=plain[i]=(unsigned char)(i*31+j);
      if(test==3) {
        OK(exr_vector_texture_blend_inks(&ref,&slow,NULL,matrix[j],1,NULL,EXR_BLEND_NORMAL,NULL,NULL,0,NULL,&wb,NULL,&error));
        CHECK(wb.used>1);wa.limit=wb.limit=wb.used-1;wb.used=0;memcpy(b,a,sizeof(a));
      }
      exr_status expected=test==3 ? EXR_LIMIT : test==5 ? EXR_CANCELLED : EXR_OK;
      CHECK(exr_vector_texture_blend_inks(&ref,&slow,NULL,matrix[j],opacity,m,EXR_BLEND_NORMAL,state,NULL,0,NULL,&wb,test==5 ? &cb : NULL,&error)==expected);
      CHECK(exr_vector_texture_blend_inks(&dst,&compact,NULL,matrix[j],opacity,m,EXR_BLEND_NORMAL,state,NULL,1,NULL,&wa,test==5 ? &ca : NULL,&error)==expected);
      CHECK(wa.used==wb.used && !memcmp(a,b,sizeof(a)));
      wa.used=0;
      CHECK(exr_vector_texture_blend_inks(&expanded,&full,NULL,matrix[j],opacity,m,EXR_BLEND_NORMAL,state,NULL,0,NULL,&wa,test==5 ? &ca : NULL,&error)==expected);
      CHECK(wa.used==wb.used && !memcmp(plain,b,sizeof(b)));
    }
  }
  /* RGBA source and luminosity mask can each have their own alpha.
     Verify that a white mask with reduced alpha stays fractional and
     that transparent texels do not affect the colour of their neighbors. */
  exr_vector_texture slow=full;slow.mask=&wide_mask;
  for(unsigned y=0;y<31;y++) for(unsigned x=0;x<31;x++) {
    unsigned char *p=rgb+y*131+4*x,*q=alpha+y*131+4*x;
    p[3]=x%4==1 ? 0 : x%4==2 ? 128 : 255;
    q[0]=q[1]=q[2]=255;
    q[3]=y%4==1 ? 0 : y%4==2 ? 127 : 255;
    memcpy(doubled+y*253+x*8,q,4);memcpy(doubled+y*253+x*8+4,q,4);
  }
  for(unsigned j=0;j<sizeof(matrix)/sizeof(*matrix);j++) {
    exr_bitmap dst={19,13,79,a,4},ref=dst;ref.pixels=b;
    memset(a,77,sizeof(a));memcpy(b,a,sizeof(b));
    OK(exr_vector_texture_blend_inks(&ref,&slow,NULL,matrix[j],1,NULL,EXR_BLEND_NORMAL,NULL,NULL,0,NULL,NULL,NULL,&error));
    OK(exr_vector_texture_blend_inks(&dst,&full,NULL,matrix[j],1,NULL,EXR_BLEND_NORMAL,NULL,NULL,0,NULL,NULL,NULL,&error));
    CHECK(!memcmp(a,b,sizeof(a)));
  }
}
static void repeated_calrgb_rows(void) {
  /* 12 full runs plus a single RGB triplet per row. RLE keeps the
     two 513 by 512 images within the in-memory fixture buffer. */
  enum { W=513,H=512 };
  unsigned char data[26*H+1];
  size_t used=0;
  for(unsigned y=0;y<H;y++) for(unsigned k=0;k<13;k++) {
    data[used++]=k==12 ? 254 : 129;
    data[used++]=(unsigned char)((y/4+37*k)%200);
  }
  data[used++]=128;
  sample_begin();
  sample_object(1,"<< /Type /Catalog /Resources << /XObject << /Fast 2 0 R /Scalar 3 0 R >> >> >>");
  for(unsigned i=0;i<2;i++) {
    char dict[384];
    /* No sample is 201. The color key selects the scalar decoder. */
    snprintf(dict,sizeof(dict),"/Subtype /Image /Width %d /Height %d /BitsPerComponent 8 "
      "/Filter /RunLengthDecode /Decode [1 0 0 1 .1 .9] /ColorSpace [/CalRGB << "
      "/WhitePoint [.9505 1 1.089] /Gamma [1.8 2.2 2] /Matrix [.41 .21 .02 .36 .72 .12 .18 .07 .95] >>] %s",
      W,H,i ? "/Mask [201 201 201 201 201 201]" : "");
    sample_binary_stream(2+i,dict,data,used);
  }
  sample_end();
  exr_pdf_file *file=NULL;exr_bitmap a={0},b={0};int interp=0;
  OK(exr_pdf_open(sample_pdf,sample_length,&file,&error));
  exr_pdf_image_cache_limits(file,0,0);
  exr_raster_work fast={0},slow={0};
  uint32_t id=image(file,"Fast"),res=resources(file);
  OK(exr_pdf_image_decode(file,id,res,0,&a,&interp,&fast,NULL,&error));
  OK(exr_pdf_image_decode(file,image(file,"Scalar"),res,0,&b,&interp,&slow,NULL,&error));
  CHECK(a.width==W && b.width==W && a.height==H && b.height==H && a.channels==4 && b.channels==4);
  CHECK(fast.used==slow.used && fast.used>=3*W*H);
  for(unsigned y=0;y<H;y++) CHECK(!memcmp(a.pixels+y*a.stride,b.pixels+y*b.stride,4*W));
  free(a.pixels);free(b.pixels);
  exr_raster_work limit={.limit=fast.used-1};
  CHECK(exr_pdf_image_decode(file,id,res,0,&a,&interp,&limit,NULL,&error)==EXR_LIMIT && !a.pixels);
  limit=(exr_raster_work){0};
  exr_control ctrl={.cancelled=cancel_after_image_work,.context=&limit};
  CHECK(exr_pdf_image_decode(file,id,res,0,&a,&interp,&limit,&ctrl,&error)==EXR_CANCELLED && !a.pixels);
  exr_pdf_close(file);
}
enum preview_case { PLAIN_RGB, REVERSED_RGB, INTERPOLATED_RGB };
static void compact_preview(const char *mask_dict,int matte,enum preview_case mode) {
  int interpolate=mode==INTERPOLATED_RGB;
  static unsigned char rgb[3*256*256],gray[256*256];
  for(unsigned i=0;i<sizeof(gray);i++) {
    rgb[3*i]=(unsigned char)i;rgb[3*i+1]=(unsigned char)(i>>8);
    rgb[3*i+2]=(unsigned char)(i*7);gray[i]=(unsigned char)(i^(i>>8));
  }
  exr_pdf_file *file=NULL;exr_vector_texture *source=NULL,*preview=NULL,*hit=NULL;
  double transforms[][6]={{30,0,0,22,.25,.75},{-22.25,0,0,21.5,27.75,.25},
    {0,21,-17,0,23,2},{19.2,-5,4,13.5,1,7},{26.5,3,-2,-12,2.5,18.75}};
  sample_begin();
  sample_object(1,"<< /Type /Catalog /Resources << /XObject << /I 2 0 R /B 4 0 R >> >> >>");
  char dict[192];
  snprintf(dict,sizeof(dict),"/Subtype /Image /Width 256 /Height 256 /BitsPerComponent 8 "
    "/ColorSpace /DeviceRGB /SMask 3 0 R %s",mode==REVERSED_RGB ? "/Decode [1 0 0 1 0 1]" : "");
  sample_binary_stream(2,dict,rgb,sizeof(rgb));
  sample_binary_stream(3,mask_dict,gray,sizeof(gray));
  sample_binary_stream(4,"/Subtype /Image /Width 256 /Height 256 /BitsPerComponent 8 "
    "/ColorSpace /DeviceRGB /Interpolate true /SMask 3 0 R",rgb,sizeof(rgb));
  sample_end();OK(exr_pdf_open(sample_pdf,sample_length,&file,&error));
  uint32_t id=image(file,interpolate ? "B" : "I"),res=resources(file);
  exr_raster_work full={0},work={0};
  OK(exr_pdf_image_load(file,id,res,0,&source,&full,NULL,&error));
  CHECK(source->bitmap.channels==4 && source->mask && source->mask->bitmap.channels==4);
  exr_control ctrl={0};ctrl.cancelled=cancel_after_image_work;ctrl.context=&work;
  CHECK(exr_pdf_image_load_preview(file,id,file,res,0,transforms[0],1,&preview,&work,&ctrl,&error)==EXR_CANCELLED && !preview);
  work=(exr_raster_work){.limit=full.used-1};
  CHECK(exr_pdf_image_load_preview(file,id,file,res,0,transforms[0],1,&preview,&work,NULL,&error)==EXR_LIMIT && !preview);
  work=(exr_raster_work){.limit=full.used};
  OK(exr_pdf_image_load_preview(file,id,file,res,0,transforms[0],1,&preview,&work,NULL,&error));
  CHECK(preview->bitmap.channels==(mode==PLAIN_RGB ? 3u : 4u));
  CHECK(preview->mask && preview->mask->bitmap.channels==1 && work.used==full.used);
  CHECK(preview->has_matte==(unsigned)matte);
  exr_pdf_operation_end(file);
  OK(exr_pdf_image_load_preview(file,id,file,res,0,transforms[3],1,&hit,NULL,NULL,&error));
  CHECK(hit==preview);exr_pdf_image_release(hit);
  for(unsigned i=0;i<sizeof(transforms)/sizeof(*transforms);i++) {
    unsigned char a[32*24*4],b[sizeof(a)];
    exr_bitmap original={32,24,32*4,a,4},compact=original;compact.pixels=b;
    memset(a,177,sizeof(a));memcpy(b,a,sizeof(a));
    exr_raster_work wa={0},wb={0};
    double alpha=i%2 ? .7 : 1;
    CHECK(exr_vector_texture_paint(&compact,preview,transforms[i],alpha,NULL,NULL,NULL,&error)==EXR_ARGUMENT);
    OK(exr_vector_texture_paint(&original,source,transforms[i],alpha,NULL,&wa,NULL,&error));
    OK(exr_vector_texture_blend_inks(&compact,preview,NULL,transforms[i],alpha,NULL,
      EXR_BLEND_NORMAL,NULL,NULL,1,NULL,&wb,NULL,&error));
    CHECK(!memcmp(a,b,sizeof(a)) && wa.used==wb.used && wa.used);
  }
  OK(exr_pdf_image_load_preview(file,image(file,interpolate ? "I" : "B"),file,res,0,transforms[0],1,&hit,NULL,NULL,&error));
  CHECK(hit->interpolate==!interpolate && hit->bitmap.channels==(interpolate ? 3u : 4u));
  CHECK(hit->mask && hit->mask->bitmap.channels==4);
  exr_pdf_image_release(hit);
  OK(exr_pdf_image_load(file,id,res,0,&hit,NULL,NULL,&error));
  CHECK(hit->bitmap.channels==4 && hit->mask && hit->mask->bitmap.channels==4);
  exr_pdf_image_release(hit);exr_pdf_image_release(preview);exr_pdf_image_release(source);exr_pdf_close(file);
}
static void preview_lifetime(void) {
  /* A zlib stream containing exactly 1 MiB of zero samples. */
  unsigned char compressed[1039]={120,218,237,193,49,1,0,0,0,194,160,245,79,109,8,95,160};
  compressed[1033]=62; compressed[1034]=3; compressed[1036]=240; compressed[1038]=1;
  exr_pdf_file *file=NULL; exr_pdf_image_buffer buffer={0};
  const unsigned char *data,*borrowed; size_t size; uint32_t parms;
  exr_pdf_stream_codec codec;
  sample_begin();
  sample_object(1,"<< /Type /Catalog /Resources << /XObject << /I 2 0 R >> >> >>");
  sample_binary_stream(2,"/Type /XObject /Subtype /Image /Width 1024 /Height 1024 /BitsPerComponent 8 "
    "/ColorSpace /DeviceGray /Filter /FlateDecode",compressed,sizeof(compressed));
  sample_end();
  OK(exr_pdf_open(sample_pdf,sample_length,&file,&error));
  uint32_t id=image(file,"I");
  OK(exr_pdf_preview_payload(file,id,1048576,&data,&size,&codec,&parms,&buffer,&error));
  CHECK(data==buffer.data && size==1048576 && buffer.capacity>=size);
  unsigned char *taken=exr_pdf_preview_take(file,&buffer);
  CHECK(taken==data && !buffer.data && !buffer.capacity);
  OK(exr_pdf_stream_data(file,id,&borrowed,&size,&error));
  CHECK(borrowed!=data && size==1048576 && !memcmp(borrowed,data,size));
  free(taken);
  exr_pdf_preview_release(file,&buffer);
  OK(exr_pdf_preview_payload(file,id,1048576,&data,&size,&codec,&parms,&buffer,&error));
  CHECK(data==borrowed && !buffer.data && !buffer.capacity && !data[size-1]);
  exr_pdf_preview_release(file,&buffer);
  exr_pdf_close(file);
  /* Both the source and the soft mask can transfer private allocations. */
  sample_begin();
  sample_object(1,"<< /Type /Catalog /Resources << /XObject << /I 2 0 R >> >> >>");
  sample_binary_stream(2,"/Subtype /Image /Width 1024 /Height 1024 /BitsPerComponent 8 "
    "/ColorSpace /DeviceGray /Filter /FlateDecode /SMask 3 0 R",compressed,sizeof(compressed));
  sample_binary_stream(3,"/Subtype /Image /Width 1024 /Height 1024 /BitsPerComponent 8 "
    "/ColorSpace /DeviceGray /Filter /FlateDecode",compressed,sizeof(compressed));
  sample_end();OK(exr_pdf_open(sample_pdf,sample_length,&file,&error));
  exr_vector_texture *texture=NULL;double m[6]={100,0,0,100,0,0};
  OK(exr_pdf_image_load_preview(file,image(file,"I"),file,resources(file),0,m,1,&texture,NULL,NULL,&error));
  exr_pdf_operation_end(file);
  CHECK(texture->bitmap.channels==1 && texture->mask && texture->mask->bitmap.channels==1);
  CHECK(!texture->bitmap.pixels[1048575] && !texture->mask->bitmap.pixels[1048575]);
  exr_pdf_image_release(texture);exr_pdf_close(file);
}
static void packed_mask_preview(void) {
  enum { PW=1700,PH=1100,MW=5100,MH=3298,DW=640,DH=414 };
  /* Group 4 horizontal white/black runs of 2550 each, followed by
     3297 pairs of vertical-zero codes, padded to the final byte. */
  unsigned char ccitt[831]={0x20,0x3c,0x4a,0x03,0xc0,0x71};
  memset(ccitt+6,255,sizeof(ccitt)-7); ccitt[sizeof(ccitt)-1]=0x80;
  size_t parent_size=(size_t)((PW+7)/8)*PH;
  unsigned char *parent=malloc(parent_size); CHECK(parent);
  memset(parent,0,parent_size);
  for(unsigned invert=0;invert<2;invert++) {
    exr_pdf_file *file=NULL;
    exr_vector_texture *a=NULL,*hit=NULL,*small=NULL;
    exr_raster_work work={0},paint_work={0};
    exr_bitmap out={0};
    char parent_dict[256],child_dict[512];
    double matrix[6]={DW,0,0,-DH,.4,DH};
    unsigned left=invert ? 255 : 0,right=invert ? 0 : 255;
    sample_begin();
    sample_object(1,"<< /Type /Catalog /Resources << /XObject << /I 2 0 R >> >> >>");
    snprintf(parent_dict,sizeof(parent_dict),
      "/Type /XObject /Subtype /Image /Width %d /Height %d /BitsPerComponent 1 /ColorSpace /DeviceGray /Mask 3 0 R",
      PW,PH);
    sample_binary_stream(2,parent_dict,parent,parent_size);
    snprintf(child_dict,sizeof(child_dict),
      "/Type /XObject /Subtype /Image /Width %d /Height %d /ImageMask true /BitsPerComponent 1 "
      "/Filter /CCITTFaxDecode /DecodeParms << /K -1 /Columns %d /Rows %d /EndOfBlock false >>%s",
      MW,MH,MW,MH,invert ? " /Decode [1 0]" : "");
    sample_binary_stream(3,child_dict,ccitt,sizeof(ccitt));
    sample_end();
    OK(exr_pdf_open(sample_pdf,sample_length,&file,&error));
    OK(exr_pdf_image_load_preview(file,image(file,"I"),file,resources(file),0,matrix,1,&a,&work,NULL,&error));
    CHECK(a->bitmap.width==PW && a->bitmap.height==PH);
    CHECK(a->mask && a->mask->bitmap.width==DW && a->mask->bitmap.height==DH);
    CHECK(a->mask_mode==2);
    CHECK(matrix[0]==DW && matrix[1]==0 && matrix[2]==0 && matrix[3]==-DH && matrix[4]==0 && matrix[5]==DH);
    pixel(&a->mask->bitmap,100,100,255,255,255,left);
    pixel(&a->mask->bitmap,319,100,255,255,255,left);
    pixel(&a->mask->bitmap,320,100,255,255,255,right);
    pixel(&a->mask->bitmap,539,413,255,255,255,right);
    out.width=DW;out.height=DH;out.channels=4;out.stride=DW*4;
    out.pixels=malloc((size_t)out.stride*out.height); CHECK(out.pixels);
    memset(out.pixels,255,(size_t)out.stride*out.height);
    { double place[6]={DW,0,0,DH,0,0};
      OK(exr_vector_texture_paint(&out,a,place,1,NULL,&paint_work,NULL,&error));
    }
    if(invert) {
      pixel(&out,100,100,0,0,0,255);
      pixel(&out,500,100,255,255,255,255);
    } else {
      pixel(&out,100,100,255,255,255,255);
      pixel(&out,500,100,0,0,0,255);
    }
    free(out.pixels);
    exr_pdf_operation_end(file);
    matrix[0]=DW;matrix[1]=0;matrix[2]=0;matrix[3]=-DH;matrix[4]=.4;matrix[5]=DH;
    OK(exr_pdf_image_load_preview(file,image(file,"I"),file,resources(file),0,matrix,1,&hit,&work,NULL,&error));
    CHECK(hit==a);
    CHECK(matrix[4]==0 && matrix[5]==DH);
    exr_pdf_image_release(hit);
    exr_pdf_operation_end(file);
    {
      double half[6]={DW/2,0,0,-DH/2,.3,DH/2};
      OK(exr_pdf_image_load_preview(file,image(file,"I"),file,resources(file),0,half,1,&small,&work,NULL,&error));
      CHECK(small!=a && small->mask && small->mask->bitmap.width==DW/2 && small->mask->bitmap.height==DH/2);
      CHECK(half[0]==DW/2 && half[1]==0 && half[2]==0 && half[3]==-DH/2 && half[4]==0 && half[5]==DH/2);
      pixel(&small->mask->bitmap,50,50,255,255,255,left);
      pixel(&small->mask->bitmap,270,120,255,255,255,right);
    }
    exr_pdf_image_release(small);
    exr_pdf_image_release(a);
    exr_pdf_close(file);
  }
  free(parent);
}
static void indexed_reduction(void) {
  /* Deflated [0,2] repeated 4096 times, then 1. Averaging the indices
     would incorrectly produce green for the entire image. */
  static const unsigned char data[]={120,156,237,194,129,9,0,0,12,2,160,214,255,71,119,199,
    64,52,13,0,0,0,0,0,0,0,208,223,110,94,2,32,2};
  exr_pdf_file *file=NULL; exr_vector_texture *texture=NULL;
  double matrix[6]={10,0,0,10,0,0};
  sample_begin();
  sample_object(1,"<< /Type /Catalog /Resources << /XObject << /I 2 0 R /M 3 0 R /A 4 0 R >> >> >>");
  sample_binary_stream(4,"/Subtype /Image /Width 8193 /Height 1 /BitsPerComponent 8 "
    "/ColorSpace [/Indexed /DeviceRGB 2 <FF000000FF000000FF>] /SMask 5 0 R /Filter /FlateDecode",data,sizeof(data));
  sample_stream(5,"/Subtype /Image /Width 1 /Height 1 /BitsPerComponent 8 /ColorSpace /DeviceGray","A");
  sample_binary_stream(3,"/Type /XObject /Subtype /Image /Width 8193 /Height 1 /BitsPerComponent 8 "
    "/ColorSpace [/Indexed /DeviceRGB 2 <FF000000FF000000FF>] /Mask [0 1] /Filter /FlateDecode",data,sizeof(data));
  sample_offsets[2]=sample_length;
  sample_print("2 0 obj\n<< /Type /XObject /Subtype /Image /Width 8193 /Height 1 /BitsPerComponent 8 "
    "/ColorSpace [/Indexed /DeviceRGB 2 <FF000000FF000000FF>] /Filter /FlateDecode /Length %zu >>\nstream\n",sizeof(data));
  memcpy(sample_pdf+sample_length,data,sizeof(data)); sample_length+=sizeof(data);
  sample_print("\nendstream\nendobj\n");
  sample_end();
  OK(exr_pdf_open(sample_pdf,sample_length,&file,&error));
  OK(exr_pdf_image_load_preview(file,image(file,"I"),file,resources(file),0,matrix,1,&texture,NULL,NULL,&error));
  CHECK(texture->bitmap.width==1025 && texture->bitmap.height==1);
  pixel(&texture->bitmap,0,0,128,0,128,255);
  pixel(&texture->bitmap,1024,0,0,255,0,255);
  exr_pdf_image_release(texture);
  OK(exr_pdf_image_load_preview(file,image(file,"A"),file,resources(file),0,matrix,1,&texture,NULL,NULL,&error));
  CHECK(texture->mask && texture->mask_mode==1);
  pixel(&texture->bitmap,0,0,128,0,128,255);
  exr_pdf_image_release(texture);
  OK(exr_pdf_image_load_preview(file,image(file,"M"),file,resources(file),0,matrix,1,&texture,NULL,NULL,&error));
  pixel(&texture->bitmap,0,0,0,0,255,128);
  pixel(&texture->bitmap,1024,0,0,0,0,0);
  exr_pdf_image_release(texture); exr_pdf_close(file);
}
static void default_cache_cases(void) {
  exr_pdf_file *file=NULL;exr_raster_work work={0};size_t cost;
  exr_vector_texture *a=NULL,*b=NULL,*other=NULL,*raw=NULL,*display=NULL;
  double matrix[6]={10,0,0,10,0,0};
  sample_begin();
  sample_object(1,"<< /Type /Catalog /Resources << /ColorSpace 3 0 R /XObject << /I 2 0 R >> >>"
    " /Peer << /ColorSpace 3 0 R >>"
    " /Other << /ColorSpace << /DefaultGray [/CalGray << /WhitePoint [.95047 1 1.08883] /Gamma 2.2 >>] >> >>"
    " /Named << /ColorSpace << /DefaultGray /Alias /Alias [/CalGray << /WhitePoint [.95047 1 1.08883] >>] >> >> >>");
  sample_stream(2,"/Type /XObject /Subtype /Image /Width 1 /Height 1 /BitsPerComponent 8 /ColorSpace /DeviceGray","@");
  sample_object(3,"<< /DefaultGray [/CalGray << /WhitePoint [.95047 1 1.08883] /Gamma 1 >>] >>");
  sample_end();
  OK(exr_pdf_open(sample_pdf,sample_length,&file,&error));
  uint32_t id=image(file,"I"),res=resources(file),root=exr_pdf_root(file);
  uint32_t peer=exr_pdf_get(file,root,"Peer"),changed=exr_pdf_get(file,root,"Other"),named=exr_pdf_get(file,root,"Named");
  OK(exr_pdf_image_load_preview(file,id,file,res,0,matrix,1,&a,&work,NULL,&error));
  cost=work.used;
  exr_pdf_operation_end(file);
  OK(exr_pdf_image_load_preview(file,id,file,peer,0,matrix,1,&b,&work,NULL,&error));
  CHECK(a==b && work.used==cost+1);exr_pdf_image_release(b);
  OK(exr_pdf_image_load_preview(file,id,file,changed,0,matrix,1,&other,&work,NULL,&error));
  CHECK(a!=other && memcmp(a->bitmap.pixels,other->bitmap.pixels,3));
  OK(exr_pdf_image_load_preview(file,id,file,EXR_PDF_NONE,0,matrix,1,&raw,&work,NULL,&error));
  CHECK(a!=raw && other!=raw);pixel(&raw->bitmap,0,0,64,64,64,255);
  exr_pdf_image_release(raw);exr_pdf_image_release(other);

  /* Full-resolution display hits share storage and still charge the lookup. */
  OK(exr_pdf_image_load_inks(file,id,file,res,0,1,&display,NULL,&work,NULL,&error));
  CHECK(display!=a && !memcmp(a->bitmap.pixels,display->bitmap.pixels,4));
  cost=work.used;
  OK(exr_pdf_image_load_inks(file,id,file,peer,0,1,&b,NULL,&work,NULL,&error));
  CHECK(b==display && work.used==cost+1);exr_pdf_image_release(b);
  work.used=(size_t)256*1024*1024;
  CHECK(exr_pdf_image_load_inks(file,id,file,peer,0,1,&b,NULL,&work,NULL,&error)==EXR_LIMIT && !b);
  exr_pdf_image_release(display);exr_pdf_image_release(a);

  /* Named replacements still require a lookup on each use. */
  OK(exr_pdf_image_load_preview(file,id,file,named,0,matrix,1,&a,NULL,NULL,&error));
  OK(exr_pdf_image_load_preview(file,id,file,named,0,matrix,1,&b,NULL,NULL,&error));
  CHECK(a!=b && !memcmp(a->bitmap.pixels,b->bitmap.pixels,4));
  exr_pdf_image_release(a);exr_pdf_image_release(b);exr_pdf_close(file);
}
static void matte_cache_cases(void) {
  for(unsigned bits=8;bits<=16;bits*=2) {
    exr_pdf_file *file=NULL;exr_vector_texture *a=NULL,*b=NULL;exr_bitmap inks={0};
    /* Reuse samples across rows so the second row sees a populated memo.
       At 16 bits dropping the high byte to fit coverage would alias rows 2 and 3. */
    sample_begin();
    sample_object(1,"<< /Type /Catalog /Resources << /XObject << /I 2 0 R >> >> >>");
    if(bits==8) sample_stream(2,"/Type /XObject /Subtype /Image /Width 1 /Height 4 /ColorSpace /DeviceCMYK "
      "/BitsPerComponent 8 /SMask 3 0 R","@!!!@!!!p!!!@!!!");
    else sample_stream(2,"/Type /XObject /Subtype /Image /Width 1 /Height 4 /ColorSpace /DeviceCMYK "
      "/BitsPerComponent 16 /SMask 3 0 R","@@!!!!!!@@!!!!!!p@!!!!!!@@!!!!!!");
    sample_stream(3,"/Type /XObject /Subtype /Image /Width 1 /Height 4 /ColorSpace /DeviceGray "
      "/BitsPerComponent 8 /Matte [0 0 0 0]","@zz@");
    sample_end();
    OK(exr_pdf_open(sample_pdf,sample_length,&file,&error));
    uint32_t id=image(file,"I"),res=resources(file);
    exr_raster_work work={0};
    OK(exr_pdf_image_load_inks(file,id,file,res,0,1,&a,NULL,&work,NULL,&error));
    size_t cost=work.used;
    OK(exr_pdf_image_load_inks(file,id,file,res,0,1,&b,NULL,&work,NULL,&error));
    CHECK(b==a && cost>1 && work.used==cost+1);exr_pdf_image_release(b);
    /* A separations request uses scalar unblending and conversion. */
    work.used=0;
    OK(exr_pdf_image_load_inks(file,id,file,res,0,1,&b,&inks,&work,NULL,&error));
    cost=work.used;
    exr_bitmap copy={0};exr_vector_texture *again=NULL;
    OK(exr_pdf_image_load_inks(file,id,file,res,0,1,&again,&copy,&work,NULL,&error));
    CHECK(again==b && cost>1 && work.used==2*cost && copy.pixels!=inks.pixels);
    free(copy.pixels);exr_pdf_image_release(again);
    CHECK(a->mask && b->mask && inks.pixels && a->bitmap.height==4);
    const unsigned char *p=a->bitmap.pixels;size_t stride=a->bitmap.stride;
    CHECK(memcmp(p,p+stride,3) && memcmp(p+stride,p+2*stride,3) && !memcmp(p,p+3*stride,4));
    for(size_t i=0;i<4;i++) CHECK(!memcmp(p+i*stride,b->bitmap.pixels+i*b->bitmap.stride,4));
    exr_pdf_image_release(a);exr_pdf_image_release(b);free(inks.pixels);exr_pdf_close(file);
  }
}
static void intent_cache_cases(const char *dir) {
  const char *names[]={"pdf-color/image-intent-default.pdf","pdf-color/image-intent-perceptual.pdf"};
  for(size_t i=0;i<sizeof(names)/sizeof(*names);i++) {
    size_t size,count;unsigned char *data=load(dir,names[i],&size);exr_pdf_file *file=NULL;exr_pdf_page_info *pages=NULL;
    exr_vector_texture *textures[2]={NULL,NULL},*again=NULL;uint32_t res,xobjects,id;
    OK(exr_pdf_open(data,size,&file,&error));OK(exr_pdf_pages(file,&pages,&count,&error));CHECK(count==1);
    res=pages[0].resources;free(pages);
    OK(exr_pdf_resolve(file,exr_pdf_get(file,res,"XObject"),&xobjects,&error));id=exr_pdf_get(file,xobjects,"Im");
    for(unsigned intent=0;intent<2;intent++) {
      OK(exr_pdf_image_load_from(file,id,file,res,0,intent,&textures[intent],NULL,NULL,&error));
      exr_pdf_operation_end(file);
      OK(exr_pdf_image_load_from(file,id,file,res,0,intent,&again,NULL,NULL,&error));
      CHECK(again==textures[intent]);exr_pdf_image_release(again);
    }
#ifdef EXR_ENABLE_ICC
    if(!i) CHECK(textures[0]!=textures[1] && memcmp(textures[0]->bitmap.pixels,textures[1]->bitmap.pixels,3));
    else CHECK(textures[0]==textures[1]);
#else
    CHECK(textures[0]==textures[1]);
#endif
    exr_pdf_image_cache_limits(file,0,0);
    for(unsigned intent=0;intent<2;intent++) {
      const exr_bitmap *cached=&textures[intent]->bitmap;
      OK(exr_pdf_image_load_from(file,id,file,res,0,intent,&again,NULL,NULL,&error));
      CHECK(!memcmp(cached->pixels,again->bitmap.pixels,(size_t)cached->stride*cached->height));
      exr_pdf_image_release(again);exr_pdf_image_release(textures[intent]);
    }
    exr_pdf_close(file);free(data);
  }
}
int main(int argc,char **argv) {
  gradient_segments();
  stencil_delimiter();stencil_samples();stencil_buffers();stencil_preview();
  raster_delimiter();
  glyph_rows();
  repeated_palette_rows();
  repeated_calrgb_rows();
#ifdef EXR_ENABLE_ICC
  repeated_icc_rows(1);repeated_icc_rows(3);rgb_matrix_bytes();cmyk_secondary_cache();
#endif
  const char *gray="/Subtype /Image /Width 256 /Height 256 /BitsPerComponent 8 /ColorSpace /DeviceGray";
  compact_preview(gray,0,PLAIN_RGB);
  compact_preview(gray,0,REVERSED_RGB);
  compact_preview("/Subtype /Image /Width 256 /Height 256 /BitsPerComponent 8 /ColorSpace /DeviceGray /Matte [0 0 0]",1,PLAIN_RGB);
  compact_preview("/Subtype /Image /Width 256 /Height 256 /BitsPerComponent 8 /ColorSpace /DeviceGray /Matte [0.3 0.7 1]",1,PLAIN_RGB);
  compact_preview("/Subtype /Image /Width 256 /Height 256 /BitsPerComponent 8 /ColorSpace /DeviceGray /Interpolate true",0,INTERPOLATED_RGB);
  preview_lifetime();
  duplicate_masked_preview();
  covering_form_clip();
  repeated_font_subsets();
  offpage_metadata();
  palette_delimiter();
  wide_identity_rows();
  const char *bad[]={"soft-color","explicit-type","matte-short","palette-short","palette-high","key-range","short","extra","bits","decode-short","decode-extra","space","mask","soft","stencil-space","stencil-bits","stencil-decode","interpolate","zero"};
  size_t size,i; unsigned char *data; exr_pdf_file *file=NULL;
  nearest_pairs();
  CHECK(argc==2); cache_cases(argv[1]); packed_scan_preview();partial_scan_pixels(); large_fax_preview(); packed_mask_preview(); indexed_reduction(); default_cache_cases(); matte_cache_cases(); intent_cache_cases(argv[1]);
  shared_sample_tables(argv[1]);
  jpeg_cases(argv[1]); cmyk_jpeg_cases(argv[1]); jpx_opacity_cases();
  data=load(argv[1],"pdf-images.pdf",&size); OK(exr_pdf_open(data,size,&file,&error)); decoded(file); rasterized(file); affine();
  { exr_vector_texture *texture=NULL; OK(exr_pdf_image_load(file,image(file,"HighMask"),resources(file),0,&texture,NULL,NULL,&error));
    CHECK(texture && texture->bitmap.width==1 && texture->mask && texture->mask->bitmap.width==4); exr_pdf_image_release(texture); exr_pdf_image_release(NULL);
  }
  { exr_control control={0}; exr_bitmap b; int interp=1; exr_raster_work work={.used=(size_t)256*1024*1024}; control.cancelled=cancel;
    CHECK(exr_pdf_image_decode(file,image(file,"RGB"),resources(file),0,&b,&interp,NULL,&control,&error)==EXR_CANCELLED && !b.pixels && !interp);
    CHECK(exr_pdf_image_decode(file,image(file,"RGB"),resources(file),0,&b,&interp,&work,NULL,&error)==EXR_LIMIT && !b.pixels);
  }
  exr_pdf_close(file); free(data);
  for(i=0;i<sizeof(bad)/sizeof(*bad);i++) {
    char name[128]; exr_bitmap b; int interp=1; snprintf(name,sizeof(name),"pdf-image-bad-%s.pdf",bad[i]); data=load(argv[1],name,&size); OK(exr_pdf_open(data,size,&file,&error));
    CHECK(exr_pdf_image_decode(file,image(file,"RGB"),resources(file),0,&b,&interp,NULL,NULL,&error)==EXR_FORMAT && !b.pixels && !b.width && !interp); exr_pdf_close(file); free(data);
  }
  for(i=0;i<2;i++) {
    exr_bitmap b; int interp=1; data=load(argv[1],i ? "pdf-image-mask-bytes.pdf" : "pdf-image-mask-depth.pdf",&size); OK(exr_pdf_open(data,size,&file,&error));
    CHECK(exr_pdf_image_decode(file,image(file,"RGB"),resources(file),0,&b,&interp,NULL,NULL,&error)==EXR_LIMIT && !b.pixels && !b.width && !interp); exr_pdf_close(file); free(data);
  }
  printf("%u native PDF image checks passed\n",checks); return 0;
}
