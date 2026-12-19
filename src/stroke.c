/* SPDX-License-Identifier: MIT */
#include "vector_internal.h"
typedef struct {
  exr_vector_polyline path; const double *matrix; const exr_vector_stroke_style *style;
  double radius,tolerance,stretch,arc_step,arc_cos2; int identity;
  exr_raster_work *work; const exr_control *control; exr_error *error; exr_status status;
} stroke_reader;
static int failed(stroke_reader *r,exr_status status,const char *message) { r->status=exr_fail(r->error,status,"%s",message); return 0; }
static inline int work(stroke_reader *r,size_t amount) {
  if(!exr_vector_work(r->work,amount)) return failed(r,EXR_LIMIT,"Vector stroke work budget exceeded");
  if(r->control && (r->control->cancelled || r->control->progress)) {
    r->status=exr_control_cancel(r->control,r->error);
    return r->status==EXR_OK;
  }
  return 1;
}
static inline int transform(stroke_reader *r,exr_vector_point p,exr_vector_point *out) {
  if(r->identity) { *out=p; return (isfinite(p.x) && isfinite(p.y) && fabs(p.x)<=1e7 && fabs(p.y)<=1e7) || failed(r,EXR_LIMIT,"Vector stroke coordinates exceed budget"); }
  out->x=r->matrix[0]*p.x+r->matrix[2]*p.y+r->matrix[4]; out->y=r->matrix[1]*p.x+r->matrix[3]*p.y+r->matrix[5];
  return (isfinite(out->x) && isfinite(out->y) && fabs(out->x)<=1e7 && fabs(out->y)<=1e7) || failed(r,EXR_LIMIT,"Vector stroke coordinates exceed budget");
}
static int polygon(stroke_reader *r,const exr_vector_point *points,size_t count) {
  exr_vector_polyline *path=&r->path; double area=0; size_t i,start=path->point_count;
  if(count>1048576-start || path->contour_count==1048576) return failed(r,EXR_LIMIT,"Vector stroke vertex budget exceeded");
  if(!work(r,count*3+1)) return 0;
  if(start+count>path->point_capacity && !exr_grow((void **)&path->points,&path->point_capacity,start+count,sizeof(*path->points)))
    return failed(r,EXR_MEMORY,"Vector stroke polygon allocation failed");
  if(path->contour_count+1>path->contour_capacity && !exr_grow((void **)&path->contours,&path->contour_capacity,path->contour_count+1,sizeof(*path->contours)))
    return failed(r,EXR_MEMORY,"Vector stroke polygon allocation failed");
  exr_vector_point *dst=path->points+start;
  for(i=0;i<count;i++) if(!transform(r,points[i],&dst[i])) return 0;
  if(count==3) area=(dst[1].x-dst[0].x)*(dst[2].y-dst[0].y)-(dst[1].y-dst[0].y)*(dst[2].x-dst[0].x);
  else if(count==4) area=(dst[1].x-dst[0].x)*(dst[2].y-dst[0].y)-(dst[1].y-dst[0].y)*(dst[2].x-dst[0].x)+
                         (dst[2].x-dst[0].x)*(dst[3].y-dst[0].y)-(dst[2].y-dst[0].y)*(dst[3].x-dst[0].x);
  else for(i=1;i+1<count;i++) {
    exr_vector_point a=dst[0],b=dst[i],c=dst[i+1];
    area+=(b.x-a.x)*(c.y-a.y)-(b.y-a.y)*(c.x-a.x);
  }
  if(!area) return 1;
  if(area<0) for(i=0;i<count/2;i++) { exr_vector_point swap=dst[i]; dst[i]=dst[count-1-i]; dst[count-1-i]=swap; }
  path->contours[path->contour_count++]=(exr_vector_contour){start,count,1}; path->point_count+=count; return 1;
}
static int arc(stroke_reader *r,exr_vector_point center,double angle,double sweep,int full) {
  double step=r->arc_step,needed; size_t parts,count,i,offset; exr_vector_point stack[64],*points; int ok;
  if(!isfinite(step) || step<=0) return failed(r,EXR_LIMIT,"Vector stroke arc precision exceeds budget");
  needed=ceil(fabs(sweep)/step);
  if(!isfinite(needed) || needed>1048574 || needed+2>1048576-r->path.point_count) return failed(r,EXR_LIMIT,"Vector stroke arc vertex budget exceeded");
  parts=(size_t)needed; if(parts<2) parts=2;
  count=full ? parts : parts+2; offset=full ? 0 : 1;
  if(!work(r,count*20)) return 0;
  points=count<=64 ? stack : malloc(count*sizeof(*points));
  if(!points) return failed(r,EXR_MEMORY,"Vector stroke arc allocation failed");
  if(!full) points[0]=center;
  if(parts==2 && !full) {
    double dt=sweep*0.5;
    double c0=cos(angle),s0=sin(angle);
    double dc=cos(dt),ds=sin(dt);
    double c1=c0*dc-s0*ds,s1=s0*dc+c0*ds;
    double c2=c1*dc-s1*ds,s2=s1*dc+c1*ds;
    points[1]=(exr_vector_point){center.x+r->radius*c0,center.y+r->radius*s0};
    points[2]=(exr_vector_point){center.x+r->radius*c1,center.y+r->radius*s1};
    points[3]=(exr_vector_point){center.x+r->radius*c2,center.y+r->radius*s2};
  } else {
    double dt=sweep/parts;
    double c=cos(angle),s=sin(angle),dc=cos(dt),ds=sin(dt);
    for(i=0;i<count-offset;i++) {
      if(!(i&255) && r->control && (r->control->cancelled || r->control->progress) &&
         (r->status=exr_control_cancel(r->control,r->error))!=EXR_OK) {
        if(points!=stack) free(points);
        return 0;
      }
      points[i+offset]=(exr_vector_point){center.x+r->radius*c,center.y+r->radius*s};
      double nc=c*dc-s*ds; s=s*dc+c*ds; c=nc;
    }
  }
  ok=polygon(r,points,count);
  if(points!=stack) free(points);
  return ok;
}
static int body(stroke_reader *r,exr_vector_point a,exr_vector_point b,exr_vector_point unit) {
  exr_vector_point p[4]; double x=-unit.y*r->radius,y=unit.x*r->radius;
  p[0]=(exr_vector_point){a.x+x,a.y+y}; p[1]=(exr_vector_point){b.x+x,b.y+y};
  p[2]=(exr_vector_point){b.x-x,b.y-y}; p[3]=(exr_vector_point){a.x-x,a.y-y}; return polygon(r,p,4);
}
static int join(stroke_reader *r,exr_vector_point center,exr_vector_point incoming,exr_vector_point outgoing) {
  double cross=incoming.x*outgoing.y-incoming.y*outgoing.x,dot=incoming.x*outgoing.x+incoming.y*outgoing.y;
  if(cross==0 && dot>0) return 1;
  int negative_angle=(cross<0) || (cross==0 && signbit(cross) &&
    (dot<0 || (dot==0 && signbit(dot))));
  double side=negative_angle ? 1 : -1;
  double ax=-side*incoming.y*r->radius,ay=side*incoming.x*r->radius;
  double bx=-side*outgoing.y*r->radius,by=side*outgoing.x*r->radius;
  exr_vector_point a={center.x+ax,center.y+ay};
  exr_vector_point b={center.x+bx,center.y+by},p[4];
  if(r->style->join==EXR_VECTOR_ROUND_JOIN) {
    /* When |angle| <= 2*arc_step and far from 180 deg, a 2-segment fan uses the bisector. */
    if(dot>=r->arc_cos2 && dot>-0.5 && r->arc_step>0) {
      double mx=ax+bx,my=ay+by,m2=mx*mx+my*my;
      if(m2>0) {
        double k=r->radius/sqrt(m2);
        exr_vector_point fan[4]={center,a,{center.x+mx*k,center.y+my*k},b};
        if(!work(r,80)) return 0;
        return polygon(r,fan,4);
      }
    }
    return arc(r,center,atan2(ay,ax),atan2(cross,dot),0);
  }
  p[0]=center; p[1]=a; p[2]=b;
  if(r->style->join==EXR_VECTOR_MITER && cross!=0) {
    double t=((b.x-a.x)*outgoing.y-(b.y-a.y)*outgoing.x)/cross;
    exr_vector_point m={a.x+t*incoming.x,a.y+t*incoming.y};
    double dx=m.x-center.x,dy=m.y-center.y;
    double lim=r->style->miter_limit*r->radius;
    if(dx*dx+dy*dy<=lim*lim) { p[2]=m; p[3]=b; return polygon(r,p,4); }
  }
  return polygon(r,p,3);
}
static int cap(stroke_reader *r,exr_vector_point center,exr_vector_point direction,int start) {
  const double pi=3.14159265358979323846; exr_vector_point end;
  if(r->style->cap==EXR_VECTOR_BUTT) return 1;
  if(r->style->cap==EXR_VECTOR_ROUND_CAP) return arc(r,center,atan2(direction.x,-direction.y)+(start ? 0 : -pi),pi,0);
  end=(exr_vector_point){center.x+direction.x*r->radius*(start ? -1 : 1),center.y+direction.y*r->radius*(start ? -1 : 1)};
  return body(r,center,end,direction);
}
exr_status exr_vector_stroke(const exr_vector_polyline *path,const exr_vector_stroke_style *style,
                              const double matrix[6],double tolerance,exr_vector_polyline *out,
                              exr_raster_work *shared_work,const exr_control *control,exr_error *error) {
  const double identity[6]={1,0,0,1,0,0}; stroke_reader r={0}; exr_raster_work local_work={0}; size_t at=0,i,j;
  if(path==out) return exr_fail(error,EXR_ARGUMENT,"Vector stroke input and output must be distinct");
  if(out) memset(out,0,sizeof(*out));
  if(!path || !style || !out || (path->point_count && !path->points) || (path->contour_count && !path->contours) ||
     !isfinite(style->width) || style->width<0 || style->width>1e7 || !isfinite(style->miter_limit) || style->miter_limit<1 || style->miter_limit>1e7 ||
     (unsigned)style->cap>EXR_VECTOR_SQUARE || (unsigned)style->join>EXR_VECTOR_BEVEL || !isfinite(tolerance) || tolerance<=0 || tolerance>1e7)
    return exr_fail(error,EXR_ARGUMENT,"Invalid vector stroke input or style");
  if(path->point_count>1048576 || path->contour_count>1048576) return exr_fail(error,EXR_LIMIT,"Vector stroke source vertex budget exceeded");
  if(!matrix) matrix=identity;
  for(i=0;i<6;i++) if(!isfinite(matrix[i]) || fabs(matrix[i])>1e7) return exr_fail(error,EXR_ARGUMENT,"Invalid vector stroke transform");
  r.work=shared_work ? shared_work : &local_work; r.control=control; r.error=error; r.style=style;
  r.matrix=style->width ? matrix : identity; r.radius=style->width ? style->width/2 : .5; r.tolerance=tolerance;
  r.identity=r.matrix[0]==1 && r.matrix[1]==0 && r.matrix[2]==0 && r.matrix[3]==1 && r.matrix[4]==0 && r.matrix[5]==0;
  r.stretch=hypot(r.matrix[0],r.matrix[1])+hypot(r.matrix[2],r.matrix[3]);
  {
    const double pi=3.14159265358979323846;
    double ar=r.radius*r.stretch,ratio=ar ? r.tolerance/ar : 1;
    r.arc_step=fmin(pi/2,ratio<1e-4 ? sqrt(8*ratio) : 2*acos(fmax(-1,1-ratio)));
    r.arc_cos2=r.arc_step>0 && r.arc_step<pi/2 ? cos(1.999*r.arc_step) : -2;
  }
  if(!work(&r,path->point_count+path->contour_count)) goto done;
  for(i=0;i<path->contour_count;i++) {
    const exr_vector_contour *c=&path->contours[i]; exr_vector_point first={0},previous={0},first_unit={0},last_unit={0}; int have_unit=0;
    if(c->start!=at || !c->count || c->count>path->point_count-at || c->closed>1) { failed(&r,EXR_ARGUMENT,"Invalid vector stroke contour span"); goto done; }
    for(j=0;j<c->count+(size_t)c->closed;j++) {
      exr_vector_point p=path->points[at+(j==c->count ? 0 : j)],unit; double length;
      if(!isfinite(p.x) || !isfinite(p.y) || fabs(p.x)>1e7 || fabs(p.y)>1e7) { failed(&r,EXR_ARGUMENT,"Invalid vector stroke source point"); goto done; }
      if(!style->width) {
        exr_vector_point native=p; p.x=matrix[0]*native.x+matrix[2]*native.y+matrix[4]; p.y=matrix[1]*native.x+matrix[3]*native.y+matrix[5];
        if(!isfinite(p.x) || !isfinite(p.y) || fabs(p.x)>1e7 || fabs(p.y)>1e7) { failed(&r,EXR_LIMIT,"Hairline coordinates exceed budget"); goto done; }
      }
      if(!j) { first=previous=p; continue; }
      double dx=p.x-previous.x,dy=p.y-previous.y;
      length=sqrt(dx*dx+dy*dy); if(!length) continue;
      unit=(exr_vector_point){dx/length,dy/length};
      if(have_unit && !join(&r,previous,last_unit,unit)) goto done;
      if(!body(&r,previous,p,unit)) goto done;
      if(!have_unit) first_unit=unit;
      have_unit=1; last_unit=unit; previous=p;
    }
    if(have_unit) {
      if(c->closed) { if(!join(&r,first,last_unit,first_unit)) goto done; }
      else if(!cap(&r,first,first_unit,1) || !cap(&r,previous,last_unit,0)) goto done;
    } else if(c->count>1 && style->cap==EXR_VECTOR_ROUND_CAP) { if(!arc(&r,first,0,6.2831853071795864769,1)) goto done; }
    at+=c->count;
  }
  if(at!=path->point_count) { failed(&r,EXR_ARGUMENT,"Vector stroke source has unclaimed points"); goto done; }
  r.status=exr_control_cancel(control,error); if(r.status!=EXR_OK) goto done;
  if(!r.path.contour_count) exr_vector_polyline_free(&r.path);
  *out=r.path; memset(&r.path,0,sizeof(r.path)); r.status=exr_fail(error,EXR_OK,"");
done:
  exr_vector_polyline_free(&r.path); return r.status;
}
