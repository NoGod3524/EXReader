/* SPDX-License-Identifier: MIT */
/* ISO 32000-1 8.7.4.5. Axial/radial sources sample the actual device clip.
   The bitmap path remains available for legacy drawing consumers. */
#include "pdf_internal.h"
#include "pdf_function_internal.h"
#include "icc_internal.h"
#include <limits.h>
#include <float.h>

#define AXIAL_SAMPLES EXR_GRADIENT_SLOTS
#define AXIAL_EXTEND_SPAN 1.0  /* one axis length of constant colour past each end */
#define RADIAL_SAMPLES 512u    /* square resolution of the radial bitmap */

static int number(exr_pdf_file *file,uint32_t id,double *out) {
  const exr_pdf_value *v=exr_pdf_value_at(file,id);
  if(!v || (v->kind!=EXR_PDF_INT && v->kind!=EXR_PDF_REAL)) return 0;
  *out=v->kind==EXR_PDF_INT ? (double)v->u.integer : v->u.number;
  return isfinite(*out);
}
static exr_status numbers(exr_pdf_file *file,uint32_t id,double *out,unsigned count,exr_error *e) {
  const exr_pdf_value *v=exr_pdf_value_at(file,id);uint32_t at;
  if(!v || v->kind!=EXR_PDF_ARRAY) return exr_fail(e,EXR_FORMAT,"PDF shading field must be a numeric array");
  at=v->first;
  for(unsigned i=0;i<count;i++) {
    uint32_t item,next;v=exr_pdf_value_at(file,at);
    if(!v) return exr_fail(e,EXR_FORMAT,"PDF shading array has too few values");
    next=v->next;
    if(exr_pdf_resolve(file,at,&item,e)!=EXR_OK) return e->code;
    if(!number(file,item,out+i)) return exr_fail(e,EXR_FORMAT,"Invalid PDF shading numeric value");
    at=next;
  }
  return at==EXR_PDF_NONE ? EXR_OK : exr_fail(e,EXR_FORMAT,"PDF shading array has too many values");
}
static void multiply(const double a[6],const double b[6],double out[6]) {
  out[0]=a[0]*b[0]+a[2]*b[1]; out[1]=a[1]*b[0]+a[3]*b[1];
  out[2]=a[0]*b[2]+a[2]*b[3]; out[3]=a[1]*b[2]+a[3]*b[3];
  out[4]=a[0]*b[4]+a[2]*b[5]+a[4]; out[5]=a[1]*b[4]+a[3]*b[5]+a[5];
}
/* Parameter t of the cone through the two circles; 0 when the point misses it. */
typedef struct {
  double scale,x,y,r,dx,dy,dr,a;
} radial_cone;

static radial_cone radial_normalize(const double coords[6],double scale) {
  radial_cone c={0};
  c.scale=scale;
  if(scale) {
    c.x=coords[0]/scale;c.y=coords[1]/scale;c.r=coords[2]/scale;
    c.dx=coords[3]/scale-c.x;c.dy=coords[4]/scale-c.y;c.dr=coords[5]/scale-c.r;
    c.a=c.dx*c.dx+c.dy*c.dy-c.dr*c.dr;
  }
  return c;
}
static radial_cone radial_setup(const double coords[6]) {
  double scale=0;
  for(unsigned i=0;i<6;i++) scale=fmax(scale,fabs(coords[i]));
  return radial_normalize(coords,scale);
}
static int radial_parameter(double px,double py,const double coords[6],const radial_cone *cone,
                            int extend0,int extend1,double *out) {
  double roots[2],a,b,d,ox,oy,best=0;unsigned i,n=0;int found=0;
  radial_cone local;
  /* The normalization is constant inside the original coordinate range.
     Outside it retain the per-sample scale, including for very large CTMs. */
  if(fabs(px)>cone->scale || fabs(py)>cone->scale) {
    local=radial_normalize(coords,fmax(fabs(px),fabs(py)));
    cone=&local;
  }
  if(!cone->scale) return 0;
  ox=px/cone->scale-cone->x;oy=py/cone->scale-cone->y;
  a=cone->a;b=-2*(ox*cone->dx+oy*cone->dy+cone->r*cone->dr);
  d=ox*ox+oy*oy-cone->r*cone->r;
  if(!a) {
    if(b) roots[n++]=-d/b;
    /* At the shared tangent of a cone every circle contains the sample.
       The last one supplies its colour, including a zero-radius endpoint. */
    else if(!d) roots[n++]=1;
  }
  else {
    double product=4*a*d,disc=b*b-product;
    if(disc<0 && disc>=-8*DBL_EPSILON*(b*b+fabs(product))) disc=0;
    if(disc<0) return 0;
    if(!disc) roots[n++]=-b/(2*a);
    else {
      double q=-.5*(b+copysign(sqrt(disc),b));
      roots[n++]=q/a;roots[n++]=d/q;
    }
  }
  /* ISO 32000-1 8.7.4.5.4: the last admissible circle wins. Reject negative
     radii and disabled extensions before selecting, rather than after. */
  for(i=0;i<n;i++) {
    double t=roots[i];
    if(!isfinite(t) || (t<0 && !extend0) || (t>1 && !extend1)) continue;
    /* Both endpoint radii are nonnegative. Only an extension against
       the radius gradient can cross zero. Preserve fused rounding there. */
    if(((t<0 && cone->dr>0) || (t>1 && cone->dr<0)) && fma(t,cone->dr,cone->r)<0) continue;
    if(!found || t>best) { best=t;found=1; }
  }
  if(found) *out=best;
  return found;
}
static void store(exr_bitmap *bitmap,size_t index,const double rgb[3],unsigned char alpha) {
  unsigned char *p=bitmap->pixels+index*4;
  p[0]=(unsigned char)floor(fmax(0,fmin(1,rgb[0]))*255+.5);
  p[1]=(unsigned char)floor(fmax(0,fmin(1,rgb[1]))*255+.5);
  p[2]=(unsigned char)floor(fmax(0,fmin(1,rgb[2]))*255+.5);
  p[3]=alpha;
}
static exr_status sample(exr_pdf_function *function,exr_pdf_colorspace *space,unsigned intent,
                         const double *input,double rgb[3],exr_bitmap *inks,size_t index,exr_raster_work *work,exr_error *e) {
  double out[EXR_PDF_MAX_COLORANTS]={0};
  if(!exr_vector_work(work,exr_pdf_function_cost(function)+exr_pdf_colorspace_cost(space)))
    return exr_fail(e,EXR_LIMIT,"PDF shading samples exceed work budget");
  exr_status status=exr_pdf_function_eval_inputs(function,input,out,e);
  if(status!=EXR_OK) return status;
  if(inks->pixels) { unsigned k;for(k=0;k<4;k++) inks->pixels[index*4+k]=(unsigned char)floor(fmax(0,fmin(1,out[k]))*255+.5); }
  return exr_pdf_colorspace_rgb_intent(space,out,rgb,intent,e);
}

static double clamp_sample(double value) {
  /* Match fmax(0,fmin(1,value)), including the upper endpoint for NaN. */
  return value<=0 ? 0 : value<1 ? value : 1;
}
typedef struct { exr_shading_paint_source *source; radial_cone cone; } radial_context;
static exr_status radial_sample(void *context,double x,double y,unsigned space,double color[4],double *shape,double *opacity,exr_error *e) {
  radial_context *radial=context;
  exr_shading_paint_source *s=radial->source;double t=0;unsigned index,count=space==EXR_GROUP_CMYK ? 4 : 3;double fraction;
  if(!exr_vector_work(s->work,2)) return exr_fail(e,EXR_LIMIT,"PDF shading scan exceeds work budget");
  *shape=0;*opacity=1;
  if(!radial_parameter(x,y,s->coords,&radial->cone,s->extend0,s->extend1,&t)) return EXR_OK;
  t=clamp_sample(t)*(AXIAL_SAMPLES-1);index=(unsigned)t;fraction=t-index;
  if(index==AXIAL_SAMPLES-1) { index--;fraction=1; }
  if(space==EXR_GROUP_CMYK && !s->inks) return exr_fail(e,EXR_UNSUPPORTED,"PDF shading source lacks native CMYK samples");
  for(unsigned k=0;k<count;k++) {
    double a=space==EXR_GROUP_CMYK ? s->inks[index*4+k]/255. : s->rgb[index*3+k];
    double b=space==EXR_GROUP_CMYK ? s->inks[(index+1)*4+k]/255. : s->rgb[(index+1)*3+k];
    color[k]=clamp_sample(a*(1-fraction)+b*fraction);
  }
  *shape=1;
  return EXR_OK;
}
/* Each affine subinterval uses three 21-bit lanes (8.13). The step
   may be negative. Adding a packed signed step modulo 2^64 gives the
   correct lanes as long as both endpoint sums fit, including the Bayer
   phase. Otherwise force the ordinary per-channel test. */
