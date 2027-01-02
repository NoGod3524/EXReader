/* SPDX-License-Identifier: MIT */
#include "icc_internal.h"
#include "vector_internal.h"
#ifdef EXR_ENABLE_ICC
#include <lcms2.h>
#include <lcms2_plugin.h>
#include "miniz.h"
#ifdef EXR_WEB_PACKED_TABLES
#include "exr_web_cmyk.h"
#else
#include "default_cmyk_profile.h"
#endif
/* Publish only immutable, build-pinned profile bytes. No document data
   or callback can cross a context boundary.
   A concurrent first use decodes privately instead of waiting on the owner. */
static unsigned char bundled[EXR_DEFAULT_CMYK_PROFILE_SIZE];
#ifdef _MSC_VER
#include <intrin.h>
static volatile long profile_state;
static int claim_profile(void) { return (int)_InterlockedCompareExchange(&profile_state,1,0); }
static void publish_profile(int state) { (void)_InterlockedExchange(&profile_state,state); }
typedef exr_icc *volatile idle_slot;
typedef volatile long idle_flag;
#define flag_set(flag) _InterlockedExchange(flag,1)
#define slot_swap(slot,value) ((exr_icc *)_InterlockedExchangePointer((void *volatile *)(slot),(value)))
#define slot_fill(slot,value) (!_InterlockedCompareExchangePointer((void *volatile *)(slot),(value),NULL))
#else
#include <stdatomic.h>
typedef _Atomic(exr_icc *) idle_slot;
typedef atomic_int idle_flag;
#define flag_set(flag) atomic_exchange(flag,1)
#define slot_swap(slot,value) atomic_exchange(slot,value)
static int slot_fill(idle_slot *slot,exr_icc *value) {
  exr_icc *empty=NULL;
  return atomic_compare_exchange_strong(slot,&empty,value);
}
static atomic_int profile_state;
static int claim_profile(void) {
  int state=atomic_load_explicit(&profile_state,memory_order_acquire);
  if(!state) atomic_compare_exchange_strong(&profile_state,&state,1);
  return state;
}
static void publish_profile(int state) { atomic_store_explicit(&profile_state,state,memory_order_release); }
#endif
#define ICC_BUDGET ((size_t)16*1024*1024)
typedef struct {
  double knee,exponent;
  unsigned char srgb_lo[4096],srgb_hi[4096];
} srgb_u8_lut;
typedef struct {
  float in_lut[3][256];
  double mat[9];
  double gamma[5];
  srgb_u8_lut srgb;
} rgb_shaper;
typedef struct {
  cmsToneCurve **input,**lab;
  const cmsInterpParams *clut;
  const double *encode,*scale,*offset,*linear,*gamma;
  cmsCIEXYZ d50;
  srgb_u8_lut srgb;
  const cmsUInt16Number *input_table[4],*lab_table[3];
  cmsUInt32Number input_domain[4],lab_domain[3];
} display_transform;
struct exr_icc {
  cmsContext context;cmsHTRANSFORM intents[4];cmsColorSpaceSignature space;
  size_t bytes,cost;unsigned channels;int limited,failed,invalid,cancelled,forward_only;
  int builtin; /* opened from the bundled CMYK bytes */
  exr_control control;cmsHTRANSFORM reverse;exr_error deferred;
  display_transform display;
  rgb_shaper *shapers[4];
  unsigned char shaper_checked;
  int capture_display;
  unsigned retained;
  cmsHPROFILE input_profile,output_profile;
  cmsUInt32Number input_format;
  unsigned allowed_intents;
};
EXR_WEB_MINSIZE static void build_srgb_lut(const double *gamma,srgb_u8_lut *out) {
  out->knee=pow(gamma[1]*gamma[4]+gamma[2],gamma[0]);
  out->exponent=1/gamma[0];
  for(unsigned i=0;i<4096;i++) {
    float v0=(float)i/4096.f,v1=(float)(i+1)/4096.f;
    float s0=v0>=out->knee ? (float)((pow(v0,out->exponent)-gamma[2])/gamma[1]) : (float)(v0/gamma[3]);
    float s1=v1>=out->knee ? (float)((pow(v1,out->exponent)-gamma[2])/gamma[1]) : (float)(v1/gamma[3]);
    double lo=fmax(0,fmin(1,(double)s0-1e-6)),hi=fmax(0,fmin(1,(double)s1+1e-6));
    out->srgb_lo[i]=(unsigned char)floor(lo*255.+.5);
    out->srgb_hi[i]=(unsigned char)floor(hi*255.+.5);
  }
}
static inline unsigned char eval_srgb_u8(const srgb_u8_lut *lut,const double *gamma,float v) {
  if(v>=0.f && v<1.f) {
    unsigned idx=(unsigned)(v*4096.f);
    unsigned char lo=lut->srgb_lo[idx];
    if(lo==lut->srgb_hi[idx]) return lo;
  }
  double r=(float)(v>=lut->knee ? (pow(v,lut->exponent)-gamma[2])/gamma[1] : v/gamma[3]);
  if(!(r>0 && r<=1)) r=fmax(0,fmin(1,r));
  return (unsigned char)floor(r*255.+.5);
}
static inline cmsUInt16Number curve16_table(const cmsUInt16Number *table,cmsUInt32Number domain,
                                            cmsUInt16Number value) {
  if(value==0xffff || domain==0) return table[domain];
  int val3=domain*value;
  val3=val3+((val3+0x7fff)/0xffff);
  int cell0=val3>>16;
  int rest=val3&0xFFFFU;
  cmsS15Fixed16Number y0=table[cell0],y1=table[cell0+1];
  cmsUInt32Number dif=(cmsUInt32Number)(y1-y0)*(cmsUInt32Number)rest+0x8000;
  dif=(dif>>16)+(cmsUInt32Number)y0;
  return (cmsUInt16Number)dif;
}
static inline cmsUInt16Number quick_saturate_word(double d) {
  d+=0.5;
  if(d<=0) return 0;
  if(d>=65535.0) return 0xffff;
  const double magic=68719476736.0*1.5;
  union { double val; int halves[2]; } temp;
  temp.val=d-32767.0+magic;
#if defined(__BYTE_ORDER__) && __BYTE_ORDER__==__ORDER_BIG_ENDIAN__
  int floor_value=temp.halves[1]>>16;
#else
  int floor_value=temp.halves[0]>>16;
#endif
  return (cmsUInt16Number)(floor_value+32767);
}
static inline float curve_float_table(const cmsUInt16Number *table,cmsUInt32Number domain,float v) {
  cmsUInt16Number in=quick_saturate_word((double)v*65535.0);
  cmsUInt16Number out=curve16_table(table,domain,in);
  return (float)(out/65535.0);
}
/* Only the built-in CMYK display profile uses this per-context hook.
   LittleCMS has joined the stages and removed identities. Stop here,
   just as with NOOPTIMIZE, keeping its full-precision pipeline available.
   Borrow its tables only for the exact sequence below. They live as long
   as the relative-colorimetric transform that owns them. */
