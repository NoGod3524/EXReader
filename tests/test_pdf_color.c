/* SPDX-License-Identifier: MIT */
#include "exreader.h"
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "cmyk_reference.h"
#ifdef EXR_ENABLE_ICC
#include <math.h>
static int cancelled_later(void *context) { unsigned *remaining=context;return (*remaining)--==0; }
#include <lcms2.h>
#endif
static exr_error error; static unsigned checks; static const char *scenario;
#define CHECK(x) do { checks++; if(!(x)) { fprintf(stderr,"%s line %d: %s (%d %s)\n",scenario,__LINE__,#x,error.code,error.message); exit(1); } } while(0)
#define OK(x) CHECK((x)==EXR_OK)
#define D65 "/WhitePoint [.95047 1 1.08883]"
#define D50 "/WhitePoint [.96422 1 .82521]"
#define CG "[/CalGray << " D65 " >>]"
#define CG2 "[/CalGray << " D65 " /Gamma 2.2 >>]"
#define CR "[/CalRGB << " D65 " /Matrix [.4124564 .2126729 .0193339 .3575761 .7151522 .1191920 .1804375 .0721750 .9503041] >>]"
#define LAB "[/Lab << " D65 " /Range [-128 127 -128 127] >>]"
typedef struct { unsigned char *data; size_t size,capacity; } buffer;
static void bytes(buffer *b,const void *data,size_t n) { if(n>b->capacity-b->size) { size_t cap=b->capacity ? b->capacity : 4096; while(cap-b->size<n) cap*=2; b->data=realloc(b->data,cap); CHECK(b->data); b->capacity=cap; } if(n) memcpy(b->data+b->size,data,n); b->size+=n; }
static void add(buffer *b,const char *text) { bytes(b,text,strlen(text)); }
static void object(buffer *b,size_t *offset,unsigned id,const char *body) { char row[64]; offset[id]=b->size; snprintf(row,sizeof(row),"%u 0 obj\n",id); add(b,row); add(b,body); add(b,"\nendobj\n"); }
static void stream(buffer *b,size_t *offset,unsigned id,const char *dict,const void *data,size_t size) { char row[2048]; offset[id]=b->size; snprintf(row,sizeof(row),"%u 0 obj\n<< %s /Length %zu >>\nstream\n",id,dict,size); add(b,row); bytes(b,data,size); add(b,"\nendstream\nendobj\n"); }
static buffer book_profile_image(const char *definition,const buffer *content,const char *image_dict,const void *samples,size_t sample_size,const char *icc_dict,const char *form,const char *extra,const void *profile,size_t profile_size,unsigned width,unsigned height) {
  buffer b={0}; size_t offset[11],xref; char row[8192]; unsigned i;
  add(&b,"%PDF-1.7\n"); object(&b,offset,1,"<< /Type /Catalog /Pages 2 0 R >>"); object(&b,offset,2,"<< /Type /Pages /Count 1 /Kids [3 0 R] >>");
  snprintf(row,sizeof(row),"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 64 32] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> /XObject << /Im 7 0 R /Fm 8 0 R >> /ColorSpace << /S %s /Alias /S /Base " CG " >> >> >>",definition); object(&b,offset,3,row);
  stream(&b,offset,4,"",content->data,content->size); object(&b,offset,5,"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>");
  stream(&b,offset,6,icc_dict ? icc_dict : "/N 3",profile,profile_size);
  snprintf(row,sizeof(row),"/Type /XObject /Subtype /Image /Width %u /Height %u /BitsPerComponent 8 /ColorSpace %s %s",width,height,definition,image_dict ? image_dict : ""); stream(&b,offset,7,row,samples,sample_size);
  stream(&b,offset,8,"/Type /XObject /Subtype /Form /BBox [0 0 64 32] /Resources << /ColorSpace << /S 10 0 R /Base " CG2 " >> >>",form,form ? strlen(form) : 0);
  stream(&b,offset,9,"","\x00\x80\xff",3); object(&b,offset,10,extra ? extra : "[/Indexed /Base 0 <80>]");
  xref=b.size; add(&b,"xref\n0 11\n0000000000 65535 f \n"); for(i=1;i<11;i++) { snprintf(row,sizeof(row),"%010zu 00000 n \n",offset[i]); add(&b,row); }
  snprintf(row,sizeof(row),"trailer\n<< /Size 11 /Root 1 0 R >>\nstartxref\n%zu\n%%%%EOF\n",xref); add(&b,row); return b;
}
static buffer book_profile(const char *definition,const buffer *content,const char *image_dict,const void *samples,size_t sample_size,const char *icc_dict,const char *form,const char *extra,const void *profile,size_t profile_size) {
  return book_profile_image(definition,content,image_dict,samples,sample_size,icc_dict,form,extra,profile,profile_size,1,1);
}
static buffer book_extra(const char *definition,const buffer *content,const char *image_dict,const void *samples,size_t sample_size,const char *icc_dict,const char *form,const char *extra) {
  return book_profile(definition,content,image_dict,samples,sample_size,icc_dict,form,extra,NULL,0);
}
static buffer book(const char *definition,const buffer *content,const char *image_dict,const void *samples,size_t sample_size,const char *icc_dict,const char *form) {
  return book_extra(definition,content,image_dict,samples,sample_size,icc_dict,form,NULL);
}
static exr_fixed_document *opened(const buffer *b) { exr_fixed_document *d=NULL; OK(exr_fixed_open_memory(EXR_PDF,b->data,b->size,NULL,&d,&error)); return d; }
static exr_bitmap rendered(exr_fixed_document *d) { exr_bitmap image={0}; OK(exr_fixed_render(d,0,1,NULL,&image,&error)); CHECK(image.width==64 && image.height==32); return image; }
static void label(buffer *b) { add(b," BT /F1 8 Tf 3 Tr (Z) Tj ET "); }
static void text(exr_fixed_document *d) { exr_fixed_text *t=NULL; size_t n; OK(exr_fixed_load_text(d,0,NULL,&t,&error)); CHECK(!strcmp(exr_fixed_text_string(t,&n),"Z") && n==1); exr_fixed_text_free(t); }
static void pixel(const exr_bitmap *image,unsigned x,unsigned y,const unsigned expected[3],unsigned tolerance) { const unsigned char *p=image->pixels+(image->height-y-1)*image->stride+x*4; unsigned i; for(i=0;i<3;i++) CHECK(abs((int)p[i]-(int)expected[i])<=(int)tolerance); CHECK(p[3]==255); }
static void save(const buffer *b,const char *directory,const char *name) { char path[4096]; FILE *f; if(!directory || !name) return; snprintf(path,sizeof(path),"%s/%s",directory,name); f=fopen(path,"wb"); CHECK(f); CHECK(fwrite(b->data,1,b->size,f)==b->size); CHECK(!fclose(f)); }
static void same_color_extra(const char *definition,const char *components,const char *dict,const void *samples,size_t sample_size,const char *icc,const unsigned expected[3],const char *directory,const char *name,const char *extra) {
  buffer content={0},b; exr_fixed_document *d; exr_bitmap image;
  add(&content,"/S cs "); add(&content,components); add(&content," sc 0 0 8 8 re f q 8 0 0 8 10 0 cm /Im Do Q q 8 0 0 8 20 0 cm BI /W 1 /H 1 /BPC 8 /CS /S "); add(&content,dict ? dict : ""); add(&content," ID "); bytes(&content,samples,sample_size); add(&content,"\nEI Q"); label(&content);
  b=book_extra(definition,&content,dict,samples,sample_size,icc,NULL,extra); d=opened(&b); image=rendered(d); pixel(&image,4,4,expected,1); pixel(&image,14,4,expected,1); pixel(&image,24,4,expected,1);
  text(d); save(&b,directory,name); exr_bitmap_free(&image); exr_fixed_free(d); free(b.data); free(content.data);
}
static void same_color(const char *definition,const char *components,const char *dict,const void *samples,size_t sample_size,const char *icc,const unsigned expected[3],const char *directory,const char *name) {
  same_color_extra(definition,components,dict,samples,sample_size,icc,expected,directory,name,NULL);
}
static void calibrated(const char *directory) {
  static const unsigned gray188[]={188,188,188},gray129[]={129,129,129},gray119[]={119,119,119},rgb[]={188,137,225},red[]={255,0,0},white[]={255,255,255},black[]={0,0,0};
  scenario="CalGray linear luminance is encoded to sRGB"; same_color(CG,".5019607843137255",NULL,"\x80",1,NULL,gray188,directory,"pdf-color-calgray.pdf");
  scenario="CalGray gamma"; same_color(CG2,".5019607843137255",NULL,"\x80",1,NULL,gray129,NULL,NULL);
  scenario="CalRGB matrix column order and transfer"; same_color(CR,".5019607843137255 .2509803921568627 .7529411764705882",NULL,"\x80\x40\xc0",3,NULL,rgb,directory,"pdf-color-calrgb.pdf");
  scenario="CalRGB primaries"; same_color(CR,"1 0 0",NULL,"\xff\x00\x00",3,NULL,red,NULL,NULL);
  scenario="D50 Bradford white adaptation"; same_color("[/CalRGB << " D50 " /Matrix [.4360747 .2225045 .0139322 .3850649 .7168786 .0971045 .1430804 .0606169 .7141733] >>]",".5019607843137255 .2509803921568627 .7529411764705882",NULL,"\x80\x40\xc0",3,NULL,rgb,NULL,NULL);
  scenario="Lab default Decode uses L/a/b ranges"; same_color(LAB,"50.19607843137255 0 0",NULL,"\x80\x80\x80",3,NULL,gray119,directory,"pdf-color-lab.pdf");
  scenario="Lab D50 neutral and explicit Decode"; same_color("[/Lab << " D50 " /Range [-128 127 -128 127] >>]","50 0 0","/Decode [50 50 0 0 0 0]","\x00\x00\x00",3,NULL,gray119,NULL,NULL);
  scenario="CalGray diffuse black compensation"; same_color("[/CalGray << " D65 " /BlackPoint [.095047 .1 .108883] >>]",".55","/Decode [.55 .55]","\x00",1,NULL,gray188,NULL,NULL);
  scenario="CIE component clamping high"; same_color(CG,"2","/Decode [2 2]","\x00",1,NULL,white,NULL,NULL);
  scenario="CIE component clamping low"; same_color(CG,"-1","/Decode [-1 -1]","\x00",1,NULL,black,NULL,NULL);
}
static void indexed_icc(const char *directory) {
  static const unsigned gray188[]={188,188,188},gray119[]={119,119,119},gray128[]={128,128,128},rgb[]={128,64,192},white[]={255,255,255},black[]={0,0,0};
  scenario="Indexed CalGray palette and rounded vector index"; same_color("[/Indexed " CG " 2 9 0 R]",".7",NULL,"\x01",1,NULL,gray188,directory,"pdf-color-indexed.pdf");
  scenario="Indexed Lab table bytes scale to its ranges"; same_color("[/Indexed " LAB " 0 <808080>]","0",NULL,"\x00",1,NULL,gray119,NULL,NULL);
  scenario="Indexed ICC Alternate table"; same_color("[/Indexed [/ICCBased 6 0 R] 1 <0080>]","1",NULL,"\x01",1,"/N 1 /Alternate " CG,gray188,NULL,NULL);
  scenario="ICCBased absent Alternate chooses DeviceGray"; same_color("[/ICCBased 6 0 R]",".5019607843137255",NULL,"\x80",1,"/N 1",gray128,NULL,NULL);
  scenario="ICCBased absent Alternate chooses DeviceRGB"; same_color("[/ICCBased 6 0 R]",".5019607843137255 .2509803921568627 .7529411764705882",NULL,"\x80\x40\xc0",3,"/N 3",rgb,NULL,NULL);
  scenario="ICCBased explicit CalGray Alternate"; same_color("[/ICCBased 6 0 R]",".5019607843137255",NULL,"\x80",1,"/N 1 /Alternate " CG,gray188,directory,"pdf-color-icc-alternate.pdf");
  scenario="ICC Range is clipped before Alternate without rescaling"; same_color("[/ICCBased 6 0 R]","15",NULL,"\x80",1,"/N 1 /Range [10 20] /Alternate /DeviceGray",white,NULL,NULL);
  scenario="ICC negative Range clips in Alternate without rescaling"; same_color("[/ICCBased 6 0 R]","-1.5",NULL,"\x80",1,"/N 1 /Range [-2 -1] /Alternate /DeviceGray",black,NULL,NULL);
  scenario="ICC Lab Alternate retains its native component ranges"; same_color("[/ICCBased 6 0 R]","50.19607843137255 0 0",NULL,"\x80\x80\x80",3,"/N 3 /Range [0 100 -128 127 -128 127] /Alternate " LAB,gray119,NULL,NULL);
}
static void state_scopes(const char *directory) {
  buffer content={0},b; exr_fixed_document *d; exr_bitmap image; static const unsigned gray188[]={188,188,188},gray129[]={129,129,129},black[]={0,0,0},white[]={255,255,255};
  scenario="q/Q preserves source Indexed state and resets with direct colour"; add(&content,"/S cs 1 sc q 1 0 0 rg Q 2 sc 0 0 8 8 re f /S cs 10 0 8 8 re f "); label(&content); b=book("[/Indexed " CG " 2 9 0 R]",&content,NULL,"\x01",1,NULL,NULL); d=opened(&b); image=rendered(d); pixel(&image,4,4,white,0); pixel(&image,14,4,black,0); text(d); exr_bitmap_free(&image); exr_fixed_free(d); free(b.data); content.size=0;
  scenario="same colour space object resolves bases in each Form resource scope"; add(&content,"/S cs 0 sc 0 0 8 8 re f /Fm Do "); label(&content); b=book("10 0 R",&content,NULL,"\x00",1,NULL,"/S cs 0 sc 10 0 8 8 re f"); d=opened(&b); image=rendered(d); pixel(&image,4,4,gray188,1); pixel(&image,14,4,gray129,1); text(d); save(&b,directory,"pdf-color-form-scope.pdf"); exr_bitmap_free(&image); exr_fixed_free(d); free(b.data); content.size=0;
  scenario="ICC CMYK initial colour is all-zero white"; add(&content,"/S cs 0 0 8 8 re f /DeviceCMYK cs 10 0 8 8 re f "); label(&content); b=book("[/ICCBased 6 0 R]",&content,NULL,"\x00\x00\x00\x00",4,"/N 4",NULL); d=opened(&b); image=rendered(d); pixel(&image,4,4,white,0); { unsigned rgb[3];cmyk_reference((const double[4]){0,0,0,1},rgb);pixel(&image,14,4,rgb,0); } exr_bitmap_free(&image); exr_fixed_free(d); free(b.data); free(content.data);
}
static int cancelled(void *context) { (void)context; return 1; }
static void bad_cases(void) {
  static const char *bad[]={"[/CalGray << >>]","[/CalGray << /WhitePoint [0 1 1] >>]","[/CalGray << /WhitePoint [1 .5 1] >>]","[/CalGray << " D65 " /Gamma 0 >>]","[/CalGray << " D65 " /Gamma -1 >>]","[/CalGray << " D65 " /BlackPoint [-1 0 0] >>]","[/CalGray << " D65 " /BlackPoint [1 1 1] >>]","[/CalRGB << " D65 " /Gamma [1 1] >>]","[/CalRGB << " D65 " /Matrix [1 0 0] >>]","[/Lab << " D65 " /Range [1 -1 -2 2] >>]","[/Lab << " D65 " /Range [1 2 3] >>]","[/Indexed /DeviceRGB 256 <>]","[/Indexed /DeviceRGB 1 <00>]","[/Indexed [/Indexed /DeviceRGB 0 <000000>] 0 <00>]","[/ICCBased << /N 3 >>]","/S","[/Pattern]"};
  buffer c={0},b; exr_fixed_document *d; exr_bitmap image={0}; size_t i;
  add(&c,"/S cs 0 0 8 8 re f "); label(&c);
  for(i=0;i<sizeof(bad)/sizeof(*bad);i++) { scenario=bad[i]; b=book(bad[i],&c,NULL,"\x00",1,NULL,NULL); d=opened(&b); CHECK(exr_fixed_render(d,0,1,NULL,&image,&error)==EXR_FORMAT && !image.pixels); text(d); exr_fixed_free(d); free(b.data); }
  { const char *invalid[]={"/N 2","/N 1 /Range [1 0]","/N 3 /Range [0 1]","/N 1 /Alternate /DeviceRGB","/N 3 /Alternate [/ICCBased 6 0 R]"}; for(i=0;i<sizeof(invalid)/sizeof(*invalid);i++) { scenario=invalid[i]; b=book("[/ICCBased 6 0 R]",&c,NULL,"\x00",1,invalid[i],NULL); d=opened(&b); CHECK(exr_fixed_render(d,0,1,NULL,&image,&error)==EXR_FORMAT && !image.pixels); exr_fixed_free(d); free(b.data); } }
  scenario="cancellation before colour work"; b=book(CG,&c,NULL,"\x00",1,NULL,NULL); d=opened(&b); { exr_fixed_render_options options={0}; options.control.cancelled=cancelled; CHECK(exr_fixed_render(d,0,1,&options,&image,&error)==EXR_CANCELLED && !image.pixels); } exr_fixed_free(d); free(b.data);
  free(c.data);
}
#define RED_FUNCTION "<< /FunctionType 2 /Domain [0 1] /C0 [1 1 1] /C1 [1 0 0] /N 1 >>"
#define BLUE_FUNCTION "<< /FunctionType 2 /Domain [0 1] /C0 [1 1 1] /C1 [0 0 1] /N 1 >>"
static void separation(const char *directory) {
  static const unsigned pink[]={255,191,191},gray64[]={64,64,64},gray128[]={128,128,128};
  unsigned red128[3];cmyk_reference((const double[4]){0,128/255.,128/255.,0},red128);
  static const unsigned blue128[]={128,128,255},blue[]={0,0,255},red64[]={255,64,64};
  scenario="Separation exponential RGB transform for paths/XObject/inline";
  same_color("[/Separation /Spot /DeviceRGB << /FunctionType 2 /Domain [0 1] /C0 [1 1 1] /C1 [1 0 0] /N 2 >>]",".5019607843137255",NULL,"\x80",1,NULL,pink,directory,"pdf-color-spot-exponential.pdf");
  scenario="Separation default C0/C1 scalar transform";
  same_color("[/Separation /Spot /DeviceGray << /FunctionType 2 /Domain [0 1] /N 2 >>]",".5019607843137255",NULL,"\x80",1,NULL,gray64,NULL,NULL);
  scenario="Separation CMYK alternate";
  same_color("[/Separation /Spot /DeviceCMYK << /FunctionType 2 /Domain [0 1] /C0 [0 0 0 0] /C1 [0 1 1 0] /N 1 >>]",".5019607843137255",NULL,"\x80",1,NULL,red128,NULL,NULL);
  scenario="Separation domain and range clipping";
  same_color("[/Separation /Spot /DeviceGray << /FunctionType 2 /Domain [.25 .75] /Range [0 .5] /C0 [0] /C1 [2] /N 1 >>]","0","/Decode [0 0]","\x00",1,NULL,gray128,NULL,NULL);
  scenario="Negative integer exponent on a strictly negative domain";
  same_color("[/Separation /Spot /DeviceGray << /FunctionType 2 /Domain [-3 -2] /N -2 >>]","0","/Decode [0 0]","\x00",1,NULL,gray64,NULL,NULL);
  scenario="Fractional exponent and null optional entries";
  same_color("[/Separation /Spot /DeviceGray << /FunctionType 2 /Domain [0 1] /C0 null /C1 null /Range null /N .5 >>]",".25","/Decode [.25 .25]","\x00",1,NULL,gray128,NULL,NULL);
  scenario="Stitching second subdomain with reversed encoding";
  same_color("[/Separation /Spot /DeviceRGB << /FunctionType 3 /Domain [0 1] /Functions [" RED_FUNCTION " " BLUE_FUNCTION "] /Bounds [.5] /Encode [0 1 1 0] >>]",".75","/Decode [.75 .75]","\x00",1,NULL,blue128,directory,"pdf-color-spot-stitch.pdf");
  scenario="Stitching half-open boundary chooses second subfunction";
  same_color("[/Separation /Spot /DeviceRGB << /FunctionType 3 /Domain [0 1] /Functions [" RED_FUNCTION " " BLUE_FUNCTION "] /Bounds [.5] /Encode [0 1 1 0] >>]",".5","/Decode [.5 .5]","\x00",1,NULL,blue,NULL,NULL);
  scenario="Stitching single child inverts its domain";
  same_color("[/Separation /Spot /DeviceRGB << /FunctionType 3 /Domain [0 1] /Functions [" RED_FUNCTION "] /Bounds [] /Encode [1 0] >>]",".25","/Decode [.25 .25]","\x00",1,NULL,red64,NULL,NULL);
  scenario="Stitching zero-width last subdomain uses first encode";
  same_color("[/Separation /Spot /DeviceRGB << /FunctionType 3 /Domain [0 1] /Functions [" RED_FUNCTION " " RED_FUNCTION "] /Bounds [1] /Encode [0 1 .25 .75] >>]","1","/Decode [1 1]","\x00",1,NULL,pink,NULL,NULL);
  scenario="Stitching applies its own output range";
  same_color("[/Separation /Spot /DeviceGray << /FunctionType 3 /Domain [0 1] /Range [.5 1] /Functions [<< /FunctionType 2 /Domain [0 1] /N 1 >>] /Bounds [] /Encode [0 1] >>]",".25","/Decode [.25 .25]","\x00",1,NULL,gray128,NULL,NULL);
  scenario="None colorant leaves previous fill and gstate alpha intact";
  { buffer c={0},b; exr_fixed_document *d; exr_bitmap image; static const unsigned green[]={0,255,0},red[]={255,0,0};
    add(&c,"0 1 0 rg 0 0 64 16 re f /S cs 1 sc 0 0 8 8 re f q 8 0 0 8 10 0 cm /Im Do Q q 8 0 0 8 20 0 cm BI /W 1 /H 1 /BPC 8 /CS /S ID "); bytes(&c,"\xff",1); add(&c,"\nEI Q /S CS 1 SC 4 w 0 4 m 28 4 l S 1 0 0 RG 40 4 m 48 4 l S 1 0 0 rg 30 0 8 8 re f q /S cs 1 sc 50 0 8 8 re f Q 60 0 4 8 re f"); label(&c);
    b=book_extra("[/Separation /None /DeviceRGB 10 0 R]",&c,NULL,"\xff",1,NULL,NULL,"<< /FunctionType 4 /Domain [0 1] /Range [0 1 0 1 0 1] /Length 13 >>\nstream\n{ pop 1 0 0 }\nendstream"); d=opened(&b); image=rendered(d);
    pixel(&image,4,4,green,0);pixel(&image,14,4,green,0);pixel(&image,24,4,green,0);pixel(&image,34,4,red,0);pixel(&image,44,4,red,0);pixel(&image,54,4,green,0);pixel(&image,62,4,red,0);text(d);
    exr_bitmap_free(&image);exr_fixed_free(d);free(b.data);free(c.data);
  }
  scenario="Default tint is one on cs selection";
  { buffer c={0},b; exr_fixed_document *d; exr_bitmap image; static const unsigned red[]={255,0,0}; add(&c,"/S cs 0 0 8 8 re f");label(&c);
    b=book("[/Separation /Spot /DeviceRGB " RED_FUNCTION "]",&c,NULL,"\x00",1,NULL,NULL);d=opened(&b);image=rendered(d);pixel(&image,4,4,red,0);text(d);
    exr_bitmap_free(&image);exr_fixed_free(d);free(b.data);free(c.data);
  }
}
static void registration(const char *directory) {
  static const unsigned black[]={0,0,0},white[]={255,255,255},gray127[]={127,127,127},gray191[]={191,191,191},red[]={255,0,0};
  scenario="Registration All ignores its red alternate tint transform";
  same_color("[/Separation /All /DeviceRGB " RED_FUNCTION "]",".5019607843137255",NULL,"\x80",1,NULL,gray127,directory,"pdf-color-registration.pdf");
  scenario="Registration tint zero is white";
  same_color("[/Separation /All /DeviceRGB " RED_FUNCTION "]","0",NULL,"\x00",1,NULL,white,NULL,NULL);
  scenario="Registration tint one is black";
  same_color("[/Separation /All /DeviceRGB " RED_FUNCTION "]","1",NULL,"\xff",1,NULL,black,NULL,NULL);
  scenario="Registration Decode and reversed ink polarity";
  same_color("[/Separation /All /DeviceGray << /FunctionType 2 /Domain [0 1] /N 1 >>]",".25","/Decode [.25 .25]","\x00",1,NULL,gray191,NULL,NULL);
  scenario="Registration out-of-range tint clamps";
  same_color("[/Separation /All /DeviceRGB " RED_FUNCTION "]","2","/Decode [2 2]","\x00",1,NULL,black,NULL,NULL);
  scenario="Indexed registration palette";
  same_color("[/Indexed [/Separation /All /DeviceRGB " RED_FUNCTION "] 0 <80>]","0",NULL,"\x00",1,NULL,gray127,NULL,NULL);
  scenario="Registration escaped All name and equivalent gray reference";
  same_color("[/Separation /#41ll /DeviceGray << /FunctionType 2 /Domain [0 1] /C0 [1] /C1 [0] /N 1 >>]",".5019607843137255",NULL,"\x80",1,NULL,gray127,directory,"pdf-color-registration-gray.pdf");
  scenario="Registration defaults, stroke and restored/direct color states";
  { buffer c={0},b; exr_fixed_document *d; exr_bitmap image;
    add(&c,"1 0 0 rg /S cs 0 0 8 8 re f q .25 sc 10 0 8 8 re f Q 20 0 8 8 re f /S CS 4 w 30 4 m 38 4 l S 1 0 0 rg 40 0 8 8 re f"); label(&c);
    b=book("[/Separation /All /DeviceRGB " RED_FUNCTION "]",&c,NULL,"\x00",1,NULL,NULL); d=opened(&b); image=rendered(d);
    pixel(&image,4,4,black,0);pixel(&image,14,4,gray191,1);pixel(&image,24,4,black,0);pixel(&image,34,4,black,0);pixel(&image,44,4,red,0);text(d);
    save(&b,directory,"pdf-color-registration-state.pdf"); exr_bitmap_free(&image);exr_fixed_free(d);free(b.data);free(c.data);
  }
  scenario="Registration in an inherited Form scope";
  { buffer c={0},b; exr_fixed_document *d; exr_bitmap image;
    add(&c,"/S cs .25 sc /Fm Do");label(&c);
    b=book("[/Separation /All /DeviceRGB " RED_FUNCTION "]",&c,NULL,"\x00",1,NULL,"0 0 8 8 re f");d=opened(&b);image=rendered(d);pixel(&image,4,4,gray191,1);
    exr_bitmap_free(&image);exr_fixed_free(d);free(b.data);free(c.data);
  }
  scenario="Registration cannot be a Separation alternate";
  { buffer c={0},b; exr_fixed_document *d; exr_bitmap image={0}; add(&c,"/S cs .5 sc 0 0 8 8 re f");
    b=book("[/Separation /Spot [/Separation /All /DeviceRGB " RED_FUNCTION "] << /FunctionType 2 /Domain [0 1] /N 1 >>]",&c,NULL,"\x00",1,NULL,NULL);d=opened(&b);
    CHECK(exr_fixed_render(d,0,1,NULL,&image,&error)==EXR_FORMAT && !image.pixels);exr_fixed_free(d);free(b.data);free(c.data);
  }
}
static void devicen(const char *directory) {
  const char *program="{ 2 copy mul 1 exch sub }"; char function[4096];
  static const unsigned rgb[]={64,128,223},identity[]={64,128,192},clipped[]={64,230,198},pink[]={255,127,127};
  snprintf(function,sizeof(function),"<< /FunctionType 4 /Domain [0 1 0 1] /Range [0 1 0 1 0 1] /Length %zu >>\nstream\n%s\nendstream",strlen(program),program);
  scenario="DeviceN two inputs preserve stack order across paths and images";
  same_color_extra("[/DeviceN [/Spot /Varnish] /DeviceRGB 10 0 R]",".25 .5","/Decode [.25 .25 .5 .5]","\x00\x00",2,NULL,rgb,directory,"pdf-color-devicen-two.pdf",function);
  scenario="DeviceN NChannel attributes use the same composite tint transform";
  same_color_extra("[/DeviceN [/Spot /Varnish] /DeviceRGB 10 0 R << /Subtype /NChannel >>]",".25 .5","/Decode [.25 .25 .5 .5]","\x00\x00",2,NULL,rgb,NULL,NULL,function);
  scenario="DeviceN per-input Domain clipping";
  snprintf(function,sizeof(function),"<< /FunctionType 4 /Domain [.25 .75 .1 .9] /Range [0 1 0 1 0 1] /Length %zu >>\nstream\n%s\nendstream",strlen(program),program);
  same_color_extra("[/DeviceN [/A /B] /DeviceRGB 10 0 R]","-2 2","/Decode [-2 -2 2 2]","\x00\x00",2,NULL,clipped,NULL,NULL,function);
  scenario="DeviceN per-output Range clipping";
  { static const unsigned bounded[]={64,64,191};
    snprintf(function,sizeof(function),"<< /FunctionType 4 /Domain [0 1 0 1] /Range [0 1 0 .25 0 .75] /Length %zu >>\nstream\n%s\nendstream",strlen(program),program);
    same_color_extra("[/DeviceN [/A /B] /DeviceRGB 10 0 R]",".25 .5","/Decode [.25 .25 .5 .5]","\x00\x00",2,NULL,bounded,NULL,NULL,function);
  }
  scenario="Three-input DeviceN identity";
  same_color_extra("[/DeviceN [/A /B /C] /DeviceRGB 10 0 R]",".2509803921568627 .5019607843137255 .7529411764705882",NULL,"\x40\x80\xc0",3,NULL,identity,directory,"pdf-color-devicen-three.pdf","<< /FunctionType 4 /Domain [0 1 0 1 0 1] /Range [0 1 0 1 0 1] /Length 3 >>\nstream\n{ }\nendstream");
  scenario="One-component DeviceN reuses scalar functions";
  same_color("[/DeviceN [/Spot] /DeviceRGB " RED_FUNCTION "]",".5019607843137255",NULL,"\x80",1,NULL,pink,NULL,NULL);
  scenario="DeviceN 32 components and 64 Decode entries";
  { char names[1024]="[/DeviceN [",domain[256]="",values[256]="",decode[512]="/Decode [",body[256]="{",row[32]; unsigned char samples[32]; unsigned i; static const unsigned gray[]={128,128,128};
    for(i=0;i<32;i++) { snprintf(row,sizeof(row),"/Ink%u ",i);strcat(names,row);strcat(domain,"0 1 ");strcat(values,".5 ");strcat(decode,".5 .5 ");samples[i]=128;if(i)strcat(body," pop"); }
    strcat(names,"] /DeviceGray 10 0 R]");strcat(decode,"]");strcat(body," }");
    snprintf(function,sizeof(function),"<< /FunctionType 4 /Domain [%s] /Range [0 1] /Length %zu >>\nstream\n%s\nendstream",domain,strlen(body),body);
    same_color_extra(names,values,decode,samples,32,NULL,gray,directory,"pdf-color-devicen-32.pdf",function);
    { buffer c={0},b; exr_fixed_document *d; exr_bitmap image; char mask[1024]; unsigned pass; static const unsigned green[]={0,255,0};
      add(&c,"0 1 0 rg 0 0 64 16 re f q 8 0 0 8 10 0 cm /Im Do Q");label(&c);
      for(pass=0;pass<2;pass++) {
        strcpy(mask,"/Mask [");for(i=0;i<32;i++)strcat(mask,pass && i==31 ? "129 129 " : "128 128 ");strcat(mask,"]");
        scenario="DeviceN 64-entry color-key mask compares all components";
        b=book_extra(names,&c,mask,samples,32,NULL,NULL,function);d=opened(&b);image=rendered(d);pixel(&image,14,4,pass ? gray : green,1);
        exr_bitmap_free(&image);exr_fixed_free(d);free(b.data);
      }
      free(c.data);
    }
    { buffer c={0},b; exr_fixed_document *d; exr_bitmap image={0}; strcpy(names,"[/DeviceN [");
      for(i=0;i<33;i++) { snprintf(row,sizeof(row),"/Ink%u ",i);strcat(names,row); }strcat(names,"] /DeviceGray 10 0 R]");
      scenario="DeviceN rejects 33 colorants before component reads";add(&c,"/S cs 0 0 8 8 re f");b=book_extra(names,&c,NULL,samples,32,NULL,NULL,function);d=opened(&b);
      CHECK(exr_fixed_render(d,0,1,NULL,&image,&error)==EXR_LIMIT && !image.pixels);exr_fixed_free(d);free(b.data);free(c.data);
    }
  }
  scenario="DeviceN all None components do not mark the page";
  { buffer c={0},b; exr_fixed_document *d; exr_bitmap image; static const unsigned green[]={0,255,0};
    add(&c,"0 1 0 rg 0 0 64 16 re f /S cs 1 1 scn 0 0 8 8 re f q 8 0 0 8 10 0 cm /Im Do Q");label(&c);
    b=book("[/DeviceN [/None /None] /DeviceRGB 10 0 R]",&c,NULL,"\xff\xff",2,NULL,NULL);d=opened(&b);image=rendered(d);pixel(&image,4,4,green,0);pixel(&image,14,4,green,0);text(d);
    exr_bitmap_free(&image);exr_fixed_free(d);free(b.data);free(c.data);
  }
  scenario="DeviceN default tints and q/Q/direct reset";
  { buffer c={0},b; exr_fixed_document *d; exr_bitmap image; static const unsigned yellow[]={255,255,0},black[]={0,0,0};
    add(&c,"/S cs 0 0 8 8 re f q .25 .5 scn 10 0 8 8 re f Q 20 0 8 8 re f 0 g 30 0 8 8 re f");label(&c);
    snprintf(function,sizeof(function),"<< /FunctionType 4 /Domain [0 1 0 1] /Range [0 1 0 1 0 1] /Length %zu >>\nstream\n%s\nendstream",strlen(program),program);
    b=book_extra("[/DeviceN [/A /B] /DeviceRGB 10 0 R]",&c,NULL,"\x00\x00",2,NULL,NULL,function);d=opened(&b);image=rendered(d);
    pixel(&image,4,4,yellow,0);pixel(&image,14,4,rgb,1);pixel(&image,24,4,yellow,0);pixel(&image,34,4,black,0);
    exr_bitmap_free(&image);exr_fixed_free(d);free(b.data);free(c.data);
  }
  { const char *invalid[]={"[/DeviceN [] /DeviceRGB 10 0 R]","[/DeviceN [/All] /DeviceRGB 10 0 R]","[/DeviceN [/A /A] /DeviceRGB 10 0 R]","[/DeviceN [/A 2] /DeviceRGB 10 0 R]","[/DeviceN [/A /B] /DeviceRGB 10 0 R 2]","[/DeviceN [/A /B] /DeviceRGB << /FunctionType 2 /Domain [0 1 0 1] /C0 [0 0 0] /C1 [1 1 1] /N 1 >>]"}; size_t i; buffer c={0};add(&c,"/S cs 0 0 8 8 re f");
    for(i=0;i<sizeof(invalid)/sizeof(*invalid);i++) { buffer b=book_extra(invalid[i],&c,NULL,"\x00",1,NULL,NULL,function);exr_fixed_document *d=opened(&b);exr_bitmap image={0};scenario=invalid[i];
      CHECK(exr_fixed_render(d,0,1,NULL,&image,&error)==EXR_FORMAT && !image.pixels);exr_fixed_free(d);free(b.data);
    }
    free(c.data);
  }
  /* Indirect DeviceN colorants force file->strings reallocs during resolve();
     duplicate detection must re-fetch name bytes instead of keeping stale pointers. */
  { unsigned duplicate; static const unsigned gray[]={128,128,128};
    for(duplicate=0;duplicate<2;duplicate++) {
      buffer b={0},c={0}; size_t offset[43],xref; char refs[512]="",domain[256]="",values[256]="",body[256]="{",row[256];
      unsigned i; exr_fixed_document *d; exr_bitmap image={0};
      for(i=0;i<32;i++) {
        snprintf(row,sizeof(row),"%u 0 R ",11+i); strcat(refs,row);
        strcat(domain,"0 1 "); strcat(values,".5 "); if(i) strcat(body," pop");
      }
      strcat(body," }");
      add(&c,"/S cs "); add(&c,values); add(&c,"scn 0 0 8 8 re f");
      add(&b,"%PDF-1.7\n");
      object(&b,offset,1,"<< /Type /Catalog /Pages 2 0 R >>");
      object(&b,offset,2,"<< /Type /Pages /Count 1 /Kids [3 0 R] >>");
      snprintf(row,sizeof(row),"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 64 32] /Contents 4 0 R /Resources << /ColorSpace << /S 5 0 R >> >> >>");
      object(&b,offset,3,row);
      stream(&b,offset,4,"",c.data,c.size);
      snprintf(function,sizeof(function),"[/DeviceN [%s] /DeviceGray 10 0 R]",refs);
      object(&b,offset,5,function);
      object(&b,offset,6,"null"); object(&b,offset,7,"null"); object(&b,offset,8,"null"); object(&b,offset,9,"null");
      snprintf(function,sizeof(function),"<< /FunctionType 4 /Domain [%s] /Range [0 1] /Length %zu >>\nstream\n%s\nendstream",domain,strlen(body),body);
      object(&b,offset,10,function);
      for(i=0;i<32;i++) {
        unsigned tag=(duplicate && i==31) ? 0 : i;
        char pad[112]; memset(pad,'a'+(tag%26),sizeof(pad)-1); pad[sizeof(pad)-1]=0;
        snprintf(row,sizeof(row),"/Ink%02u_%s",tag,pad);
        object(&b,offset,11+i,row);
      }
      xref=b.size; add(&b,"xref\n0 43\n0000000000 65535 f \n");
      for(i=1;i<43;i++) { snprintf(row,sizeof(row),"%010zu 00000 n \n",offset[i]); add(&b,row); }
      snprintf(row,sizeof(row),"trailer\n<< /Size 43 /Root 1 0 R >>\nstartxref\n%zu\n%%%%EOF\n",xref); add(&b,row);
      scenario=duplicate ? "DeviceN indirect duplicate colorant after strings realloc" : "DeviceN 32 indirect colorants across strings realloc";
      d=opened(&b);
      if(duplicate) { CHECK(exr_fixed_render(d,0,1,NULL,&image,&error)==EXR_FORMAT && !image.pixels); }
      else { image=rendered(d); pixel(&image,4,4,gray,1); exr_bitmap_free(&image); }
      exr_fixed_free(d); free(b.data); free(c.data);
    }
  }
}
static void bad_functions(void) {
  static const char *invalid[]={
    "<< /FunctionType 0 /Domain [0 1] >>", "<< /FunctionType 4 /Domain [0 1] >>", "<< /FunctionType 2 /N 1 >>",
    "<< /FunctionType 2 /Domain [0 1] >>", "<< /FunctionType 2 /Domain [0 1] /N -1 >>",
    "<< /FunctionType 2 /Domain [-1 1] /N .5 >>", "<< /FunctionType 2 /Domain [1 2] /N 10000000 >>",
    "<< /FunctionType 2 /Domain [0 1] /Range [1 0] /N 1 >>", "<< /FunctionType 2 /Domain [0 1] /C0 [0 1] /C1 [1 0] /N 1 >>",
    "<< /FunctionType 3 /Domain [0 1] /Functions [] /Bounds [] /Encode [] >>",
    "<< /FunctionType 3 /Domain [0 1] /Functions [<< /FunctionType 2 /Domain [0 1] /N 1 >>] /Bounds [1] /Encode [0 1] >>",
    "<< /FunctionType 3 /Domain [0 1] /Functions [<< /FunctionType 2 /Domain [0 1] /N 1 >>] /Bounds [] /Encode [0] >>"
  };
  size_t i; buffer c={0}; add(&c,"/S cs .5 sc 0 0 8 8 re f");
  for(i=0;i<sizeof(invalid)/sizeof(*invalid);i++) {
    char definition[2048]; buffer b; exr_fixed_document *d; exr_bitmap image={0}; scenario=invalid[i];
    snprintf(definition,sizeof(definition),"[/Separation /Spot /DeviceGray %s]",invalid[i]); b=book(definition,&c,NULL,"\x80",1,NULL,NULL); d=opened(&b);
    CHECK(exr_fixed_render(d,0,1,NULL,&image,&error)==EXR_FORMAT && !image.pixels); exr_fixed_free(d); free(b.data);
  }
  free(c.data);
}
static int cancel_function(void *context) { unsigned *calls=context; return ++*calls>10; }
static void function_graphs(void) {
  buffer c={0},graph={0},b; exr_fixed_document *d; exr_bitmap image={0}; size_t i,j;
  add(&c,"/S cs .5 sc 0 0 8 8 re f");
  scenario="Cyclic indirect function graph";
  b=book_extra("[/Separation /Spot /DeviceGray 10 0 R]",&c,NULL,"\x80",1,NULL,NULL,"<< /FunctionType 3 /Domain [0 1] /Functions [10 0 R] /Bounds [] /Encode [0 1] >>");
  d=opened(&b);CHECK(exr_fixed_render(d,0,1,NULL,&image,&error)==EXR_FORMAT && !image.pixels);exr_fixed_free(d);free(b.data);
  scenario="Function depth limit";
  for(i=0;i<17;i++) add(&graph,"<< /FunctionType 3 /Domain [0 1] /Functions [");
  add(&graph,"<< /FunctionType 2 /Domain [0 1] /N 1 >>");for(i=0;i<17;i++) add(&graph,"] /Bounds [] /Encode [0 1] >>"); bytes(&graph,"",1);
  b=book_extra("[/Separation /Spot /DeviceGray 10 0 R]",&c,NULL,"\x80",1,NULL,NULL,(char *)graph.data);
  d=opened(&b);CHECK(exr_fixed_render(d,0,1,NULL,&image,&error)==EXR_LIMIT && !image.pixels);exr_fixed_free(d);free(b.data);free(graph.data);graph=(buffer){0};
  scenario="Function node budget";
  add(&graph,"<< /FunctionType 3 /Domain [0 1] /Functions [");
  for(i=0;i<32;i++) {
    add(&graph,"<< /FunctionType 3 /Domain [0 1] /Functions [");
    for(j=0;j<32;j++) add(&graph,"<< /FunctionType 2 /Domain [0 1] /N 1 >> ");
    add(&graph,"] /Bounds [");for(j=1;j<32;j++) { char value[32];snprintf(value,sizeof(value),"%.8f ",j/32.0);add(&graph,value); }
    add(&graph,"] /Encode [");for(j=0;j<32;j++) add(&graph,"0 1 ");add(&graph,"] >> ");
  }
  add(&graph,"] /Bounds [");for(j=1;j<32;j++) { char value[32];snprintf(value,sizeof(value),"%.8f ",j/32.0);add(&graph,value); }
  add(&graph,"] /Encode [");for(j=0;j<32;j++) add(&graph,"0 1 ");add(&graph,"] >>");bytes(&graph,"",1);
  b=book_extra("[/Separation /Spot /DeviceGray 10 0 R]",&c,NULL,"\x80",1,NULL,NULL,(char *)graph.data);
  d=opened(&b);CHECK(exr_fixed_render(d,0,1,NULL,&image,&error)==EXR_LIMIT && !image.pixels);
  { unsigned calls=0;exr_fixed_render_options options={0};options.control.cancelled=cancel_function;options.control.context=&calls;
    CHECK(exr_fixed_render(d,0,1,&options,&image,&error)==EXR_CANCELLED && !image.pixels && calls>10);
  }
  exr_fixed_free(d);free(b.data);free(graph.data);free(c.data);
}
static void sampled(const char *directory) {
  const unsigned depths[]={1,2,4,8,12,16,24,32}; size_t k,i,bit;
  static const unsigned red127[]={255,127,127},gray191[]={191,191,191},white[]={255,255,255},gray138[]={138,138,138},gray76[]={76,76,76},gray62[]={62,62,62};
  for(k=0;k<sizeof(depths)/sizeof(*depths);k++) {
    unsigned bits=depths[k]; unsigned char packed[24]={0}; size_t size=(6*bits+7)/8; char stream[1024],hex[49],filename[80]; int n;
    for(i=0;i<6;i++) if(i<4) for(bit=0;bit<bits;bit++) { size_t at=i*bits+bit; packed[at/8]|=(unsigned char)(1u<<(7-at%8)); }
    for(i=0;i<size;i++) snprintf(hex+2*i,sizeof(hex)-2*i,"%02x",packed[i]);
    n=snprintf(stream,sizeof(stream),"<< /FunctionType 0 /Domain [0 1] /Range [0 1 0 1 0 1] /Size [2] /BitsPerSample %u /Filter /ASCIIHexDecode /Length %zu >>\nstream\n%s>\nendstream",bits,2*size+1,hex); CHECK(n>0 && (size_t)n<sizeof(stream));
    snprintf(filename,sizeof(filename),"pdf-color-sampled-%u.pdf",bits);scenario=filename;
    same_color_extra("[/Separation /Spot /DeviceRGB 10 0 R]",".5019607843137255",NULL,"\x80",1,NULL,red127,directory,filename,stream);
  }
  scenario="Sample table Encode reverses input";
  same_color_extra("[/Separation /Spot /DeviceGray 10 0 R]",".25","/Decode [.25 .25]","\x00",1,NULL,gray191,NULL,NULL,"<< /FunctionType 0 /Domain [0 1] /Range [0 1] /Size [2] /BitsPerSample 8 /Encode [1 0] /Filter /AHx /Length 5 >>\nstream\n00ff>\nendstream");
  scenario="Sample table Decode reverses output";
  same_color_extra("[/Separation /Spot /DeviceGray 10 0 R]",".25","/Decode [.25 .25]","\x00",1,NULL,gray191,NULL,NULL,"<< /FunctionType 0 /Domain [0 1] /Range [0 1] /Size [2] /BitsPerSample 8 /Decode [1 0] /Filter /AHx /Length 5 >>\nstream\n00ff>\nendstream");
  scenario="Single sample and zero-width input domain";
  same_color_extra("[/Separation /Spot /DeviceGray 10 0 R]",".5",NULL,"\x80",1,NULL,white,NULL,NULL,"<< /FunctionType 0 /Domain [.5 .5] /Range [0 1] /Size [1] /BitsPerSample 8 /Filter /AHx /Length 3 >>\nstream\nff>\nendstream");
  scenario="32-bit samples preserve low bytes and table index";
  same_color_extra("[/Separation /Spot /DeviceGray 10 0 R]",".6666666666666666","/Decode [.6666666666666666 .6666666666666666]","\x00",1,NULL,gray138,NULL,NULL,"<< /FunctionType 0 /Domain [0 1] /Range [0 1] /Size [4] /BitsPerSample 32 /Filter /AHx /Length 33 >>\nstream\n000000000123456789abcdefffffffff>\nendstream");
  scenario="32-bit sample least significant byte remains observable";
  same_color_extra("[/Separation /Spot /DeviceGray 10 0 R]","1","/Decode [1 1]","\x00",1,NULL,gray76,NULL,NULL,"<< /FunctionType 0 /Domain [0 1] /Range [0 1] /Size [2] /BitsPerSample 32 /Decode [0 10000000] /Filter /AHx /Length 17 >>\nstream\n0000000000000080>\nendstream");
  scenario="12-bit sample low nibble crosses a byte boundary";
  same_color_extra("[/Separation /Spot /DeviceGray 10 0 R]","1","/Decode [1 1]","\x00",1,NULL,gray62,NULL,NULL,"<< /FunctionType 0 /Domain [0 1] /Range [0 1] /Size [2] /BitsPerSample 12 /Decode [0 1000] /Filter /AHx /Length 7 >>\nstream\n000001>\nendstream");
  scenario="Stitching retains and evaluates a sampled child";
  same_color_extra("[/Separation /Spot /DeviceGray << /FunctionType 3 /Domain [0 1] /Functions [10 0 R] /Bounds [] /Encode [1 0] >>]",".25","/Decode [.25 .25]","\x00",1,NULL,gray191,NULL,NULL,"<< /FunctionType 0 /Domain [0 1] /Range [0 1] /Size [2] /BitsPerSample 8 /Filter /AHx /Length 5 >>\nstream\n00ff>\nendstream");
}
static void multidimensional_samples(const char *directory) {
  static const unsigned depths[]={1,2,4,8,12,16,24,32};
  static const unsigned rgb[]={64,128,32},non_square[]={64,128,32},three[]={64,96,24};
  size_t k,i; unsigned bit; char function[4096],name[80];
  for(k=0;k<sizeof(depths)/sizeof(*depths);k++) {
    unsigned bits=depths[k]; unsigned char packed[48]={0}; char hex[97]; size_t size=(12*bits+7)/8;
    /* First input varies fastest; each point has interleaved RGB outputs. */
    for(i=0;i<12;i++) { size_t point=i/3,channel=i%3; int on=channel==0 ? (point&1)!=0 : channel==1 ? (point&2)!=0 : point==3;
      if(on) for(bit=0;bit<bits;bit++) { size_t at=i*bits+bit; packed[at/8]|=(unsigned char)(1u<<(7-at%8)); }
    }
    for(i=0;i<size;i++) snprintf(hex+2*i,sizeof(hex)-2*i,"%02x",packed[i]);
    snprintf(function,sizeof(function),"<< /FunctionType 0 /Domain [0 1 0 1] /Range [0 1 0 1 0 1] /Size [2 2] /BitsPerSample %u /Filter /AHx /Length %zu >>\nstream\n%s>\nendstream",bits,2*size+1,hex);
    snprintf(name,sizeof(name),"pdf-color-sampled-two-%u.pdf",bits); scenario=name;
    same_color_extra("[/DeviceN [/A /B] /DeviceRGB 10 0 R]",".25 .5","/Decode [.25 .25 .5 .5]","\x00\x00",2,NULL,rgb,directory,name,function);
  }
  scenario="Non-square sample grid uses first-axis-fastest strides";
  same_color_extra("[/DeviceN [/A /B] /DeviceRGB 10 0 R]",".25 .75","/Decode [.25 .25 .75 .75]","\x00\x00",2,NULL,non_square,directory,"pdf-color-sampled-nonsquare.pdf",
    "<< /FunctionType 0 /Domain [0 1 0 1] /Range [0 1 0 1 0 1] /Size [2 3] /BitsPerSample 8 /Filter /AHx /Length 37 >>\nstream\n000000ff0000000000ff000000ff00ffffff>\nendstream");
  scenario="Independent Domains reversed Encode and Decode";
  same_color_extra("[/DeviceN [/A /B] /DeviceRGB 10 0 R]",".375 .375","/Decode [.375 .375 .375 .375]","\x00\x00",2,NULL,(const unsigned[3]){191,128,32},NULL,NULL,
    "<< /FunctionType 0 /Domain [.25 .75 .125 .625] /Range [0 1 0 1 0 1] /Size [2 2] /BitsPerSample 8 /Encode [1 0 0 1] /Decode [0 1 0 1 .5 -.5] /Filter /AHx /Length 25 >>\nstream\n000000ff000000ff00ffffff>\nendstream");
  scenario="Per-axis sample endpoint clipping";
  same_color_extra("[/DeviceN [/A /B] /DeviceRGB 10 0 R]","0 1","/Decode [0 0 1 1]","\x00\x00",2,NULL,(const unsigned[3]){0,255,0},NULL,NULL,
    "<< /FunctionType 0 /Domain [.25 .75 .25 .75] /Range [0 1 0 1 0 1] /Size [2 2] /BitsPerSample 8 /Filter /AHx /Length 25 >>\nstream\n000000ff000000ff00ffffff>\nendstream");
  scenario="Trilinear sample interpolation";
  same_color_extra("[/DeviceN [/A /B /C] /DeviceRGB 10 0 R]",".25 .5 .75","/Decode [.25 .25 .5 .5 .75 .75]","\x00\x00\x00",3,NULL,three,directory,"pdf-color-sampled-three.pdf",
    "<< /FunctionType 0 /Domain [0 1 0 1 0 1] /Range [0 1 0 1 0 1] /Size [2 2 2] /BitsPerSample 8 /Filter /AHx /Length 49 >>\nstream\n000000ff0000000000ff0000000000ff000000ff00ffffff>\nendstream");
  { char names[1024]="[/DeviceN [",domain[256]="",sizes[128]="",values[256]="",decode[512]="/Decode [",row[32]; unsigned char samples[32]={0};
    for(i=0;i<32;i++) { snprintf(row,sizeof(row),"/I%zu ",i); strcat(names,row); strcat(domain,i==7 ? ".5 .5 " : "0 1 ");strcat(sizes,i==0 || i==31 ? "2 " : "1 ");strcat(values,i==0 ? ".25 " : ".5 ");strcat(decode,i==0 ? ".25 .25 " : ".5 .5 "); }
    strcat(names,"] /DeviceRGB 10 0 R]");strcat(decode,"]");
    snprintf(function,sizeof(function),"<< /FunctionType 0 /Domain [%s] /Range [0 1 0 1 0 1] /Size [%s] /BitsPerSample 8 /Filter /AHx /Length 25 >>\nstream\n000000ff000000ff00ffffff>\nendstream",domain,sizes);
    scenario="32 axes with singleton dimensions and zero-width domain";
    same_color_extra(names,values,decode,samples,32,NULL,rgb,NULL,NULL,function);
  }
  { static const char *invalid[]={"/Size [2] /Encode [0 1 0 1]","/Size [2 2] /Encode [0 1]","/Size [2 0]","/Size [2 -1]","/Size [2 2.5]","/Size [2 4294967296]","/Size [8388608 8388608]","/Size [2 2] /Order 2"}; buffer c={0};
    add(&c,"/S cs .5 .5 sc 0 0 8 8 re f");
    for(i=0;i<sizeof(invalid)/sizeof(*invalid);i++) { buffer b; exr_fixed_document *d; exr_bitmap image={0}; scenario=invalid[i];
      snprintf(function,sizeof(function),"<< /FunctionType 0 /Domain [0 1 0 1] /Range [0 1] /BitsPerSample 8 %s /Filter /AHx /Length 9 >>\nstream\n000000ff>\nendstream",invalid[i]);
      b=book_extra("[/DeviceN [/A /B] /DeviceGray 10 0 R]",&c,NULL,"\x00\x00",2,NULL,NULL,function); d=opened(&b);
      CHECK(exr_fixed_render(d,0,1,NULL,&image,&error)==(i==5 || i==6 ? EXR_LIMIT : EXR_FORMAT) && !image.pixels);exr_fixed_free(d);free(b.data);
    }
    free(c.data);
  }
}
static void bad_samples(void) {
  const char *invalid[]={
    "/Domain [0 1] /Size [2] /BitsPerSample 8", "/Domain [0 1] /Range [0 1] /Size [0] /BitsPerSample 8",
    "/Domain [0 1] /Range [0 1] /Size [2] /BitsPerSample 3", "/Domain [0 1] /Range [0 1] /Size [2] /BitsPerSample 8 /Order 2",
    "/Domain [0 1] /Range [0 1] /Size [2] /BitsPerSample 8 /Encode [0]", "/Domain [0 1] /Range [0 1] /Size [2] /BitsPerSample 8 /Decode [0]",
    "/Domain [0 1] /Range [0 1] /Size [2] /BitsPerSample 32", "/Domain [0 1] /Range [0 1] /Size [1] /BitsPerSample 8",
    "/Domain [0 1] /Range [1 0] /Size [2] /BitsPerSample 8", "/Domain [0 1] /Range [0 1] /Size [1048576] /BitsPerSample 8",
    "/Domain [0 1] /Range [0 1] /Size [4294967296] /BitsPerSample 1"
  };
  buffer c={0}; size_t i; add(&c,"/S cs .5 sc 0 0 8 8 re f");
  for(i=0;i<sizeof(invalid)/sizeof(*invalid);i++) {
    buffer b; char stream[2048]; exr_fixed_document *d; exr_bitmap image={0}; scenario=invalid[i];
    snprintf(stream,sizeof(stream),"<< /FunctionType 0 %s /Filter /AHx /Length 5 >>\nstream\n00ff>\nendstream",invalid[i]);
    b=book_extra("[/Separation /Spot /DeviceGray 10 0 R]",&c,NULL,"\x80",1,NULL,NULL,stream);d=opened(&b);
    CHECK(exr_fixed_render(d,0,1,NULL,&image,&error)==(i>=9 ? EXR_LIMIT : EXR_FORMAT) && !image.pixels);
    exr_fixed_free(d); free(b.data);
  }
  free(c.data);
}
static void cubic_samples(const char *directory) {
  static const struct { const char *size,*hex,*input,*decode,*extra,*name; unsigned rgb[3]; } cases[]={
    {"4","0000ff00",".5","/Decode [.5 .5]","","pdf-color-cubic-interior.pdf",{143,143,143}},
    {"4","0000ff00",".1666666666666667","/Decode [.1666666666666667 .1666666666666667]","","pdf-color-cubic-low.pdf",{0,0,0}},
    {"4","0000ff00",".8333333333333333","/Decode [.8333333333333333 .8333333333333333]","","pdf-color-cubic-high.pdf",{143,143,143}},
    {"4","00ffff00",".5","/Decode [.5 .5]","/Decode [0 .5]","pdf-color-cubic-overshoot.pdf",{143,143,143}},
    {"3","00ff00",".25","/Decode [.25 .25]","","pdf-color-cubic-three.pdf",{143,143,143}},
    {"2","00ff",".25","/Decode [.25 .25]","","pdf-color-cubic-linear.pdf",{64,64,64}},
    {"1","80",".5","/Decode [.5 .5]","","pdf-color-cubic-single.pdf",{128,128,128}},
    {"4","0000ff00","1","/Decode [1 1]","/Encode [3 0]","pdf-color-cubic-reverse.pdf",{0,0,0}}
  };
  size_t i; char function[4096];
  for(i=0;i<sizeof(cases)/sizeof(*cases);i++) {
    scenario=cases[i].name;
    snprintf(function,sizeof(function),"<< /FunctionType 0 /Domain [0 1] /Range [0 1] /Size [%s] /BitsPerSample 8 /Order 3 %s /Filter /AHx /Length %zu >>\nstream\n%s>\nendstream",cases[i].size,cases[i].extra,strlen(cases[i].hex)+1,cases[i].hex);
    same_color_extra("[/Separation /Spot /DeviceGray 10 0 R]",cases[i].input,cases[i].decode,"\x00",1,NULL,cases[i].rgb,directory,cases[i].name,function);
  }
  scenario="Tensor cubic sample with distinct axis strides";
  same_color_extra("[/DeviceN [/A /B] /DeviceGray 10 0 R]",".5 .5","/Decode [.5 .5 .5 .5]","\x00\x00",2,NULL,(const unsigned[3]){81,81,81},directory,"pdf-color-cubic-two.pdf",
    "<< /FunctionType 0 /Domain [0 1 0 1] /Range [0 1] /Size [4 4] /BitsPerSample 8 /Order 3 /Filter /AHx /Length 33 >>\nstream\n00000000000000000000ff0000000000>\nendstream");
  /* The sample payload fits, but dimensional interpolation work must be bounded. */
  { buffer content={0}; unsigned mode; add(&content,"/S cs 0 0 8 8 re f");
    for(mode=0;mode<2;mode++) {
      buffer b; exr_fixed_document *d; exr_bitmap image={0}; char names[512]="[/DeviceN [",domain[256]="",sizes[128]="",row[24]; unsigned axes=mode ? 9 : 17,j;
      for(j=0;j<axes;j++) { snprintf(row,sizeof(row),"/I%u ",j);strcat(names,row);strcat(domain,"0 1 ");strcat(sizes,mode ? "4 " : "2 "); }
      strcat(names,"] /DeviceGray 10 0 R]");
      snprintf(function,sizeof(function),"<< /FunctionType 0 /Domain [%s] /Range [0 1] /Size [%s] /BitsPerSample 1 /Order %u /Length 1 >>\nstream\nX\nendstream",domain,sizes,mode ? 3 : 1);
      scenario="Sample interpolation work limit before reading payload"; b=book_extra(names,&content,NULL,"\x00",1,NULL,NULL,function);d=opened(&b);
      CHECK(exr_fixed_render(d,0,1,NULL,&image,&error)==EXR_LIMIT && !image.pixels);CHECK(strstr(error.message,"65536 corners"));exr_fixed_free(d);free(b.data);
    }
    free(content.data);
  }
}
static void calculator(const char *directory) {
  static const struct { const char *program,*input,*decode,*range,*space,*name; unsigned rgb[3]; } cases[]={
    {"{ dup mul 1 exch sub dup 1 exch 3 -1 roll }",".5","/Decode [.5 .5]","0 1 0 1 0 1","DeviceRGB","pdf-color-calculator-stack.pdf",{255,191,191}},
    {"{ .5 lt { .25 } { .75 } ifelse }",".25","/Decode [.25 .25]","0 1","DeviceGray","pdf-color-calculator-if.pdf",{64,64,64}},
    {"{ .5 lt { .25 } { .75 } ifelse }",".75","/Decode [.75 .75]","0 1","DeviceGray","pdf-color-calculator-else.pdf",{191,191,191}},
    {"{ 180 mul sin }",".5","/Decode [.5 .5]","0 1","DeviceGray","pdf-color-calculator-trig.pdf",{255,255,255}},
    {"{ pop 1 .5 0 0 }",".5",NULL,"0 1 0 1 0 1 0 1","DeviceCMYK","pdf-color-calculator-cmyk.pdf",{0,128,255}}
  };
  size_t i; char definition[256],stream_text[2048];
  for(i=0;i<sizeof(cases)/sizeof(*cases);i++) {
    scenario=cases[i].name;
    snprintf(definition,sizeof(definition),"[/Separation /Spot /%s 10 0 R]",cases[i].space);
    snprintf(stream_text,sizeof(stream_text),"<< /FunctionType 4 /Domain [0 1] /Range [%s] /Length %zu >>\nstream\n%s\nendstream",cases[i].range,strlen(cases[i].program),cases[i].program);
    { unsigned rgb[3];const unsigned *expected=cases[i].rgb;
      if(!strcmp(cases[i].space,"DeviceCMYK")) { cmyk_reference((const double[4]){1,.5,0,0},rgb);expected=rgb; }
      same_color_extra(definition,cases[i].input,cases[i].decode,"\x80",1,NULL,expected,directory,cases[i].name,stream_text); }
  }
  { const unsigned rgb[]={128,128,128}; scenario="Calculator Domain/Range clipping and stitching child";
    same_color_extra("[/Separation /Spot /DeviceGray << /FunctionType 3 /Domain [0 1] /Functions [10 0 R] /Bounds [] /Encode [1 0] >>]","1","/Decode [1 1]","\x00",1,NULL,rgb,NULL,NULL,
      "<< /FunctionType 4 /Domain [.25 .75] /Range [0 .5] /Length 9 >>\nstream\n{ 3 mul }\nendstream");
  }
  { const char *bad[]={"{ pop true }","{ pop 1 0 div }","{ loop }","{ dup }","{ pop }","{ true 1 add }"}; buffer content={0};
    add(&content,"/S cs .5 sc 0 0 8 8 re f");
    for(i=0;i<sizeof(bad)/sizeof(*bad);i++) {
      buffer b; exr_fixed_document *d; exr_bitmap image={0}; scenario=bad[i];
      snprintf(stream_text,sizeof(stream_text),"<< /FunctionType 4 /Domain [0 1] /Range [0 1] /Length %zu >>\nstream\n%s\nendstream",strlen(bad[i]),bad[i]);
      b=book_extra("[/Separation /Spot /DeviceGray 10 0 R]",&content,NULL,"\x80",1,NULL,NULL,stream_text);d=opened(&b);
      CHECK(exr_fixed_render(d,0,1,NULL,&image,&error)==EXR_FORMAT && !image.pixels);exr_fixed_free(d);free(b.data);
    }
    free(content.data);
  }
  { buffer program={0},function={0},content={0},b; char head[256]; exr_fixed_document *d; exr_bitmap image={0};
    scenario="Repeated vector calculator evaluations obey shared colour budget";
    add(&program,"{");for(i=0;i<2000;i++) add(&program," 0 copy");add(&program," }");
    snprintf(head,sizeof(head),"<< /FunctionType 4 /Domain [0 1] /Range [0 1] /Length %zu >>\nstream\n",program.size);add(&function,head);bytes(&function,program.data,program.size);add(&function,"\nendstream");bytes(&function,"",1);
    add(&content,"/S cs "); for(i=0;i<2000;i++) add(&content,".5 sc "); add(&content,"0 0 8 8 re f");
    b=book_extra("[/Separation /Spot /DeviceGray 10 0 R]",&content,NULL,"\x80",1,NULL,NULL,(const char *)function.data);d=opened(&b);
    CHECK(exr_fixed_render(d,0,1,NULL,&image,&error)==EXR_LIMIT && !image.pixels);
    CHECK(strstr(error.message,"colour computation budget"));exr_fixed_free(d);free(b.data);free(content.data);free(function.data);free(program.data);
  }
}
#ifdef EXR_ENABLE_ICC
static void icc_jpeg_fixture(cmsHPROFILE profile,const char *fixtures) {
  cmsUInt32Number size=0; void *data,*jpeg; char path[4096]; FILE *f; long length; unsigned i;
  buffer content={0},b; exr_fixed_document *d; exr_bitmap image;
  CHECK(cmsSaveProfileToMem(profile,NULL,&size) && size); data=malloc(size); CHECK(data && cmsSaveProfileToMem(profile,data,&size));
  add(&content,"q 16 0 0 16 0 0 cm /Im Do Q "); label(&content);
  for(i=0;i<2;i++) {
    scenario=i ? "YCCK JPEG Decode before real ICC CMYK transform" : "CMYK JPEG Decode before real ICC CMYK transform";
    snprintf(path,sizeof(path),"%s/pdf-images/%s.jpg",fixtures,i ? "ycck" : "cmyk"); f=fopen(path,"rb"); CHECK(f && !fseek(f,0,SEEK_END)); length=ftell(f); CHECK(length>0); rewind(f);
    jpeg=malloc((size_t)length); CHECK(jpeg && fread(jpeg,1,(size_t)length,f)==(size_t)length && !fclose(f));
    b=book_profile_image("[/ICCBased 6 0 R]",&content,"/Filter /DCTDecode /Decode [1 0 1 0 1 0 1 0]",jpeg,(size_t)length,"/N 4 /Alternate /DeviceCMYK",NULL,NULL,data,size,17,9);
    d=opened(&b); image=rendered(d);
    /* Authored LUT ignores C/M/Y and maps K=32/255 to neutral luminance.
       This differs from DeviceCMYK's (183,143,103). */
    pixel(&image,8,8,(const unsigned[3]){240,240,240},2); text(d);
    exr_bitmap_free(&image); exr_fixed_free(d); free(jpeg); free(b.data);
  }
  free(data); free(content.data);
}
static void icc_fixture(cmsHPROFILE profile,const char *dictionary,const char *components,const void *samples,size_t sample_size,const unsigned expected[3],const char *directory,const char *name) {
  cmsUInt32Number size=0;void *data;buffer content={0},b;exr_fixed_document *d;exr_bitmap image;
  CHECK(cmsSaveProfileToMem(profile,NULL,&size) && size);data=malloc(size);CHECK(data && cmsSaveProfileToMem(profile,data,&size));
  add(&content,"/S cs ");add(&content,components);add(&content," sc 0 0 8 8 re f q 8 0 0 8 10 0 cm /Im Do Q q 8 0 0 8 20 0 cm BI /W 1 /H 1 /BPC 8 /CS /S ID ");
  bytes(&content,samples,sample_size);add(&content,"\nEI Q /S CS ");add(&content,components);add(&content," SC 2 w 30 4 m 38 4 l S ");label(&content);
  b=book_profile("[/ICCBased 6 0 R]",&content,NULL,samples,sample_size,dictionary,NULL,NULL,data,size);free(data);d=opened(&b);image=rendered(d);
  pixel(&image,4,4,expected,2);pixel(&image,14,4,expected,2);pixel(&image,24,4,expected,2);pixel(&image,34,4,expected,2);text(d);save(&b,directory,name);exr_bitmap_free(&image);exr_fixed_free(d);free(b.data);free(content.data);
}
static void default_profile(cmsHPROFILE p,unsigned n,const char *model,const char *values,
                            const char *op,const unsigned char *samples,const unsigned rgb[3]) {
  cmsUInt32Number size=0;
  CHECK(cmsSaveProfileToMem(p,NULL,&size));
  unsigned char *data=malloc(size);CHECK(data && cmsSaveProfileToMem(p,data,&size));
  char resource[128],ops[512],dict[64];buffer content={0};
  snprintf(resource,sizeof(resource),"/Device%s /Default%s [/ICCBased 6 0 R]",model,model);
  snprintf(dict,sizeof(dict),"/N %u /Alternate /Device%s",n,model);
  snprintf(ops,sizeof(ops),"%s %s 0 0 8 8 re f /Device%s cs %s sc 10 0 8 8 re f "
           "/S cs %s scn 20 0 8 8 re f q 8 0 0 8 30 0 cm /Im Do Q",values,op,model,values,values);
  add(&content,ops);label(&content);
  buffer book_data=book_profile(resource,&content,NULL,samples,n,dict,NULL,NULL,data,size);
  exr_fixed_document *doc=opened(&book_data);
  exr_bitmap image=rendered(doc);
  for(unsigned x=4;x<40;x+=10) pixel(&image,x,4,rgb,2);
  exr_bitmap_free(&image);exr_fixed_free(doc);
  free(data);free(book_data.data);free(content.data);
}
/* Reopen the same transform from different streams and resources.
   Equal lengths alone must not merge distinct transfer curves. */
