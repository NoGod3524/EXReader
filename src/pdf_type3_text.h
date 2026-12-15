/* SPDX-License-Identifier: MIT */
/* Included by pdf_document.c. Some Type 3 producers explicitly encode
   every glyph as U+FFFD and use decimal slot names. Measure simple filled
   contours in the nominal em square. No painting or font state is changed. */
typedef struct {
  double x,y,start_x,start_y,left,bottom,right,top,length,area,mx,my,width;
  unsigned phase,active,edges,contours;
} type3_path;

static void type3_line(type3_path *s,double x,double y) {
  double cross=s->x*y-x*s->y;
  s->length+=hypot(x-s->x,y-s->y);
  s->area+=cross;
  s->mx+=cross*(x+s->x);
  s->my+=cross*(y+s->y);
  s->x=x; s->y=y;
  s->left=fmin(s->left,x); s->bottom=fmin(s->bottom,y);
  s->right=fmax(s->right,x); s->top=fmax(s->top,y);
  s->edges++;
}
static exr_status type3_op(void *context,exr_pdf_file *arena,const char *op,const uint32_t *values,
                           size_t n,exr_error *error) {
  type3_path *s=context;
  double v[6];
  (void)error;
  if(n>6 || s->edges>2048) return EXR_FORMAT;
  for(size_t j=0;j<n;j++) {
    const exr_pdf_value *value=exr_pdf_value_at(arena,values[j]);
    if(!value || (value->kind!=EXR_PDF_INT && value->kind!=EXR_PDF_REAL)) return EXR_FORMAT;
    v[j]=value->kind==EXR_PDF_INT ? (double)value->u.integer : value->u.number;
    if(!isfinite(v[j]) || fabs(v[j])>2) return EXR_FORMAT;
    if(j%2) v[j]=-v[j];
  }
  /* Both a new subpath and a fill implicitly close the previous one.
     A lone move before fill has no geometry. */
  if(s->phase==2 && s->active && (!strcmp(op,"m") || !strcmp(op,"f"))) {
    if(s->active==2) {
      type3_line(s,s->start_x,s->start_y);
      s->contours++;
    }
    s->active=0;
  }
  if(!s->phase && n==6 && !strcmp(op,"d1") && v[1]==0 && v[0]>0 && v[2]<=v[4] && v[3]>=v[5]) {
    s->width=v[0]; s->phase=1;
  } else if(s->phase==1 && !n && !strcmp(op,"q")) {
    s->phase=2;
  } else if(!n && !strcmp(op,"Q") && (s->phase==3 || (s->phase==2 && !s->active && !s->edges))) {
    s->phase=4;
  } else if(s->phase!=2) return EXR_FORMAT;
  else if(n==2 && !strcmp(op,"m") && !s->active) {
    s->x=s->start_x=v[0]; s->y=s->start_y=v[1]; s->active=1;
  } else if(n==2 && !strcmp(op,"l") && s->active) {
    type3_line(s,v[0],v[1]); s->active=2;
  } else if(n==6 && !strcmp(op,"c") && s->active) {
    double x=s->x,y=s->y;
    for(unsigned i=1;i<=8;i++) {
      double t=i/8.,u=1-t,a=u*u*u,b=3*u*u*t,c=3*u*t*t,d=t*t*t;
      type3_line(s,a*x+b*v[0]+c*v[2]+d*v[4],a*y+b*v[1]+c*v[3]+d*v[5]);
    }
    s->active=2;
  } else if(!n && !strcmp(op,"h") && s->active) {
    type3_line(s,s->start_x,s->start_y);
    s->active=0; s->contours++;
  } else if(n==4 && !strcmp(op,"re") && !s->active) {
    s->x=v[0]; s->y=v[1];
    type3_line(s,v[0]+v[2],v[1]); type3_line(s,v[0]+v[2],v[1]+v[3]);
    type3_line(s,v[0],v[1]+v[3]); type3_line(s,v[0],v[1]); s->contours++;
  } else if(!n && !strcmp(op,"f") && s->contours && s->active<2) {
    s->phase=3;
  } else return EXR_FORMAT;
  return EXR_OK;
}
static unsigned type3_match(const type3_path *s) {
  /* Contours, advance, bounds, perimeter, filled area and centroid.
     Allow rounding to three decimal places in the input coordinates. */
  static const int16_t profiles[][11]={
#include "pdf_type3_metrics.inc"
  };
  static const double tolerance[]={0,1,3,3,3,3,12,3,5,5};
  if(!s->edges && fabs(s->width-.318)<.0005) return 32;
  if(fabs(s->area)<.0001) return 0;
  double measured[]={s->contours,s->width,s->left,s->bottom,s->right,s->top,s->length,
                     fabs(s->area)*.5,s->mx/(3*s->area),s->my/(3*s->area)};
  unsigned result=0;
  for(size_t i=0;i<sizeof(profiles)/sizeof(*profiles);i++) {
    unsigned j=0;
    for(;j<10;j++) if(fabs((j ? 1000 : 1)*measured[j]-profiles[i][1+j])>tolerance[j]+.5) break;
    if(j==10) {
      unsigned cp=(unsigned)profiles[i][0];
      if(result && result!=cp) return 0;
      result=cp;
    }
  }
  return result;
}
static unsigned plot_scalar(const unsigned char *bytes,size_t size) {
  static const struct { uint64_t key; unsigned cp; } plots[]={
#include "pdf_type3_plots.inc"
  };
  size_t i=0;
  while(i+1<size && (bytes[i]!='d' || bytes[i+1]!='1')) i++;
  if(i+2>size) return 0;
  uint64_t key=UINT64_C(14695981039346656037);
  int token=0;
  for(i+=2;i<=size;i++) {
    unsigned ch=i<size ? bytes[i] : ' ';
    if(ch==' ' || ch=='\t' || ch=='\n' || ch=='\r') {
      if(!token) continue;
      ch=' '; token=0;
    } else token=1;
    key=(key^ch)*UINT64_C(1099511628211);
  }
  for(i=0;i<sizeof(plots)/sizeof(*plots);i++) if(key==plots[i].key) return plots[i].cp;
  return 0;
}
/* Verify the actuarial angle in a one-glyph stencil subset by decoding
   the mask. The top spans the cell and only the right stem continues. */
