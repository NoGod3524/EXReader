/* SPDX-License-Identifier: MIT */
#include "vector_internal.h"
typedef struct {
  exr_vector_polyline path; exr_raster_work *work; const exr_control *control; exr_error *error; exr_status status;
} flatten_reader;
typedef struct { exr_vector_point b,c,end; unsigned depth; } curve_half;
static int fail(flatten_reader *r,exr_status code,const char *message) { r->status=exr_fail(r->error,code,"%s",message); return 0; }
static int step(flatten_reader *r) {
  if(!exr_vector_work(r->work,1)) return fail(r,EXR_LIMIT,"Vector flatten work budget exceeded");
  if(!(r->work->used&255) && (r->status=exr_control_cancel(r->control,r->error))!=EXR_OK) return 0;
  return 1;
}
static int point(flatten_reader *r,exr_vector_point p) {
  exr_vector_polyline *path=&r->path;
  if(path->point_count==1048576) return fail(r,EXR_LIMIT,"Vector flattened point count exceeds one million");
  if(path->point_count==path->point_capacity &&
     !exr_grow((void **)&path->points,&path->point_capacity,path->point_count+1,sizeof(*path->points))) return fail(r,EXR_MEMORY,"Vector point allocation failed");
  path->points[path->point_count++]=p; path->contours[path->contour_count-1].count++; return 1;
}
static int contour(flatten_reader *r,exr_vector_point p) {
  exr_vector_polyline *path=&r->path;
  if(path->contour_count==1048576) return fail(r,EXR_LIMIT,"Vector contour count exceeds one million");
  if(path->contour_count==path->contour_capacity &&
     !exr_grow((void **)&path->contours,&path->contour_capacity,path->contour_count+1,sizeof(*path->contours))) return fail(r,EXR_MEMORY,"Vector contour allocation failed");
  path->contours[path->contour_count++]=(exr_vector_contour){path->point_count,0,0}; return point(r,p);
}
static int transformed(flatten_reader *r,exr_vector_point p,const double *matrix,exr_vector_point *out) {
  if(!(fabs(p.x)<=1e7 && fabs(p.y)<=1e7)) return fail(r,EXR_ARGUMENT,"Invalid vector curve coordinates");
  out->x=matrix[0]*p.x+matrix[2]*p.y+matrix[4]; out->y=matrix[1]*p.x+matrix[3]*p.y+matrix[5];
  if(!(fabs(out->x)<=1e7 && fabs(out->y)<=1e7)) return fail(r,EXR_LIMIT,"Transformed vector coordinates exceed budget");
  return 1;
}
static inline double distance_squared(exr_vector_point p,exr_vector_point a,double dx,double dy,double denominator) {
  double t=denominator ? ((p.x-a.x)*dx+(p.y-a.y)*dy)/denominator : 0;
  /* Keep the original projection and distance evaluation order. As in
     fmax(0,fmin(1,t)), the upper endpoint also handles unordered t. */
  t=t<=0 ? 0 : t<1 ? t : 1;
  dx=p.x-(a.x+t*dx); dy=p.y-(a.y+t*dy); return dx*dx+dy*dy;
}
static exr_vector_point midpoint(exr_vector_point a,exr_vector_point b) {
  return (exr_vector_point){(a.x+b.x)*.5,(a.y+b.y)*.5};
}
/* De Casteljau at one half. Follow the left branch in place and save
   only the right half at each depth, in the original evaluation order. */
