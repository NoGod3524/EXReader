/* SPDX-License-Identifier: MIT */
/* WP4: Coons (type 6) and tensor-product (type 7) mesh patches.
   RGB reference pixels come from MuPDF 1.28.2. For DeviceCMYK compare
   with independent conversions of the analytical native patch colours. */
#include "exreader.h"
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "cmyk_reference.h"
#include <math.h>
static unsigned checks; static exr_error error; static const char *directory;
#define CHECK(x) do { checks++; if(!(x)) { fprintf(stderr,"line %d: %s (%d: %s)\n",__LINE__,#x,error.code,error.message); exit(1); } } while(0)
#define OK(x) CHECK((x)==EXR_OK)
#include "pdf_sample.h"
static exr_bitmap render(const char *name) {
  char path[4096]; exr_fixed_document *d=NULL; exr_bitmap out={0}; exr_fixed_render_options options={0};
  snprintf(path,sizeof(path),"%s/pdf-color/%s",directory,name);
  OK(exr_fixed_open(path,NULL,&d,&error)); CHECK(d);
  options.channels=4; options.background=0xffffffff;
  OK(exr_fixed_render(d,0,1,&options,&out,&error));
  exr_fixed_free(d);
  return out;
}
static const unsigned char *at(const exr_bitmap *b,unsigned x,unsigned y) {
  return b->pixels+(size_t)y*b->stride+(size_t)x*4;
}
/* PDF coordinates are y-up; the bitmap is y-down. */
static int pixel(const exr_bitmap *b,unsigned x,unsigned pdf_y,unsigned char rgb[3]) {
  const unsigned char *p=at(b,x,b->height-1-pdf_y); unsigned k;
  for(k=0;k<3;k++) rgb[k]=p[k];
  return 1;
}
static void near(const exr_bitmap *b,unsigned x,unsigned y,unsigned char r,unsigned char g,unsigned char bl,int tolerance) {
  unsigned char rgb[3];
  pixel(b,x,y,rgb);
  CHECK(abs((int)rgb[0]-r)<=tolerance && abs((int)rgb[1]-g)<=tolerance && abs((int)rgb[2]-bl)<=tolerance);
}
static void planar(const char *name) {
  exr_bitmap b=render(name); unsigned char rgb[3];
  /* MuPDF 1.28.2: (124,127,127) at the centre, saturated corners elsewhere. */
  near(&b,50,50,124,127,127,4);
  near(&b,10,10,226,49,26,4);
  near(&b,90,10,226,207,229,4);
  near(&b,10,90,22,211,25,4);
  near(&b,90,90,22,43,230,4);
  near(&b,25,75,61,160,63,4);
  near(&b,75,25,188,158,191,4);
  pixel(&b,50,50,rgb); exr_bitmap_free(&b);
}
/* Affine control nets in half-pixels. Two collapsed patches pin the texture
   at 1024 x 64. The rest include reversed, slanted, half-pixel, diagonal,
   zero-area and very narrow outlines. */
