/* SPDX-License-Identifier: MIT
 * Original geometric designs for the two symbolic core fonts. No font
 * program, copied outlines or platform fonts. Codes below refer to the
 * font's own encoding vector, after resolving any Differences by name.
 *
 * Draw in a 100 x 100 design cell, y up. Positive contours add ink and
 * negative contours cut counters, for the painter's nonzero fill rule.
 * The final transform fits the design to the PDF advance. The same path
 * works for filled, stroked and clipping text.
 */
#ifndef EXR_PDF_SYMBOL_GLYPHS_H
#define EXR_PDF_SYMBOL_GLYPHS_H

typedef struct {
  exr_vector_segment *path;
  size_t count,capacity;
  exr_raster_work *work;
  exr_status status;
} symbol_pen;

static void sym_emit(symbol_pen *p,exr_vector_verb verb,double x,double y,double u,double v,double a,double b) {
  if(p->status!=EXR_OK) return;
  if(!exr_vector_work(p->work,1)) { p->status=EXR_LIMIT; return; }
  if(!exr_grow((void **)&p->path,&p->capacity,p->count+1,sizeof(*p->path))) { p->status=EXR_MEMORY; return; }
  exr_vector_segment *s=p->path+p->count++;
  *s=(exr_vector_segment){0}; s->verb=verb;
  s->points[0]=(exr_vector_point){x,y};
  s->points[1]=(exr_vector_point){u,v};
  s->points[2]=(exr_vector_point){a,b};
}
static void sym_move(symbol_pen *p,double x,double y) { sym_emit(p,EXR_VECTOR_MOVE,x,y,0,0,0,0); }
static void sym_line(symbol_pen *p,double x,double y) { sym_emit(p,EXR_VECTOR_LINE,x,y,0,0,0,0); }
static void sym_quad(symbol_pen *p,double x,double y,double u,double v) { sym_emit(p,EXR_VECTOR_QUAD,x,y,u,v,0,0); }
static void sym_close(symbol_pen *p) { sym_emit(p,EXR_VECTOR_CLOSE,0,0,0,0,0,0); }

/* Transform a complete motif about its origin and place it in the cell. */
static void sym_place(symbol_pen *p,size_t first,double sx,double sy,double angle,double x,double y) {
  if(p->status!=EXR_OK) return;
  if(!exr_vector_work(p->work,p->count-first)) { p->status=EXR_LIMIT; return; }
  const double radians=angle*.017453292519943295;
  double c=cos(radians),s=sin(radians);
  for(size_t i=first;i<p->count;i++) {
    exr_vector_segment *seg=p->path+i;
    unsigned n=seg->verb==EXR_VECTOR_CUBIC ? 3 : seg->verb==EXR_VECTOR_QUAD ? 2 : seg->verb==EXR_VECTOR_CLOSE ? 0 : 1;
    for(unsigned j=0;j<n;j++) {
      double u=sx*seg->points[j].x,v=sy*seg->points[j].y;
      seg->points[j]=(exr_vector_point){x+c*u-s*v,y+s*u+c*v};
      if(!(fabs(seg->points[j].x)<=1e7 && fabs(seg->points[j].y)<=1e7)) { p->status=EXR_LIMIT; return; }
    }
  }
}
static void sym_polygon(symbol_pen *p,const double *xy,size_t n,int hole) {
  double area=0;
  for(size_t i=0,j=n-2;i<n;j=i,i+=2) area+=xy[j]*xy[i+1]-xy[i]*xy[j+1];
  int reverse=(area<0)!=hole;
  for(size_t i=0;i<n;i+=2) {
    size_t j=reverse ? n-i-2 : i;
    if(!i) sym_move(p,xy[j],xy[j+1]); else sym_line(p,xy[j],xy[j+1]);
  }
  sym_close(p);
}
#define SYM_POLY(hole,...) do { const double xy[]={__VA_ARGS__}; sym_polygon(p,xy,sizeof(xy)/sizeof(*xy),hole); } while(0)
#define INK(...) SYM_POLY(0,__VA_ARGS__)
#define CUT(...) SYM_POLY(1,__VA_ARGS__)
/* A negative y radius reverses the winding. */
static void sym_oval(symbol_pen *p,double x,double y,double rx,double ry) {
  double a=.552284749831*rx,b=.552284749831*ry;
  sym_move(p,x+rx,y);
  sym_emit(p,EXR_VECTOR_CUBIC,x+rx,y+b,x+a,y+ry,x,y+ry);
  sym_emit(p,EXR_VECTOR_CUBIC,x-a,y+ry,x-rx,y+b,x-rx,y);
  sym_emit(p,EXR_VECTOR_CUBIC,x-rx,y-b,x-a,y-ry,x,y-ry);
  sym_emit(p,EXR_VECTOR_CUBIC,x+a,y-ry,x+rx,y-b,x+rx,y);
  sym_close(p);
}
static void sym_ring(symbol_pen *p,double x,double y,double rx,double ry,double width) {
  sym_oval(p,x,y,rx,ry);
  if(width<rx && width<ry) sym_oval(p,x,y,rx-width,width-ry);
}
static void sym_bar(symbol_pen *p,double x,double y,double u,double v,double width) {
  double len=hypot(u-x,v-y);
  if(!len) return;
  double a=(v-y)*width/(2*len),b=(x-u)*width/(2*len);
  INK(x+a,y+b,u+a,v+b,u-a,v-b,x-a,y-b);
}
/* Short, tangent-matched quadratic ribbons let the letter table describe
   a centerline once. All bends in the table turn at most a quarter turn. */
static void sym_bend(symbol_pen *p,double x,double y,double u,double v,double a,double b,double r) {
  double l=hypot(u-x,v-y),h=hypot(a-u,b-v);
  if(!l || !h) { sym_bar(p,x,y,a,b,2*r); return; }
  double dx=(v-y)/l,dy=(x-u)/l,ex=(b-v)/h,ey=(u-a)/h;
  double t=r/fmax(.5,1+dx*ex+dy*ey),mx=(dx+ex)*t,my=(dy+ey)*t;
  sym_move(p,x+r*dx,y+r*dy);
  sym_quad(p,u+mx,v+my,a+r*ex,b+r*ey);
  sym_line(p,a-r*ex,b-r*ey);
  sym_quad(p,u-mx,v-my,x-r*dx,y-r*dy);
  sym_close(p);
}
enum { PEN_UP=-127, BEND=-126, PEN_END=-125 };
static void sym_write(symbol_pen *p,double width,const signed char *s) {
  double x=0,y=0;
  unsigned points=0;
  while(*s!=PEN_END) {
    if(*s==PEN_UP) { points=0; s++; continue; }
    int bend=*s==BEND;
    if(bend) s++;
    double a=s[bend ? 2 : 0],b=s[bend ? 3 : 1];
    if(points) {
      if(points>1) sym_oval(p,x,y,width/2,width/2);
      if(bend) sym_bend(p,x,y,s[0],s[1],a,b,width/2);
      else sym_bar(p,x,y,a,b,width);
    }
    points++;
    x=a; y=b; s+=bend ? 4 : 2;
  }
}
#define STROKE(w,...) do { static const signed char pts[]={__VA_ARGS__,PEN_END}; sym_write(p,w,pts); } while(0)

