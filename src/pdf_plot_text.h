/* SPDX-License-Identifier: MIT */
/* Some CAD printers overlay a hidden Identity text run on a Figure of
   filled paths. CID FFFF marks a drawing in the run, not a character
   code. Correlate the two streams, preserving byte offsets and MCIDs. */
enum { PLOT_MAX=256, PLOT_SLOTS=16, PLOT_MARK=1u<<30 };
typedef struct {
  unsigned result[PLOT_MAX],count;
  unsigned slots[PLOT_SLOTS],prefix[PLOT_SLOTS],used,advance,previous;
  unsigned symbols[PLOT_SLOTS],found,figure,depth,text,fills,last,angle;
  char ops[64];
  unsigned length;
  double x[8],y[8];
  unsigned char label[4],labels[PLOT_MAX][4];
  unsigned bytes,lines[3],paths,painted,labels_used;
  unsigned strokes,stroke_slot,stroke_advance,plain,plain_count,plain_slot[PLOT_SLOTS],plain_code[PLOT_SLOTS];
  unsigned fractions[24];
} plot_run;

/* A stacked dimension is one stroked path with a separate slash,
   numerator and denominator. Match the number of vertices in each
   subpath. The plotter draws the same glyph at different rotations. */
static unsigned dimension(const plot_run *p) {
  unsigned signature=0,points=0;
  if(p->length>=sizeof(p->ops) || p->length<8 || p->ops[0]!='m') return 0;
  for(unsigned i=0;i<p->length;i++) {
    if(p->ops[i]=='m') {
      if(signature>0x7ffff) return 0;
      signature=(signature<<5)|points;points=1;
    } else if(p->ops[i]!='l' || ++points>=32) return 0;
  }
  if(!signature || signature>0xfffff) return 0;
  switch((signature<<5)|points) {
#define THREE(a,b,c) (((a)<<10)|((b)<<5)|(c))
#define FOUR(a,b,c,d) (((a)<<15)|THREE(b,c,d))
    case THREE(15,2,2):return 129;
    case THREE(2,2,6):return 130;
    case THREE(2,6,17):return 131;
    case THREE(2,31,2):return 132;
    case THREE(2,31,17):return 133;
    case THREE(2,31,15):return 134;
    case FOUR(2,2,23,2):return 136;
    case FOUR(2,23,2,17):return 137;
    case FOUR(2,23,2,15):return 138;
    case FOUR(2,23,2,7):return 139;
    case FOUR(2,23,2,24):return 140;
    case (2<<20)|FOUR(23,2,2,17):return 142;
    case (2<<20)|FOUR(23,2,2,15):return 143;
    case (2<<20)|FOUR(2,17,15,7):return 152;
#undef FOUR
#undef THREE
    default:return 0;
  }
}

/* Legacy CAD plots also use placeholder bytes over polygonal digits.
   Require one outline per byte and the double ring of a degree sign.
   Counts describe the outer and inner contours, excluding clip paths. */
static void plot_digit(plot_run *p) {
  unsigned a=p->lines[0],b=p->lines[1],c=p->lines[2],cp=0;
  if(p->paths==2 && a==16 && b==16) cp=176;
  if(p->paths==2 && a==28 && b==26) cp='0';
  if(p->paths==1 && a==11) cp='1';
  if(p->paths==1 && a==44) cp='2';
  if(p->paths==2 && a==11 && b==3) cp='4';
  if(p->paths==1 && a==49) cp='5';
  if(p->paths==1 && a==17) cp='7';
  if(p->paths==3 && a==48 && b==16 && c==18) cp='8';
  if(p->paths==2 && a==49 && b==16) cp='9';
  if(p->painted<4) p->labels[p->labels_used][p->painted++]=(unsigned char)cp;
  if(!cp || (cp==176 && p->painted!=p->bytes)) p->bytes=0;
  else if(p->painted==p->bytes) {
    if(cp==176 && (!p->label[0] || p->label[3]==p->labels[p->labels_used][0])) p->labels_used++;
    p->bytes=0;
  }
  p->paths=0;
}

