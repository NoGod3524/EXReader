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
} plot_run;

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
    if(size%2) return EXR_OK;
    for(size_t i=0;i<size;i+=2) {
      unsigned cid=s[i]*256u+s[i+1];
      if(cid==65535) {
        if(p->used>=PLOT_SLOTS || p->count+p->used>=PLOT_MAX) return EXR_LIMIT;
        p->slots[p->used]=p->advance;
        p->prefix[p->used++]=p->previous;
        p->angle=i+2==size && p->previous==3;
      }
      if(cid!=3) p->advance++;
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
  } else if(p->figure && p->used) {
    if(!strcmp(op,"f*")) {
      p->last=plot_shape(p);
      if(p->last && p->last!=0x2220) {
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

static void plot_recover(text_builder *b,const exr_pdf_page_content *content,const exr_control *control) {
  plot_run p={0}; exr_error ignored={0};
  int valid=b->plots<=PLOT_MAX && content->size<=16*1024*1024 &&
    exr_pdf_syntax_ops(content->data,content->size,plot_op,&p,64,control,&ignored)==EXR_OK &&
    p.count==b->plots;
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
    if(!(r->flags&PLOT_MARK)) continue;
    r->flags&=~PLOT_MARK;
    if(valid && j<p.count && p.result[j] && r->end-r->start==3) {
      char temp[256];
      if(p.result[j]==1) memcpy(b->bytes.data+r->start,"B/L",3);
      else if(exr_pdf_encode_scalar(p.result[j],temp)==3) memcpy(b->bytes.data+r->start,temp,3);
    }
    j++;
  }
}