/* Closed numerals work in either polarity without overlapping strokes. */
static void sym_digit(symbol_pen *p,unsigned digit,int serif) {
  size_t first=p->count;
  switch(digit) {
    case 0: sym_ring(p,50,50,34,50,13); break;
    case 1:
      if(serif) INK(20,0,80,0,80,10,58,10,58,100,47,100,21,84,21,71,44,84,44,10,20,10);
      else INK(44,0,58,0,58,100,47,100,21,84,21,71,44,84);
      break;
    case 2:
      sym_move(p,16,0); sym_line(p,84,0); sym_line(p,84,13); sym_line(p,35,13);
      sym_quad(p,40,21,63,41); sym_quad(p,83,57,83,72); sym_quad(p,83,100,51,100);
      sym_quad(p,21,100,16,72); sym_line(p,30,70); sym_quad(p,33,88,51,88);
      sym_quad(p,69,88,69,72); sym_quad(p,69,62,52,48); sym_quad(p,16,17,16,7); sym_close(p); break;
    case 3:
      sym_move(p,14,26); sym_quad(p,20,0,49,0); sym_quad(p,85,0,85,29);
      sym_quad(p,85,47,67,52); sym_quad(p,82,57,82,74); sym_quad(p,82,100,50,100);
      sym_quad(p,22,100,16,76); sym_line(p,30,73); sym_quad(p,34,88,50,88);
      sym_quad(p,68,88,68,73); sym_quad(p,68,58,45,58); sym_line(p,40,58); sym_line(p,40,46);
      sym_line(p,48,46); sym_quad(p,71,46,71,29); sym_quad(p,71,12,49,12);
      sym_quad(p,31,12,28,29); sym_close(p); break;
    case 4:
      INK(59,0,73,0,73,24,88,24,88,37,73,37,73,100,57,100,12,37,12,24,59,24);
      CUT(28,37,59,81,59,37); break;
    case 5:
      sym_move(p,15,25); sym_quad(p,21,0,49,0); sym_quad(p,84,0,84,35);
      sym_quad(p,84,68,52,68); sym_quad(p,41,68,32,62); sym_line(p,35,86);
      sym_line(p,79,86); sym_line(p,79,99); sym_line(p,23,99); sym_line(p,17,47);
      sym_line(p,30,45); sym_quad(p,37,56,50,56); sym_quad(p,70,56,70,35);
      sym_quad(p,70,12,49,12); sym_quad(p,32,12,29,28); sym_close(p); break;
    case 6: case 9:
      sym_move(p,82,77); sym_quad(p,77,100,52,100); sym_quad(p,15,100,15,46);
      sym_quad(p,15,0,51,0); sym_quad(p,85,0,85,34); sym_quad(p,85,66,54,66);
      sym_quad(p,38,66,29,55); sym_quad(p,31,88,52,88); sym_quad(p,65,88,69,74); sym_close(p);
      sym_oval(p,51,33,20,-21);
      if(digit==9) sym_place(p,first,-1,-1,0,100,100);
      break;
    case 7: INK(23,0,39,0,85,87,85,99,15,99,15,86,69,86); break;
    case 8:
      sym_move(p,30,53); sym_quad(p,15,48,15,28); sym_quad(p,15,0,50,0);
      sym_quad(p,85,0,85,28); sym_quad(p,85,48,70,53); sym_quad(p,82,58,82,75);
      sym_quad(p,82,100,50,100); sym_quad(p,18,100,18,75); sym_quad(p,18,58,30,53); sym_close(p);
      sym_oval(p,50,74,18,-14); sym_oval(p,50,30,21,-18); break;
  }
}
static void sym_number(symbol_pen *p,unsigned index) {
  int negative=(index/10)&1,serif=index<20;
  unsigned digit=(index+1)%10;
  if(negative) sym_oval(p,50,50,50,-50); else sym_ring(p,50,50,50,50,5);
  if(!digit) {
    size_t at=p->count;
    sym_digit(p,1,serif); sym_place(p,at,.37,.51,0,14,24.5);
  }
  size_t first=p->count;
  sym_digit(p,digit,serif);
  if(digit) sym_place(p,first,.64,.59,0,18,20.5);
  else sym_place(p,first,.41,.51,0,44,24.5);
}

/* Stars, rosettes and snow crystals share an axis through the center. */
static void sym_star(symbol_pen *p,unsigned n,double outer,double inner,double twist,int hole) {
  for(unsigned i=0;i<2*n;i++) {
    double r=i&1 ? inner : outer;
    double a=((double)i+(i&1 ? twist : 0))*3.141592653589793/n*(hole ? -1 : 1);
    double x=50-r*sin(a),y=50+r*cos(a);
    if(!i) sym_move(p,x,y); else sym_line(p,x,y);
  }
  sym_close(p);
}
static void sym_flower(symbol_pen *p,unsigned code) {
  int curled=code==0x6a || code==0x6b;
  int hollow=code==0x5e || code==0x60 || code==0x61;
  int open_center=code==0x5c || code==0x60 || code==0x61;
  unsigned petals=curled || code==0x61 ? 8 : code==0x5f || code==0x60 ? 5 : 6;
  double w=code==0x6a ? 9 : code==0x6b ? 13 : code==0x61 ? 11 : code==0x5d ? 20 : 15;
  double lean=curled ? 17 : 0;
  for(unsigned i=0;i<petals;i++) {
    size_t first=p->count;
    sym_move(p,0,6);
    sym_quad(p,w-1,23,w+lean,39);
    sym_quad(p,w+lean,49,lean,49);
    sym_quad(p,lean-w,49,lean-w,39);
    sym_quad(p,1-w,23,0,6); sym_close(p);
    if(hollow) {
      sym_move(p,0,10); sym_quad(p,4-w,25,5-w,34);
      sym_quad(p,5-w,41,0,41);
      sym_quad(p,w-5,41,w-5,34);
      sym_quad(p,w-4,25,0,10); sym_close(p);
    }
    sym_place(p,first,1,1,360.*(i-(code==0x61 ? .25 : 0))/petals,50,50);
  }
  sym_ring(p,50,50,10,10,open_center ? 4 : 10);
}
/* Six swept blades with teardrop counters. The curved leading edge of
   each blade turns into the narrow neck of the next one. */