static void plot_finish(plot_run *p) {
  if(!p->used) return;
  if(p->found==p->used) {
    for(unsigned i=0;i<p->used;i++) p->result[p->count+i]=p->symbols[i];
  } else if(!p->found && p->used==1 && p->angle && p->last==0x2220) {
    p->result[p->count]=p->last;
  }
  p->count+=p->used;
  p->used=0;
}

static unsigned plot_shape(plot_run *p) {
  if(p->length>=sizeof(p->ops)) return 0;
  p->ops[p->length]=0;
  if(!strcmp(p->ops,"mllllclclclllclllcccclmlcc") && p->x[1]>0 && p->y[1]==0 &&
     p->x[1]==p->x[2] && p->y[2]>0) return 0x2104;
  if(p->used==1 && p->slots[0]==2 && p->prefix[0]==3 && p->fills==2 &&
     !strcmp(p->ops,"mcclllcccccclllccccmlccccccmcccclcc")) return 0x2300;
  if(!strcmp(p->ops,"mcclcclllccccccclccccccclllll") ||
     !strcmp(p->ops,"mclclllcccccccclcccccccclllll")) return 0x2104;
  if(!strcmp(p->ops,"mccccclcccccllllllllmllllmlllccccclllmcccccl")) return 1; /* baseline */
  if(!strcmp(p->ops,"mllllmlll") && p->x[1]>0 && p->y[2]>0 &&
     p->y[1]==0 && p->x[3]==0 && p->x[1]==p->x[2] && p->y[2]==p->y[3] &&
     p->x[6]<p->x[7] && p->y[6]==p->y[7]) return 0x25ea;
  if(!strcmp(p->ops,"mllllll") && p->x[1]<0 && p->y[1]==0 && p->y[2]>0 &&
     p->x[2]>p->x[1] && p->y[5]<0 && p->x[5]==0) return 0x2220;
  /* Subscripts follow a letter. Match the position of the fill, not
     every digit on the page, since normal-size digits share the paths. */
  for(unsigned i=0;i<p->used;i++) {
    if(p->slots[i]!=p->fills || p->prefix[i]<36 || p->prefix[i]>61) continue;
    if(!strcmp(p->ops,"mlllllllllll")) return 0x2081;
    if(!strcmp(p->ops,"mccccccclcccccccllll")) return 0x2082;
    if(!strcmp(p->ops,"mlccccccclccccccclllccccccclccccccc")) return 0x2083;
    if(!strcmp(p->ops,"mlllllllllllmlll")) return 0x2084;
  }
  return 0;
}