EXR_WEB_MINSIZE static cmsBool display_stages(cmsPipeline **lut,cmsUInt32Number intent,cmsUInt32Number *in,
                              cmsUInt32Number *out,cmsUInt32Number *flags) {
  static const cmsStageSignature types[]={cmsSigCurveSetElemType,cmsSigCLutElemType,cmsSigCurveSetElemType,
    cmsSigMatrixElemType,cmsSigLab2XYZElemType,cmsSigMatrixElemType,cmsSigMatrixElemType,cmsSigCurveSetElemType};
  (void)flags;
  if(intent!=INTENT_RELATIVE_COLORIMETRIC || *in!=TYPE_CMYK_DBL || *out!=TYPE_RGB_DBL ||
     cmsPipelineStageCount(*lut)!=8) return 1;
  exr_icc *p=cmsGetContextUserData(cmsGetPipelineContextID(*lut));
  if(!p || !p->capture_display) return 1;
  cmsStage *s=cmsPipelineGetPtrToFirstStage(*lut);
  void *stages[8];
  for(unsigned i=0;i<8;i++,s=cmsStageNext(s)) {
    if(!s || cmsStageType(s)!=types[i] || cmsStageInputChannels(s)!=(i<2 ? 4u : 3u) ||
       cmsStageOutputChannels(s)!=(i ? 3u : 4u)) return 1;
    stages[i]=cmsStageData(s);
    if(!stages[i] && i!=4) return 1;
  }
  const _cmsStageToneCurvesData *input=stages[0],*lab=stages[2],*rgb=stages[7];
  const _cmsStageCLutData *grid=stages[1];
  const _cmsStageMatrixData *encode=stages[3],*adapt=stages[5],*linear=stages[6];
  if(input->nCurves!=4 || lab->nCurves!=3 || rgb->nCurves!=3 ||
     grid->HasFloatValues || !grid->Params || !grid->Params->Interpolation.Lerp16 ||
     encode->Offset || !adapt->Offset || linear->Offset) return 1;
  for(unsigned k=0;k<4;k++) if(cmsGetToneCurveSegment(0,input->TheCurves[k])) return 1;
  const double *gamma=NULL;
  for(unsigned k=0;k<3;k++) {
    if(cmsGetToneCurveSegment(0,lab->TheCurves[k]) || cmsGetToneCurveParametricType(rgb->TheCurves[k])!=-4)
      return 1;
    const double *params=cmsGetToneCurveSegment(0,rgb->TheCurves[k])->Params;
    if(gamma && memcmp(gamma,params,5*sizeof(double))) return 1;
    gamma=params;
    for(unsigned j=0;j<3;j++) if(j!=k && (encode->Double[3*k+j] || adapt->Double[3*k+j])) return 1;
  }
  if(!(gamma[0]>1 && gamma[1]>.1 && gamma[3]>.01 && gamma[4]>0 && gamma[2]>=0)) return 1;
  p->display=(display_transform){input->TheCurves,lab->TheCurves,grid->Params,encode->Double,
    adapt->Double,adapt->Offset,linear->Double,gamma,*cmsD50_XYZ(),{0,0,{0},{0}},
    {0},{0},{0},{0}};
  for(unsigned k=0;k<4;k++) {
    cmsUInt32Number n=cmsGetToneCurveEstimatedTableEntries(input->TheCurves[k]);
    const cmsUInt16Number *table=cmsGetToneCurveEstimatedTable(input->TheCurves[k]);
    if(!n || !table) return 1;
    p->display.input_table[k]=table;p->display.input_domain[k]=n-1;
  }
  for(unsigned k=0;k<3;k++) {
    cmsUInt32Number n=cmsGetToneCurveEstimatedTableEntries(lab->TheCurves[k]);
    const cmsUInt16Number *table=cmsGetToneCurveEstimatedTable(lab->TheCurves[k]);
    if(!n || !table) return 1;
    p->display.lab_table[k]=table;p->display.lab_domain[k]=n-1;
  }
  build_srgb_lut(gamma,&p->display.srgb);
  return 1;
}
static inline double lab_f_inv(double t) {
  return t<=(24.0/116.0) ? (108.0/841.0)*(t-(16.0/116.0)) : t*t*t;
}
/* Preserve the float rounding between stages. In the middle of the
   pipeline every 16-bit value survives the normalized float round trip.
   Keep LittleCMS's own curve interpolation, 4-D LUT and D50 conversion. */