static int curve(flatten_reader *r,const exr_vector_point p[3],unsigned degree,double tolerance) {
  curve_half stack[32];
  unsigned count=0,depth=0;
  double limit=tolerance*tolerance;
  exr_vector_point start=r->path.points[r->path.point_count-1],b=p[0],c=p[1],end=p[degree-1];
  for(;;) {
    if(!step(r)) return 0;
    double dx=end.x-start.x,dy=end.y-start.y,denominator=dx*dx+dy*dy;
    if(distance_squared(b,start,dx,dy,denominator)<=limit &&
       (degree==2 || distance_squared(c,start,dx,dy,denominator)<=limit)) {
      if(!point(r,end)) return 0;
      if(!count) return 1;
      /* The next right half starts exactly where this one ended. */
      start=end;
      const curve_half *next=&stack[--count];
      b=next->b;c=next->c;end=next->end;depth=next->depth;
      continue;
    }
    if(depth==32 || count==32) return fail(r,EXR_LIMIT,"Vector curve subdivision exceeds depth budget");
    curve_half *right=&stack[count++];
    right->depth=++depth;right->end=end;
    exr_vector_point a=midpoint(start,b);
    if(degree==2) {
      right->b=midpoint(b,end);
      right->c=end;
      end=midpoint(a,right->b);
    } else {
      exr_vector_point mid=midpoint(b,c);
      right->c=midpoint(c,end);
      right->b=midpoint(mid,right->c);
      c=midpoint(a,mid);
      end=midpoint(c,right->b);
    }
    b=a;
  }
}
void exr_vector_polyline_free(exr_vector_polyline *path) {
  if(path) { free(path->points); free(path->contours); memset(path,0,sizeof(*path)); }
}
exr_status exr_vector_flatten(const exr_vector_segment *segments,size_t count,const double transform[6],
                               double tolerance,exr_vector_polyline *out,exr_raster_work *work,
                               const exr_control *control,exr_error *error) {
  return exr_vector_flatten_spare(segments,count,transform,tolerance,out,work,control,error,NULL);
}
exr_status exr_vector_flatten_spare(const exr_vector_segment *segments,size_t count,const double transform[6],
                               double tolerance,exr_vector_polyline *out,exr_raster_work *work,
                               const exr_control *control,exr_error *error,exr_vector_polyline *spare) {
  const double identity[6]={1,0,0,1,0,0}; flatten_reader r={0}; exr_raster_work local_work={0}; size_t i;
  if(out) memset(out,0,sizeof(*out));
  if(!out || (count && !segments) || !isfinite(tolerance) || tolerance<=0 || tolerance>1e7) return exr_fail(error,EXR_ARGUMENT,"Invalid vector path input or tolerance");
  if(count>1048576) return exr_fail(error,EXR_LIMIT,"Vector path command budget exceeded");
  if(!transform) transform=identity;
  for(i=0;i<6;i++) if(!isfinite(transform[i]) || fabs(transform[i])>1e7) return exr_fail(error,EXR_ARGUMENT,"Invalid vector path transform");
  r.work=work ? work : &local_work;
  if(!exr_vector_work(r.work,0)) return exr_fail(error,EXR_LIMIT,"Vector flatten work budget exceeded");
  r.control=control; r.error=error; r.status=exr_control_cancel(control,error);
  if(r.status!=EXR_OK) return r.status;
  if(spare && count) {
    r.path=*spare;
    r.path.point_count=r.path.contour_count=0;
    memset(spare,0,sizeof(*spare));
  }
  for(i=0;i<count;i++) {
    const exr_vector_segment *segment=&segments[i]; exr_vector_point p[3]; unsigned points,k;
    if(!step(&r)) goto done;
    if((unsigned)segment->verb>EXR_VECTOR_CLOSE) { fail(&r,EXR_ARGUMENT,"Invalid vector path verb"); goto done; }
    points=segment->verb==EXR_VECTOR_CLOSE ? 0 : segment->verb==EXR_VECTOR_QUAD ? 2 : segment->verb==EXR_VECTOR_CUBIC ? 3 : 1;
    for(k=0;k<points;k++) if(!transformed(&r,segment->points[k],transform,&p[k])) goto done;
    if(segment->verb==EXR_VECTOR_MOVE) { if(!contour(&r,p[0])) goto done; }
    else {
      exr_vector_contour *current;
      if(!r.path.contour_count) { fail(&r,EXR_ARGUMENT,"Vector drawing command has no current point"); goto done; }
      current=&r.path.contours[r.path.contour_count-1];
      if(segment->verb==EXR_VECTOR_CLOSE) { current->closed=1; continue; }
      if(current->closed && !contour(&r,r.path.points[current->start])) goto done;
      if(segment->verb==EXR_VECTOR_LINE) { if(!point(&r,p[0])) goto done; continue; }
      if(!curve(&r,p,points,tolerance)) goto done;
    }
  }
  r.status=exr_control_cancel(control,error);
  if(r.status==EXR_OK) { *out=r.path; memset(&r.path,0,sizeof(r.path)); r.status=exr_fail(error,EXR_OK,""); }
done:
  exr_vector_polyline_free(&r.path); return r.status;
}
exr_status exr_vector_edges(const exr_vector_polyline *path,int close_open,exr_vector_edge **out,
                             size_t *count,exr_raster_work *work,const exr_control *control,exr_error *error) {
  return exr_vector_edges_buffered(path,close_open,out,count,work,control,error,NULL,0);
}
exr_status exr_vector_edges_buffered(const exr_vector_polyline *path,int close_open,exr_vector_edge **out,
                             size_t *count,exr_raster_work *work,const exr_control *control,exr_error *error,
                             exr_vector_edge *buffer,size_t capacity) {
  exr_vector_edge *edges=NULL; size_t used=0,at=0,i,j; exr_raster_work local_work={0}; exr_status status;
  if(out) *out=NULL;
  if(count) *count=0;
  if(!path || !out || !count || (path->point_count && !path->points) || (path->contour_count && !path->contours)) return exr_fail(error,EXR_ARGUMENT,"Missing vector polyline input/output");
  if(path->point_count>1048576 || path->contour_count>1048576) return exr_fail(error,EXR_LIMIT,"Vector polyline exceeds vertex budget");
  if(!work) work=&local_work;
  if(!exr_vector_work(work,path->point_count+path->contour_count)) return exr_fail(error,EXR_LIMIT,"Vector edge construction work budget exceeded");
  status=exr_control_cancel(control,error); if(status!=EXR_OK) return status;
  if(path->point_count) {
    edges=buffer && path->point_count<=capacity ? buffer : malloc(path->point_count*sizeof(*edges));
    if(!edges) return exr_fail(error,EXR_MEMORY,"Vector edge allocation failed");
  }
  for(i=0;i<path->contour_count;i++) {
    const exr_vector_contour *c=&path->contours[i];
    status=exr_control_cancel(control,error); if(status!=EXR_OK) goto done;
    if(c->start!=at || !c->count || c->count>path->point_count-at || c->closed>1) goto invalid;
    for(j=0;j<c->count;j++) {
      const exr_vector_point *p=&path->points[at+j];
      if(!(fabs(p->x)<=1e7 && fabs(p->y)<=1e7)) goto invalid;
      if(j) { const exr_vector_point *previous=p-1; edges[used++]=(exr_vector_edge){previous->x,previous->y,p->x,p->y}; }
    }
    if(c->count>1 && (c->closed || close_open)) {
      const exr_vector_point *a=&path->points[at+c->count-1],*b=&path->points[at]; edges[used++]=(exr_vector_edge){a->x,a->y,b->x,b->y};
    }
    at+=c->count;
  }
  if(at!=path->point_count) goto invalid;
  *out=edges; *count=used; return exr_fail(error,EXR_OK,"");
invalid:
  status=exr_fail(error,EXR_ARGUMENT,"Invalid vector polyline spans or points");
done:
  if(edges!=buffer) free(edges);
  return status;
}