static exr_status plot_op(void *context,exr_pdf_file *arena,const char *op,const uint32_t *args,
                          size_t n,exr_error *error) {
  plot_run *p=context;
  (void)error;
  if(!strcmp(op,"BT")) {
    plot_finish(p);
    p->bytes=p->paths=p->painted=0;
    p->plain=p->plain_count=p->strokes=p->stroke_advance=0;
    p->text=1; p->advance=p->previous=p->found=p->fills=p->last=p->angle=p->length=p->figure=0;
  } else if(!strcmp(op,"ET")) {
    p->text=0;
    if(p->labels_used>=PLOT_MAX || p->bytes<2 || p->bytes>4 || p->label[1]!=187 ||
       (p->bytes>=3 && p->label[2]!=191) ||
       !((p->label[0]==0 && p->bytes<=3) || (p->label[0]==239 && p->bytes==4))) p->bytes=0;
  }
  else if(p->text && !strcmp(op,"Tj") && n==1) {
    size_t size=0;
    const unsigned char *s=exr_pdf_bytes(arena,args[0],&size);
    if(!s) return EXR_OK;
    if(size<=4 && p->bytes<=4-size) {
      memcpy(p->label+p->bytes,s,size); p->bytes+=(unsigned)size;
    } else p->bytes=5;
    for(size_t j=0;j<size;j++) {
      if(s[j]>=129 && s[j]<=152 && p->plain_count<PLOT_SLOTS) {
        p->plain_slot[p->plain_count]=p->plain;
        p->plain_code[p->plain_count++]=s[j];
      }
      if(s[j]!=32) p->plain++;
    }
    if(size%2) return EXR_OK;
    for(size_t i=0;i<size;i+=2) {
      unsigned cid=s[i]*256u+s[i+1];
      if(cid==65535) {
        if(p->used>=PLOT_SLOTS || p->count+p->used>=PLOT_MAX) return EXR_LIMIT;
        p->slots[p->used]=p->advance;
        p->stroke_slot=p->stroke_advance;
        p->prefix[p->used++]=p->previous;
        p->angle=i+2==size && p->previous==3;
      }
      if(cid!=3) { p->advance++;p->stroke_advance++; }
      if(cid<98 && strchr("ij=!:;\"?%",(int)cid+29)) p->advance++;
      p->previous=cid;
    }
  } else if(!p->text && p->bytes && !p->used) {
    if(!strcmp(op,"n")) p->paths=0;
    else if(!strcmp(op,"m") && p->paths<3) p->lines[p->paths++]=0;
    else if(!strcmp(op,"l") && p->paths) p->lines[p->paths-1]++;
    else if(!strcmp(op,"f*")) plot_digit(p);
    else if(strcmp(op,"cm") && strcmp(op,"q") && strcmp(op,"Q") && strcmp(op,"W*")) p->bytes=0;
  } else if(!strcmp(op,"BDC") || !strcmp(op,"BMC")) {
    p->depth++;
    if(p->used && !p->text && n==2) {
      size_t len=0;
      const unsigned char *tag=exr_pdf_bytes(arena,args[0],&len);
      if(tag && ((len==6 && !memcmp(tag,"Figure",6)) || (len==4 && !memcmp(tag,"Span",4)))) p->figure=p->depth;
    }
  } else if(!strcmp(op,"EMC")) {
    if(p->figure==p->depth && p->figure) { plot_finish(p); p->figure=0; }
    if(p->depth) p->depth--;
  } else if(!p->text && (p->used || p->plain_count)) {
    if(!strcmp(op,"S")) {
      unsigned code=dimension(p);
      if(code) {
        for(unsigned j=0;j<p->plain_count;j++)
          if(p->plain_slot[j]==p->strokes && p->plain_code[j]==code) p->fractions[code-129]++;
        if(p->used==1 && p->strokes==p->stroke_slot && !p->found) {
          p->symbols[0]=code;p->found=1;
        }
      }
      p->length=0;p->strokes++;
    } else if(!strcmp(op,"n")) p->length=0;
    else if(!strcmp(op,"f*")) {
      p->last=plot_shape(p);
      if(p->used && p->last && p->last!=0x2220 && (p->figure || p->last==0x2104 || p->last==0x2300)) {
        if(p->found>=PLOT_SLOTS) return EXR_LIMIT;
        p->symbols[p->found++]=p->last;
      }
      p->length=0; p->fills++;
    } else if((n==2 && (!strcmp(op,"m") || !strcmp(op,"l"))) || (n==6 && !strcmp(op,"c"))) {
      if(p->length<sizeof(p->ops)) {
        unsigned j=p->length++;
        p->ops[j]=op[0];
        if(j<8) for(unsigned a=0;a<2;a++) {
          const exr_pdf_value *v=exr_pdf_value_at(arena,args[a]);
          if(!v || (v->kind!=EXR_PDF_REAL && v->kind!=EXR_PDF_INT)) return EXR_FORMAT;
          (a ? p->y : p->x)[j]=v->kind==EXR_PDF_REAL ? v->u.number : (double)v->u.integer;
        }
      }
    } else if(p->length) p->length=sizeof(p->ops);
  }
  return EXR_OK;
}