static void shared_profiles(cmsHPROFILE linear,const cmsCIExyY *white) {
  scenario="Embedded ICC cache keeps profile bytes, channels, intent and Range distinct";
  cmsToneCurve *gamma=cmsBuildGamma(NULL,2);CHECK(gamma);
  cmsHPROFILE square=cmsCreateGrayProfile(white,gamma);CHECK(square);cmsFreeToneCurve(gamma);
  cmsUInt32Number n=0,m=0;
  CHECK(cmsSaveProfileToMem(linear,NULL,&n) && cmsSaveProfileToMem(square,NULL,&m) && n==m);
  unsigned char *a=malloc(n),*b=malloc(m);
  CHECK(a && b && cmsSaveProfileToMem(linear,a,&n) && cmsSaveProfileToMem(square,b,&m));
  CHECK(memcmp(a,b,n));
  cmsCloseProfile(square);
  buffer pdf={0};size_t offsets[11];char line[128];
  const char *ops="/A cs .5 sc 0 0 8 8 re f /B cs .5 sc 10 0 8 8 re f "
                  "/C cs .5 sc 20 0 8 8 re f /D cs .5 0 0 sc 30 0 8 8 re f "
                  "q 8 0 0 8 40 0 cm /Im Do Q /Perceptual ri /E cs .5 sc 50 0 8 8 re f";
  add(&pdf,"%PDF-1.7\n");
  object(&pdf,offsets,1,"<< /Type /Catalog /Pages 2 0 R >>");
  object(&pdf,offsets,2,"<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
  object(&pdf,offsets,3,"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 64 32] /Contents 4 0 R "
         "/Resources << /ColorSpace << /A [/ICCBased 5 0 R] /B [/ICCBased 6 0 R] /C [/ICCBased 7 0 R] "
         "/D [/ICCBased 8 0 R] /E [/ICCBased 9 0 R] >> /XObject << /Im 10 0 R >> >> >>");
  stream(&pdf,offsets,4,"",ops,strlen(ops));
  stream(&pdf,offsets,5,"/N 1",a,n);
  stream(&pdf,offsets,6,"/N 1",b,m);
  stream(&pdf,offsets,7,"/N 1 /Range [0 .25]",a,n);
  stream(&pdf,offsets,8,"/N 3 /Alternate /DeviceRGB",a,n);
  stream(&pdf,offsets,9,"/N 1",a,n);
  stream(&pdf,offsets,10,"/Type /XObject /Subtype /Image /Width 1 /Height 1 /BitsPerComponent 8 "
         "/ColorSpace [/ICCBased 5 0 R] /Intent /RelativeColorimetric","\x80",1);
  size_t xref=pdf.size;
  add(&pdf,"xref\n0 11\n0000000000 65535 f \n");
  for(unsigned i=1;i<=10;i++) {
    snprintf(line,sizeof(line),"%010zu 00000 n \n",offsets[i]);add(&pdf,line);
  }
  snprintf(line,sizeof(line),"trailer\n<< /Root 1 0 R /Size 11 >>\nstartxref\n%zu\n%%%%EOF\n",xref);add(&pdf,line);
  exr_fixed_document *doc=opened(&pdf);
  for(unsigned pass=0;pass<3;pass++) {
    exr_bitmap image=rendered(doc);
    pixel(&image,4,4,(const unsigned[3]){188,188,188},2);
    pixel(&image,14,4,(const unsigned[3]){137,137,137},2);
    pixel(&image,24,4,(const unsigned[3]){137,137,137},2);
    pixel(&image,34,4,(const unsigned[3]){128,0,0},2);
    pixel(&image,44,4,(const unsigned[3]){188,188,188},2);
    pixel(&image,54,4,(const unsigned[3]){188,188,188},2);
    exr_bitmap_free(&image);
    unsigned remaining=40;exr_fixed_render_options options={0};
    options.control.cancelled=cancelled_later;options.control.context=&remaining;
    CHECK(exr_fixed_render(doc,0,1,&options,&image,&error)==EXR_CANCELLED && !image.pixels);
  }
  exr_fixed_free(doc);free(pdf.data);free(b);free(a);
}
static void icc_profiles(const char *directory,const char *fixtures) {
  cmsCIExyY white={.3127,.3290,1};cmsCIExyYTRIPLE primaries={{.64,.33,1},{.30,.60,1},{.15,.06,1}};
  cmsToneCurve *linear=cmsBuildGamma(NULL,1),*curves[3]={linear,linear,linear};cmsHPROFILE rgb,gray,cmyk,lab,xyz;
  CHECK(linear);rgb=cmsCreateRGBProfile(&white,&primaries,curves);gray=cmsCreateGrayProfile(&white,linear);CHECK(rgb && gray);cmsFreeToneCurve(linear);
  shared_profiles(gray,&white);
  scenario="DefaultRGB converts RGB operators, aliases and images through the same ICC profile";
  default_profile(rgb,3,"RGB",".5019607843137255 .2509803921568627 .7529411764705882","rg",
                  (const unsigned char *)"\x80\x40\xc0",(const unsigned[3]){188,137,225});
  scenario="DefaultGray uses linear ICC gray";
  default_profile(gray,1,"Gray",".5019607843137255","g",(const unsigned char *)"\x80",
                  (const unsigned[3]){188,188,188});
  scenario="ICC matrix/TRC converts linear RGB instead of using Alternate";
  icc_fixture(rgb,"/N 3 /Alternate /DeviceRGB",".5019607843137255 .2509803921568627 .7529411764705882","\x80\x40\xc0",3,(const unsigned[3]){188,137,225},directory,"pdf-color-icc-linear-rgb.pdf");
  scenario="Usable ICC ignores an unusable Alternate";
  icc_fixture(rgb,"/N 3 /Alternate /Missing",".5019607843137255 .2509803921568627 .7529411764705882","\x80\x40\xc0",3,(const unsigned[3]){188,137,225},NULL,NULL);
  scenario="ICC RGB input clipping";
  icc_fixture(rgb,"/N 3","1 0 0","\xff\x00\x00",3,(const unsigned[3]){255,0,0},NULL,NULL);
  cmsSetProfileVersion(rgb,2.1);
  scenario="ICC v2 matrix/TRC";
  icc_fixture(rgb,"/N 3",".5019607843137255 .2509803921568627 .7529411764705882","\x80\x40\xc0",3,(const unsigned[3]){188,137,225},directory,"pdf-color-icc-v2.pdf");
  scenario="ICC Gray TRC to fixed sRGB";
  icc_fixture(gray,"/N 1",".5019607843137255","\x80",1,(const unsigned[3]){188,188,188},directory,"pdf-color-icc-gray.pdf");
  scenario="ICC channel mismatch falls back to declared Alternate";
  icc_fixture(gray,"/N 3 /Alternate /DeviceRGB",".5019607843137255 .2509803921568627 .7529411764705882","\x80\x40\xc0",3,(const unsigned[3]){128,64,192},NULL,NULL);
  { cmsUInt32Number size=0;void *data;buffer content={0},b;exr_fixed_document *d;exr_bitmap image;
    CHECK(cmsSaveProfileToMem(rgb,NULL,&size));data=malloc(size);CHECK(data && cmsSaveProfileToMem(rgb,data,&size));
    scenario="ICC profile in Indexed base";add(&content,"/S cs 0 sc 0 0 8 8 re f");label(&content);
    b=book_profile("[/Indexed [/ICCBased 6 0 R] 0 <8040c0>]",&content,NULL,"\x00",1,"/N 3",NULL,NULL,data,size);
    d=opened(&b);
    { exr_fixed_render_options options={0};unsigned remaining=60;options.control.cancelled=cancelled_later;options.control.context=&remaining;
      CHECK(exr_fixed_render(d,0,1,&options,&image,&error)==EXR_CANCELLED && !image.pixels);
    }
    image=rendered(d);pixel(&image,4,4,(const unsigned[3]){188,137,225},2);exr_bitmap_free(&image);exr_fixed_free(d);free(b.data);free(data);free(content.data);
  }
  {
    cmsUInt32Number size=0;buffer content={0},b;
    CHECK(cmsSaveProfileToMem(rgb,NULL,&size));
    void *data=malloc(size);CHECK(data && cmsSaveProfileToMem(rgb,data,&size));
    scenario="Two Indexed palettes can share a profile without sharing colours";
    add(&content,"/S cs 0 sc 0 0 8 8 re f /Fm Do q 8 0 0 8 20 0 cm /Im Do Q ");label(&content);
    b=book_profile("[/Indexed [/ICCBased 6 0 R] 0 <8040c0>]",&content,NULL,"\x00",1,"/N 3",
      "/S cs 0 sc 10 0 8 8 re f","[/Indexed [/ICCBased 6 0 R] 0 <c08040>]",data,size);
    exr_fixed_document *d=opened(&b);
    for(unsigned pass=0;pass<2;pass++) {
      exr_bitmap image=rendered(d);
      pixel(&image,4,4,(const unsigned[3]){188,137,225},2);
      pixel(&image,14,4,(const unsigned[3]){225,188,137},2);
      pixel(&image,24,4,(const unsigned[3]){188,137,225},2);
      exr_bitmap_free(&image);
    }
    exr_fixed_free(d);free(b.data);free(data);free(content.data);
  }
  /* An original 4D CMYK -> XYZ LUT: just K drives a neutral linear ramp. */
  cmyk=cmsCreateProfilePlaceholder(NULL);CHECK(cmyk);cmsSetProfileVersion(cmyk,2.1);cmsSetDeviceClass(cmyk,cmsSigInputClass);cmsSetColorSpace(cmyk,cmsSigCmykData);cmsSetPCS(cmyk,cmsSigXYZData);
  CHECK(cmsWriteTag(cmyk,cmsSigMediaWhitePointTag,cmsD50_XYZ()));
  { cmsPipeline *pipeline=cmsPipelineAlloc(NULL,4,3);cmsUInt16Number table[48];unsigned point,k;const cmsCIEXYZ *d50=cmsD50_XYZ();
    CHECK(pipeline);for(point=0;point<16;point++) for(k=0;k<3;k++) { double channel=k==0 ? d50->X : k==1 ? d50->Y : d50->Z;table[point*3+k]=(cmsUInt16Number)(point&1 ? 0 : floor(channel*32768+.5)); }
    CHECK(cmsPipelineInsertStage(pipeline,cmsAT_END,cmsStageAllocToneCurves(NULL,4,NULL)));
    CHECK(cmsPipelineInsertStage(pipeline,cmsAT_END,cmsStageAllocCLut16bit(NULL,2,4,3,table)));
    CHECK(cmsPipelineInsertStage(pipeline,cmsAT_END,cmsStageAllocToneCurves(NULL,3,NULL)));
    CHECK(cmsWriteTag(cmyk,cmsSigAToB0Tag,pipeline));cmsPipelineFree(pipeline);
  }
  scenario="ICC four-input sampled LUT and CMYK scale";
  default_profile(cmyk,4,"CMYK","0 0 0 .5019607843137255","k",(const unsigned char *)"\0\0\0\x80",
                  (const unsigned[3]){187,187,187});
  icc_fixture(cmyk,"/N 4","0 0 0 .5019607843137255","\x00\x00\x00\x80",4,(const unsigned[3]){187,187,187},directory,"pdf-color-icc-cmyk-lut.pdf");
  if(fixtures) icc_jpeg_fixture(cmyk,fixtures);
  /* The built-in PCS identity profiles use abstract class; make them input profiles. */
  lab=cmsCreateLab4Profile(NULL);xyz=cmsCreateXYZProfile();CHECK(lab && xyz);cmsSetDeviceClass(lab,cmsSigInputClass);cmsSetDeviceClass(xyz,cmsSigInputClass);
  scenario="ICC Lab uses physical component units and authored Range";
  icc_fixture(lab,"/N 3 /Range [0 100 -128 127 -128 127]","50.19607843137255 0 0","\x80\x80\x80",3,(const unsigned[3]){119,119,119},directory,"pdf-color-icc-lab.pdf");
  scenario="XYZ is outside PDF table 68 and uses the Alternate";
  icc_fixture(xyz,"/N 3",".48211 .5 .412605","\x7b\x80\x69",3,(const unsigned[3]){123,128,105},NULL,NULL);
  cmsCloseProfile(rgb);cmsCloseProfile(gray);cmsCloseProfile(cmyk);cmsCloseProfile(lab);cmsCloseProfile(xyz);
}
#endif
int main(int argc,char **argv) { const char *directory=argc>1 ? argv[1] : NULL; scenario="start"; calibrated(directory); indexed_icc(directory); state_scopes(directory); bad_cases(); separation(directory); registration(directory); devicen(directory); bad_functions(); function_graphs(); sampled(directory); multidimensional_samples(directory); bad_samples(); cubic_samples(directory); calculator(directory);
#ifdef EXR_ENABLE_ICC
  icc_profiles(directory,argc>2 ? argv[2] : NULL);
#endif
  printf("%u native PDF source colour-space checks passed\n",checks);return 0;
}