static void sym_pinwheel(symbol_pen *p) {
  for(unsigned i=0;i<6;i++) {
    size_t first=p->count;
    sym_move(p,0,0);
    sym_emit(p,EXR_VECTOR_CUBIC,-5,13,2,22,14,26);
    sym_emit(p,EXR_VECTOR_CUBIC,27,30,23,47,10,47);
    sym_emit(p,EXR_VECTOR_CUBIC,-10,47,-18,14,0,0);
    sym_close(p);
    sym_move(p,-6,12);
    sym_emit(p,EXR_VECTOR_CUBIC,-10,22,-4,38,5,38);
    sym_quad(p,14,38,11,32);
    sym_emit(p,EXR_VECTOR_CUBIC,9,28,-5,27,-6,12);
    sym_close(p);
    sym_place(p,first,1,1,60*i,50,50);
  }
}
static void sym_crystal(symbol_pen *p,unsigned variant) {
  double width=variant==2 ? 9 : 5.5;
  for(unsigned i=0;i<6;i++) {
    size_t first=p->count;
    sym_bar(p,0,0,0,41,width);
    STROKE(width,-10,49,0,39,10,49);
    if(variant==1) {
      STROKE(width,-13,23,-13,31,0,23,13,31,13,23);
      sym_oval(p,13,22.5,width/2,width/2);
    } else {
      STROKE(width,-15,37,0,22,15,37);
    }
    sym_place(p,first,1,1,60*i,50,50);
  }
}
static void sym_asterisk(symbol_pen *p,unsigned n,double thickness,int tip) {
  for(unsigned i=0;i<n;i++) {
    size_t first=p->count;
    sym_bar(p,0,tip<0 ? 7 : 0,0,tip>0 ? 36 : 49,thickness);
    if(tip>0) sym_oval(p,0,36,thickness,13);
    sym_place(p,first,1,1,360.*i/n,50,50);
  }
  if(tip<0) sym_ring(p,50,50,11,11,6);
}
static void sym_rosette(symbol_pen *p,unsigned code) {
  switch(code) {
    case 0x41:
      INK(50,101,-2,22,102,22); CUT(50,91,8,27,92,27);
      INK(50,-1,-2,78,102,78); CUT(50,9,8,73,92,73);
      break;
    case 0x42:
      for(unsigned i=0;i<4;i++) {
        size_t first=p->count;
        sym_move(p,0,2); sym_quad(p,3,18,10,32); sym_quad(p,16,43,0,52);
        sym_quad(p,-16,43,-10,32); sym_quad(p,-3,18,0,2); sym_close(p);
        sym_move(p,0,26); sym_quad(p,-13,41,0,45); sym_quad(p,13,41,0,26); sym_close(p);
        sym_place(p,first,1,1,90*i,50,50);
      }
      sym_ring(p,50,50,5,5,3.5);
      break;
    case 0x43: case 0x44: case 0x45:
      for(unsigned i=0;i<4;i++) {
        size_t first=p->count;
        if(code==0x45) {
          sym_move(p,0,0); sym_quad(p,2,15,13,24); sym_line(p,0,39);
          sym_line(p,-13,24); sym_quad(p,-2,15,0,0); sym_close(p);
          sym_oval(p,0,41,9,9); sym_oval(p,-9,30,9,9); sym_oval(p,9,30,9,9);
        } else if(code==0x44) {
          sym_move(p,0,0); sym_quad(p,3,11,13,23);
          sym_line(p,-13,23); sym_quad(p,-3,11,0,0); sym_close(p);
          sym_ring(p,0,36,21,21,14);
        } else {
          sym_bar(p,0,10,0,35,7);
          sym_ring(p,0,44,15,15,8);
        }
        sym_place(p,first,1,1,90*i+(code==0x45 ? 0 : 45),50,50);
      }
      if(code==0x43) {
        sym_ring(p,50,50,15,15,8);
        for(unsigned i=0;i<4;i++) {
          size_t first=p->count; INK(-5,13,0,25,5,13); sym_place(p,first,1,1,90*i,50,50);
        }
      } else if(code==0x44) sym_oval(p,50,50,9,9);
      else sym_oval(p,50,50,3,3);
      break;
    case 0x46:
      sym_star(p,4,50,27,0,0);
      for(unsigned i=0;i<4;i++) {
        size_t first=p->count; sym_oval(p,0,15,2.7,-8); sym_place(p,first,1,1,45+90*i,50,50);
      }
      break;
    case 0x47: sym_star(p,4,50,25,0,0); sym_star(p,4,36,15,0,1); break;
    case 0x48: sym_star(p,5,52,21,0,0); break;
    case 0x4a: sym_oval(p,50,50,50,50); sym_star(p,5,42,17,0,1); break;
    case 0x4b: sym_star(p,5,52,23,0,0); sym_oval(p,50,50,10,-10); break;
    case 0x4f: sym_star(p,5,52,27,.43,0); break;
    case 0x49: case 0x4c: case 0x4d: case 0x4e: case 0x50:
      sym_star(p,5,51,23,0,0);
      if(code==0x50) sym_place(p,0,1,1,0,3,-4);
      sym_star(p,5,code==0x4e ? 31 : 39,16,0,1);
      if(code==0x4c) sym_oval(p,50,50,8,8);
      if(code==0x4d) sym_star(p,5,26,10,0,0);
      break;
    case 0x51: case 0x52: case 0x53: case 0x5a:
      sym_asterisk(p,code==0x5a ? 16 : code==0x53 ? 8 : 6,code==0x51 ? 16 : 8,code==0x52 ? -1 : 0);
      break;
    case 0x54: case 0x55: case 0x56: case 0x59:
      sym_star(p,code==0x56 ? 6 : code==0x59 ? 12 : 8,50,code==0x59 ? 33 : 23,code==0x55 ? .48 : 0,0); break;
    case 0x57: case 0x58:
      for(unsigned i=0;i<2;i++) {
        size_t first=p->count;
        double r=code==0x57 ? 30 : 35;
        INK(-r,-r,r,-r,r,r,-r,r); sym_place(p,first,1,1,i*45,50,50);
      }
      break;
    case 0x5b: case 0x5c: case 0x5d: case 0x5e: case 0x5f: case 0x60: case 0x61:
    case 0x6a: case 0x6b: sym_flower(p,code); break;
    case 0x62: sym_star(p,8,50,22,0,0); sym_oval(p,50,50,14,-14); break;
    case 0x63: sym_pinwheel(p); break;
    case 0x64: case 0x65: case 0x66: sym_crystal(p,code-0x64); break;
    case 0x67: case 0x68: sym_asterisk(p,8,code==0x67 ? 6 : 12,0); break;
    case 0x69: sym_asterisk(p,8,9,1); break;
  }
}