typedef struct { int x,y,ux,uy,vx,vy; } net;
static const net nets[]={
  {0,0,0,0,0,0},{2048,128,0,0,0,0},
  {20,8,56,4,8,28},{436,16,-60,4,4,27},{481,15,64,0,0,32},
  {760,10,32,32,32,0},{1024,20,64,0,0,0},{1520,8,32,3,31,3}
};
/* Solve the affine map in integers. Include ties on every outside edge. */
static int covered(int x,int y) {
  for(size_t i=0;i<sizeof(nets)/sizeof(*nets);i++) {
    const net *p=nets+i;
    int dx=x-p->x,dy=y-p->y,det=p->ux*p->vy-p->uy*p->vx;
    int u=dx*p->vy-dy*p->vx,v=dy*p->ux-dx*p->uy;
    if(det<0) { det=-det;u=-u;v=-v; }
    if(det && u>=0 && u<=3*det && v>=0 && v<=3*det) return 1;
  }
  return 0;
}
static int cancel_mesh(void *ctx) { return ++*(unsigned *)ctx>=128; }
static exr_status no_path(void *ctx,const exr_path_segment *p,size_t n,const double m[6],const exr_draw_style *s,exr_error *e) {
  (void)ctx;(void)p;(void)n;(void)m;(void)s;(void)e;return EXR_OK;
}
/* Compare each raw texel before the canvas applies its bilinear filter. */
static exr_status check_texture(void *ctx,const exr_bitmap *b,const double matrix[6],exr_error *e) {
  (void)matrix;(void)e;
  ++*(unsigned *)ctx;
  CHECK(b->width==1024 && b->height==64 && b->channels==4);
  for(int y=0;y<64;y++) for(int x=0;x<1024;x++) {
    const unsigned char *p=at(b,x,y);
    int red=covered(2*x+1,2*y+1) ? 255 : 0;
    CHECK(p[0]==red && !p[1] && !p[2] && p[3]==red);
  }
  return EXR_OK;
}
static void coverage(int varying) {
  static const int uv[16][2]={{0,0},{0,1},{0,2},{0,3},{1,3},{2,3},{3,3},{3,2},
    {3,1},{3,0},{2,0},{1,0},{1,1},{1,2},{2,2},{2,1}};
  exr_fixed_document *doc=NULL;exr_bitmap b={0};exr_fixed_render_options opts={0};
  sample_begin();
  sample_object(1,"<< /Type /Catalog /Pages 2 0 R >>");
  sample_object(2,"<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
  sample_object(3,"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 1024 64] "
                  "/Resources << /Shading << /S 5 0 R >> >> /Contents 4 0 R >>");
  sample_stream(4,"","q .5 0 0 .5 0 0 cm /S sh Q");
  sample_offsets[5]=sample_length;
  sample_print("5 0 obj\n<< /ShadingType 7 /ColorSpace /DeviceRGB /BitsPerCoordinate 16 "
               "/BitsPerComponent 8 /BitsPerFlag 8 /Decode [0 65535 0 65535 0 1 0 1 0 1] "
               "/Length %zu >>\nstream\n",77*sizeof(nets)/sizeof(*nets));
  for(size_t i=0;i<sizeof(nets)/sizeof(*nets);i++) {
    const net *p=nets+i;
    sample_print("%c",0);
    for(unsigned j=0;j<16;j++) {
      int x=p->x+uv[j][0]*p->ux+uv[j][1]*p->vx,y=p->y+uv[j][0]*p->uy+uv[j][1]*p->vy;
      sample_print("%c%c%c%c",x>>8,x&255,y>>8,y&255);
    }
    /* Vary an invisible patch to exercise both the coverage and RGBA paths. */
    for(unsigned j=0;j<4;j++) sample_print("%c%c%c",varying && !i ? 0 : 255,0,0);
  }
  sample_print("\nendstream\nendobj\n");sample_end();
  OK(exr_fixed_open_memory(EXR_PDF,sample_pdf,sample_length,NULL,&doc,&error));
  exr_draw_sink_ex sink={0};unsigned images=0;
  sink.struct_size=sizeof(sink);sink.base.context=&images;sink.base.path=no_path;sink.shading=check_texture;
  OK(exr_fixed_draw_ex(doc,0,NULL,&sink,NULL,&error));
  CHECK(images==1);
  opts.work_budget=1024;
  CHECK(exr_fixed_render_ex(doc,0,1,&opts,&b,&error)==EXR_LIMIT && !b.pixels);
  unsigned calls=0;
  opts.work_budget=0;opts.control.cancelled=cancel_mesh;opts.control.context=&calls;
  CHECK(exr_fixed_render_ex(doc,0,1,&opts,&b,&error)==EXR_CANCELLED && !b.pixels);
  exr_fixed_free(doc);
}
static exr_fixed_document *mesh_document(unsigned side,const char *ops,const char *dict,const unsigned char *data,size_t size) {
  exr_fixed_document *doc=NULL;char page[200];
  snprintf(page,sizeof(page),"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 %u %u] "
           "/Resources << /Shading << /S 5 0 R >> >> /Contents 4 0 R >>",side,side);
  sample_begin();
  sample_object(1,"<< /Type /Catalog /Pages 2 0 R >>");
  sample_object(2,"<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
  sample_object(3,page);
  sample_stream(4,"",ops);
  sample_offsets[5]=sample_length;
  sample_print("5 0 obj\n<< %s /Length %zu >>\nstream\n",dict,size);
  for(size_t i=0;i<size;i++) sample_print("%c",data[i]);
  sample_print("\nendstream\nendobj\n");sample_end();
  OK(exr_fixed_open_memory(EXR_PDF,sample_pdf,sample_length,NULL,&doc,&error));
  return doc;
}
/* A straight patch is a bilinear surface with a known value at every pixel.
   The corner colours have a strong twist, which a triangle grid only
   approximates. Mirror and turn it to cover each corner order. */
static void bilinear_patch(unsigned components) {
  static const char *ops[]={"100 0 0 100 0 0 cm /S sh","-100 0 0 100 100 0 cm /S sh",
                            "0 100 -100 0 100 0 cm /S sh"};
  static const unsigned char corner[4][3]={{255,0,31},{0,255,90},{17,0,255},{255,255,255}};
  static const unsigned char xy[24]={0,0,0,85,0,170,0,255,85,255,170,255,255,255,255,170,255,85,255,0,170,0,85,0};
  unsigned char data[37]={0};char dict[240];
  memcpy(data+1,xy,sizeof(xy));
  for(unsigned i=0;i<4;i++) for(unsigned k=0;k<components;k++) data[25+i*components+k]=corner[i][k];
  snprintf(dict,sizeof(dict),"/ShadingType 6 /ColorSpace /Device%s /BitsPerCoordinate 8 /BitsPerComponent 8 "
           "/BitsPerFlag 8 /Decode [0 1 0 1 0 1%s]",components==3 ? "RGB" : "Gray",components==3 ? " 0 1 0 1" : "");
  for(unsigned i=0;i<3;i++) {
    exr_fixed_document *doc=mesh_document(100,ops[i],dict,data,25+4*components);
    static const double scales[]={.32,3.2,6.41};
    for(unsigned s=0;s<3;s++) {
      exr_bitmap b={0};exr_fixed_render_options options={0};
      options.channels=4;options.background=0xffffffff;
      OK(exr_fixed_render(doc,0,scales[s],&options,&b,&error));
      /* Small targets average rounded texels. From 256 pixels up the
         result is the correctly rounded surface. */
      double limit=b.width<256 ? 1 : .5+1e-4;
      for(unsigned y=0;y<b.height;y++) for(unsigned x=0;x<b.width;x++) {
        double px=(x+.5)/b.width,py=1-(y+.5)/b.height;
        double u=i==0 ? px : i==1 ? 1-px : py,v=i==2 ? 1-px : py;
        const unsigned char *q=at(&b,x,y);
        int good=q[3]==255;
        for(unsigned k=0;k<3;k++) {
          unsigned c=components==3 ? k : 0;
          double want=(1-u)*(1-v)*corner[0][c]+(1-u)*v*corner[1][c]+u*v*corner[2][c]+u*(1-v)*corner[3][c];
          good&=fabs(q[k]-want)<=limit;
        }
        CHECK(good);
      }
      exr_bitmap_free(&b);
    }
    exr_fixed_free(doc);
  }
}
/* Overlapping triangles in half-texel units: short, long, thin and with
   vertices on texel centres. Solve coverage in integers and the weighted
   colours directly, then compare every raw texel. */
#define TRIANGLES 420
typedef struct { int x[3],y[3];unsigned char rgb[3][3]; } triangle;
static triangle shapes[TRIANGLES];
static unsigned random_bits(void) {
  static uint32_t state=0x4d595df4;
  state=state*1664525u+1013904223u;
  return state>>12;
}
static exr_status check_triangles(void *ctx,const exr_bitmap *b,const double matrix[6],exr_error *e) {
  unsigned components=*(unsigned *)ctx,covered=0;(void)matrix;(void)e;
  CHECK(b->width==1024 && b->height==1024 && b->channels==4);
  double (*want)[4]=calloc(1024*1024,sizeof(*want));CHECK(want);
  for(unsigned i=0;i<TRIANGLES;i++) {
    const triangle *t=shapes+i;
    const int *x=t->x,*y=t->y;
    int area=(x[1]-x[0])*(y[2]-y[0])-(y[1]-y[0])*(x[2]-x[0]),lo[2]={2048,2048},hi[2]={0,0};
    if(!area) continue;
    for(unsigned k=0;k<3;k++) {
      if(x[k]<lo[0]) lo[0]=x[k];
      if(x[k]>hi[0]) hi[0]=x[k];
      if(y[k]<lo[1]) lo[1]=y[k];
      if(y[k]>hi[1]) hi[1]=y[k];
    }
    for(int py=lo[1]|1;py<=hi[1] && py<2048;py+=2) for(int px=lo[0]|1;px<=hi[0] && px<2048;px+=2) {
      int w[3],inside=1;
      for(unsigned k=0;k<3;k++) {
        unsigned m=(k+1)%3,n=(k+2)%3;
        w[k]=(x[m]-px)*(y[n]-py)-(y[m]-py)*(x[n]-px);
        if(area<0 ? w[k]>0 : w[k]<0) inside=0;
      }
      if(!inside) continue;
      double *q=want[(size_t)(py>>1)*1024+(px>>1)];
      for(unsigned k=0;k<3;k++) {
        unsigned c=components==3 ? k : 0;
        q[k]=(w[0]*(double)t->rgb[0][c]+w[1]*(double)t->rgb[1][c]+w[2]*(double)t->rgb[2][c])/area;
      }
      q[3]=255;
    }
  }
  for(unsigned y=0;y<1024;y++) for(unsigned x=0;x<1024;x++) {
    const unsigned char *p=at(b,x,y);const double *q=want[(size_t)y*1024+x];
    CHECK(p[3]==q[3]);
    covered+=p[3]!=0;
    CHECK(fabs(p[0]-q[0])<=.5+1e-6 && fabs(p[1]-q[1])<=.5+1e-6 && fabs(p[2]-q[2])<=.5+1e-6);
  }
  free(want);
  CHECK(covered>200000 && covered<900000);
  return EXR_OK;
}
static void triangles(unsigned components) {
  static unsigned char data[TRIANGLES*3*8];
  unsigned char *p=data;char dict[240];
  for(unsigned i=0;i<TRIANGLES;i++) {
    triangle *t=shapes+i;
    /* Two corners fix the texture, then large, narrow and small shapes. */
    unsigned reach=i<12 ? 900 : i<80 ? 200 : 36;
    int x=(int)(random_bits()%2049),y=(int)(random_bits()%2049);
    for(unsigned k=0;k<3;k++) {
      int step=i%3 ? 2 : 1;
      t->x[k]=x+(int)(random_bits()%(2*reach+1))-(int)reach;
      t->y[k]=y+(int)(random_bits()%(2*reach+1))-(int)reach;
      if(i>=40 && i<50) t->y[k]=y+(int)k*(int)(reach/2),t->x[k]=x+(int)(random_bits()%3);
      t->x[k]=(t->x[k]<0 ? 0 : t->x[k]>2048 ? 2048 : t->x[k])/step*step;
      t->y[k]=(t->y[k]<0 ? 0 : t->y[k]>2048 ? 2048 : t->y[k])/step*step;
      for(unsigned c=0;c<3;c++) t->rgb[k][c]=(unsigned char)(random_bits()&255);
    }
    if(i<2) for(unsigned k=0;k<3;k++) {
      t->x[k]=i ? 2048-(k==1)*600 : (k==1)*600;
      t->y[k]=i ? 2048-(k==2)*500 : (k==2)*500;
    }
    for(unsigned k=0;k<3;k++) {
      *p++=0;*p++=(unsigned char)(t->x[k]>>8);*p++=(unsigned char)t->x[k];
      *p++=(unsigned char)(t->y[k]>>8);*p++=(unsigned char)t->y[k];
      for(unsigned c=0;c<components;c++) *p++=t->rgb[k][c];
    }
  }
  snprintf(dict,sizeof(dict),"/ShadingType 4 /ColorSpace /Device%s /BitsPerCoordinate 16 /BitsPerComponent 8 "
           "/BitsPerFlag 8 /Decode [0 65535 0 65535 0 1%s]",components==3 ? "RGB" : "Gray",components==3 ? " 0 1 0 1" : "");
  exr_fixed_document *doc=mesh_document(1024,".5 0 0 .5 0 0 cm /S sh",dict,data,(size_t)(p-data));
  exr_draw_sink_ex sink={0};
  sink.struct_size=sizeof(sink);sink.base.context=&components;sink.base.path=no_path;sink.shading=check_triangles;
  OK(exr_fixed_draw_ex(doc,0,NULL,&sink,NULL,&error));
  /* The image has many transparent holes. Columns of a narrow tile are
     too short for the separable filter, so they check it at the edges. */
  static const double scales[]={.3125,.37};
  for(unsigned s=0;s<2;s++) {
    exr_bitmap whole={0};exr_fixed_render_options options={0};
    options.channels=4;options.background=0x3468c0ff;
    OK(exr_fixed_render(doc,0,scales[s],&options,&whole,&error));
    for(unsigned x=0;x<whole.width;x+=90) {
      exr_bitmap tile={0};unsigned w=whole.width-x<90 ? whole.width-x : 90;
      OK(exr_fixed_render_tile(doc,0,scales[s],x,0,w,whole.height,&options,&tile,&error));
      for(unsigned y=0;y<whole.height;y++) CHECK(!memcmp(at(&whole,x,y),at(&tile,0,y),4*(size_t)w));
      exr_bitmap_free(&tile);
    }
    exr_bitmap_free(&whole);
  }
  exr_bitmap b={0};exr_fixed_render_options opts={0};unsigned calls=0;
  opts.work_budget=1024;
  CHECK(exr_fixed_render_ex(doc,0,1,&opts,&b,&error)==EXR_LIMIT && !b.pixels);
  opts.work_budget=0;opts.control.cancelled=cancel_mesh;opts.control.context=&calls;
  CHECK(exr_fixed_render_ex(doc,0,1,&opts,&b,&error)==EXR_CANCELLED && !b.pixels);
  exr_fixed_free(doc);
}
int main(int argc,char **argv) {
  exr_bitmap a,b; unsigned char rgb[3];
  CHECK(argc==2); directory=argv[1];
  coverage(0);coverage(1);
  bilinear_patch(3);bilinear_patch(1);
  triangles(3);triangles(1);
  planar("shading-mesh6.pdf");
  planar("shading-mesh7.pdf");
  /* A planar tensor patch with regular interior poles is the same surface as the
     Coons patch: both documents must rasterise to identical bytes. */
  a=render("shading-mesh6.pdf"); b=render("shading-mesh7.pdf");
  CHECK(a.width==b.width && a.height==b.height && !memcmp(a.pixels,b.pixels,(size_t)a.stride*a.height));
  exr_bitmap_free(&a); exr_bitmap_free(&b);
  /* Interior poles pulled towards the corners deform the surface; the centre
     moves towards the blue/green side. MuPDF: (107,125,146). */
  a=render("shading-mesh7-bulge.pdf");
  near(&a,50,50,107,125,146,4);
  near(&a,25,75,50,160,75,4);
  near(&a,75,25,178,159,204,4);
  pixel(&a,50,50,rgb); CHECK(rgb[2]>rgb[0]+20);   /* visibly not the planar grey */
  exr_bitmap_free(&a);
  /* Include asymmetric positions. Reversing u and v at an off-diagonal
     point changes the cyan plate even when the other plates are correct. */
  a=render("shading-mesh7-cmyk.pdf");
  for(unsigned y=10;y<=90;y+=20) for(unsigned x=10;x<=90;x+=20) {
    unsigned expected[3];double u=(x+.5)/100,v=(y+.5)/100;
    cmyk_reference((const double[4]){v,(1-u)*(1-v)+u*v,(1-u)*(1-v),0},expected);
    near(&a,x,y,(unsigned char)expected[0],(unsigned char)expected[1],(unsigned char)expected[2],3);
  }
  exr_bitmap_free(&a);
  printf("%u native PDF type 6/7 mesh shading checks passed\n",checks);
  return 0;
}