#define GRADIENT_BINS 2u
#define GRADIENT_STEPS 64u
#define GRADIENT_ONE (UINT64_C(1)+(UINT64_C(1)<<21)+(UINT64_C(1)<<42))
#define RADIAL_BINS 16u
typedef struct { uint64_t lo,delta,width; } gradient_range;
struct exr_gradient_bin {
  union {
    gradient_range axial[(AXIAL_SAMPLES-1)*GRADIENT_BINS];
    uint32_t radial[(AXIAL_SAMPLES-1)*RADIAL_BINS];
  };
};
/* With coincident centres and a zero initial radius, t^2=D/a^2.
   Use the actual coordinates here, before normalization can underflow. */
static int squared_radius(const exr_shading_paint_source *s) {
  return !s->coords[2] && s->coords[0]==s->coords[3] && s->coords[1]==s->coords[4];
}
static void squared_bins(uint32_t *pixels) {
  const unsigned n=(AXIAL_SAMPLES-1)*RADIAL_BINS;
  _Static_assert((AXIAL_SAMPLES-1)*RADIAL_BINS<=65535u,"Squared gradient lookup overflow");
  /* A squared bin i covers the original bins j whose closed intervals
     intersect [i*n,(i+1)*n] after squaring their integer endpoints.
     Include both neighbours at exact boundaries. Distinct endpoints
     are at least one integer apart, well beyond double roundoff at n^2.
     Since sqrt(i*n)>=i, the in-place scan never needs an overwritten
     bin. A zero or disagreeing colour keeps the precise sampler. */
  for(unsigned i=0,first=0;i<n;i++) {
    unsigned end=(i+1)*n,j=first;
    uint32_t color=pixels[j];
    while(j+1<n && (j+1)*(j+1)<=end)
      if(pixels[++j]!=color) color=0;
    first=j-(j*j==end);
    pixels[i]=color;
  }
}
/* Mean displacement of t over the four samples of a pixel whose centre
   has the given root. See open_setup for the two bounds. */
static inline double open_error(const radial_cone *c,const exr_gradient_steps *q,double root) {
  return (q->curvature+q->bend/(c->a ? root*root : root))/root;
}
static void gradient_bins(exr_shading_paint_source *s,const exr_gradient_steps *q) {
  const radial_context *radial=s->radial_context;
  double speed=radial ? fabs(radial->cone.dr)-hypot(radial->cone.dx,radial->cone.dy) : 0;
  if(!s->bins) s->bins=malloc(sizeof(*s->bins));
  if(!s->bins) return;
  for(unsigned i=0;i<AXIAL_SAMPLES-1;i++) {
    const double *a=s->rgb+3*i;
    double pad=q->error[i][0];
    if(radial) {
      /* sqrt(D) >= radius(t) * (|dr| - |delta centre|) for nested
         circles. Use the smallest radius in the interval and a roundoff
         allowance. Values below .02 take the per-pixel test. Other
         cones only use the table above a fixed root. */
      if(radial->cone.a<0) {
        double radius=radial->cone.r+radial->cone.dr*((double)(i+(radial->cone.dr<0))/(AXIAL_SAMPLES-1));
        pad+=q->error[i][1]/fmax(.02,radius*speed-1e-7);
      } else pad+=q->error[i][1]*open_error(&radial->cone,q,q->flat);
      /* Radial fills have a fixed half-byte phase. Store a complete
         pixel for intervals whose three channels all round unambiguously. */
      uint32_t *pixels=s->bins->radial+i*RADIAL_BINS;
      for(unsigned j=0;j<RADIAL_BINS;j++) {
        unsigned char pixel[4]={0,0,0,255};
        for(unsigned k=0;k<3;k++) {
          double slope=(a[k+3]-a[k])*255/RADIAL_BINS;
          double mid=a[k]*255+(j+.5)*slope+.5,eps=pad+.5*fabs(slope)+1e-7;
          if(eps>=.5 || (unsigned)(mid-eps)!=(unsigned)(mid+eps)) { pixel[3]=0;break; }
          pixel[k]=(unsigned char)mid;
        }
        if(!pixel[3]) pixels[j]=0;
        else memcpy(pixels+j,pixel,4);
      }
      continue;
    }
    for(unsigned j=0;j<GRADIENT_BINS;j++) {
      gradient_range bin={0};
      for(unsigned k=0;k<3;k++) {
        double slope=(a[k+3]-a[k])*(255.*8192/(GRADIENT_BINS*GRADIENT_STEPS));
        double start=a[k]*(255.*8192)+(j*GRADIENT_STEPS+.5)*slope;
        int step=(int)floor(slope+.5);
        /* Allow half a position step, accumulated slope rounding
           and the maximum four-sample deviation from the centre. */
        double eps=8192*pad+.5*fabs(slope)+fabs(step-slope)*(GRADIENT_STEPS-1)+.01;
        int lo=(int)floor(start-eps),hi=(int)ceil(start+eps);
        int change=step*((int)GRADIENT_STEPS-1);
        if(hi-lo>=8192 || lo+(change<0 ? change : 0)<-64 || hi+(change>0 ? change : 0)>=255*8192+64) {
          bin=(gradient_range){0,0,8192};break;
        }
        bin.lo+=(uint64_t)lo<<(21*k);
        bin.delta+=(uint64_t)step<<(21*k);
        bin.width+=(uint64_t)(hi-lo)<<(21*k);
      }
      s->bins->axial[i*GRADIENT_BINS+j]=bin;
    }
  }
  if(radial && squared_radius(s)) squared_bins(s->bins->radial);
}

/* Bounds for circles that are not nested, including equal radii. With
   L the distance between centres, s the offset along that line and q the
   offset across it, D=b*b-a*d=(dr*s+L*r)^2-a*q*q. Within a footprint of
   radius e, D changes by at most h and its second-order part is at most m.
   Requiring D>=8h keeps D positive at every sample, so all of them see the
   same side of the apex. Linear terms cancel over the four samples. The
   remaining error of sqrt(D) is at most m/(2 sqrt(D))+.16*h*h/D^1.5.
   When a is zero the single root is d/(2b). Its four displacements are
   (n1+n2-t*q1)/(2b+q1), where n1, n2 and q1 are the linear and quadratic
   changes of d and the change of 2b. Keep q1 below a quarter of 2b. */