static void sym_suit(symbol_pen *p,unsigned code) {
  if(code==0xa8) { /* club */
    sym_oval(p,50,75,23,24); sym_oval(p,24,43,23,22); sym_oval(p,76,43,23,22);
    INK(43,58,57,58,55,31,60,13,74,1,26,1,40,13,45,31);
  } else if(code==0xa9) INK(50,99,94,50,50,1,6,50);
  else {
    sym_move(p,50,1);
    sym_emit(p,EXR_VECTOR_CUBIC,60,19,99,44,99,72);
    sym_emit(p,EXR_VECTOR_CUBIC,99,103,65,109,50,81);
    sym_emit(p,EXR_VECTOR_CUBIC,35,109,1,103,1,72);
    sym_emit(p,EXR_VECTOR_CUBIC,1,44,40,19,50,1); sym_close(p);
    if(code==0xab) {
      sym_place(p,0,-1,-.87,0,100,101);
      INK(46,48,54,48,58,18,73,1,27,1,42,18);
    }
  }
}
static void sym_cross(symbol_pen *p,unsigned code) {
  if(code<=0x3c) {
    double a=code==0x3a || code==0x3c ? 32 : 36,b=100-a;
    INK(a,0,b,0,b,a,100,a,100,b,b,b,b,100,a,100,a,b,0,b,0,a,a,a);
    if(code==0x39) CUT(42,7,58,7,58,42,93,42,93,58,58,58,58,93,42,93,42,58,7,58,7,42,42,42);
    if(code>=0x3b) sym_oval(p,50,50,9,-9);
  } else if(code==0x40) {
    for(int i=0;i<4;i++) {
      size_t at=p->count;
      INK(0,-4,26,49,0,38,-26,49); sym_place(p,at,1,1,i*90,50,50);
    }
  } else {
    INK(35,1,65,1,65,57,97,57,97,76,65,76,65,99,35,99,35,76,3,76,3,57,35,57);
    if(code!=0x3d) {
      double dx=code==0x3e ? -3 : 0;
      CUT(43+dx,7,57+dx,7,57+dx,63,89+dx,63,89+dx,71,57+dx,71,57+dx,94,43+dx,94,43+dx,71,11+dx,71,11+dx,63,43+dx,63);
    }
  }
}
static void sym_tools(symbol_pen *p,unsigned code) {
  switch(code) {
    case 0x21: case 0x22: case 0x23: case 0x24:
      sym_ring(p,16,28,15,18,6); sym_ring(p,16,72,15,18,6);
      INK(23,32,91,89,100,91,93,72,29,24); INK(23,68,91,11,100,9,93,28,29,76);
      if(code==0x23 || code==0x24) CUT(56,55,94,86,90,75,56,51);
      if(code==0x21 || code==0x24) CUT(56,45,94,14,90,25,56,49);
      break;
    case 0x25: /* dial telephone */
      sym_move(p,1,66); sym_line(p,23,58); sym_line(p,30,78); sym_quad(p,50,83,70,78);
      sym_line(p,77,58); sym_line(p,99,66); sym_quad(p,99,99,50,99); sym_quad(p,1,99,1,66); sym_close(p);
      INK(6,5,94,5,94,24,71,53,68,69,59,69,59,58,41,58,41,69,32,69,29,53,6,24);
      sym_oval(p,50,31,16,-16); sym_oval(p,50,31,9,9); break;
    case 0x26:
      sym_ring(p,50,50,49,49,6);
      sym_move(p,17,73); sym_quad(p,19,25,65,16); sym_line(p,80,30); sym_line(p,61,46);
      sym_line(p,51,37); sym_quad(p,39,42,34,55); sym_line(p,43,64); sym_line(p,28,85); sym_close(p); break;
    case 0x27:
      sym_ring(p,50,50,50,50,6); sym_ring(p,30,48,14,14,7); sym_ring(p,70,48,14,14,7);
      INK(30,34,70,34,70,40,30,40); break;
    case 0x28:
      INK(1,49,6,55,21,55,35,92,46,96,42,55,86,55,96,69,100,69,96,50,100,31,96,31,86,45,
          42,45,46,4,35,8,21,45,6,45); sym_place(p,0,-1,1,0,100,0); break;
    case 0x29:
      INK(0,16,100,16,100,84,0,84); CUT(7,23,93,23,93,77,7,77);
      STROKE(5,3,80,50,43,97,80,PEN_UP,4,19,37,53,PEN_UP,96,19,63,53); break;
    case 0x2a: case 0x2b:
      INK(0,24,21,24,32,15,61,15,67,23,67,52,96,52,100,58,96,65,55,65,61,77,55,85,
          39,74,20,64,0,64);
      if(code==0x2b) CUT(5,30,23,30,34,21,58,21,61,25,61,58,94,58,94,60,44,60,52,75,23,58,5,58);
      for(unsigned i=0;i<3;i++) sym_bar(p,53,25+10*i,68,25+10*i,3);
      break;
    case 0x2c:
      INK(14,0,78,0,95,27,95,46,80,52,66,50,87,94,76,100,46,57,22,99,9,96,26,48,4,39,4,18);
      CUT(18,39,47,48,59,37,31,23,46,37,40,40);
      CUT(65,47,70,45,60,25,54,27); CUT(80,45,86,43,74,22,69,24); break;
    case 0x2d:
      INK(1,15,41,78,53,83,75,72,90,45,100,33,88,8,61,21,30,21,24,29);
      CUT(30,33,47,64,62,59,46,49,54,41);
      INK(9,9,86,99,94,91,17,2,2,0); break;
    case 0x2e: case 0x2f: case 0x30:
      INK(1,1,30,10,99,79,79,99,10,30); CUT(12,12,16,26,26,16);
      if(code!=0x2e) CUT(22,33,75,86,86,75,33,22);
      if(code==0x30) sym_place(p,0,1,-1,0,0,100);
      break;
    case 0x31: case 0x32:
      INK(2,2,15,55,61,81,81,61,55,15); INK(57,88,88,57,100,69,69,100);
      if(code==0x31) CUT(10,10,21,50,59,73,73,59,50,21);
      else sym_oval(p,39,39,7,-7);
      sym_bar(p,2,2,39,39,4); break;
    case 0x33: case 0x34:
      if(code==0x33) INK(0,48,11,57,36,25,94,96,100,92,36,2);
      else INK(0,45,17,59,37,31,83,99,100,88,40,1,30,1);
      break;
    case 0x35: case 0x36: case 0x37: case 0x38: {
      double w=(code&1) ? 11 : 21;
      STROKE(w,8,92,92,8,PEN_UP,8,8,92,92);
      if(code>=0x37) sym_place(p,0,.85,.9,10,15,-1);
      break;
    }
    default: sym_cross(p,code); break;
  }
}