static unsigned actuarial_angle(const unsigned char *bytes,size_t size) {
  char header[192];
  if(size<64) return 0;
  size_t prefix=size<sizeof(header)-1 ? size : sizeof(header)-1;
  memcpy(header,bytes,prefix); header[prefix]=0;
  const char *p=strstr(header," cm\nBI\n/IM true\n/W ");
  if(!p || !strstr(p,"/BPC 1\n/D[1\n0]\n/F/CCF\n/DP<</K -1\n")) return 0;
  const char *id=strstr(p,"\nID ");
  if(!id) return 0;
  unsigned w,h;
  if(sscanf(p," cm BI /IM true /W %3u /H %3u",&w,&h)!=2 ||
     w<8 || w>48 || h<3*w || h>6*w) return 0;
  size_t start=(size_t)(id-header)+4,n=0;
  unsigned char *mask=NULL; exr_error ignored={0};
  if(exr_pdf_ccitt_decode(bytes+start,size-start,-1,w,h,0,0,0,1,NULL,NULL,NULL,
                          &mask,&n,&ignored)!=EXR_OK) return 0;
  if(n!=h*((w+7)/8)) { free(mask); return 0; }
  unsigned cap=0,stem=0;
  for(unsigned y=0;y<h;y++) {
    unsigned x=0;
    const unsigned char *row=mask+y*((w+7)/8);
    while(x<w && !(row[x/8]&(128>>(x%8)))) x++;
    if(!x && !stem) cap++;
    else if(x>w/2 && x<w && (!stem || x==stem)) stem=x;
    else { cap=0;break; }
    while(x<w && (row[x/8]&(128>>(x%8)))) x++;
    if(x<w) { cap=0;break; }
  }
  free(mask);
  return cap && cap<=h/6 && stem ? 0x2309 : 0;
}
static unsigned type3_measure(text_lookup *l,const exr_pdf_font *font,unsigned code) {
  if(code>255 || l->shape_work>=1024*1024) return 0;
  uint32_t id,res; double matrix[6]; exr_error ignored={0};
  const unsigned char *bytes; size_t size;
  if(exr_pdf_font_type3(l->file,font,code,&id,&res,matrix,&ignored)!=EXR_OK ||
     matrix[1] || matrix[2] || matrix[4] || matrix[5] || id!=exr_pdf_direct_proc(l->file,font,code) ||
     id==EXR_PDF_NONE || exr_pdf_stream_data(l->file,id,&bytes,&size,&ignored)!=EXR_OK ||
     !size || size>8192) return 0;
  l->shape_work+=size;
    /* Anonymous bitmap faces have no font program or usable character
       names. Match the full stencil, including dimensions and polarity.
       Unlike the vector profiles, whitespace inside BI data is significant. */
    if(size<=2048) {
      static const struct {uint64_t hash;unsigned length,cp;} stencils[]={
        {UINT64_C(0xd62439fa5f50a55c),385,0x1d7d9},
        {UINT64_C(0x8bc2044164a7a107),393,0x1d7d9},
        {UINT64_C(0xf16413316984c22e),399,0x1d7d9},
        {UINT64_C(0x6f1df394a5389b9c),139,'='},
        {UINT64_C(0xdf08f6ed8c1dc3cc),196,'5'},
        {UINT64_C(0xe032d3543cea989d),167,'1'},
        {UINT64_C(0xb0fcd94c8575ea0d),192,'4'},
        {UINT64_C(0xcca16ef80baee577),533,0x2709},
        {UINT64_C(0x29d30e94763bb532),1145,0x2709},
        {UINT64_C(0x8ad68c5c08ae454e),653,0x2709}
      };
      uint64_t hash=UINT64_C(14695981039346656037);
      for(size_t j=0;j<size;j++) hash=(hash^bytes[j])*UINT64_C(1099511628211);
      for(size_t j=0;j<sizeof(stencils)/sizeof(*stencils);j++)
        if(size==stencils[j].length && hash==stencils[j].hash) return stencils[j].cp;
    }
  if((matrix[0]==1000 || fabs(matrix[0]-1)<1e-6) && matrix[0]==matrix[3]) {
    static const char unit_space[]="1 0 -10 -10 10 10 d1\n";
    static const char latin_space[]="278 0 0 0 0 0 d1\n0.01 0 0 0.01 0 0 cm\n";
    if((size==sizeof(unit_space)-1 && !memcmp(bytes,unit_space,size)) ||
       (size==sizeof(latin_space)-1 && !memcmp(bytes,latin_space,size))) return 32;
    return plot_scalar(bytes,size);
  }
  if(matrix[0]!=1000 || matrix[3]!=-1000) return 0;
  if(code==115 && exr_pdf_font_description(font)->width_count==1) return actuarial_angle(bytes,size);
  type3_path path={0};
  path.left=path.bottom=2; path.right=path.top=-2;
  if(exr_pdf_syntax_ops(bytes,size,type3_op,&path,6,l->control,&ignored)!=EXR_OK || path.phase!=4) return 0;
  return type3_match(&path);
}
static unsigned type3_recover(text_lookup *l,const exr_pdf_text_glyph *g) {
  const exr_pdf_font_info *info=exr_pdf_font_description(g->font);
  unsigned code=g->character.cid;
  if(info->base_name || code>255 || !g->character.glyph_name) return 0;
  char digits[4];
  snprintf(digits,sizeof(digits),"%u",code);
  const char *name=g->character.glyph_name;
  int bitmap_alias=!g->character.unicode_mapped &&
    ((name[0]=='a' && !strcmp(name+1,digits)) || (code==49 && !strcmp(name,"x31")));
  if(!bitmap_alias && strcmp(digits,name) && (g->character.unicode_mapped ||
     (strncmp(name,"uni000000",9) && strcmp(name,"i255") && strcmp(name,"D7") &&
      (name[0]<'0' || name[0]>'9')))) return 0;
  unsigned slot=0;
  while(slot<32 && l->type3[slot].font && l->type3[slot].font!=g->font) slot++;
  if(slot==32) return 0;
  l->type3[slot].font=g->font;
  uint32_t *cache=l->type3[slot].values;
  if(!cache[code]) {
    unsigned candidate=type3_measure(l,g->font,code);
    /* A blank rectangle alone does not establish a word separator.
       Require two different nonblank matches in the same subset. */
    if(candidate==32) {
      unsigned anchor=0;
      candidate=0;
      for(unsigned i=0;i<info->width_count && i<32;i++) {
        unsigned other=info->first_char+i;
        if(other>=256 || other==code) continue;
        unsigned cp=cache[other] ? cache[other] : type3_measure(l,g->font,other);
        if(cp<=32 || cp>=127) continue;
        if(anchor && cp!=anchor) { candidate=32; break; }
        anchor=cp;
      }
    }
    cache[code]=candidate ? candidate : 255;
  }
  return cache[code]==255 ? 0 : cache[code];
}