static int open_setup(const exr_shading_paint_source *s,const radial_cone *c,
                      double mx,double my,double e,exr_gradient_steps *q) {
  double line=hypot(c->dx,c->dy),dr=fabs(c->dr);
  double far=hypot(mx*fabs(q->xx)+my*fabs(q->xy)+fabs(q->x[0]),mx*fabs(q->yx)+my*fabs(q->yy)+fabs(q->y[0]))+e;
  if(c->a>=.002) {
    double wide=dr*far+line*c->r,m=fmax(dr*dr,c->a)*e*e;
    double h=(2*dr*wide+2*c->a*fmin(far,wide/sqrt(c->a)))*e+m;
    q->reach2=4.001*e*e;q->second=m+1e-9;
    q->root=fmax(.002,sqrt(8*h));
    q->span=(line*e+.586*h/q->root)/c->a;
    q->curvature=.5*m/c->a;q->bend=.16*h*h/c->a;
    q->flat=fmax(q->root,fmax(q->curvature*5e4,cbrt(q->bend*5e4)));
    return 1;
  }
  /* Outside the original normalization range a can round to a tiny value.
     That adds a huge second root, which only an extension can admit. */
  if(c->a || dr<.02 || (c->dr>0 ? s->extend1 : s->extend0)) return 0;
  double turn=2*line*e,change=0,root=fmax(.002,2*turn);
  for(;;root*=1.25) {
    /* An offset with |t|<=1 satisfies |o|^2<=r^2+2|b|. Beyond that the
       displacement grows no faster than t. */
    change=2*e*sqrt(c->r*c->r+2*root)+e*e+turn;
    q->span=1.05*change/(1.5*root);
    if(root>=.25 || q->span*(AXIAL_SAMPLES-1)<7) break;
  }
  q->root=root;q->reach2=4.001*e*e;q->second=e*e+1e-9;
  q->curvature=.5*e*e;q->bend=(2*e*far+e*e+turn)*turn/3;
  q->flat=fmax(root,fmax(q->curvature*5e4,sqrt(q->bend*5e4)));
  return 1;
}
/* A pixel's four device samples form a parallelogram in gradient space.
   Evaluate the transform once, then add its half-pixel basis vectors.
   Keep the original path for extreme coordinates, extension boundaries,
   near-tangent circles and colors near a quantization boundary. */
static void gradient_setup(void *context,const double inv[6],double mx,double my,exr_gradient_steps *q) {
  const exr_shading_paint_source *s=context;
  const radial_context *radial=s->radial_context;
  double scale=radial ? radial->cone.scale : s->axial_scale;
  if(!s->unit_rgb || !(scale>1e-280 && scale<1e280)) return;
  double tx=inv[4],ty=inv[5],limit=4*scale;
  if(radial) {
    if(radial->cone.a<0 && radial->cone.a>=-.05) return;
    /* The cone uses offsets from its first centre. Bound the polynomial
       terms in that frame, so a page flip does not count the whole height
       twice. Four units for the transform plus one for the centre give
       the same five-unit bound on offsets. Since |centre| <= scale,
       each unshifted translation remains below six scale units. */
    tx-=s->coords[0];ty-=s->coords[1];limit+=scale;
  }
  if(!(mx*fabs(inv[0])+my*fabs(inv[2])+fabs(tx)<limit &&
       mx*fabs(inv[1])+my*fabs(inv[3])+fabs(ty)<limit)) return;
  q->xx=inv[0]/scale;q->xy=inv[2]/scale;
  q->yx=inv[1]/scale;q->yy=inv[3]/scale;
  if(radial) {
    q->x[0]=inv[4]/scale-radial->cone.x;
    q->y[0]=inv[5]/scale-radial->cone.y;
  } else {
    /* Without a perpendicular component a short axis far from the origin
       only loses the digits of its own offset. */
    if(s->axial_length<(!s->axial_ux || !s->axial_uy ? 1e-5 : .05)) return;
    double ux=s->axial_ux/s->axial_length,uy=s->axial_uy/s->axial_length;
    q->xx=q->xx*ux+q->yx*uy;q->xy=q->xy*ux+q->yy*uy;
    q->x[0]=(inv[4]/scale-s->axial_x)*ux+(inv[5]/scale-s->axial_y)*uy;
  }
  /* The fixed-point positions of a run hold up to 2^14 axis lengths. */
  if(!radial && !(mx*fabs(q->xx)+my*fabs(q->xy)+fabs(q->x[0])<1000)) return;
  for(unsigned i=1;i<4;i++) {
    q->x[i]=q->x[0]+(i&1 ? .5*q->xx : 0)+(i&2 ? .5*q->xy : 0);
    q->y[i]=q->y[0]+(i&1 ? .5*q->yx : 0)+(i&2 ? .5*q->yy : 0);
  }
  /* Bound the footprint of four subpixel samples about the pixel centre.
     For nested circles, t=(+-sqrt(D)-b)/A where A=-a>0, the sign is that
     of dr and sqrt(D) is a norm of an affine function with operator norm
     |dr|. Its average exceeds the centre by at most
     E[delta' M delta]/(2 sqrt(D)), using concavity of sqrt and
     M=d d' + A I. Linear terms cancel. */
  double span=.25*(fabs(q->xx)+fabs(q->xy));
  if(radial) {
    const radial_cone *c=&radial->cone;
    double ax=hypot(q->xx,q->yx),ay=hypot(q->xy,q->yy);
    double plus=hypot(q->xx+q->xy,q->yx+q->yy),minus=hypot(q->xx-q->xy,q->yx-q->yy);
    if(c->a<0) {
      span=.25*fmax(plus,minus)/(fabs(c->dr)-hypot(c->dx,c->dy));
      q->curvature=(ax*ax+ay*ay)*c->dr*c->dr/(-32*c->a);
    } else {
      if(!open_setup(s,c,mx,my,.25*fmax(plus,minus),q)) return;
      span=q->span;
    }
  }
  q->enabled=1;
  q->span=span+1e-8;
  double radius=q->span*(AXIAL_SAMPLES-1);
  if(!(radius<1e6)) return;
  /* On a steep ramp only the two extensions are worth a run. */
  int steep=radius>8,reach=steep ? 0 : (int)ceil(radius);
  /* Write the piecewise linear ramp as a line plus one hinge at
     each knot. At distance d from a hinge, zero-mean offsets in
     [-r,r] contribute at most max(0,r-d)/2 times its slope change
     (the chord between the two extremes). The sum of these bounds
     is convex between knots, so check the two ends of this interval.
     For a radial cone first move the sample positions towards zero
     mean within the footprint. The cost is bounded by the greatest
     local slope times the displacement of the mean. */
  for(int i=0;i<(int)AXIAL_SAMPLES-1;i++) {
    const double *a=s->rgb+3*i;
    double bend=0,slope=0;
    for(int k=0;k<3;k++) {
      double left=0,right=0;
      for(int j=-reach;j<=reach;j++) if(i+j>=0 && i+j<(int)AXIAL_SAMPLES-1) {
        const double *p=a+3*j+k;
        double delta=p[3]-p[0];
        if(fabs(delta)>slope) slope=fabs(delta);
        if(j==-reach || i+j==0) continue;
        double change=fabs(delta-(p[0]-p[-3]));
        if(abs(j)<radius) left+=(radius-abs(j))*change;
        if(abs(j-1)<radius) right+=(radius-abs(j-1))*change;
      }
      if(left>bend) bend=left;
      if(right>bend) bend=right;
    }
    /* Scale the position uncertainty in sample units by the local
       slope. Keep an absolute allowance for the colour arithmetic. */
    q->error[i][2]=.000001+.001*slope;
    q->error[i][0]=steep ? 1 : q->error[i][2]+(255./2)*bend;
    q->error[i][1]=255*slope*(AXIAL_SAMPLES-1);
    if(!radial || radial->cone.a<0) q->error[i][1]*=q->curvature;
  }
  q->enabled=2;
  if(steep) { free(s->bins);((exr_shading_paint_source *)context)->bins=NULL; }
  else if(s->bins || mx*my>=65536) gradient_bins(context,q);
}
static int gradient_quad(const exr_shading_paint_source *s,const exr_gradient_steps *q,
                         double px,double py,double threshold,double rgb[4]) {
  const radial_context *radial=s->radial_context;
  double x=q->xx*px+q->xy*py,t[4];
  if(!radial) {
    for(unsigned i=0;i<4;i++) t[i]=x+q->x[i];
  } else {
    const radial_cone *c=&radial->cone;
    double y=q->yx*px+q->yy*py;
    double rr=c->r*c->r,rd=c->r*c->dr,inv_a=1/c->a,turn=c->a<0 && c->dr>0 ? -1 : 1;
    for(unsigned i=0;i<4;i++) {
      double ox=x+q->x[i],oy=y+q->y[i];
      double b=ox*c->dx+oy*c->dy+rd,d=ox*ox+oy*oy-rr;
      double disc=b*b-c->a*d;
      if(!(disc>1e-6)) return -1;
      double root=turn*sqrt(disc);
      t[i]=(b+root)*inv_a;
      if(c->a>=0) {
        /* The larger root wins unless its extension is disabled. Both
           lie on the same side of the apex. */
        if(!c->a) t[i]=.5*d/b;
        else if(t[i]>1+1e-8 && !s->extend1) t[i]=(b-root)*inv_a;
        if((t[i]<0 || t[i]>1) && !(c->r+t[i]*c->dr>1e-8)) return -1;
      }
    }
  }
  double r=0,g=0,b=0,precision=q->enabled==2 ? 0 : .001;
  for(unsigned i=0;i<4;i++) {
    if(!(t[i]>1e-8 && t[i]<1-1e-8)) {
      if(t[i]<-1e-8 && s->extend0) t[i]=0;
      else if(t[i]>1+1e-8 && s->extend1) t[i]=1;
      else return -1;
    }
    double pos=t[i]*(AXIAL_SAMPLES-1);
    unsigned slot=(unsigned)pos;
    if(slot==AXIAL_SAMPLES-1) slot--;
    if(q->enabled==2 && q->error[slot][2]>precision) precision=q->error[slot][2];
    const double *a=s->rgb+slot*3;
    double f=pos-slot;
    r+=a[0]+(a[3]-a[0])*f;
    g+=a[1]+(a[4]-a[1])*f;
    b+=a[2]+(a[5]-a[2])*f;
  }
  /* A table interval can span the full color range. Re-evaluate sensitive
     bytes in the original order, including the tile's dither phase. */
  double sum[3]={r,g,b};
  for(unsigned k=0;k<3;k++) {
    double value=sum[k]*(255./4)+threshold;
    if((unsigned)(value-precision)!=(unsigned)(value+precision)) return -1;
  }
  rgb[0]=r*.25;rgb[1]=g*.25;rgb[2]=b*.25;
  return 4;
}
/* Write one pixel from the interval table when no channel is within the
   margin of a byte boundary. t is strictly inside interval j. */