static void display_batch(const display_transform *d,const double *cmyk,double *rgb,size_t count) {
  const double inv_scale=1.0/(65535./32768);
  for(size_t i=0;i<count;i++,cmyk+=4,rgb+=3) {
    cmsUInt16Number in[4],out[3];
    for(unsigned k=0;k<4;k++) {
      float value=cmsEvalToneCurveFloat(d->input[k],(float)(cmyk[k]/100));
      in[k]=(cmsUInt16Number)(value*65535.+.5);
    }
    d->clut->Interpolation.Lerp16(in,out,d->clut);
    float lab[3],adapted[3];
    for(unsigned k=0;k<3;k++) {
      float v=(float)(cmsEvalToneCurve16(d->lab[k],out[k])/65535.);
      lab[k]=(float)(v*d->encode[4*k]);
    }
    double fy=(lab[0]*100.+16.0)/116.0;
    double fx=fy+0.002*(lab[1]*255.-128);
    double fz=fy-0.005*(lab[2]*255.-128);
    double components[3]={lab_f_inv(fx)*d->d50.X,lab_f_inv(fy)*d->d50.Y,lab_f_inv(fz)*d->d50.Z};
    for(unsigned k=0;k<3;k++) {
      float v=(float)(components[k]*inv_scale);
      adapted[k]=(float)(v*d->scale[4*k]+d->offset[k]);
    }
    for(unsigned k=0;k<3;k++) {
      const double *m=d->linear+3*k;
      double sum=m[0]*adapted[0]+m[1]*adapted[1]+m[2]*adapted[2];
      float v=(float)sum;
      rgb[k]=(float)(v>=d->srgb.knee ? (pow(v,d->srgb.exponent)-d->gamma[2])/d->gamma[1] : v/d->gamma[3]);
    }
  }
}
static void display_batch_u8(const display_transform *d,const double *cmyk,unsigned char *rgb_u8,size_t count) {
  const double inv_scale=1.0/(65535./32768);
  for(size_t i=0;i<count;i++,cmyk+=4,rgb_u8+=3) {
    cmsUInt16Number in[4],out[3];
    for(unsigned k=0;k<4;k++) {
      float c=(float)fmax(0,fmin(1,cmyk[k]));
      float value=curve_float_table(d->input_table[k],d->input_domain[k],c);
      in[k]=(cmsUInt16Number)(value*65535.+.5);
    }
    d->clut->Interpolation.Lerp16(in,out,d->clut);
    float lab[3],adapted[3];
    for(unsigned k=0;k<3;k++) {
      float v=(float)(curve16_table(d->lab_table[k],d->lab_domain[k],out[k])/65535.);
      lab[k]=(float)(v*d->encode[4*k]);
    }
    double fy=(lab[0]*100.+16.0)/116.0;
    double fx=fy+0.002*(lab[1]*255.-128);
    double fz=fy-0.005*(lab[2]*255.-128);
    double components[3]={lab_f_inv(fx)*d->d50.X,lab_f_inv(fy)*d->d50.Y,lab_f_inv(fz)*d->d50.Z};
    for(unsigned k=0;k<3;k++) {
      float v=(float)(components[k]*inv_scale);
      adapted[k]=(float)(v*d->scale[4*k]+d->offset[k]);
    }
    for(unsigned k=0;k<3;k++) {
      const double *m=d->linear+3*k;
      float v=(float)(m[0]*adapted[0]+m[1]*adapted[1]+m[2]*adapted[2]);
      rgb_u8[k]=eval_srgb_u8(&d->srgb,d->gamma,v);
    }
  }
}
typedef union {
  struct { size_t size;exr_icc *owner; } value;
#ifdef _MSC_VER
  __declspec(align(16)) unsigned char alignment[16];
#else
  max_align_t alignment;
#endif
} icc_allocation;
#ifdef _MSC_VER
static __declspec(thread) exr_icc *creating;
#else
static _Thread_local exr_icc *creating;
#endif
EXR_WEB_MINSIZE static void *allocate(cmsContext context,cmsUInt32Number size) {
  exr_icc *p=context ? cmsGetContextUserData(context) : NULL;icc_allocation *a;size_t bytes=(size_t)size+sizeof(*a);
  if(!p) p=creating;
  if(!p) return NULL;
  if(exr_control_cancel(&p->control,NULL)!=EXR_OK) { p->cancelled=1;return NULL; }
  if(bytes>ICC_BUDGET-p->bytes) { p->limited=1;return NULL; }
  a=malloc(bytes);if(!a) { p->failed=1;return NULL; }
  a->value.size=bytes;a->value.owner=p;p->bytes+=bytes;return a+1;
}
EXR_WEB_MINSIZE static void deallocate(cmsContext context,void *memory) {
  icc_allocation *a;(void)context;if(!memory) return;a=(icc_allocation *)memory-1;a->value.owner->bytes-=a->value.size;free(a);
}
EXR_WEB_MINSIZE static void *resize(cmsContext context,void *memory,cmsUInt32Number size) {
  icc_allocation *a,*next;exr_icc *p;size_t bytes=(size_t)size+sizeof(*a),old;
  if(!memory) return allocate(context,size);
  a=(icc_allocation *)memory-1;p=a->value.owner;old=a->value.size;
  if(exr_control_cancel(&p->control,NULL)!=EXR_OK) { p->cancelled=1;return NULL; }
  if(bytes>ICC_BUDGET-(p->bytes-old)) { p->limited=1;return NULL; }
  next=realloc(a,bytes);if(!next) { p->failed=1;return NULL; }
  next->value.size=bytes;p->bytes=p->bytes-old+bytes;return next+1;
}
static void report(cmsContext context,cmsUInt32Number code,const char *message) {
  exr_icc *p=cmsGetContextUserData(context);(void)code;(void)message;if(p) p->invalid=1;
}
#if defined(EXR_WEB_PROFILE) && !defined(__EMSCRIPTEN_PTHREADS__)
/* A single-threaded reader instance can keep one idle transform for its
   built-in display profile. No document profile, callback, pixel cache,
   additional intent or failed transform may enter this slot. The entire
   context moves together, with exclusive ownership even on nested opens. */
static exr_icc *idle_display;
#else
/* Two idle contexts of each built-in kind, [0] with the inverse and [1] for
   display only. A page and its annotations can need a pair. Ownership moves through the slot, so a context is never
   visible to two callers. Document profiles, callbacks and failed contexts
   stay out. A caller that finds the slot empty opens its own. */
static idle_slot idle_cmyk[2][2];
#endif
/* A compiled embedded transform can be retained by the owning PDF file.
   The caller still releases its own reference on every path. */
exr_icc *exr_icc_retain(exr_icc *p) {
  p->retained++;
  return p;
}
EXR_WEB_MINSIZE static void destroy(exr_icc *p) {
  unsigned i;
  if(!p) return;
  for(i=0;i<4;i++) { if(p->intents[i]) cmsDeleteTransform(p->intents[i]); free(p->shapers[i]); }
  if(p->reverse) cmsDeleteTransform(p->reverse);
  if(p->input_profile) cmsCloseProfile(p->input_profile);
  if(p->output_profile) cmsCloseProfile(p->output_profile);
  if(p->context) cmsDeleteContext(p->context);
  free(p);
}
#if !defined(EXR_WEB_PROFILE) || defined(__EMSCRIPTEN_PTHREADS__)
/* Runs at exit or when the library is unloaded. */
static void release_idle(void) {
  for(unsigned i=0;i<4;i++) destroy(slot_swap(&idle_cmyk[i/2][i%2],NULL));
}
#endif
EXR_WEB_MINSIZE void exr_icc_free(exr_icc *p) {
  if(!p) return;
  if(p->retained) { p->retained--;return; }
#if defined(EXR_WEB_PROFILE) && !defined(__EMSCRIPTEN_PTHREADS__)
  if(!idle_display && p->forward_only && p->intents[1] && !p->intents[0] &&
     !p->intents[2] && !p->intents[3] && !p->limited && !p->failed &&
     !p->cancelled && !p->invalid && !p->deferred.code && p->bytes<=2*1024*1024) {
    memset(&p->control,0,sizeof(p->control));
    idle_display=p;
    return;
  }
#else
  if(p->builtin && !p->limited && !p->failed && !p->cancelled && !p->invalid &&
     !p->deferred.code && p->bytes<=4*1024*1024) {
    memset(&p->control,0,sizeof(p->control));
    idle_slot *slots=idle_cmyk[p->forward_only];
    if(slot_fill(slots,p) || slot_fill(slots+1,p)) return;
  }
#endif
  destroy(p);
}
#if defined(EXR_WEB_PROFILE) && !defined(__EMSCRIPTEN_PTHREADS__)
void exr_web_release_display(void) {
  /* Keeping the slot occupied during teardown prevents recycling it. */
  exr_icc_free(idle_display);
  idle_display=NULL;
}
#endif
/* ISO 32000-1 8.6.5.8 maps PDF rendering intents to ICC rendering intents.
   Keep the floating pipeline and compensate the black point for Relative. */