static void sym_arrow(symbol_pen *p,unsigned code) {
  /* Arrows point to the right before rotation. */
  if(code>=0xe2 && code<=0xe4) {
    INK(0,9,100,50,0,91,26,50);
    if(code==0xe2) CUT(13,82,83,51,31,51);
    if(code==0xe3) CUT(13,18,83,49,31,49);
    return;
  }
  if(code==0xe5 || code==0xe6) {
    STROKE(16,9,94,9,64,BEND,9,37,37,37,70,37);
    INK(57,2,100,37,57,72);
    if(code==0xe6) sym_place(p,0,1,-1,0,0,100);
    return;
  }
  if(code>=0xe9 && code<=0xf2) {
    double notch=code==0xef || code==0xf1 ? 12 : 0;
    INK(0,29,55,29,55,7,99,50,55,93,55,71,0,71,notch,50);
    if(code==0xf2) {
      sym_place(p,0,.76,.76,0,12,12); sym_oval(p,50,50,50,-50);
    } else {
      double dy=(code&1) ? 4 : -4,x=code<=0xec ? 5 : 10;
      CUT(x,38+dy,62,38+dy,62,23+dy,89,50+dy,62,77+dy,62,62+dy,x,62+dy,x+notch,50+dy);
      if(code==0xeb || code==0xec) sym_place(p,0,.9,.9,dy*2,dy>0 ? 11 : 0,dy>0 ? 0 : 11);
    }
    return;
  }
  if(code==0xe7) { INK(0,8,45,8,100,50,45,92,0,92,40,50); return; }
  if(code==0xe8) { INK(0,36,53,36,45,9,100,50,45,91,53,64,0,64,11,50); return; }
  int feather=code>=0xf3 && code<=0xf9;
  int light=code==0xd5 || code==0xd6 || code==0xd7 || code==0xdb || code==0xdd ||
            code==0xdf || (feather && code<=0xf6) || code==0xfa;
  int both=code==0xd6 || code==0xd7;
  double w=light ? 7 : code==0xe1 || code==0xfd ? 29 : 17;
  double head=code==0xd4 ? 51 : (light || both) ? 72 : 63;
  if(code==0xdf || code==0xe0) {
    for(int i=0;i<3;i++) sym_bar(p,i*21,50,i*21+15,50,w);
  } else if(code==0xfb) {
    sym_oval(p,15,50,15,16); INK(15,34,78,47,78,53,15,66);
  } else sym_bar(p,both ? 20 : code==0xdc ? 9 : 1,50,head+7,50,w);
  if(code==0xdc) sym_oval(p,9,50,9,9);
  if(both) STROKE(7,30,77,3,50,30,23);
  if(code==0xd5 || both || code==0xfa) {
    STROKE(7,70,77,97,50,70,23);
    if(code==0xfa) { sym_oval(p,70,77,7,8); sym_oval(p,70,23,7,8); }
  } else if(code==0xdb) INK(53,23,100,50,53,77,73,50);
  else INK(head,13,100,50,head,87);
  if(feather) {
    double t=code>=0xf7 ? 11 : 7;
    STROKE(t,4,72,21,50,4,28,PEN_UP,21,72,38,50,21,28);
    if(code==0xf3) STROKE(4,4,72,22,72,PEN_UP,4,28,22,28);
  }
  if(code==0xfc || code==0xfd) INK(0,21,30,50,0,79);
  if(code==0xfe) CUT(5,46,71,46,71,32,89,50,71,68,71,54,5,54);
  if(code==0xd7) sym_place(p,0,1,1,90,100,0);
  if(code==0xd8 || code==0xf4 || code==0xf7) sym_place(p,0,1,.86,-45,-16,56);
  if(code==0xda || code==0xf6 || code==0xf9) sym_place(p,0,1,.86,45,45,-16);
}
static void sym_bracket(symbol_pen *p,unsigned code) {
  switch(code&~1u) {
    case 0x80: case 0x82:
      sym_move(p,92,101); sym_quad(p,7,85,7,50); sym_quad(p,7,15,92,-1);
      sym_line(p,92,7); sym_quad(p,code<0x82 ? 42 : 61,25,code<0x82 ? 42 : 61,50);
      sym_quad(p,code<0x82 ? 42 : 61,75,92,93); sym_close(p); break;
    case 0x84: case 0x86: case 0x88: {
      double weight=code<0x86 ? 26 : code<0x88 ? 55 : 41;
      INK(98,100,100-weight,100,0,50,100-weight,0,98,0,weight,50); break;
    }
    case 0x8a: INK(90,0,8,12,8,88,90,100,90,94,30,84,30,16,90,6); break;
    default:
      sym_move(p,94,102); sym_quad(p,34,102,34,81); sym_line(p,34,63); sym_quad(p,34,53,4,53);
      sym_line(p,4,47); sym_quad(p,34,47,34,37); sym_line(p,34,19); sym_quad(p,34,-2,94,-2);
      sym_line(p,94,4); sym_quad(p,62,5,62,20); sym_line(p,62,38); sym_quad(p,62,48,34,50);
      sym_quad(p,62,52,62,62); sym_line(p,62,80); sym_quad(p,62,95,94,96); sym_close(p); break;
  }
  if(code&1) sym_place(p,0,-1,1,0,100,0);
}
static void sym_dingbat(symbol_pen *p,unsigned code) {
  if(code<=0x40) sym_tools(p,code);
  else if(code<=0x6b) sym_rosette(p,code);
  else if(code>=0xd4) sym_arrow(p,code);
  else if(code>=0xac) sym_number(p,code-0xac);
  else if(code>=0xa8) sym_suit(p,code);
  else if(code>=0x80 && code<=0x8d) sym_bracket(p,code);
  else switch(code) {
    case 0x6c: sym_oval(p,50,50,50,50); break;
    case 0x6d: sym_oval(p,50,50,50,50); sym_oval(p,46,54,41,-41); break;
    case 0x6e: INK(2,2,98,2,98,98,2,98); break;
    case 0x6f: case 0x70: case 0x71: case 0x72: {
      double d=code<0x71 ? 13 : 7;
      INK(1,15,15,1,99,1,99,85,85,99,1,99); CUT(7,15+d,85-d,15+d,85-d,93,7,93);
      if(!(code&1)) sym_place(p,0,1,-1,0,0,100);
      break;
    }
    case 0x73: INK(0,1,100,1,50,99); break;
    case 0x74: INK(0,99,100,99,50,1); break;
    case 0x75: INK(0,50,50,100,100,50,50,0); break;
    case 0x76:
      for(unsigned i=0;i<4;i++) {
        size_t first=p->count; INK(0,5,21,26,0,47,-21,26); sym_place(p,first,1,1,i*90,50,50);
      }
      break;
    case 0x77:
      sym_move(p,0,0); sym_emit(p,EXR_VECTOR_CUBIC,55,0,100,22,100,50);
      sym_emit(p,EXR_VECTOR_CUBIC,100,78,55,100,0,100); sym_close(p); break;
    case 0x78: case 0x79: case 0x7a: INK(14,0,86,0,86,100,14,100); break;
    case 0x7b: case 0x7c: case 0x7d: case 0x7e:
      for(int i=0;i<(code<0x7d ? 1 : 2);i++) {
        size_t first=p->count;
        sym_move(p,81,98); sym_quad(p,7,90,7,60); sym_quad(p,7,42,44,42);
        sym_quad(p,89,42,89,59); sym_quad(p,89,73,43,72); sym_quad(p,50,84,88,90); sym_close(p);
        if(code>=0x7d) sym_place(p,first,.5,1,0,50*i,0);
      }
      if(!(code&1)) sym_place(p,0,-1,-1,0,100,140);
      break;
    case 0xa1:
      sym_oval(p,37,68,33,30); INK(38,4,50,4,56,89,67,89,61,4,74,4,80,89,97,89,97,98,37,98); break;
    case 0xa2: case 0xa3:
      if(code==0xa3) { sym_suit(p,0xaa); sym_place(p,0,.98,.68,0,1,31); }
      else { sym_oval(p,50,82,23,17); INK(27,82,45,33,55,33,73,82); }
      sym_oval(p,50,12,18,12); break;
    case 0xa4: case 0xa5: case 0xa6: case 0xa7:
      sym_suit(p,0xaa);
      if(code>=0xa6) {
        sym_place(p,0,.8,.74,0,10,26);
        STROKE(6,50,29,BEND,52,5,76,5,BEND,93,5,93,20);
        sym_oval(p,93,20,6,7); sym_oval(p,33,74,12,-12); sym_oval(p,67,74,12,-12);
      }
      if(code&1) sym_place(p,0,1,1,90,100,0);
      break;
  }
}