static inline int gradient_line(const exr_shading_paint_source *s,unsigned j,double t,double margin,
                                double threshold,unsigned char *dst) {
  if(!(margin<.5)) return 0;
  const double *line=s->rgb+3*AXIAL_SAMPLES+6*j;
  double offset=threshold*65536;
  /* Keep the fraction used for the boundary check and reuse the
     integer part for output. The phase is at least 1/128 byte. */
  unsigned edge=(unsigned)(margin*65536)+1;
  unsigned ri=(unsigned)(line[0]+t*line[3]+offset);
  unsigned gi=(unsigned)(line[1]+t*line[4]+offset);
  unsigned bi=(unsigned)(line[2]+t*line[5]+offset);
  if(!(((ri+edge)&65535)>2*edge && ((gi+edge)&65535)>2*edge && ((bi+edge)&65535)>2*edge)) return 0;
  dst[0]=(unsigned char)(ri>>16);dst[1]=(unsigned char)(gi>>16);dst[2]=(unsigned char)(bi>>16);dst[3]=255;
  return 1;
}
/* A scanline through circles that are not nested. Pixels outside the cone
   stay untouched. Near its silhouette, a knot or an end of the ramp use
   the four samples. Radial fills have no dither phase. */
static unsigned open_run(const exr_shading_paint_source *s,const exr_gradient_steps *q,double x,double y,
                         unsigned first,unsigned last,double threshold,unsigned char ends[2][8][4],
                         unsigned char *row) {
  const radial_cone *c=&((const radial_context *)s->radial_context)->cone;
  const uint32_t *bins=s->bins ? s->bins->radial : NULL;
  const double tx=q->xy*y+q->x[0],ty=q->yy*y+q->y[0],span=q->span;
  const double a=c->a,rr=c->r*c->r,rd=c->r*c->dr,inverse=a ? 1/a : 0;
  const double line2=c->dx*c->dx+c->dy*c->dy;
  for(unsigned i=first;i<last;i++) {
    double px=x+i,ox=q->xx*px+tx,oy=q->yx*px+ty,t;
    double b=ox*c->dx+oy*c->dy+rd,d=ox*ox+oy*oy-rr,disc=b*b-a*d;
    unsigned char *dst=row+4*i;
    if(disc<0) {
      /* The gradient at the centre bounds the change of D. */
      double gx=b*c->dx-a*ox,gy=b*c->dy-a*oy,gap=-disc-q->second;
      if(gap>0 && gap*gap>q->reach2*(gx*gx+gy*gy)) continue;
    }
    double root=sqrt(disc);
    if(root>q->root) {
      t=a ? (b+root)*inverse : .5*d/b;
      if(t>1+span && !s->extend1) {
        if(!a) continue;
        t=(b-root)*inverse;
        if(t>1+span) continue;
      }
      if(t< -span || t>1+span) {
        if((t<0 ? s->extend0 : s->extend1) && c->r+t*c->dr>0) memcpy(dst,ends[t>0][0],4);
        continue;
      }
      if(t>span && t<1-span) {
        double pos=t*(AXIAL_SAMPLES-1);
        if(bins && root>q->flat) {
          uint32_t color=bins[(unsigned)(pos*RADIAL_BINS)];
          if(color) { memcpy(dst,&color,4);continue; }
        }
        unsigned j=(unsigned)pos;
        if(gradient_line(s,j,t,q->error[j][0]+q->error[j][1]*open_error(c,q,root),threshold,dst)) continue;
      }
    } else if(!a && !s->extend1 && b>0 && b*b>q->reach2*line2) {
      /* Near the apex t is steep, but d-2b is the distance from the
         second circle, |o-delta|^2-r1^2. Every t exceeds one outside it. */
      double ex=ox-c->dx,ey=oy-c->dy,gap=d-2*b-q->second;
      if(gap>0 && gap*gap>q->reach2*(ex*ex+ey*ey)) continue;
    }
    double rgb[4];
    if(gradient_quad(s,q,px-.25,y-.25,threshold,rgb)!=4) return i;
    for(unsigned k=0;k<3;k++) dst[k]=(unsigned char)(rgb[k]*255+threshold);
    dst[3]=255;
  }
  return last;
}
/* Emit whole RGB pixels only when the four-sample result is guaranteed
   to quantize to the same bytes. Stop at a coverage boundary, where the
   caller can composite a partial pixel with the regular sampler. */
