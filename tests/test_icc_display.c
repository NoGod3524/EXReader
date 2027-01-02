/* SPDX-License-Identifier: MIT */
/* Compare the built-in display transform with the unmodified full
   LittleCMS pipeline, before raster quantization hides small differences. */
#include "../src/icc_internal.h"
#ifdef EXR_ENABLE_ICC
#include <lcms2.h>
#endif
#include <math.h>
#include <stdio.h>
#include <string.h>

#define CHECK(x) do { if(!(x)) { fprintf(stderr,"line %d: %s (%s)\n",__LINE__,#x,error.message);return 1; } } while(0)
#ifdef EXR_ENABLE_ICC
/* Compare linked tags with independent copies of the very same curves.
   A distinct green or blue channel must retain its own transfer function. */
static int linked_output_curves(void) {
  exr_error error={0};
  cmsCIExyY wp={.3127,.329,1};
  cmsCIExyYTRIPLE primaries={{.64,.33,1},{.30,.60,1},{.15,.06,1}};
  cmsHPROFILE input=cmsCreate_sRGBProfile();CHECK(input);
  cmsToneCurve *red=cmsReadTag(input,cmsSigRedTRCTag);
  cmsToneCurve *green=cmsBuildGamma(NULL,1.8),*blue=cmsBuildGamma(NULL,2.6);
  CHECK(red && green && blue);
  for(unsigned links=0;links<4;links++) {
    cmsToneCurve *curves[3]={red,links&1 ? red : green,links&2 ? red : blue};
    cmsToneCurve *copies[3];
    for(unsigned i=0;i<3;i++) { copies[i]=cmsDupToneCurve(curves[i]);CHECK(copies[i]); }
    cmsHPROFILE linked=cmsCreateRGBProfile(&wp,&primaries,curves);
    cmsHPROFILE separate=cmsCreateRGBProfile(&wp,&primaries,copies);
    cmsFreeToneCurveTriple(copies);CHECK(linked && separate);
    void *r=cmsReadTag(linked,cmsSigRedTRCTag);
    CHECK((r==cmsReadTag(linked,cmsSigGreenTRCTag))==!!(links&1));
    CHECK((r==cmsReadTag(linked,cmsSigBlueTRCTag))==!!(links&2));
    for(unsigned intent=0;intent<4;intent++) {
      unsigned flags=cmsFLAGS_NOOPTIMIZE|cmsFLAGS_NOCACHE;
      if(intent==INTENT_RELATIVE_COLORIMETRIC) flags|=cmsFLAGS_BLACKPOINTCOMPENSATION;
      cmsHTRANSFORM a=cmsCreateTransform(input,TYPE_RGB_DBL,linked,TYPE_RGB_DBL,intent,flags);
      cmsHTRANSFORM b=cmsCreateTransform(input,TYPE_RGB_DBL,separate,TYPE_RGB_DBL,intent,flags);
      CHECK(a && b);
      for(unsigned i=0;i<=256;i++) {
        double rgb[3]={i/256.,i/256.,i/256.},actual[3],expected[3];
        cmsDoTransform(a,rgb,actual,1);cmsDoTransform(b,rgb,expected,1);
        CHECK(!memcmp(actual,expected,sizeof(actual)));
        if(i==128 && !(links&1)) CHECK(actual[1]<actual[0]-.01);
        if(i==128 && !(links&2)) CHECK(actual[2]>actual[0]+.01);
      }
      cmsDeleteTransform(a);cmsDeleteTransform(b);
    }
    cmsCloseProfile(linked);cmsCloseProfile(separate);
  }
  cmsFreeToneCurve(green);cmsFreeToneCurve(blue);cmsCloseProfile(input);
  return 0;
}
#endif
static int cancel_now(void *context) { (void)context; return 1; }
int main(void) {
  exr_error error={0};
  exr_icc *full=NULL,*display=NULL;
  CHECK(exr_icc_default_cmyk(NULL,&full,&error)==EXR_OK && full);
  CHECK(exr_icc_default_cmyk_forward(NULL,&display,&error)==EXR_OK && display);
  {
    const double input[4]={0,0,0,.5}, zero[4]={0,0,0,0};
    double rgb[3];
    exr_control stop={cancel_now,NULL};
    /* Existing transforms must still observe the current operation control. */
    CHECK(exr_icc_rgb_intent_control(display,input,rgb,1,&stop,&error)==EXR_CANCELLED);
    /* A lazily-created intent must observe cancellation before allocation. */
    CHECK(exr_icc_rgb_intent_control(display,zero,rgb,0,&stop,&error)==EXR_CANCELLED);
    memset(&error,0,sizeof(error));
    CHECK(exr_icc_rgb_intent_control(display,input,rgb,1,NULL,&error)==EXR_OK);
    CHECK(exr_icc_rgb_intent_control(display,zero,rgb,0,NULL,&error)==EXR_OK);
  }
  /* Sweep every 16-bit input and its rounding boundary on each
     channel, permuting the others with distinct odd multipliers. */
  const unsigned step[4]={1,1543,32749,54371};
  for(unsigned pass=0;pass<5;pass++) {
    unsigned intent=pass<2 ? 1 : pass==2 ? 0 : pass-1;
    unsigned length=pass<2 ? 65536 : 256;
    for(unsigned i=0;i<length;i+=64) {
      double a[256],b[256],expected[192],actual[192],single[3];
      for(unsigned j=0;j<64;j++) for(unsigned k=0;k<4;k++) {
        unsigned v=((i+j)*step[k]+k*12345u)&65535u;
        a[4*j+k]=(v+(pass==1 ? .5 : 0))/65535.;
      }
      memcpy(b,a,sizeof(a));
      unsigned char bytes[192];
      if(intent==1) {
        exr_status status=EXR_OK;
        CHECK(exr_icc_display_batch_u8(display,a,64,bytes,intent,NULL,&error,&status)==1 &&
              status==EXR_OK);
      }
      CHECK(exr_icc_rgb_intent(display,a,single,intent,&error)==EXR_OK);
      CHECK(exr_icc_rgb_batch(full,a,64,expected,intent,NULL,&error)==EXR_OK);
      CHECK(exr_icc_rgb_batch(display,b,64,actual,intent,NULL,&error)==EXR_OK);
      CHECK(!memcmp(actual,expected,sizeof(actual)));
      CHECK(!memcmp(single,expected,sizeof(single)));
      CHECK(!memcmp(a,b,sizeof(a)));
      if(intent==1) {
        unsigned mismatches=0;
        for(unsigned j=0;j<192;j++) {
          double v=fmax(0,fmin(1,expected[j]));
          unsigned char want=(unsigned char)floor(v*255+.5);
          if(bytes[j]!=want) {
            if(mismatches<8) fprintf(stderr,"pass%u i%u j%u expected=%.17g want=%u got=%u\n",
              pass,i,j,v,want,bytes[j]);
            mismatches++;
          }
        }
        CHECK(!mismatches);
      }
    }
  }
  exr_icc_free(display);
  exr_icc_free(full);
  /* A released context may serve the next caller. Simultaneous owners
     still get separate ones, and a cancelled request gets none. */
  for(unsigned round=0;round<3;round++) {
    exr_icc *held[6]={0};
    const double ink[4]={.15,.8,.35,.2},paper[3]={.9,.4,.1};
    double first[2][3],rgb[3],inverse[2][4];
    exr_control stop={cancel_now,NULL};
    for(unsigned i=0;i<6;i++) {
      exr_status (*create)(const exr_control *,exr_icc **,exr_error *)=i%2 ? exr_icc_default_cmyk_forward : exr_icc_default_cmyk;
      CHECK(create(&stop,&held[i],&error)==EXR_CANCELLED && !held[i]);
      memset(&error,0,sizeof(error));
      CHECK(create(NULL,&held[i],&error)==EXR_OK && held[i]);
      for(unsigned j=0;j<i;j++) CHECK(held[j]!=held[i]);
      for(unsigned intent=0;intent<2;intent++) {
        CHECK(exr_icc_rgb_intent(held[i],ink,rgb,intent,&error)==EXR_OK);
        if(!i) memcpy(first[intent],rgb,sizeof(rgb));
        else CHECK(!memcmp(first[intent],rgb,sizeof(rgb)));
      }
      if(i%2==0) {
        exr_device_cmyk_from_rgb(held[i],paper,inverse[i!=0]);
        CHECK(!memcmp(inverse[0],inverse[i!=0],sizeof(inverse[0])));
        CHECK(exr_icc_deferred_status(held[i],&error)==EXR_OK);
      }
    }
    for(unsigned i=0;i<6;i++) exr_icc_free(held[(i+round)%6]);
  }
#ifdef EXR_ENABLE_ICC
  CHECK(linked_output_curves()==0);
  {
    cmsHPROFILE handle=cmsCreate_sRGBProfile();
    CHECK(handle!=NULL);
    cmsUInt32Number profile_size=0;
    CHECK(cmsSaveProfileToMem(handle,NULL,&profile_size) && profile_size);
    unsigned char *profile_bytes=malloc(profile_size);
    CHECK(profile_bytes!=NULL);
    cmsUInt32Number written=profile_size;
    CHECK(cmsSaveProfileToMem(handle,profile_bytes,&written) && written==profile_size);
    cmsCloseProfile(handle);
    exr_icc *rgb=NULL;
    exr_status status=exr_icc_open(profile_bytes,profile_size,3,15,NULL,&rgb,&error);
    free(profile_bytes);
    CHECK(status==EXR_OK && rgb);
    size_t before=exr_icc_memory(rgb);
    unsigned char input[3]={12,128,240},output[3]={0};
    status=EXR_OK;
    CHECK(exr_icc_rgb8_batch_u8(rgb,input,1,output,1,NULL,&error,&status)==1 && status==EXR_OK);
    size_t after=exr_icc_memory(rgb);
    CHECK(after>=before+8*1024);
    CHECK(exr_icc_rgb8_batch_u8(rgb,input,1,output,1,NULL,&error,&status)==1 && status==EXR_OK);
    CHECK(exr_icc_memory(rgb)==after);
    exr_icc_free(rgb);
  }
#endif
  return 0;
}