static cmsHTRANSFORM create_forward(exr_icc *p,cmsHPROFILE input,cmsUInt32Number format,
  cmsHPROFILE output,unsigned intent) {
  static const cmsUInt32Number table[4]={INTENT_PERCEPTUAL,INTENT_RELATIVE_COLORIMETRIC,INTENT_SATURATION,INTENT_ABSOLUTE_COLORIMETRIC};
  cmsUInt32Number flags=cmsFLAGS_NOOPTIMIZE|cmsFLAGS_NOCACHE;
  if(intent==1) flags|=cmsFLAGS_BLACKPOINTCOMPENSATION;
  p->capture_display=p->forward_only && intent==1;
  if(p->capture_display) flags&=~cmsFLAGS_NOOPTIMIZE;
  cmsHTRANSFORM t=cmsCreateTransformTHR(p->context,input,format,output,TYPE_RGB_DBL,table[intent],flags);
  p->capture_display=0;
  return t;
}
EXR_WEB_MINSIZE static exr_status open_profile(const void *data,size_t size,unsigned channels,const exr_control *control,
  int reverse,int forward_only,unsigned intents,exr_icc **out,exr_error *e) {
  cmsPluginMemHandler memory={{cmsPluginMagicNumber,LCMS_VERSION,cmsPluginMemHandlerSig,NULL},allocate,deallocate,resize,NULL,NULL,NULL};
  cmsPluginOptimization display={{cmsPluginMagicNumber,LCMS_VERSION,cmsPluginOptimizationSig,NULL},display_stages};
  if(forward_only) memory.base.Next=&display.base;
  exr_icc *p,*previous;cmsHPROFILE input=NULL,output=NULL;cmsUInt32Number format=0;exr_status status=EXR_OK;
  *out=NULL;if(!size) return EXR_OK;
  if(size>4*1024*1024) return exr_fail(e,EXR_LIMIT,"ICC profile exceeds 4 MiB");
  if(exr_control_cancel(control,e)!=EXR_OK) return EXR_CANCELLED;
  p=calloc(1,sizeof(*p));if(!p) return exr_fail(e,EXR_MEMORY,"ICC context allocation failed");
  if(control) p->control=*control;
  p->forward_only=forward_only;
  previous=creating;creating=p;p->context=cmsCreateContext(&memory,p);creating=previous;
  if(!p->context) goto done;
  cmsSetLogErrorHandlerTHR(p->context,report);
  input=cmsOpenProfileFromMemTHR(p->context,data,(cmsUInt32Number)size);if(!input) goto done;
  p->space=cmsGetColorSpace(input);p->channels=channels;
  if(cmsChannelsOfColorSpace(p->space)!=(cmsInt32Number)channels) goto done;
  if(p->space==cmsSigRgbData) format=TYPE_RGB_DBL;
  else if(p->space==cmsSigGrayData) format=TYPE_GRAY_DBL;
  else if(p->space==cmsSigCmykData) format=TYPE_CMYK_DBL;
  else if(p->space==cmsSigLabData) format=TYPE_Lab_DBL;
  else goto done;
  if(cmsGetDeviceClass(input)!=cmsSigInputClass && cmsGetDeviceClass(input)!=cmsSigDisplayClass && cmsGetDeviceClass(input)!=cmsSigOutputClass && cmsGetDeviceClass(input)!=cmsSigColorSpaceClass) goto done;
  { static const cmsTagSignature tags[]={cmsSigAToB0Tag,cmsSigAToB1Tag,cmsSigAToB2Tag,cmsSigDToB0Tag,cmsSigDToB1Tag,cmsSigDToB2Tag,cmsSigDToB3Tag};
    size_t i;unsigned stages=0;
    if(cmsGetTagCount(input)>512) { status=exr_fail(e,EXR_LIMIT,"ICC profile exceeds 512 tags");goto done; }
    for(i=0;i<sizeof(tags)/sizeof(*tags);i++) if(cmsIsTag(input,tags[i])) {
      const cmsPipeline *pipeline=cmsReadTag(input,tags[i]);unsigned count=pipeline ? cmsPipelineStageCount(pipeline) : 0;
      if(count>64) { status=exr_fail(e,EXR_LIMIT,"ICC pipeline exceeds 64 stages");goto done; }
      if(count>stages) stages=count;
    }
    p->cost=32+8*stages;
  }
  output=cmsCreate_sRGBProfileTHR(p->context);if(!output) goto done;
  p->invalid=0;
  p->input_profile=input;p->output_profile=output;p->input_format=format;
  p->allowed_intents=forward_only ? (1u<<1) : (intents | (1u<<1));
  {
    unsigned i;
    if(forward_only) p->intents[1]=create_forward(p,input,format,output,1);
    for(i=0;i<4 && forward_only;i++) if(i!=1 && (intents&(1u<<i))) p->intents[i]=create_forward(p,input,format,output,i);
    if(reverse) p->reverse=cmsCreateTransformTHR(p->context,output,TYPE_RGB_DBL,input,TYPE_CMYK_DBL,
      INTENT_RELATIVE_COLORIMETRIC,cmsFLAGS_NOOPTIMIZE|cmsFLAGS_NOCACHE|cmsFLAGS_BLACKPOINTCOMPENSATION);
  }
done:
  if(!p->input_profile) { if(input) cmsCloseProfile(input); if(output) cmsCloseProfile(output); }
  if(p->cancelled) status=exr_fail(e,EXR_CANCELLED,"ICC processing cancelled");
  else if(p->limited) status=exr_fail(e,EXR_LIMIT,"ICC profile processing exceeds 16 MiB");
  else if(p->failed || !p->context) status=exr_fail(e,EXR_MEMORY,"ICC processing allocation failed");
  else if(status==EXR_OK) status=exr_control_cancel(control,e);
  if(status==EXR_OK && (forward_only ? p->intents[1]!=NULL : p->input_profile!=NULL) &&
     (!reverse || p->reverse) && !p->invalid) {
    /* Operation-local callbacks must be supplied by each later conversion;
       keeping an open-time context here can outlive its stack frame. */
    memset(&p->control,0,sizeof(p->control));
    *out=p;return EXR_OK;
  }
  exr_icc_free(p);return status;
}
exr_status exr_icc_open(const void *data,size_t size,unsigned channels,unsigned intents,const exr_control *control,exr_icc **out,exr_error *e) {
  return open_profile(data,size,channels,control,0,0,intents,out,e);
}
EXR_WEB_MINSIZE static exr_status default_profile_bytes(const exr_control *control,unsigned char **out,exr_error *e) {
  mz_ulong size=EXR_DEFAULT_CMYK_PROFILE_SIZE;unsigned char *raw;*out=NULL;
  if(exr_control_cancel(control,e)!=EXR_OK) return EXR_CANCELLED;
  int state=claim_profile();
  if(state==2) { *out=bundled;return EXR_OK; }
  raw=state ? malloc((size_t)size) : bundled;
  if(!raw) return exr_fail(e,EXR_MEMORY,"Default CMYK profile allocation failed");
  unsigned char *decoded=raw;
#ifdef EXR_WEB_PACKED_TABLES
  decoded=malloc(size);
  if(!decoded) {
    if(state) free(raw);else publish_profile(0);
    return exr_fail(e,EXR_MEMORY,"CMYK unpack buffer allocation failed");
  }
#endif
  if(mz_uncompress(decoded,&size,default_cmyk_data,sizeof(default_cmyk_data))!=MZ_OK || size!=EXR_DEFAULT_CMYK_PROFILE_SIZE) {
    if(decoded!=raw) free(decoded);
    if(state) free(raw);else publish_profile(0);
    return exr_fail(e,EXR_FORMAT,"Invalid bundled CMYK profile");
  }
#ifdef EXR_WEB_PACKED_TABLES
  /* Restore the original big-endian samples, including the profile
     metadata between grids. Each grid has its own output channel count. */
  unsigned value=0;
  size_t pos=0,begin=0;
  for(size_t i=0;i<sizeof(default_cmyk_sections)/sizeof(default_cmyk_sections[0]);i++) {
    size_t end=default_cmyk_sections[i].end,channels=default_cmyk_sections[i].channels;
    size_t step=default_cmyk_sections[i].step;
    for(size_t lane=0;lane<channels;lane++)
      for(size_t base=begin+2*lane;base<begin+step;base+=2*channels)
        for(size_t j=base;j<end;j+=step) {
          unsigned delta=((unsigned)decoded[pos]<<8)|decoded[size/2+pos];
          value=(value+delta)&65535u;
          raw[j]=(unsigned char)(value>>8);raw[j+1]=(unsigned char)value;
          pos++;
        }
    begin=end;
  }
  free(decoded);
#endif
  if(!state) publish_profile(2);
  *out=raw;return EXR_OK;
}
EXR_WEB_MINSIZE static exr_status default_cmyk(const exr_control *control,int forward_only,exr_icc **out,exr_error *e) {
  unsigned char *raw;exr_status status;*out=NULL;
#if !defined(EXR_WEB_PROFILE) || defined(__EMSCRIPTEN_PTHREADS__)
  if(exr_control_cancel(control,e)!=EXR_OK) return EXR_CANCELLED;
  idle_slot *slots=idle_cmyk[forward_only!=0];
  if((*out=slot_swap(slots,NULL)) || (*out=slot_swap(slots+1,NULL))) return EXR_OK;
#endif
  status=default_profile_bytes(control,&raw,e);if(status!=EXR_OK) return status;
  status=open_profile(raw,EXR_DEFAULT_CMYK_PROFILE_SIZE,4,control,!forward_only,forward_only,forward_only ? 0 : 15,out,e);if(raw!=bundled) free(raw);
  if(status==EXR_OK && !*out) return exr_fail(e,EXR_FORMAT,"Bundled CMYK profile could not be opened");
  /* Raster loops already poll their active control, without retaining a callback
     to a completed PDF operation in the cached transform. */
  if(*out) { memset(&(*out)->control,0,sizeof((*out)->control));(*out)->builtin=1; }
#if !defined(EXR_WEB_PROFILE) || defined(__EMSCRIPTEN_PTHREADS__)
  static idle_flag registered;
  if(*out && !flag_set(&registered)) atexit(release_idle);
#endif
  return status;
}
EXR_WEB_MINSIZE exr_status exr_icc_default_cmyk(const exr_control *control,exr_icc **out,exr_error *e) {
  return default_cmyk(control,0,out,e);
}
EXR_WEB_MINSIZE exr_status exr_icc_default_cmyk_forward(const exr_control *control,exr_icc **out,exr_error *e) {
#if defined(EXR_WEB_PROFILE) && !defined(__EMSCRIPTEN_PTHREADS__)
  *out=NULL;
  if(exr_control_cancel(control,e)!=EXR_OK) return EXR_CANCELLED;
  if(idle_display) {
    *out=idle_display;
    idle_display=NULL;
    return EXR_OK;
  }
#endif
  return default_cmyk(control,1,out,e);
}
/* The pinned default profile and its budget were validated at open. Reopen
   it only for a newly requested intent, using the shared read-only data. */