/* Symbol's alphabet is in Greek keyboard order (e.g. C = Chi). */
static void sym_greek(symbol_pen *p,unsigned code) {
  switch(code) {
    case 'A': STROKE(10,4,1,50,96,96,1,PEN_UP,18,32,82,32); break;
    case 'B': STROKE(11,13,0,13,94,53,94,BEND,84,94,84,73,BEND,84,51,53,51,13,51,
                    PEN_UP,53,51,BEND,90,51,90,28,BEND,90,6,54,6,13,6); break;
    case 'C': STROKE(11,7,98,93,2,PEN_UP,7,2,93,98); break;
    case 'D': INK(0,0,100,0,50,100); CUT(16,10,84,10,50,77); break;
    case 'E': STROKE(11,93,94,13,94,13,6,93,6,PEN_UP,13,51,78,51); break;
    case 'F': sym_ring(p,50,50,48,35,10); STROKE(10,50,0,50,100,PEN_UP,30,4,70,4,PEN_UP,30,96,70,96); break;
    case 'G': STROKE(12,14,0,14,94,94,94); break;
    case 'H': STROKE(11,11,0,11,100,PEN_UP,89,0,89,100,PEN_UP,11,51,89,51); break;
    case 'I': INK(38,0,62,0,62,100,38,100); STROKE(8,10,96,90,96,PEN_UP,10,4,90,4); break;
    case 'J': STROKE(10,6,68,10,28,BEND,13,4,37,4,BEND,70,4,75,48,BEND,82,95,55,95,
                    BEND,32,95,38,70,BEND,44,47,71,47,98,47); break;
    case 'K': STROKE(11,11,0,11,100,PEN_UP,12,39,91,98,PEN_UP,47,65,94,2); break;
    case 'L': STROKE(11,5,1,50,96,95,1); break;
    case 'M': STROKE(9,8,0,8,96,50,6,92,96,92,0); break;
    case 'N': STROKE(10,10,0,10,95,90,5,90,100); break;
    case 'O': sym_ring(p,50,50,48,50,11); break;
    case 'P': STROKE(11,11,0,11,94,89,94,89,0); break;
    case 'Q': sym_ring(p,50,50,48,50,10); STROKE(10,24,50,76,50); break;
    case 'R': STROKE(12,13,0,13,94,52,94,BEND,89,94,89,67,BEND,89,40,52,40,13,40); break;
    case 'S': STROKE(11,94,94,8,94,51,51,8,6,94,6); break;
    case 'T': STROKE(11,2,94,98,94,PEN_UP,50,94,50,0); break;
    case 'U': case 0xa1:
      if(code=='U') STROKE(11,5,98,50,47,95,98);
      else STROKE(10,2,79,BEND,20,119,44,66,50,47,70,84,BEND,85,108,98,83);
      STROKE(11,50,48,50,0); break;
    case 'V': STROKE(12,87,63,BEND,15,80,15,35,BEND,15,5,62,5,BEND,95,5,71,-24); break;
    case 'W': STROKE(10,3,5,35,5,BEND,7,23,7,55,BEND,7,95,50,95,
                    BEND,93,95,93,55,BEND,93,23,65,5,97,5); break;
    case 'X': STROKE(11,7,94,93,94,PEN_UP,18,51,82,51,PEN_UP,7,6,93,6); break;
    case 'Y': STROKE(10,6,97,12,59,BEND,15,34,50,34,BEND,85,34,88,59,94,97,PEN_UP,50,100,50,0); break;
    case 'Z': STROKE(11,7,94,93,94,7,6,93,6); break;
    case 'a': sym_ring(p,40,35,36,35,10); STROKE(10,92,69,70,23,BEND,73,4,95,4); break;
    case 'b': STROKE(12,15,-25,15,65,BEND,15,95,49,95,BEND,81,95,81,74,BEND,81,53,43,53,
                    BEND,89,53,89,28,BEND,89,5,54,5,BEND,26,5,15,18); break;
    case 'c': STROKE(11,4,67,BEND,20,73,31,50,67,-9,BEND,79,-28,96,-20,PEN_UP,90,70,9,-24); break;
    case 'd': sym_ring(p,50,32,41,32,11); STROKE(11,73,52,27,84,BEND,17,101,82,93); break;
    case 'e': STROKE(12,87,60,BEND,73,66,51,66,BEND,16,66,16,50,BEND,16,36,50,36,68,36,
                    PEN_UP,50,36,BEND,13,36,13,20,BEND,13,5,51,5,BEND,73,5,89,13); break;
    case 'f': case 'j':
      sym_ring(p,50,35,47,35,10);
      if(code=='j') STROKE(10,50,-26,50,100);
      else STROKE(10,42,-26,52,48,BEND,56,65,72,59);
      break;
    case 'g': STROKE(12,3,64,BEND,28,84,48,13,51,-24,PEN_UP,51,13,94,69); break;
    case 'h': STROKE(11,5,68,18,57,18,0,PEN_UP,18,45,BEND,30,65,57,65,BEND,85,65,85,39,85,-25); break;
    case 'i': STROKE(16,34,69,34,20,BEND,34,-4,80,10); break;
    case 'k': STROKE(11,13,70,13,0,PEN_UP,14,26,87,68,PEN_UP,47,45,91,2); break;
    case 'l': STROKE(11,11,94,BEND,27,101,38,78,81,9,96,5,PEN_UP,49,59,6,1); break;
    case 'm': STROKE(11,14,-25,14,69,PEN_UP,14,31,BEND,14,5,45,5,BEND,76,5,79,31,79,69,PEN_UP,79,31,82,5,96,5); break;
    case 'n': STROKE(11,5,69,46,5,BEND,87,31,91,69); break;
    case 'o': sym_ring(p,50,35,45,35,11); break;
    case 'p': STROKE(11,1,63,99,63,PEN_UP,29,63,19,0,PEN_UP,70,63,70,12,93,5); break;
    case 'q': sym_ring(p,50,49,41,50,11); STROKE(9,17,50,83,50); break;
    case 'r': sym_ring(p,51,35,42,35,11); STROKE(11,15,44,12,-27); break;
    case 's': sym_ring(p,43,34,39,34,11); STROKE(10,42,63,99,63); break;
    case 't': STROKE(11,3,63,97,63,PEN_UP,52,63,47,22,BEND,47,-2,81,8); break;
    case 'u': STROKE(11,5,68,15,58,15,29,BEND,15,5,48,5,BEND,90,5,90,43,85,69); break;
    case 'v': case 'w':
      STROKE(9,17,66,BEND,5,49,5,28,BEND,5,5,26,5,BEND,50,5,50,28,50,47,
             PEN_UP,50,28,BEND,50,5,74,5,BEND,95,5,95,28,BEND,95,49,83,66);
      if(code=='v') STROKE(9,1,65,99,65);
      break;
    case 'x': STROKE(11,23,98,BEND,17,87,38,86,86,86,PEN_UP,44,86,BEND,15,78,15,62,
                    BEND,15,48,66,48,PEN_UP,42,48,BEND,9,44,9,24,BEND,9,5,56,4,BEND,94,4,71,-23); break;
    case 'y': STROKE(10,5,68,13,29,BEND,15,8,50,8,BEND,85,8,87,29,95,68,PEN_UP,52,96,47,-25); break;
    case 'z': STROKE(11,18,96,BEND,21,84,83,88,BEND,11,54,11,28,BEND,11,7,53,5,BEND,96,5,72,-24); break;
  }
}