static unsigned gradient_run(void *context,const exr_gradient_steps *q,double x,double y,
                             unsigned first,unsigned last,const double threshold[8],unsigned mask,
                             unsigned char *row) {
  const exr_shading_paint_source *s=context;
  const radial_context *radial=s->radial_context;
  double tx=q->xy*y+q->x[0],ty=q->yy*y+q->y[0];
  const struct exr_gradient_bin *bins=s->bins;
  const double xx=q->xx,yx=q->yx,span=q->span;
  const double dx=radial ? radial->cone.dx : 0,dy=radial ? radial->cone.dy : 0;
  const double r=radial ? radial->cone.r : 0,dr=radial ? radial->cone.dr : 0;
  const double a=radial ? radial->cone.a : 0,inverse=radial ? 1/a : 0;
  const double turn=dr<0 ? -1 : 1,min_root=.001+fabs(dr)*span;
  uint64_t phases[8];
  unsigned char ends[2][8][4];
  if(bins && !radial) for(unsigned k=0;k<=mask;k++)
    phases[k]=GRADIENT_ONE*(unsigned)(threshold[k]*8192);
  for(unsigned side=0;side<2;side++) if(side ? s->extend1 : s->extend0) {
    const double *end=s->rgb+side*3*(AXIAL_SAMPLES-1);
    for(unsigned j=0;j<=mask;j++) {
      for(unsigned k=0;k<3;k++) ends[side][j][k]=(unsigned char)(end[k]*255+threshold[j]);
      ends[side][j][3]=255;
    }
  }
  if(radial && a>=0) return open_run(s,q,x,y,first,last,threshold[0],ends,row);
  uint64_t phase=0,advance=0,guard=0,length=0;
  /* Forty fractional bits per sample interval bound accumulated
     position error to < .00007 colour bytes over 2^18 pixels.
     gradient_setup limits the individual transformed terms. */
  if(bins && !radial && last<=262144) {
    const double scale=(AXIAL_SAMPLES-1)*1099511627776.;
    phase=(uint64_t)(int64_t)((xx*(x+first)+tx)*scale);
    advance=(uint64_t)(int64_t)(xx*scale);
    guard=(uint64_t)((span+1e-9)*scale)+1;
    length=(uint64_t)scale-2*guard;
  }
  /* On a scanline b is linear and the discriminant is quadratic.
     Use the polynomial for unambiguous interior and extended samples,
     away from the apex. The scale bounds in gradient_setup keep the
     expanded products small even if translated terms cancel. */
  const int radial_bins=bins && radial && !mask;
  const double b0=tx*dx+ty*dy+r*dr,b1=xx*dx+yx*dy;
  const double d0=b0*b0-a*(tx*tx+ty*ty-r*r);
  const double d1=2*(b0*b1-a*(xx*tx+yx*ty));
  const double d2=b1*b1-a*(xx*xx+yx*yx);
  const double factor=(AXIAL_SAMPLES-1)*RADIAL_BINS;
  const double lower=(span+1e-9)*factor,upper=factor-lower;
  const double limit=fmax(.020001,min_root+1e-8);
  const int squared=radial_bins && squared_radius(s);
  /* Square the existing positive guarded limits, including the root
     cutoff near the apex. Keep all boundary pixels on the original path. */
  const double norm2=inverse*inverse*factor;
  const double lower2=fmax(limit*limit*norm2,(span+1e-9)*lower);
  const double upper2=(1-span-1e-9)*upper;
  const double end2=(1+span+1e-9)*(factor+lower);
  for(unsigned i=first;i<last;i++,phase+=advance) {
    if(squared) {
      while(i<last) {
        double px=x+i;
        double pos=((d2*px+d1)*px+d0)*norm2;
        if(pos>lower2 && pos<upper2) {
          uint32_t color=bins->radial[(unsigned)pos];
          if(!color) break;
          memcpy(row+4*i++,&color,4);
        } else if(pos>end2) {
          if(s->extend1) memcpy(row+4*i,ends[1][0],4);
          i++;
        } else break;
      }
      if(i==last) return last;
    } else if(radial_bins) {
      while(i<last) {
        double px=x+i,root=sqrt((d2*px+d1)*px+d0);
        double pos=(b1*px+b0-turn*root)*(inverse*factor);
        if(!(root>limit)) break;
        if(pos>factor+lower || pos< -lower) {
          if(pos<0 ? s->extend0 : s->extend1) memcpy(row+4*i,ends[pos>0][0],4);
          i++;continue;
        }
        if(!(pos>lower && pos<upper)) break;
        uint32_t color=bins->radial[(unsigned)pos];
        if(!color) break;
        memcpy(row+4*i++,&color,4);
      }
      if(i==last) return last;
    }
    while(phase-guard<length) {
      unsigned pos=(unsigned)(phase/(UINT64_C(1099511627776)/(GRADIENT_BINS*GRADIENT_STEPS)));
      const gradient_range *bin=bins->axial+pos/GRADIENT_STEPS;
      uint64_t low=bin->lo+bin->delta*(pos%GRADIENT_STEPS)+phases[i&mask];
      if((low^(low+bin->width))&(GRADIENT_ONE*(255u*8192))) break;
      unsigned char *p=row+4*i;
      p[0]=(unsigned char)(low>>13);p[1]=(unsigned char)(low>>34);
      p[2]=(unsigned char)(low>>55);p[3]=255;
      if(++i==last) return last;
      phase+=advance;
    }
    double px=x+i,t=xx*px+tx,root=1;
    unsigned char *dst=row+4*i;
    if(radial) {
      double oy=yx*px+ty,b=t*dx+oy*dy+r*dr;
      double d=t*t+oy*oy-r*r;
      root=sqrt(b*b-a*d);
      if(!(root>min_root)) goto resolve;
      t=(b-turn*root)*inverse;
    }
    if(t< -span || t>1+span) {
      if(t<0 ? !s->extend0 : !s->extend1) continue;
      memcpy(dst,ends[t>0][i&mask],4);continue;
    }
    if(t>span && t<1-span) {
      double pos=t*(AXIAL_SAMPLES-1);
      if(radial_bins && !squared && root>=.02) {
        uint32_t color=bins->radial[(unsigned)(pos*RADIAL_BINS)];
        if(color) { memcpy(dst,&color,4);continue; }
      }
      unsigned j=(unsigned)pos;
      double margin=q->error[j][0];
      if(radial) margin+=q->error[j][1]/root;
      if(gradient_line(s,j,t,margin,threshold[i&mask],dst)) continue;
    }
resolve:
    {
      double rgb[4];
      if(gradient_quad(s,q,px-.25,y-.25,threshold[i&mask],rgb)!=4) return i;
      for(unsigned k=0;k<3;k++) dst[k]=(unsigned char)(rgb[k]*255+threshold[i&mask]);
      dst[3]=255;
    }
  }
  return last;
}
/* Fuse four samples from an internal RGB table. Keep the scalar position,
   interpolation order and clip boundary tests, including partial pixels.
   A negative result requests the generic sampler for exceptional inputs. */