EXR_WEB_MINSIZE static exr_status default_intent(exr_icc *p,unsigned intent,const exr_control *control,exr_error *e) {
  cmsHPROFILE input=NULL,output=NULL;cmsHTRANSFORM transform=NULL;
  unsigned char *raw;exr_status status=default_profile_bytes(control,&raw,e);
  if(status!=EXR_OK) return status;
  if(control) p->control=*control;
  p->cancelled=p->limited=p->failed=p->invalid=0;
  input=cmsOpenProfileFromMemTHR(p->context,raw,EXR_DEFAULT_CMYK_PROFILE_SIZE);if(raw!=bundled) free(raw);
  if(input) output=cmsCreate_sRGBProfileTHR(p->context);
  if(output) transform=create_forward(p,input,TYPE_CMYK_DBL,output,intent);
  if(input) cmsCloseProfile(input);
  if(output) cmsCloseProfile(output);
  memset(&p->control,0,sizeof(p->control));
  if(p->cancelled) status=exr_fail(e,EXR_CANCELLED,"ICC processing cancelled");
  else if(p->limited) status=exr_fail(e,EXR_LIMIT,"ICC profile processing exceeds 16 MiB");
  else if(p->failed) status=exr_fail(e,EXR_MEMORY,"ICC processing allocation failed");
  else if(!transform || p->invalid) status=exr_fail(e,EXR_FORMAT,"ICC rendering intent is unavailable");
  else status=exr_control_cancel(control,e);
  if(status==EXR_OK) p->intents[intent]=transform;
  else if(transform) cmsDeleteTransform(transform);
  return status;
}
void exr_device_cmyk_rgb(exr_icc *p,const double values[4],double rgb[3],unsigned intent) {
  unsigned k;
  if(!p) { for(k=0;k<3;k++) rgb[k]=1-fmin(1,values[k]+values[3]);return; }
  if(p->deferred.code!=EXR_OK) { memset(rgb,0,3*sizeof(*rgb));return; }
  (void)exr_icc_rgb_intent(p,values,rgb,intent,&p->deferred);
}
void exr_device_cmyk_from_rgb(exr_icc *p,const double rgb[3],double out[4]) {
  unsigned k;
  if(!p) {
    out[3]=fmax(0,fmin(1,1-fmax(rgb[0],fmax(rgb[1],rgb[2]))));
    for(k=0;k<3;k++) out[k]=fmax(0,fmin(1,1-rgb[k]-out[3]));
    return;
  }
  p->invalid=0;cmsDoTransform(p->reverse,rgb,out,1);
  if(p->invalid) (void)exr_fail(&p->deferred,EXR_FORMAT,"Default CMYK inverse conversion failed");
  for(k=0;k<4;k++) { if(!isfinite(out[k])) { out[k]=0;(void)exr_fail(&p->deferred,EXR_FORMAT,"Nonfinite CMYK conversion result"); }out[k]=fmax(0,fmin(1,out[k]/100)); }
}
EXR_WEB_MINSIZE exr_status exr_icc_deferred_status(const exr_icc *p,exr_error *e) {
  if(p && p->deferred.code!=EXR_OK) { if(e) *e=p->deferred;return p->deferred.code; }return EXR_OK;
}
static exr_status transform_ready(exr_icc *p,unsigned intent,const exr_control *control,exr_error *e) {
  cmsHTRANSFORM created;
  exr_control saved;
  if(!p) return exr_fail(e,EXR_ARGUMENT,"Missing ICC profile");
  if(intent>3) return exr_fail(e,EXR_ARGUMENT,"Invalid rendering intent");
  if(p->intents[intent]) return EXR_OK;
  if(p->forward_only) return default_intent(p,intent,control,e);
  if(!(p->allowed_intents&(1u<<intent)) || !p->input_profile || !p->output_profile)
    return exr_fail(e,EXR_FORMAT,"ICC rendering intent is unavailable");
  if(exr_control_cancel(control,e)!=EXR_OK) return EXR_CANCELLED;
  if(!control && exr_control_cancel(&p->control,e)!=EXR_OK) return EXR_CANCELLED;
  saved=p->control;
  if(control) p->control=*control;
  p->invalid=0;p->cancelled=p->limited=p->failed=0;
  created=create_forward(p,p->input_profile,p->input_format,p->output_profile,intent);
  p->control=saved;
  if(p->cancelled) return exr_fail(e,EXR_CANCELLED,"ICC processing cancelled");
  if(p->limited) return exr_fail(e,EXR_LIMIT,"ICC profile processing exceeds 16 MiB");
  if(p->failed) return exr_fail(e,EXR_MEMORY,"ICC processing allocation failed");
  if(!created || p->invalid) {
    if(created) cmsDeleteTransform(created);
    return exr_fail(e,EXR_FORMAT,"ICC rendering intent is unavailable");
  }
  p->intents[intent]=created;
  return EXR_OK;
}
/* The transform is a table of input curves followed by a single RGB
   matrix and the installed sRGB output curves. For each input level
   bound the whole output channel over all other input levels. A common
   byte is usable only if the interval stays inside its rounding bin. */