static void sym_punctuation(symbol_pen *p,unsigned code) {
  if(code>='0' && code<='9') { sym_digit(p,code-'0',1); return; }
  switch(code) {
    case '!': INK(29,100,71,100,61,31,39,31); sym_oval(p,50,10,19,10); break;
    case '"': STROKE(10,5,99,50,4,95,99,PEN_UP,19,66,81,66); break;
    case '#': STROKE(9,35,99,15,1,PEN_UP,81,99,61,1,PEN_UP,8,65,99,65,PEN_UP,1,33,92,33); break;
    case '$': STROKE(11,7,94,87,94,87,6,7,6,PEN_UP,20,50,87,50); break;
    case '%': sym_ring(p,23,77,20,23,8); sym_ring(p,77,23,20,23,8); STROKE(8,15,0,85,100); break;
    case '&': STROKE(10,95,3,28,65,BEND,3,94,42,94,BEND,74,94,55,70,20,46,
                     BEND,7,37,7,24,BEND,7,4,34,4,BEND,73,4,90,57); break;
    case '(': case ')':
      STROKE(14,83,104,BEND,22,81,22,40,BEND,22,-1,83,-24);
      if(code==')') sym_place(p,0,-1,1,0,100,0);
      break;
    case '*': sym_asterisk(p,6,9,0); sym_place(p,0,.9,.6,0,5,11); break;
    case '+': case '-': case '=': case 0xb1: case 0xb8: case 0xb9: case 0xba:
      if(code=='=' || code==0xb9 || code==0xba) {
        double gap=code==0xba ? 20 : 12;
        sym_bar(p,4,42+gap,96,42+gap,8); sym_bar(p,4,42-gap,96,42-gap,8);
        if(code==0xb9) STROKE(9,19,0,81,84);
        if(code==0xba) STROKE(8,4,42,96,42);
      } else {
        STROKE(9,4,42,96,42);
        if(code=='+' || code==0xb1) STROKE(10,50,9,50,75);
        if(code==0xb1) STROKE(9,4,-3,96,-3);
        if(code==0xb8) { sym_oval(p,50,17,10,8); sym_oval(p,50,67,10,8); }
      }
      break;
    case ',': case '.': case ':': case ';':
      sym_oval(p,50,10,26,10);
      if(code==',' || code==';') STROKE(10,71,10,BEND,70,-13,23,-21);
      if(code==':' || code==';') sym_oval(p,50,57,26,10);
      break;
    case '/': case 0xa4: INK(0,-12,20,-12,100,108,80,108); break;
    case '<': case '>': case 0xa3: case 0xb3:
      STROKE(9,93,76,7,45,93,14);
      if(code==0xa3 || code==0xb3) STROKE(8,6,1,94,1);
      if(code=='>' || code==0xb3) sym_place(p,0,-1,1,0,100,0);
      break;
    case '?':
      STROKE(12,9,72,BEND,11,95,51,95,BEND,90,95,90,73,BEND,90,61,65,51,BEND,49,45,49,29);
      sym_oval(p,49,9,10,9); break;
    case '[': case ']': STROKE(11,86,99,26,99,26,-21,86,-21); if(code==']') sym_place(p,0,-1,1,0,100,0); break;
    case 0x5c: sym_oval(p,50,71,7,8); sym_oval(p,12,12,7,8); sym_oval(p,88,12,7,8); break;
    case '^': STROKE(9,50,95,50,6,PEN_UP,4,6,96,6); break;
    case '_': STROKE(8,0,-14,100,-14); break;
    case 0x60: STROKE(6,0,95,100,95); break;
    case '{': case '}': sym_bracket(p,code=='{' ? 0x8c : 0x8d); sym_place(p,0,1,1.2,0,0,-20); break;
    case '|': INK(34,-25,66,-25,66,105,34,105); break;
    case 0x40: case 0x7e: case 0xbb:
      STROKE(9,4,37,BEND,17,56,50,42,BEND,82,28,96,47);
      if(code==0x40) { sym_place(p,0,1,1,0,0,22); STROKE(8,4,17,96,17,PEN_UP,4,39,96,39); }
      if(code==0xbb) { sym_place(p,0,1,1,0,0,12); STROKE(9,4,25,BEND,17,44,50,30,BEND,82,16,96,35); }
      break;
  }
}
static void sym_direction(symbol_pen *p,unsigned code) {
  int dbl=code>=0xdb;
  unsigned dir=code-(dbl ? 0xdb : 0xab);
  if(dbl && !dir) STROKE(6,2,42,34,10,34,32,66,32,66,10,98,42,66,74,66,52,34,52,34,74,2,42);
  else if(dbl) STROKE(6,1,32,66,32,66,10,98,42,66,74,66,52,1,52);
  else {
    STROKE(6,1,42,98,42,PEN_UP,76,64,98,42,76,20);
    if(!dir) STROKE(6,23,64,1,42,23,20);
  }
  if(dir==1) sym_place(p,0,-1,1,0,100,0);
  if(dir==2) sym_place(p,0,1.2,1.2,90,100,-20);
  if(dir==4) sym_place(p,0,1.2,1.2,-90,0,100);
}
static void sym_set(symbol_pen *p,unsigned code) {
  if(code==0xc7 || code==0xc8) {
    STROKE(9,8,73,8,35,BEND,8,6,50,6,BEND,92,6,92,35,92,73);
    if(code==0xc7) sym_place(p,0,1,-1,0,0,78);
  } else {
    STROKE(9,94,73,40,73,BEND,6,73,6,42,BEND,6,11,40,11,94,11);
    if(code==0xca || code==0xcd) STROKE(8,6,-5,94,-5);
    if(code==0xce || code==0xcf || code==0x27) STROKE(8,6,42,94,42);
    if(code==0xcb || code==0xcf) STROKE(8,28,-4,73,88);
    if(code==0xc9 || code==0xca || code==0x27) sym_place(p,0,-1,1,0,100,0);
  }
}
static void sym_extension(symbol_pen *p,unsigned code) {
  if(code>=0xf2 && code<=0xf5) {
    if(code==0xf2) {
      STROKE(14,5,-23,BEND,40,-27,42,5,58,80,BEND,61,106,96,103);
    } else {
      if(code==0xf3) STROKE(8,50,-30,50,61,BEND,50,103,87,98);
      if(code==0xf4) STROKE(8,50,-30,50,105);
      if(code==0xf5) STROKE(8,13,-21,BEND,50,-26,50,16,50,105);
    }
    return;
  }
  switch(code&15) {
    case 6: STROKE(12,25,-30,25,16,BEND,25,78,94,100); break;
    case 7: case 10: STROKE(12,25,-30,25,105); break;
    case 8: STROKE(12,94,-26,BEND,25,-4,25,58,25,105); break;
    case 9: STROKE(12,25,-30,25,95,96,95); break;
    case 11: STROKE(12,25,105,25,-20,96,-20); break;
    case 12: STROKE(10,50,-30,50,52,BEND,50,95,95,95); break;
    case 13: STROKE(10,50,105,50,72,BEND,50,37,6,37,BEND,50,37,50,2,50,-30); break;
    case 14: STROKE(10,95,-20,BEND,50,-20,50,23,50,105); break;
    case 15: STROKE(10,50,-30,50,105); break;
  }
  if(code>=0xf6) sym_place(p,0,-1,1,0,100,0);
}