typedef struct { size_t end,extra;const char *value; } dimension_edit;
static size_t dimension_offset(size_t offset,const dimension_edit *edits,size_t n) {
  size_t lo=0,hi=n;
  while(lo<hi) {
    size_t m=lo+(hi-lo)/2;
    if(edits[m].end<=offset) lo=m+1;else hi=m;
  }
  return lo ? offset+edits[lo-1].extra : offset;
}
static exr_status plot_recover(text_builder *b,const exr_pdf_page_content *content,
                                exr_pdf_mcid_range *ranges,size_t count,const exr_control *control,exr_error *e) {
  static const char *const values[24]={"1/2","1/4","3/4","1/8","3/8","5/8",NULL,
    "1/16","3/16","5/16","7/16","9/16",NULL,"13/16","15/16",[23]="17/32"};
  plot_run p={0}; exr_error ignored={0};
  dimension_edit edits[PLOT_MAX];size_t used=0,extra=0;
  int valid=b->plots<=PLOT_MAX && content->size<=16*1024*1024 &&
    exr_pdf_syntax_ops(content->data,content->size,plot_op,&p,64,control,&ignored)==EXR_OK;
  plot_finish(&p);
  valid=valid && p.count==b->plots;
  unsigned needed[24]={0};
  if(valid && b->fractions) for(size_t i=0;i<b->count;i++) {
    unsigned part=b->regions[i].flags>>8;
    if(part>=4096+129 && part<=4096+152) needed[part-4096-129]++;
  }
  unsigned j=0,label=0;
  for(size_t i=0;i<b->count;i++) {
    exr_text_region *r=b->regions+i;
    if(valid && p.labels_used==b->legacy && label<p.labels_used &&
       ((r->flags>>8)==4096 || (r->flags>>8)==4096+239)) {
      const unsigned char *digits=p.labels[label++];
      unsigned k=0;
      while(k<4 && digits[k] && i+k<b->count && (r[k].flags>>8)>=4096 &&
            (r[k].flags>>8)<4352) k++;
      if(k && digits[k-1]==176)
        for(unsigned q=0;q<k;q++) r[q].flags=(r[q].flags&255)|((8192u+digits[q])<<8);
    }
    unsigned part=r->flags>>8,code=0;
    if(valid && part>=4096+129 && part<=4096+152 && r->end-r->start==3 &&
       r->end<b->bytes.size && b->bytes.data[r->end]=='"' &&
       p.fractions[part-4096-129]==needed[part-4096-129] && needed[part-4096-129])
      code=part-4096;
    if(valid && (r->flags&PLOT_MARK) && j<p.count && r->end-r->start==3 &&
       p.result[j]>=129 && p.result[j]<=152) code=p.result[j];
    if(code && used<PLOT_MAX && values[code-129] && !memcmp(b->bytes.data+r->start,"\xef\xbf\xbd",3)) {
      const char *value=values[code-129];
      extra+=strlen(value)-3;
      edits[used++]=(dimension_edit){r->end,extra,value};
      if(r->flags&PLOT_MARK) j++;
      r->flags&=255;continue;
    }
    if(!(r->flags&PLOT_MARK)) continue;
    r->flags&=~PLOT_MARK;
    if(valid && j<p.count && p.result[j] && r->end-r->start==3) {
      char temp[256];
      if(p.result[j]==1) memcpy(b->bytes.data+r->start,"B/L",3);
      else if(exr_pdf_encode_scalar(p.result[j],temp)==3) memcpy(b->bytes.data+r->start,temp,3);
    }
    j++;
  }
  if(used) {
    size_t end=b->bytes.size;
    if(extra>32u*1024*1024-1-end) return exr_fail(e,EXR_LIMIT,"Dimension text exceeds snapshot limit");
    if(extra && !exr_grow((void **)&b->bytes.data,&b->bytes.capacity,end+extra+1,1))
      return exr_fail(e,EXR_MEMORY,"Dimension text allocation failed");
    for(size_t i=used;i>0;i--) {
      const dimension_edit *edit=edits+i-1;
      memmove(b->bytes.data+edit->end+edit->extra,b->bytes.data+edit->end,end-edit->end);
      size_t length=strlen(edit->value);
      memcpy(b->bytes.data+edit->end+edit->extra-length,edit->value,length);
      end=edit->end-3;
    }
    b->bytes.size+=extra;b->bytes.data[b->bytes.size]=0;
    for(size_t i=0;i<b->count;i++) {
      b->regions[i].start=dimension_offset(b->regions[i].start,edits,used);
      b->regions[i].end=dimension_offset(b->regions[i].end,edits,used);
    }
    for(size_t i=0;i<count;i++) if(ranges[i].start!=SIZE_MAX) {
      ranges[i].start=dimension_offset(ranges[i].start,edits,used);
      ranges[i].end=dimension_offset(ranges[i].end,edits,used);
    }
  }
  return EXR_OK;
}