static int rgb8_levels(const cmsPipeline *pipeline,uint16_t levels[3][256]) {
  if(!pipeline || cmsPipelineStageCount(pipeline)!=3) return 0;
  const cmsStage *s=cmsPipelineGetPtrToFirstStage(pipeline);
  if(!s || cmsStageType(s)!=cmsSigCurveSetElemType || cmsStageInputChannels(s)!=3 ||
     cmsStageOutputChannels(s)!=3) return 0;
  const _cmsStageToneCurvesData *in=cmsStageData(s);
  s=cmsStageNext(s);
  if(!s || cmsStageType(s)!=cmsSigMatrixElemType || cmsStageInputChannels(s)!=3 ||
     cmsStageOutputChannels(s)!=3) return 0;
  const _cmsStageMatrixData *mat=cmsStageData(s);
  s=cmsStageNext(s);
  if(!s || cmsStageType(s)!=cmsSigCurveSetElemType || cmsStageInputChannels(s)!=3 ||
     cmsStageOutputChannels(s)!=3) return 0;
  const _cmsStageToneCurvesData *out=cmsStageData(s);
  if(!in || !mat || !out || in->nCurves!=3 || out->nCurves!=3 || mat->Offset ||
     !in->TheCurves || !out->TheCurves || !mat->Double) return 0;
  /* A tabulated curve returns a normalized 16-bit value, even for
     non-monotone inputs. Bound the other two channels by [0,1]. */
  for(unsigned i=0;i<3;i++)
    if(!in->TheCurves[i] || !out->TheCurves[i] || cmsGetToneCurveSegment(0,in->TheCurves[i])) return 0;
  for(unsigned i=0;i<9;i++) if(!(fabs(mat->Double[i])<=8)) return 0;
  for(unsigned i=0;i<3;i++) {
    const double *a=mat->Double+i*3;
    const cmsToneCurve *curve=out->TheCurves[i];
    const cmsCurveSegment *segment=cmsGetToneCurveSegment(0,curve);
    if(!segment || cmsGetToneCurveParametricType(curve)!=-4 || cmsGetToneCurveSegment(1,curve)) return 0;
    const double *g=segment->Params;
    if(!(g[0]>1 && g[0]<3 && g[1]>.1 && g[1]<2 && g[2]>=0 && g[2]<1 &&
         g[3]>.01 && g[3]<1 && g[4]>0 && g[4]<1)) return 0;
    double knee=pow(g[1]*g[4]+g[2],g[0]);
    unsigned stable=0;
    for(unsigned v=0;v<256;v++) {
      float input=cmsEvalToneCurveFloat(in->TheCurves[i],(float)(v/255.));
      double low=0,high=0;
      for(unsigned j=0;j<3;j++) {
        low+=a[j]*(i==j ? input : (a[j]<0 ? 1.f : 0.f));
        high+=a[j]*(i==j ? input : (a[j]>0 ? 1.f : 0.f));
      }
      /* Keep clear of the junction of the two increasing branches.
         Expand the matrix and curve intervals before testing a byte. */
      float lo=nextafterf((float)(low-1e-12),-INFINITY);
      float hi=nextafterf((float)(high+1e-12),INFINITY);
      levels[i][v]=256;
      /* Allow for different contraction of the knee calculation in LittleCMS. */
      if(!(lo>segment->x0 && hi<=segment->x1) || !(hi<knee-1e-12 || lo>knee+1e-12)) continue;
      double left=cmsEvalToneCurveFloat(curve,lo)-1e-6;
      double right=cmsEvalToneCurveFloat(curve,hi)+1e-6;
      if(!isfinite(left) || !isfinite(right) || left>right) return 0;
      unsigned x=left<=0 ? 0 : left>=1 ? 255 : (unsigned)(left*255+.5);
      unsigned y=right<=0 ? 0 : right>=1 ? 255 : (unsigned)(right*255+.5);
      if(x==y) { levels[i][v]=(uint16_t)x;stable++; }
    }
    if(stable<192) return 0;
  }
  return 1;
}
EXR_WEB_MINSIZE int exr_icc_rgb8_levels(exr_icc *p,unsigned intent,uint16_t levels[3][256]) {
  exr_error local={0};
  if(!p || intent>3 || p->space!=cmsSigRgbData ||
     p->control.cancelled || p->control.progress) return 0;
  if(transform_ready(p,intent,NULL,&local)!=EXR_OK || !p->intents[intent] || p->invalid) return 0;
  /* Borrow the read-only pipeline only for this call. The full-precision
     RGB transform keeps its original flags, allocator and lifetime. */
  return rgb8_levels(cmsGetTransformPipeline(p->intents[intent]),levels);
}
static void transform_input(const exr_icc *p,double *input) {
  unsigned i;
  if(p->space==cmsSigCmykData) for(i=0;i<4;i++) input[i]=fmax(0,fmin(1,input[i]))*100;
  else if(p->space==cmsSigLabData) {
    input[0]=fmax(0,fmin(100,input[0]));for(i=1;i<3;i++) input[i]=fmax(-128,fmin(127,input[i]));
  } else for(i=0;i<p->channels;i++) input[i]=fmax(0,fmin(1,input[i]));
}
static exr_status transform_output(exr_icc *p,const double *input,double *rgb,size_t count,unsigned intent,exr_error *e) {
  p->invalid=0;
  if(intent==1 && p->display.clut) display_batch(&p->display,input,rgb,count);
  else cmsDoTransform(p->intents[intent],input,rgb,(cmsUInt32Number)count);
  if(p->invalid) return exr_fail(e,EXR_FORMAT,"ICC color conversion failed");
  for(size_t i=0;i<count*3;i++) {
    if(!isfinite(rgb[i])) return exr_fail(e,EXR_FORMAT,"Nonfinite ICC result");
    if(!(rgb[i]>0 && rgb[i]<=1)) rgb[i]=fmax(0,fmin(1,rgb[i]));
  }
  return EXR_OK;
}
exr_status exr_icc_rgb_intent_control(exr_icc *p,const double *values,double rgb[3],unsigned intent,
  const exr_control *control,exr_error *e) {
  double input[4];exr_status status=transform_ready(p,intent,control,e);
  if(status!=EXR_OK) return status;
  if(exr_control_cancel(control ? control : &p->control,e)!=EXR_OK) return EXR_CANCELLED;
  memcpy(input,values,p->channels*sizeof(*input));transform_input(p,input);
  return transform_output(p,input,rgb,1,intent,e);
}
exr_status exr_icc_rgb_intent(exr_icc *p,const double *values,double rgb[3],unsigned intent,exr_error *e) {
  return exr_icc_rgb_intent_control(p,values,rgb,intent,NULL,e);
}
int exr_icc_display_batch_u8(exr_icc *p,const double *samples,size_t count,unsigned char *rgb_u8,
  unsigned intent,const exr_control *control,exr_error *e,exr_status *out_status) {
  if(!p || intent!=1 || !p->display.clut || p->space!=cmsSigCmykData) return 0;
  exr_status status=transform_ready(p,intent,control,e);
  if(status==EXR_OK) status=exr_control_cancel(control ? control : &p->control,e);
  if(status!=EXR_OK) { *out_status=status; return 1; }
  p->invalid=0;
  display_batch_u8(&p->display,samples,rgb_u8,count);
  *out_status=p->invalid ? exr_fail(e,EXR_FORMAT,"ICC color conversion failed") : EXR_OK;
  return 1;
}
EXR_WEB_MINSIZE static const rgb_shaper *get_rgb_shaper(exr_icc *p,unsigned intent) {
  unsigned bit=1u<<intent;
  if(p->shaper_checked&bit) return p->shapers[intent];
  p->shaper_checked|=(unsigned char)bit;
  const cmsPipeline *pl=cmsGetTransformPipeline(p->intents[intent]);
  if(!pl || cmsPipelineStageCount(pl)!=3) return NULL;
  const cmsStage *s0=cmsPipelineGetPtrToFirstStage(pl);
  const cmsStage *s1=s0 ? cmsStageNext(s0) : NULL;
  const cmsStage *s2=s1 ? cmsStageNext(s1) : NULL;
  if(!s0 || !s1 || !s2 ||
     cmsStageType(s0)!=cmsSigCurveSetElemType || cmsStageInputChannels(s0)!=3 || cmsStageOutputChannels(s0)!=3 ||
     cmsStageType(s1)!=cmsSigMatrixElemType   || cmsStageInputChannels(s1)!=3 || cmsStageOutputChannels(s1)!=3 ||
     cmsStageType(s2)!=cmsSigCurveSetElemType || cmsStageInputChannels(s2)!=3 || cmsStageOutputChannels(s2)!=3)
    return NULL;
  const _cmsStageToneCurvesData *in=cmsStageData(s0),*out=cmsStageData(s2);
  const _cmsStageMatrixData *mat=cmsStageData(s1);
  if(!in || !mat || !out || in->nCurves!=3 || out->nCurves!=3 || mat->Offset ||
     !in->TheCurves || !out->TheCurves || !mat->Double)
    return NULL;
  for(unsigned i=0;i<9;i++) if(!isfinite(mat->Double[i])) return NULL;
  const double *gamma=NULL;
  for(unsigned i=0;i<3;i++) {
    if(!in->TheCurves[i] || !out->TheCurves[i]) return NULL;
    const cmsCurveSegment *seg=cmsGetToneCurveSegment(0,out->TheCurves[i]);
    if(!seg || cmsGetToneCurveParametricType(out->TheCurves[i])!=-4 || cmsGetToneCurveSegment(1,out->TheCurves[i]))
      return NULL;
    if(gamma && memcmp(gamma,seg->Params,5*sizeof(double))) return NULL;
    gamma=seg->Params;
  }
  if(!(gamma[0]>1 && gamma[1]>.1 && gamma[3]>.01 && gamma[4]>0 && gamma[2]>=0)) return NULL;
  rgb_shaper *sh=calloc(1,sizeof(*sh));
  if(!sh) { p->shaper_checked&=~(unsigned char)bit; return NULL; }
  memcpy(sh->mat,mat->Double,sizeof(sh->mat));
  memcpy(sh->gamma,gamma,sizeof(sh->gamma));
  for(unsigned k=0;k<3;k++) for(unsigned v=0;v<256;v++)
    sh->in_lut[k][v]=cmsEvalToneCurveFloat(in->TheCurves[k],(float)(v/255.));
  build_srgb_lut(sh->gamma,&sh->srgb);
  p->shapers[intent]=sh;
  return sh;
}
int exr_icc_rgb8_batch_u8(exr_icc *p,const unsigned char *raw_rgb,size_t count,unsigned char *rgb_u8,
  unsigned intent,const exr_control *control,exr_error *e,exr_status *out_status) {
  if(!p || intent>3 || p->space!=cmsSigRgbData) return 0;
  exr_status status=transform_ready(p,intent,control,e);
  if(status==EXR_OK) status=exr_control_cancel(control ? control : &p->control,e);
  if(status!=EXR_OK) { *out_status=status; return 1; }
  const rgb_shaper *sh=get_rgb_shaper(p,intent);
  if(!sh) return 0;
  const double *m=sh->mat;
  for(size_t i=0;i<count;i++) {
    float c0=sh->in_lut[0][raw_rgb[i*3]];
    float c1=sh->in_lut[1][raw_rgb[i*3+1]];
    float c2=sh->in_lut[2][raw_rgb[i*3+2]];
    float v0=(float)(m[0]*c0+m[1]*c1+m[2]*c2);
    float v1=(float)(m[3]*c0+m[4]*c1+m[5]*c2);
    float v2=(float)(m[6]*c0+m[7]*c1+m[8]*c2);
    if(!isfinite(v0) || !isfinite(v1) || !isfinite(v2)) return 0;
    rgb_u8[i*3]=eval_srgb_u8(&sh->srgb,sh->gamma,v0);
    rgb_u8[i*3+1]=eval_srgb_u8(&sh->srgb,sh->gamma,v1);
    rgb_u8[i*3+2]=eval_srgb_u8(&sh->srgb,sh->gamma,v2);
  }
  *out_status=EXR_OK;
  return 1;
}
exr_status exr_icc_rgb_batch(exr_icc *p,double *samples,size_t count,double *rgb,unsigned intent,
  const exr_control *control,exr_error *e) {
  exr_status status=transform_ready(p,intent,control,e);
  if(status!=EXR_OK) return status;
  if(exr_control_cancel(control ? control : &p->control,e)!=EXR_OK) return EXR_CANCELLED;
  if(p->space==cmsSigRgbData || p->space==cmsSigGrayData) {
    /* Most image samples are already in the unit interval. */
    for(size_t i=0;i<count*p->channels;i++) {
      double value=samples[i];
      if(!(value>0 && value<=1)) samples[i]=fmax(0,fmin(1,value));
    }
  } else for(size_t i=0;i<count;i++) transform_input(p,samples+i*p->channels);
  return transform_output(p,samples,rgb,count,intent,e);
}
exr_status exr_icc_rgb(exr_icc *p,const double *values,double rgb[3],exr_error *e) {
  return exr_icc_rgb_intent(p,values,rgb,1,e);
}
EXR_WEB_MINSIZE size_t exr_icc_memory(const exr_icc *p) {
  if(!p) return 0;
  size_t bytes=sizeof(*p)+p->bytes;
  for(unsigned i=0;i<4;i++) if(p->shapers[i]) bytes+=sizeof(rgb_shaper);
  return bytes;
}
EXR_WEB_MINSIZE size_t exr_icc_cost(const exr_icc *p) { return p ? p->cost : 0; }
#else
struct exr_icc { unsigned unused; };
exr_status exr_icc_default_cmyk(const exr_control *control,exr_icc **out,exr_error *e) { *out=NULL;return exr_control_cancel(control,e); }
exr_status exr_icc_default_cmyk_forward(const exr_control *control,exr_icc **out,exr_error *e) { return exr_icc_default_cmyk(control,out,e); }
void exr_device_cmyk_rgb(exr_icc *p,const double values[4],double rgb[3],unsigned intent) { unsigned k;(void)p;(void)intent;for(k=0;k<3;k++) rgb[k]=1-fmin(1,values[k]+values[3]); }
void exr_device_cmyk_from_rgb(exr_icc *p,const double rgb[3],double out[4]) {
  unsigned k;(void)p;out[3]=fmax(0,fmin(1,1-fmax(rgb[0],fmax(rgb[1],rgb[2]))));
  for(k=0;k<3;k++) out[k]=fmax(0,fmin(1,1-rgb[k]-out[3]));
}
exr_status exr_icc_deferred_status(const exr_icc *p,exr_error *e) { (void)p;(void)e;return EXR_OK; }
exr_status exr_icc_open(const void *data,size_t size,unsigned channels,unsigned intents,const exr_control *control,exr_icc **out,exr_error *e) {
  (void)data;(void)size;(void)channels;(void)intents;(void)control;(void)e;*out=NULL;return EXR_OK;
}
void exr_icc_free(exr_icc *p) { (void)p; }
exr_status exr_icc_rgb(exr_icc *p,const double *values,double rgb[3],exr_error *e) { (void)p;(void)values;(void)rgb;return exr_fail(e,EXR_FORMAT,"ICC conversion is disabled"); }
exr_status exr_icc_rgb_intent(exr_icc *p,const double *values,double rgb[3],unsigned intent,exr_error *e) { (void)p;(void)values;(void)rgb;(void)intent;return exr_fail(e,EXR_FORMAT,"ICC conversion is disabled"); }
exr_status exr_icc_rgb_intent_control(exr_icc *p,const double *values,double rgb[3],unsigned intent,const exr_control *control,exr_error *e) {
  (void)control;return exr_icc_rgb_intent(p,values,rgb,intent,e);
}
int exr_icc_display_batch_u8(exr_icc *p,const double *samples,size_t count,unsigned char *rgb_u8,
  unsigned intent,const exr_control *control,exr_error *e,exr_status *out_status) {
  (void)p;(void)samples;(void)count;(void)rgb_u8;(void)intent;(void)control;(void)e;(void)out_status;
  return 0;
}
int exr_icc_rgb8_batch_u8(exr_icc *p,const unsigned char *raw_rgb,size_t count,unsigned char *rgb_u8,
  unsigned intent,const exr_control *control,exr_error *e,exr_status *out_status) {
  (void)p;(void)raw_rgb;(void)count;(void)rgb_u8;(void)intent;(void)control;(void)e;(void)out_status;
  return 0;
}
exr_status exr_icc_rgb_batch(exr_icc *p,double *samples,size_t count,double *rgb,unsigned intent,const exr_control *control,exr_error *e) {
  (void)count;return exr_icc_rgb_intent_control(p,samples,rgb,intent,control,e);
}
size_t exr_icc_memory(const exr_icc *p) { (void)p;return 0; }
size_t exr_icc_cost(const exr_icc *p) { (void)p;return 0; }
#endif
static double axial_clamp_sample(double value) {
  /* Match fmax(0,fmin(1,value)), including the upper endpoint for NaN. */
  return value<=0 ? 0 : value<1 ? value : 1;
}
exr_status exr_axial_shading_sample(void *context,double x,double y,unsigned space,
                                    double color[4],double *shape,double *opacity,exr_error *e) {
  const unsigned samples=EXR_GRADIENT_SLOTS;
  exr_shading_paint_source *s=context;double t=0,coord=0;unsigned index,count=space==EXR_GROUP_CMYK ? 4 : 3;double fraction;int cacheable=0;
  double scale,px,py,ux,uy,length;
  if(s->radial) return s->radial(s->radial_context,x,y,space,color,shape,opacity,e);
  if(!exr_vector_work(s->work,1)) return exr_fail(e,EXR_LIMIT,"PDF shading scan exceeds work budget");
  *shape=0;*opacity=1;
  scale=s->axial_scale;px=s->axial_x;py=s->axial_y;ux=s->axial_ux;uy=s->axial_uy;length=s->axial_length;
  /* The original normalization depends on the sample only outside this range. */
  if(!(fabs(x)<=scale && fabs(y)<=scale)) {
    double dx,dy;
    scale=fmax(scale,fmax(fabs(x),fabs(y)));
    px=s->coords[0]/scale;py=s->coords[1]/scale;
    dx=s->coords[2]/scale-px;dy=s->coords[3]/scale-py;length=exr_axial_norm(dx,dy);
    ux=length ? dx/length : 0;uy=length ? dy/length : 0;
  } else if(s->cached_axis) {
    coord=s->cached_axis==1 ? y : x;
    if(s->cached_space==space) {
      for(unsigned slot=0;slot<2;slot++) if(coord==s->cached_coord[slot]) {
        for(unsigned k=0;k<count;k++) color[k]=s->cached_color[slot][k];
        *shape=s->cached_shape[slot];return EXR_OK;
      }
    }
    cacheable=1;
  }
  if(!length) return exr_fail(e,EXR_LIMIT,"PDF axial shading exceeds coordinate precision");
  t=((x/scale-px)*ux+(y/scale-py)*uy)/length;
  if(!isfinite(t)) return exr_fail(e,EXR_LIMIT,"PDF axial shading exceeds coordinate precision");
  if((t<0 && !s->extend0) || (t>1 && !s->extend1)) {
    if(cacheable) {
      unsigned slot=s->cached_slot++&1u;s->cached_space=space;s->cached_coord[slot]=coord;s->cached_shape[slot]=0;
      for(unsigned k=0;k<count;k++) s->cached_color[slot][k]=0;
    }
    return EXR_OK;
  }
  t=axial_clamp_sample(t)*(samples-1u);index=(unsigned)t;fraction=t-index;
  if(index==samples-1u) { index--;fraction=1; }
  if(space==EXR_GROUP_CMYK && !s->inks) return exr_fail(e,EXR_UNSUPPORTED,"PDF shading source lacks native CMYK samples");
  for(unsigned k=0;k<count;k++) {
    double a=space==EXR_GROUP_CMYK ? s->inks[index*4+k]/255. : s->rgb[index*3+k];
    double b=space==EXR_GROUP_CMYK ? s->inks[(index+1)*4+k]/255. : s->rgb[(index+1)*3+k];
    color[k]=axial_clamp_sample(a*(1-fraction)+b*fraction);
  }
  *shape=1;
  if(cacheable) {
    unsigned slot=s->cached_slot++&1u;
    if(s->cached_space!=space) { s->cached_space=space;s->cached_coord[0]=s->cached_coord[1]=NAN; }
    s->cached_coord[slot]=coord;s->cached_shape[slot]=1;
    for(unsigned k=0;k<count;k++) s->cached_color[slot][k]=color[k];
  }
  return EXR_OK;
}