static void sym_math(symbol_pen *p,unsigned code) {
  if((code>='A' && code<='Z') || (code>='a' && code<='z') || code==0xa1) sym_greek(p,code);
  else if(code==0x27 || (code>=0xc7 && code<=0xcf)) sym_set(p,code);
  else if(code<0xa0 || code==0xa3 || code==0xa4 || code==0xb1 || code==0xb3 || (code>=0xb8 && code<=0xbb))
    sym_punctuation(p,code);
  else if(code>=0xa7 && code<=0xaa) sym_suit(p,code+1);
  else if((code>=0xab && code<=0xaf) || (code>=0xdb && code<=0xdf)) sym_direction(p,code);
  else if(code==0xe1 || code==0xf1) {
    STROKE(12,83,105,15,42,83,-21); if(code==0xf1) sym_place(p,0,-1,1,0,100,0);
  } else if(code>=0xe6) sym_extension(p,code);
  else switch(code) {
    case 0xa0:
      STROKE(10,94,87,BEND,84,95,67,95,BEND,25,95,25,50,BEND,25,5,67,5,BEND,84,5,94,13,
             PEN_UP,4,40,71,40,PEN_UP,4,60,71,60); break;
    case 0xa2: case 0xb2:
      INK(15,61,34,61,88,100,52,100);
      if(code==0xb2) { sym_place(p,0,.55,1,0,0,0); INK(53,61,64,61,94,100,74,100); }
      break;
    case 0xa5: case 0xb5:
      STROKE(8,94,61,BEND,75,79,50,42,BEND,34,19,23,19,BEND,5,19,5,42,
             BEND,5,65,23,65,BEND,34,65,50,42,BEND,75,5,94,23);
      if(code==0xa5) STROKE(8,94,61,BEND,104,42,94,23);
      break;
    case 0xa6: STROKE(10,4,-22,BEND,33,-29,39,6,57,69,BEND,62,103,96,94,PEN_UP,17,55,83,55); break;
    case 0xb0: sym_ring(p,50,76,39,23,9); break;
    case 0xb4: STROKE(10,14,70,86,14,PEN_UP,14,14,86,70); break;
    case 0xb6: sym_ring(p,43,30,37,30,10); STROKE(10,22,84,BEND,72,117,83,63,BEND,88,37,71,11); break;
    case 0xb7: case 0xd7: sym_oval(p,50,42,code==0xb7 ? 32 : 24,code==0xb7 ? 20 : 7); break;
    case 0xbc: for(unsigned i=0;i<3;i++) sym_oval(p,15+35*i,8,6,8); break;
    case 0xbd: STROKE(7,50,-30,50,105); break;
    case 0xbe: STROKE(7,0,42,100,42); break;
    case 0xbf: STROKE(9,92,91,92,28,7,28,PEN_UP,37,52,7,28,37,4); break;
    case 0xc0: STROKE(13,10,99,91,3,PEN_UP,15,0,24,29,36,45,PEN_UP,61,54,80,79,80,95); break;
    case 0xc1: STROKE(12,13,84,36,95,64,78,86,95,PEN_UP,64,78,58,25,39,6,9,13); break;
    case 0xc2: STROKE(10,7,78,29,97,42,84,35,16,16,4,PEN_UP,42,84,69,96,90,73,62,46,93,4,PEN_UP,39,45,62,46); break;
    case 0xc3:
      STROKE(8,13,25,BEND,0,84,54,84,BEND,94,84,94,46,BEND,94,14,66,14,BEND,41,14,48,48,53,63,34,-23); break;
    case 0xc4: case 0xc5: case 0xc6:
      sym_ring(p,50,42,46,46,7);
      if(code==0xc4) STROKE(7,23,69,77,15,PEN_UP,23,15,77,69);
      if(code==0xc5) STROKE(7,50,4,50,80,PEN_UP,12,42,88,42);
      if(code==0xc6) STROKE(7,12,-4,88,88);
      break;
    case 0xd0: STROKE(8,96,4,6,4,78,79); break;
    case 0xd1: INK(0,99,100,99,50,0); CUT(16,89,84,89,50,22); break;
    case 0xd2: case 0xe2: case 0xd3: case 0xe3:
      sym_ring(p,50,50,49,49,7);
      if((code&15)==2) {
        STROKE(8,33,21,33,77,52,77,BEND,69,77,69,61,BEND,69,47,52,47,33,47,PEN_UP,50,47,71,21);
        if(code==0xd2) STROKE(5,23,22,43,22,PEN_UP,64,22,79,22);
      } else {
        STROKE(8,73,68,BEND,65,78,51,78,BEND,26,78,26,50,BEND,26,22,51,22,BEND,65,22,73,32);
        if(code==0xd3) STROKE(5,73,60,73,77);
      }
      break;
    case 0xd4: case 0xe4:
      STROKE(7,1,95,42,95,PEN_UP,21,95,21,49,PEN_UP,52,49,52,95,74,58,95,95,95,49);
      if(code==0xd4) STROKE(4,11,49,31,49,PEN_UP,44,49,60,49,PEN_UP,87,49,100,49);
      break;
    case 0xd5: STROKE(10,1,96,99,96,PEN_UP,18,96,18,-18,PEN_UP,82,96,82,-18); break;
    case 0xd6: STROKE(8,3,42,20,49,42,-5,86,98,100,98); break;
    case 0xd8: STROKE(8,6,58,94,58,94,22); break;
    case 0xd9: case 0xda:
      STROKE(10,5,5,50,75,95,5);
      if(code==0xda) sym_place(p,0,1,-1,0,0,80);
      break;
    case 0xe0: STROKE(9,50,96,6,50,50,4,94,50,50,96); break;
    case 0xe5: STROKE(11,91,78,87,95,8,95,52,41,8,-14,89,-14,95,4); break;
  }
}
#undef STROKE
#undef CUT
#undef INK
#undef SYM_POLY

static exr_status symbol_outline(unsigned code,int dingbats,double width,exr_vector_segment **out,size_t *count,
  exr_raster_work *work,const exr_control *control,exr_error *error) {
  exr_raster_work local={0};
  symbol_pen pen={0};
  if(exr_control_cancel(control,error)!=EXR_OK) return EXR_CANCELLED;
  pen.work=work ? work : &local;
  if(code>32) {
    if(dingbats) sym_dingbat(&pen,code);
    else sym_math(&pen,code);
  }
  if(width<=0) width=700;
  sym_place(&pen,0,width*.009,dingbats ? 6.9 : 6.8,0,width*.05,0);
  if(pen.status!=EXR_OK) {
    free(pen.path);
    return exr_fail(error,pen.status,pen.status==EXR_MEMORY ? "PDF symbol allocation failed" :
                    "PDF symbol work or coordinate budget exceeded");
  }
  if(exr_control_cancel(control,error)!=EXR_OK) { free(pen.path); return EXR_CANCELLED; }
  *out=pen.path; *count=pen.count;
  return EXR_OK;
}
#endif