static int gradient_pixel(void *context,const exr_gradient_steps *steps,double px,double py,
                          const double inv[6],double threshold,double rgb[4]) {
  const exr_shading_paint_source *s=context;
  const radial_context *radial=s->radial_context;
  if(steps->enabled && gradient_quad(s,steps,px,py,threshold,rgb)==4) return 4;
  unsigned hits=0;
  for(unsigned j=0;j<2;j++) for(unsigned i=0;i<2;i++) {
    double x=px+.5*i,y=py+.5*j,t;
    double u=inv[0]*x+inv[2]*y+inv[4],v=inv[1]*x+inv[3]*y+inv[5];
    if(!isfinite(u) || !isfinite(v)) return -1;
    if(radial) {
      const radial_cone *c=&radial->cone;
      /* Strictly nested expanding circles have just one admissible root.
         Keep the stable quadratic form. Near the apex or for ill-conditioned
         transforms let the general solver handle degeneracy and rounding. */
      if(c->a<-.0001 && c->dr>0 && fabs(u)<64*c->scale && fabs(v)<64*c->scale) {
        double ox=u/c->scale-c->x,oy=v/c->scale-c->y;
        double b=ox*c->dx+oy*c->dy+c->r*c->dr,d=ox*ox+oy*oy-c->r*c->r;
        double disc=b*b-c->a*d;
        if(disc>1e-12) {
          double root=sqrt(disc);
          t=b>0 ? d/(b+root) : (b-root)/c->a;
          if((t<0 && !s->extend0) || (t>1 && !s->extend1)) continue;
        } else if(!radial_parameter(u,v,s->coords,c,s->extend0,s->extend1,&t)) continue;
      } else if(!radial_parameter(u,v,s->coords,c,s->extend0,s->extend1,&t)) continue;
    } else {
      double scale=s->axial_scale,ax=s->axial_x,ay=s->axial_y,ux=s->axial_ux,uy=s->axial_uy,len=s->axial_length;
      if(fabs(u)>scale || fabs(v)>scale) {
        scale=fmax(fabs(u),fabs(v));
        ax=s->coords[0]/scale; ay=s->coords[1]/scale;
        double dx=s->coords[2]/scale-ax,dy=s->coords[3]/scale-ay;
        len=exr_axial_norm(dx,dy); if(!len) return -1;
        ux=dx/len;uy=dy/len;
      }
      if(!len) return -1;
      t=((u/scale-ax)*ux+(v/scale-ay)*uy)/len;
      if(!isfinite(t)) return -1;
      if((t<0 && !s->extend0) || (t>1 && !s->extend1)) continue;
    }
    double pos=clamp_sample(t)*(AXIAL_SAMPLES-1);
    unsigned slot=(unsigned)pos;
    if(slot==AXIAL_SAMPLES-1) slot--;
    const double *a=s->rgb+3*slot;
    double f=pos-slot;
    for(unsigned k=0;k<3;k++) rgb[k]+=clamp_sample(a[k]*(1-f)+a[k+3]*f);
    hits++;
  }
  if(hits) for(unsigned k=0;k<3;k++) rgb[k]/=hits;
  return (int)hits;
}
static exr_status source_draw(exr_pdf_function *function,exr_pdf_colorspace *space,unsigned intent,
  unsigned type,const double coords[6],const double domain[4],int extend0,int extend1,
  const double matrix[6],const exr_pdf_paint_state *paint,exr_raster_work *work,exr_pdf_source_fn emit,void *context,
  unsigned native_cmyk,const exr_control *control,exr_error *e) {
  exr_shading_paint_source data={0};exr_paint_source source={sizeof(source),exr_axial_shading_sample,&data};exr_bitmap inks={0};exr_status status=EXR_OK;exr_icc *profile=NULL;
  radial_context radial;
  unsigned device=exr_pdf_colorspace_device(space);
  /* The first block is the exact 512-sample table. A second block
     caches the slope and intercept of each interval, in 16.16 bytes. */
  double *rgb=malloc(AXIAL_SAMPLES*9*sizeof(*rgb));
  if(!rgb) return exr_fail(e,EXR_MEMORY,"PDF shading colour table allocation failed");
  if(native_cmyk) {
    inks.pixels=malloc(AXIAL_SAMPLES*4);
    if(!inks.pixels) { free(rgb);return exr_fail(e,EXR_MEMORY,"PDF shading ink table allocation failed"); }
  }
  if(native_cmyk && device!=EXR_PDF_DEVICE_CMYK) status=exr_icc_default_cmyk(control,&profile,e);
  for(unsigned i=0;i<AXIAL_SAMPLES && status==EXR_OK;i++) {
    double t=(double)i/(AXIAL_SAMPLES-1),input=domain[0]*(1-t)+domain[1]*t;
    status=exr_control_cancel(control,e);if(status!=EXR_OK) break;
    status=sample(function,space,intent,&input,rgb+i*3,&inks,i,work,e);if(status!=EXR_OK) break;
    if(native_cmyk && device!=EXR_PDF_DEVICE_CMYK) {
      if(!exr_vector_work(work,exr_icc_cost(profile))) { status=exr_fail(e,EXR_LIMIT,"PDF shading conversion exceeds work budget");break; }
      double cmyk[4];exr_device_cmyk_from_rgb(profile,rgb+i*3,cmyk);
      for(unsigned k=0;k<4;k++) inks.pixels[i*4+k]=(unsigned char)floor(fmax(0,fmin(1,cmyk[k]))*255+.5);
    }
  }
  if(status==EXR_OK) status=exr_icc_deferred_status(profile,e);
  if(status==EXR_OK) {
    memcpy(data.coords,coords,sizeof(data.coords));data.type=type;data.extend0=extend0;data.extend1=extend1;
    if(type==2) {
      double scale=0,px,py,dx,dy,len;
      for(unsigned k=0;k<4;k++) scale=fmax(scale,fabs(coords[k]));
      data.axial_scale=scale;
      px=coords[0]/scale;py=coords[1]/scale;dx=coords[2]/scale-px;dy=coords[3]/scale-py;len=exr_axial_norm(dx,dy);
      data.axial_x=px;data.axial_y=py;data.axial_ux=len ? dx/len : 0;data.axial_uy=len ? dy/len : 0;data.axial_length=len;
      data.cached_coord[0]=data.cached_coord[1]=NAN;
      if(len>0 && !data.axial_ux) data.cached_axis=1;
      else if(len>0 && !data.axial_uy) data.cached_axis=2;
    } else {
      radial.source=&data;radial.cone=radial_setup(coords);data.radial=radial_sample;data.radial_context=&radial;
    }
    data.unit_rgb=1;
    for(unsigned i=0;i<AXIAL_SAMPLES*3;i++) if(!(rgb[i]>=0 && rgb[i]<=1)) { data.unit_rgb=0;break; }
    if(data.unit_rgb) for(unsigned i=0;i<AXIAL_SAMPLES-1;i++) {
      double *line=rgb+AXIAL_SAMPLES*3+i*6;
      for(unsigned k=0;k<3;k++) {
        double v=rgb[i*3+k],slope=rgb[i*3+k+3]-v;
        line[k]=(v-i*slope)*(255*65536.);
        line[k+3]=slope*((AXIAL_SAMPLES-1)*255*65536.);
      }
    }
    if(type==3 && inks.pixels) {
      data.flat_inks=1;
      for(unsigned i=1;i<AXIAL_SAMPLES;i++) if(memcmp(inks.pixels,inks.pixels+4*i,4)) {
        data.flat_inks=0;break;
      }
    }
    data.work=work;data.rgb=rgb;data.inks=inks.pixels;
    data.rgb_setup=gradient_setup;data.rgb_pixel=gradient_pixel;data.rgb_run=gradient_run;
    status=emit(context,&source,matrix,paint,e);
  }
  free(data.bins);exr_icc_free(profile);free(inks.pixels);free(rgb);return status;
}
exr_status exr_pdf_shading_draw(exr_pdf_file *file,exr_pdf_file *resource_file,uint32_t resources,
                                uint32_t value,const double ctm[6],const exr_pdf_paint_state *paint,exr_raster_work *work,
                                exr_pdf_shading_fn emit,exr_pdf_source_fn source,void *context,unsigned native_cmyk,
                                const exr_control *control,exr_error *e) {
  uint32_t id,coords_id,function_id,cs_id;const exr_pdf_value *v;double coords[6]={0},domain[4]={0,1,0,1},t;
  double function_matrix[6]={1,0,0,1,0,0};
  exr_raster_work local_work={0};int stream;
  unsigned intent=paint->intent;
  int extend0=0,extend1=0,type=0;unsigned i,components=1,ncoords;
  exr_pdf_colorspace *space=NULL;exr_pdf_function *function=NULL;
  exr_bitmap bitmap={0},inks={0};double matrix[6],local[6];exr_status status=EXR_OK;
  if(!emit && !source) return exr_fail(e,EXR_UNSUPPORTED,"Drawing consumer does not support PDF shadings");
  if(!work) work=&local_work;
  if(exr_pdf_resolve(file,value,&value,e)!=EXR_OK) return e->code;
  v=exr_pdf_value_at(file,value);
  /* Mesh shadings are streams; axial and radial shadings are plain dictionaries. */
  if(!v || (v->kind!=EXR_PDF_DICT && v->kind!=EXR_PDF_STREAM)) return exr_fail(e,EXR_FORMAT,"PDF shading is not a dictionary");
  stream=v->kind==EXR_PDF_STREAM;
  if(exr_pdf_resolve(file,exr_pdf_get(file,value,"ShadingType"),&id,e)!=EXR_OK) return e->code;
  { double n;
    if(!number(file,id,&n) || n<1 || n>INT_MAX || n!=floor(n)) return exr_fail(e,EXR_FORMAT,"Invalid PDF shading type");
    if(n>7) return exr_fail(e,EXR_UNSUPPORTED,"Unsupported PDF shading type");
    type=(int)n;
  }
  if(type>=4 && type<=7) {
    if(!emit) return exr_fail(e,EXR_UNSUPPORTED,"Drawing consumer lacks bitmap shading support");
    status=exr_pdf_shading_mesh(file,resource_file,resources,value,type,ctm,paint,work,emit,context,native_cmyk,control,e);
    return status;
  }
  if(stream) return exr_fail(e,EXR_FORMAT,"PDF shading is not a dictionary");
  if(type!=1 && type!=2 && type!=3) return exr_fail(e,EXR_UNSUPPORTED,"Unsupported PDF shading type");
  if(type!=1) {
    ncoords=type==2 ? 4u : 6u;
    if(exr_pdf_resolve(file,exr_pdf_get(file,value,"Coords"),&coords_id,e)!=EXR_OK) return e->code;
    status=numbers(file,coords_id,coords,ncoords,e);if(status!=EXR_OK) return status;
  } else {
    if(exr_pdf_resolve(file,exr_pdf_get(file,value,"Matrix"),&id,e)!=EXR_OK) return e->code;
    v=exr_pdf_value_at(file,id);
    if(v && v->kind!=EXR_PDF_NULL) { status=numbers(file,id,function_matrix,6,e);if(status!=EXR_OK) return status; }
  }
  if(exr_pdf_resolve(file,exr_pdf_get(file,value,"Domain"),&id,e)!=EXR_OK) return e->code;
  v=exr_pdf_value_at(file,id);
  if(v && v->kind!=EXR_PDF_NULL) {
    status=numbers(file,id,domain,type==1 ? 4 : 2,e);if(status!=EXR_OK) return status;
    if(domain[0]>domain[1] || (type==1 && domain[2]>domain[3])) return exr_fail(e,EXR_FORMAT,"Invalid PDF shading domain order");
  }
  if(type==3 && (coords[2]<0 || coords[5]<0)) return exr_fail(e,EXR_FORMAT,"Invalid PDF radial shading radii");
  if(exr_pdf_resolve(file,exr_pdf_get(file,value,"Extend"),&id,e)!=EXR_OK) return e->code;
  v=exr_pdf_value_at(file,id);
  if(type!=1 && v && v->kind!=EXR_PDF_NULL) {
    uint32_t at=v->first;
    if(v->kind!=EXR_PDF_ARRAY) return exr_fail(e,EXR_FORMAT,"PDF shading Extend must contain two booleans");
    for(i=0;i<2;i++) {
      uint32_t item,next;v=exr_pdf_value_at(file,at);
      if(!v) return exr_fail(e,EXR_FORMAT,"PDF shading Extend has too few values");
      next=v->next;
      if(exr_pdf_resolve(file,at,&item,e)!=EXR_OK) return e->code;
      v=exr_pdf_value_at(file,item);
      if(!v || v->kind!=EXR_PDF_BOOL) return exr_fail(e,EXR_FORMAT,"PDF shading Extend values must be boolean");
      if(!i) extend0=v->u.integer!=0;else extend1=v->u.integer!=0;
      at=next;
    }
    if(at!=EXR_PDF_NONE) return exr_fail(e,EXR_FORMAT,"PDF shading Extend has too many values");
  }
  if(exr_pdf_resolve(file,exr_pdf_get(file,value,"ColorSpace"),&cs_id,e)!=EXR_OK) return e->code;
  status=exr_pdf_colorspace_open(file,cs_id,resource_file,resources,control,&space,e);
  if(status!=EXR_OK) return status;
  if(exr_pdf_colorspace_indexed(space)) { exr_pdf_colorspace_free(space);return exr_fail(e,EXR_FORMAT,"PDF function, axial and radial shadings cannot use Indexed colour"); }
  components=exr_pdf_colorspace_components(space);
  if(exr_pdf_resolve(file,exr_pdf_get(file,value,"Function"),&function_id,e)!=EXR_OK) { exr_pdf_colorspace_free(space); return e->code; }
  status=exr_pdf_function_open_components(file,function_id,type==1 ? 2 : 1,components,control,&function,e);
  if(status!=EXR_OK) { exr_pdf_colorspace_free(space); return status; }
  if(type==3 && ((!coords[2] && !coords[5]) ||
      (coords[0]==coords[3] && coords[1]==coords[4] && coords[2]==coords[5]))) goto done;
  if(type==2 && coords[0]==coords[2] && coords[1]==coords[3]) { status=exr_fail(e,EXR_FORMAT,"Degenerate PDF axial shading");goto done; }
  if(type!=1 && source) {
    status=source_draw(function,space,intent,(unsigned)type,coords,domain,extend0,extend1,ctm,paint,work,source,context,native_cmyk,control,e);
    goto done;
  }
  if(!emit) { status=exr_fail(e,EXR_UNSUPPORTED,"Drawing consumer lacks bitmap shading support");goto done; }

  if(type==1) {
    double combined[6],edge[6];
    if(domain[0]==domain[1] || domain[2]==domain[3]) goto done;
    multiply(ctm,function_matrix,combined);
    for(unsigned k=0;k<3;k++) {
      double x=k==1 ? domain[1] : domain[0],y=k==2 ? domain[3] : domain[2];
      edge[k*2]=combined[0]*x+combined[2]*y+combined[4];edge[k*2+1]=combined[1]*x+combined[3]*y+combined[5];
    }
    matrix[0]=edge[2]-edge[0];matrix[1]=edge[3]-edge[1];matrix[2]=edge[4]-edge[0];matrix[3]=edge[5]-edge[1];matrix[4]=edge[0];matrix[5]=edge[1];
    for(unsigned k=0;k<6;k++) if(!isfinite(matrix[k]) || fabs(matrix[k])>1e7) { status=exr_fail(e,EXR_LIMIT,"PDF function shading device transform exceeds budget");goto done; }
    if(matrix[0]*matrix[3]==matrix[1]*matrix[2]) goto done;
    int constant=exr_pdf_function_constant(function);
    /* At a partially covered edge, changing the texel grid changes the
       order of rounding. Keep the full grid there, even for a solid. */
    int aligned=!matrix[1] && !matrix[2] && floor(matrix[0])==matrix[0] && floor(matrix[3])==matrix[3] &&
      floor(matrix[4])==matrix[4] && floor(matrix[5])==matrix[5];
    bitmap.width=bitmap.height=constant && aligned ? 1 : RADIAL_SAMPLES;
    bitmap.channels=4;bitmap.stride=bitmap.width*4;
    bitmap.pixels=calloc((size_t)bitmap.stride*bitmap.height,1);
    if(!bitmap.pixels) { status=exr_fail(e,EXR_MEMORY,"PDF function shading allocation failed");goto done; }
    if(native_cmyk && exr_pdf_colorspace_device(space)==EXR_PDF_DEVICE_CMYK) {
      inks=bitmap;inks.pixels=calloc((size_t)bitmap.stride*bitmap.height,1);
      if(!inks.pixels) { status=exr_fail(e,EXR_MEMORY,"PDF function shading ink allocation failed");goto done; }
    }
    if(constant) {
      double input[2]={domain[0],domain[2]},rgb[3];
      status=exr_control_cancel(control,e);
      if(status==EXR_OK) status=sample(function,space,intent,input,rgb,&inks,0,work,e);
      if(status!=EXR_OK) goto done;
      store(&bitmap,0,rgb,255);
      if(!exr_vector_work(work,(size_t)bitmap.width*bitmap.height)) {
        status=exr_fail(e,EXR_LIMIT,"PDF function shading fill exceeds work budget");goto done;
      }
      for(size_t pos=4;pos<(size_t)bitmap.stride*bitmap.height;pos+=4) {
        memcpy(bitmap.pixels+pos,bitmap.pixels,4);
        if(inks.pixels) memcpy(inks.pixels+pos,inks.pixels,4);
      }
      status=emit(context,&bitmap,inks.pixels ? &inks : NULL,matrix,paint,e);
      goto done;
    }
    unsigned device=exr_pdf_colorspace_device(space);
    if(device==EXR_PDF_DEVICE_RGB || device==EXR_PDF_DEVICE_GRAY) {
      int filled=0;
      size_t cost=exr_pdf_function_cost(function)+exr_pdf_colorspace_cost(space);
      status=exr_pdf_function_grid(function,domain,&bitmap,cost,work,control,&filled,e);
      if(status!=EXR_OK) goto done;
      if(filled) { status=emit(context,&bitmap,NULL,matrix,paint,e);goto done; }
    }
    /* Evaluate the original function at every texel. Batch the resulting
       device colors without interpolating across function discontinuities. */
    int batch=components<=4 && exr_pdf_colorspace_can_batch(space),have_color=0;
    double last_color[4],last_rgb[3];
    for(unsigned row=0;row<RADIAL_SAMPLES && status==EXR_OK;row++) {
      double vv=(row+.5)/RADIAL_SAMPLES;
      if(exr_control_cancel(control,e)!=EXR_OK) { status=EXR_CANCELLED;break; }
      for(unsigned col=0;col<RADIAL_SAMPLES && status==EXR_OK;) {
        double rgb[3*EXR_PDF_COLOR_BATCH],values[4*EXR_PDF_COLOR_BATCH];
        unsigned n=batch ? RADIAL_SAMPLES-col : 1;
        if(n>EXR_PDF_COLOR_BATCH) n=EXR_PDF_COLOR_BATCH;
        i=row*RADIAL_SAMPLES+col;
        for(unsigned j=0;j<n;j++) {
          double u=(col+j+.5)/RADIAL_SAMPLES;
          double input[2]={domain[0]*(1-u)+domain[1]*u,domain[2]*(1-vv)+domain[3]*vv};
          if(!batch) status=sample(function,space,intent,input,rgb,&inks,i,work,e);
          else {
            double *out=values+j*components;
            if(!exr_vector_work(work,exr_pdf_function_cost(function)+exr_pdf_colorspace_cost(space))) {
              status=exr_fail(e,EXR_LIMIT,"PDF shading samples exceed work budget");break;
            }
            status=exr_pdf_function_eval_inputs(function,input,out,e);
            if(status==EXR_OK && inks.pixels) for(unsigned k=0;k<4;k++)
              inks.pixels[(i+j)*4+k]=(unsigned char)floor(clamp_sample(out[k])*255+.5);
          }
          if(status!=EXR_OK) break;
        }
        if(batch && status==EXR_OK) {
          size_t stride=components*sizeof(double);
          unsigned same=1;
          while(same<n && !memcmp(values,values+same*components,stride)) same++;
          if(same==n) {
            /* Cache only exact runs after evaluating the function. A flat
               band may be followed by an arbitrarily sharp transition. */
            if(!have_color || memcmp(last_color,values,stride)) {
              memcpy(last_color,values,stride);
              status=exr_pdf_colorspace_rgb_batch(space,values,1,last_rgb,intent,e);
              if(status!=EXR_OK) break;
              have_color=1;
            }
            store(&bitmap,i,last_rgb,255);
            for(unsigned j=1;j<n;j++) memcpy(bitmap.pixels+4*(i+j),bitmap.pixels+4*i,4);
            col+=n;continue;
          }
          status=exr_pdf_colorspace_rgb_batch(space,values,n,rgb,intent,e);
        }
        if(status==EXR_OK) for(unsigned j=0;j<n;j++) store(&bitmap,i+j,rgb+3*j,255);
        col+=n;
      }
    }
    if(status==EXR_OK) status=emit(context,&bitmap,inks.pixels ? &inks : NULL,matrix,paint,e);
  } else if(type==2) {
    double t0=extend0 ? -AXIAL_EXTEND_SPAN : 0.0, t1=extend1 ? 1.0+AXIAL_EXTEND_SPAN : 1.0;
    bitmap.width=AXIAL_SAMPLES;bitmap.height=1;bitmap.channels=4;
    bitmap.stride=AXIAL_SAMPLES*4;
    bitmap.pixels=calloc((size_t)bitmap.stride,1);
    if(!bitmap.pixels) { exr_pdf_function_free(function);exr_pdf_colorspace_free(space);return exr_fail(e,EXR_MEMORY,"PDF shading bitmap allocation failed"); }
    if(native_cmyk && exr_pdf_colorspace_device(space)==EXR_PDF_DEVICE_CMYK) {
      inks=bitmap;inks.pixels=calloc((size_t)bitmap.stride*bitmap.height,1);
      if(!inks.pixels) { status=exr_fail(e,EXR_MEMORY,"PDF shading ink allocation failed");goto done; }
    }
    for(i=0;i<AXIAL_SAMPLES && status==EXR_OK;i++) {
      if(exr_control_cancel(control,e)!=EXR_OK) { status=EXR_CANCELLED;break; }
      double rgb[3]={0},u=t0+((double)i+0.5)/AXIAL_SAMPLES*(t1-t0);
      t=u<0 ? 0 : u>1 ? 1 : u;
      { double input=domain[0]*(1-t)+domain[1]*t;status=sample(function,space,intent,&input,rgb,&inks,i,work,e); }
      store(&bitmap,i,rgb,((u<0 && !extend0) || (u>1 && !extend1)) ? 0 : 255);
    }
    if(status==EXR_OK) {
      const double ax=coords[2]-coords[0],ay=coords[3]-coords[1],len=hypot(ax,ay);
      double px,py,h;
      if(len<=0) status=exr_fail(e,EXR_FORMAT,"Degenerate PDF axial shading");
      if(status==EXR_OK) {
        px=-ay/len;py=ax/len;h=1e4;
        local[0]=ax*(t1-t0);local[1]=ay*(t1-t0);
        local[2]=px*2*h;local[3]=py*2*h;
        local[4]=coords[0]+t0*ax-h*px;local[5]=coords[1]+t0*ay-h*py;
        multiply(ctm,local,matrix);
        status=emit(context,&bitmap,inks.pixels ? &inks : NULL,matrix,paint,e);
      }
    }
  } else {
    radial_cone cone=radial_setup(coords);
    /* The union of both circles bounds every painted point. */
    double left=fmin(coords[0]-coords[2],coords[3]-coords[5]);
    double top=fmin(coords[1]-coords[2],coords[4]-coords[5]);
    double right=fmax(coords[0]+coords[2],coords[3]+coords[5]);
    double bottom=fmax(coords[1]+coords[2],coords[4]+coords[5]);
    if(!(right>left) || !(bottom>top)) { status=exr_fail(e,EXR_FORMAT,"Degenerate PDF radial shading");goto done; }
    /* An extended radial shading has no outer boundary: its last colour covers
       the whole clip. Grow the emitted quad by one gradient span per side so
       clipping regions larger than the circles still receive that colour. */
    if(extend0 || extend1) {
      double padx=right-left,pady=bottom-top;
      left-=padx;right+=padx;top-=pady;bottom+=pady;
    }
    bitmap.width=RADIAL_SAMPLES;bitmap.height=RADIAL_SAMPLES;bitmap.channels=4;
    bitmap.stride=RADIAL_SAMPLES*4;
    bitmap.pixels=calloc((size_t)bitmap.stride*RADIAL_SAMPLES,1);
    if(!bitmap.pixels) { exr_pdf_function_free(function);exr_pdf_colorspace_free(space);return exr_fail(e,EXR_MEMORY,"PDF shading bitmap allocation failed"); }
    if(native_cmyk && exr_pdf_colorspace_device(space)==EXR_PDF_DEVICE_CMYK) {
      inks=bitmap;inks.pixels=calloc((size_t)bitmap.stride*bitmap.height,1);
      if(!inks.pixels) { status=exr_fail(e,EXR_MEMORY,"PDF shading ink allocation failed");goto done; }
    }
    for(i=0;i<RADIAL_SAMPLES*RADIAL_SAMPLES && status==EXR_OK;i++) {
      unsigned row=i/RADIAL_SAMPLES,col=i%RADIAL_SAMPLES;
      if(!col && exr_control_cancel(control,e)!=EXR_OK) { status=EXR_CANCELLED;break; }
      if(!col && !exr_vector_work(work,RADIAL_SAMPLES)) { status=exr_fail(e,EXR_LIMIT,"PDF radial shading scan exceeds work budget");break; }
      double x=left+((double)col+0.5)/RADIAL_SAMPLES*(right-left);
      double y=top+((double)row+0.5)/RADIAL_SAMPLES*(bottom-top);
      double rgb[3]={0};
      if(!radial_parameter(x,y,coords,&cone,extend0,extend1,&t)) { store(&bitmap,i,rgb,0); continue; }
      if(t<0) { if(!extend0) { store(&bitmap,i,rgb,0); continue; } t=0; }
      if(t>1) { if(!extend1) { store(&bitmap,i,rgb,0); continue; } t=1; }
      { double input=domain[0]*(1-t)+domain[1]*t;status=sample(function,space,intent,&input,rgb,&inks,i,work,e); }
      store(&bitmap,i,rgb,255);
    }
    if(status==EXR_OK) {
      local[0]=right-left;local[1]=0;local[2]=0;local[3]=bottom-top;
      local[4]=left;local[5]=top;
      multiply(ctm,local,matrix);
      status=emit(context,&bitmap,inks.pixels ? &inks : NULL,matrix,paint,e);
    }
  }
done:
  free(inks.pixels);free(bitmap.pixels);exr_pdf_function_free(function);exr_pdf_colorspace_free(space);
  return status;
}
