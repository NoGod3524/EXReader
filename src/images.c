/* SPDX-License-Identifier: MIT */
#include "graphics_internal.h"
typedef union {
  size_t size;
#ifdef _MSC_VER
  /* MSVC's C headers omit max_align_t; preserve its 16-byte malloc alignment. */
  __declspec(align(16)) unsigned char alignment[16];
#else
  max_align_t alignment;
#endif
} allocation;
#ifdef _MSC_VER
#define IMAGE_TLS __declspec(thread)
#else
#define IMAGE_TLS _Thread_local
#endif
static IMAGE_TLS size_t working_bytes;
static IMAGE_TLS int allocation_limited;
static IMAGE_TLS int allocation_failed;
static void *image_allocate(size_t n) {
  allocation *p;
  if (n > 128 * 1024 * 1024 - working_bytes) {
    allocation_limited = 1;
    return NULL;
  }
  p = malloc(sizeof(*p) + n);
  if (!p) {
    allocation_failed = 1;
    return NULL;
  }
  p->size = n;
  working_bytes += n;
  return p + 1;
}
static void image_free(void *memory) {
  allocation *p;
  if (!memory)
    return;
  p = (allocation *)memory - 1;
  working_bytes -= p->size;
  free(p);
}
static void *image_reallocate(void *memory, size_t n) {
  allocation *p, *next;
  size_t old;
  if (!memory)
    return image_allocate(n);
  p = (allocation *)memory - 1;
  old = p->size;
  if (n > 128 * 1024 * 1024 - (working_bytes - old)) {
    allocation_limited = 1;
    return NULL;
  }
  next = realloc(p, sizeof(*p) + n);
  if (!next) {
    allocation_failed = 1;
    return NULL;
  }
  next->size = n;
  working_bytes = working_bytes - old + n;
  return next + 1;
}
#define STBI_MALLOC image_allocate
#define STBI_REALLOC image_reallocate
#define STBI_FREE image_free
#define STB_IMAGE_IMPLEMENTATION
#define STBI_ONLY_PNG
#define STBI_ONLY_JPEG
#define STBI_ONLY_BMP
#define STBI_ONLY_GIF
#define STBI_NO_STDIO
#define STBI_MAX_DIMENSIONS INT_MAX /* Dimensions are checked after reading the header. */
#include <stb_image.h>
/* Keep the real prefix as stb's rewind buffer. Its normal memory reader
   synthesizes zeroes at EOF, which can complete a split JPEG SOF marker. */
static int probe_read(void *context,char *buffer,int n) {
  (void)buffer;(void)n;*(int *)context=1;return 0;
}
static void probe_skip(void *context,int n) { (void)n;*(int *)context=1; }
static int probe_eof(void *context) { return *(int *)context; }
int exr_stb_info(const unsigned char *data,int size,int *w,int *h,int *short_read,int *components) {
  stbi__context s={0};
  int valid;
  *short_read=0;
  stbi__start_mem(&s,data,size);
  s.io=(stbi_io_callbacks){probe_read,probe_skip,probe_eof};
  s.io_user_data=short_read;s.read_from_callbacks=1;s.buflen=sizeof(s.buffer_start);
  valid=stbi__info_main(&s,w,h,NULL);
  /* stb's public JPEG info collapses four encoded planes to three. */
  if(components) *components=valid ? s.img_n : 0;
  return valid;
}
/* Remove the stb budget prefix in place so the caller owns a plain malloc
   pointer. The move overlaps and leaves no second full-size allocation. */
unsigned char *exr_image_take_pixels(unsigned char *pixels,size_t size) {
  allocation *p=(allocation *)pixels-1;
  if(p->size>working_bytes) { free(p);return NULL; }
  working_bytes-=p->size;
  if(size>p->size) { free(p);return NULL; }
  return memmove(p,pixels,size);
}
/* Baseline, interleaved 4:2:0 JPEGs can be previewed at 1/8 scale directly
   from block DC values. An MCU's four luma blocks become four output texels;
   its single Cb/Cr blocks supply the shared chroma for those texels. stb's
   marker scanner and Huffman tables are reused, but no component
   planes are allocated or reconstructed. */
typedef struct {
  size_t entropy_start;
  unsigned restart_interval;
  unsigned scan_order[3];
  uint32_t mcu_x,mcu_y;
} jpeg_preview_layout;
typedef struct {
  const unsigned char *p,*end;
  uint32_t buffer;
  unsigned bits;
} jpeg_preview_bits;
static int jpeg_preview_marker(const unsigned char *data,size_t size,size_t *at,unsigned *marker) {
  size_t p=*at;
  if(p>=size || data[p]!=0xff) return 0;
  while(p<size && data[p]==0xff) p++;
  if(p>=size || !data[p]) return 0;
  *marker=data[p++]; *at=p; return 1;
}
/* Return 1 for this preview format, 0 for unsupported sampling or scan
   layout and -1 for an invalid marker or table. */
static int jpeg_preview_header(const unsigned char *data,size_t size,uint32_t width,uint32_t height,
                               unsigned components,jpeg_preview_layout *layout) {
  size_t at=2; unsigned markers=0,have_sof=0;
  int dqt[4]={0},dc[4]={0},ac[4]={0};
  unsigned frame_id[3]={0},frame_tq[3]={0};
  memset(layout,0,sizeof(*layout));
  if(size<4 || data[0]!=0xff || data[1]!=0xd8) return -1;
  for(;;) {
    unsigned marker,sof;
    size_t len,payload,plen;
    if(++markers>4096 || !jpeg_preview_marker(data,size,&at,&marker)) return -1;
    if(marker==0xd9 || marker==0xd8 || marker==0x01 || (marker>=0xd0 && marker<=0xd7)) return -1;
    if(size-at<2) return -1;
    len=((size_t)data[at]<<8)|data[at+1];
    if(len<2 || len>size-at) return -1;
    payload=at+2; plen=len-2;
    if(marker==0xda) {
      unsigned ns,used=0,order[3];
      if(!have_sof || !plen) return -1;
      ns=data[payload];
      if(ns<1 || ns>4 || plen!=4u+2u*ns) return -1;
      if(ns!=components) return 0;
      for(unsigned j=0;j<ns;j++) {
        unsigned cs=data[payload+1+2*j],sel=data[payload+2+2*j];
        int found=-1;
        for(unsigned c=0;c<ns;c++) if(frame_id[c]==cs) { found=(int)c;break; }
        if(found<0 || (used&(1u<<found)) || (sel>>4)>3 || (sel&15)>3) return -1;
        if(!dqt[frame_tq[found]] || !dc[sel>>4] || !ac[sel&15]) return -1;
        used|=1u<<found; order[j]=(unsigned)found;
      }
      size_t tail=payload+1+2*ns;
      if(used!=(1u<<ns)-1 || data[tail]!=0 || data[tail+1]!=63 || data[tail+2]!=0) return -1;
      for(unsigned j=0;j<ns;j++) layout->scan_order[j]=order[j];
      layout->entropy_start=at+len;
      unsigned block=ns==1 ? 8 : 16;
      layout->mcu_x=(width+block-1)/block; layout->mcu_y=(height+block-1)/block;
      return 1;
    }
    sof=marker>=0xc0 && marker<=0xcf && marker!=0xc4 && marker!=0xc8 && marker!=0xcc;
    if(sof && marker!=0xc0) {
      if(!have_sof && (marker==0xc1 || marker==0xc2)) return 0;
      return -1;
    }
    if(marker==0xc0) {
      unsigned ids[3]={0};
      if(have_sof || plen!=6+3*components || data[payload]!=8) return -1;
      if((((uint32_t)data[payload+1]<<8)|data[payload+2])!=height ||
         (((uint32_t)data[payload+3]<<8)|data[payload+4])!=width ||
         data[payload+5]!=components) return -1;
      for(unsigned c=0;c<components;c++) {
        unsigned id=data[payload+6+3*c],samp=data[payload+7+3*c],tq=data[payload+8+3*c];
        unsigned hh=samp>>4,vv=samp&15;
        if(tq>3) return -1;
        if(c==0 && components==3 ? (hh!=2 || vv!=2) : (hh!=1 || vv!=1)) return 0;
        for(unsigned q=0;q<c;q++) if(ids[q]==id) return -1;
        ids[c]=frame_id[c]=id; frame_tq[c]=tq;
      }
      have_sof=1;
    } else if(marker==0xdb) {
      size_t q=0;
      if(!plen) return -1;
      while(q<plen) {
        unsigned spec;
        if(plen-q<65) return -1;
        spec=data[payload+q++];
        if((spec>>4)!=0 || (spec&15)>3) return -1;
        dqt[spec&15]=1;
        for(unsigned i=0;i<64;i++) if(!data[payload+q++]) return -1;
      }
    } else if(marker==0xc4) {
      size_t q=0;
      if(!plen) return -1;
      while(q<plen) {
        unsigned spec,n=0;
        if(plen-q<17) return -1;
        spec=data[payload+q++];
        if((spec>>4)>1 || (spec&15)>3) return -1;
        for(unsigned i=0;i<16;i++) {
          n+=data[payload+q++];
          if(n>256) return -1;
        }
        if(!n || plen-q<n) return -1;
        q+=n;
        if(spec>>4) ac[spec&15]=1; else dc[spec&15]=1;
      }
    } else if(marker==0xdd) {
      if(plen!=2) return -1;
      layout->restart_interval=((unsigned)data[payload]<<8)|data[payload+1];
    } else if((marker>=0xe0 && marker<=0xef) || marker==0xfe) {
      /* APPn/COM payloads are covered by the validated segment length. */
    } else return -1;
    at+=len;
  }
}
static int jpeg_preview_entropy_byte(jpeg_preview_bits *bits,unsigned *out) {
  unsigned b;
  if(bits->p>=bits->end) return 0;
  b=*bits->p++;
  if(b==0xff) {
    unsigned c;
    if(bits->p>=bits->end || (c=*bits->p++)!=0) return 0;
  }
  *out=b; return 1;
}
static int jpeg_preview_fill(jpeg_preview_bits *bits,unsigned need) {
  while(bits->bits<need) {
    unsigned byte;
    if(!jpeg_preview_entropy_byte(bits,&byte)) return 0;
    bits->buffer=(bits->buffer<<8)|byte;
    bits->bits+=8;
  }
  return 1;
}
static int jpeg_preview_get_bits(jpeg_preview_bits *bits,unsigned n,unsigned *out) {
  if(!n) { *out=0;return 1; }
  if(n>16 || !jpeg_preview_fill(bits,n)) return 0;
  bits->bits-=n;
  *out=(bits->buffer>>bits->bits)&((1u<<n)-1u);
  bits->buffer=bits->bits ? bits->buffer&((1u<<bits->bits)-1u) : 0;
  return 1;
}
static int jpeg_preview_huffman(jpeg_preview_bits *bits,const stbi__huffman *table,unsigned *symbol) {
  unsigned code=0;
  for(unsigned len=1;len<=16;len++) {
    unsigned bit;
    if(!jpeg_preview_get_bits(bits,1,&bit)) return 0;
    code=(code<<1)|bit;
    if((code<<(16-len))<table->maxcode[len]) {
      int index=(int)code+table->delta[len];
      if(index<0 || index>=256 || table->size[index]!=len) return 0;
      *symbol=table->values[index]; return 1;
    }
  }
  return 0;
}
static int jpeg_preview_read_marker(jpeg_preview_bits *bits,unsigned *marker) {
  if(bits->p>=bits->end || *bits->p!=0xff) return 0;
  while(bits->p<bits->end && *bits->p==0xff) bits->p++;
  if(bits->p>=bits->end || !(*marker=*bits->p++)) return 0;
  return 1;
}
/* Validate the complete entropy syntax without writing any planes. This keeps
   stb's permissive zero-padding at EOF from turning truncation into pixels. */
static int jpeg_preview_block(jpeg_preview_bits *bits,const stbi__jpeg *jpeg,
                                       unsigned component,int dc_pred[3]) {
  const stbi__huffman *hdc=&jpeg->huff_dc[jpeg->img_comp[component].hd];
  const stbi__huffman *hac=&jpeg->huff_ac[jpeg->img_comp[component].ha];
  unsigned t,rs;
  int diff=0,dc;
  if(!jpeg_preview_huffman(bits,hdc,&t) || t>11) return 0;
  if(t) {
    unsigned raw;
    if(!jpeg_preview_get_bits(bits,t,&raw)) return 0;
    diff=(int)raw;
    if(raw<(1u<<(t-1))) diff-=(1<<t)-1;
  }
  if(!stbi__addints_valid(dc_pred[component],diff)) return 0;
  dc=dc_pred[component]+diff; dc_pred[component]=dc;
  if(!stbi__mul2shorts_valid(dc,jpeg->dequant[jpeg->img_comp[component].tq][0])) return 0;
  for(int k=1;k<64;) {
    unsigned r,s;
    if(!jpeg_preview_huffman(bits,hac,&rs)) return 0;
    r=rs>>4; s=rs&15;
    if(!s) {
      if(rs==0x00) return 1;
      if(rs!=0xf0 || k+16>64) return 0;
      k+=16; continue;
    }
    if(s>10 || k+(int)r>=64) return 0;
    k+=(int)r;
    { unsigned magnitude; if(!jpeg_preview_get_bits(bits,s,&magnitude)) return 0; }
    k++;
  }
  return 1;
}
static unsigned char jpeg_preview_dc_sample(int dc) {
  int level=(int)dc+4,value;
  if(level>=0) value=level/8+128;
  else value=-((-level+7)/8)+128;
  if(value<0) return 0;
  if(value>255) return 255;
  return (unsigned char)value;
}
#if defined(STBI_SSE2)
/* An all-zero AC plane reconstructs a constant block. The column pass
   saturates only outside the output range. The row pass rounds DC/8
   before applying the level shift and the unsigned byte clamp. */
static void jpeg_idct_flat(stbi_uc *out,int stride,short block[64]) {
  __m128i ac=_mm_srli_si128(_mm_loadu_si128((const __m128i *)block),2);
  for(int i=8;i<64;i+=8) ac=_mm_or_si128(ac,_mm_loadu_si128((const __m128i *)(block+i)));
  if(_mm_movemask_epi8(_mm_cmpeq_epi8(ac,_mm_setzero_si128()))!=65535) {
    stbi__idct_simd(out,stride,block);
    return;
  }
  unsigned char sample=jpeg_preview_dc_sample(block[0]);
  for(int y=0;y<8;y++) memset(out+y*stride,sample,8);
}
#endif
static void jpeg_setup_planes(stbi__jpeg *jpeg) {
  stbi__setup_jpeg(jpeg);
#if defined(STBI_SSE2)
  if(jpeg->idct_block_kernel==stbi__idct_simd) jpeg->idct_block_kernel=jpeg_idct_flat;
#endif
}
exr_status exr_pdf_jpeg_dc_preview(const void *data,size_t size,uint32_t width,uint32_t height,unsigned components,
                                   exr_jpeg_transform transform,const exr_control *control,unsigned char **samples,exr_error *e) {
  jpeg_preview_layout layout;
  stbi__context context={0};
  unsigned marker,rst=0;
  int pred[3]={0};
  unsigned char *output=NULL;
  exr_status status=EXR_FORMAT;
  if(samples) *samples=NULL;
  if(!data || !size || !width || !height || !samples)
    return exr_fail(e,EXR_ARGUMENT,"Invalid JPEG preview input/output");
  if(size>(size_t)32*1024*1024 || width>16384 || height>16384)
    return exr_fail(e,EXR_LIMIT,"JPEG preview exceeds decoder limits");
  if(exr_control_cancel(control,e)!=EXR_OK) return EXR_CANCELLED;
  if(components!=1 && components!=3) return exr_fail(e,EXR_ARGUMENT,"Invalid JPEG preview components");
  int header=jpeg_preview_header(data,size,width,height,components,&layout);
  if(header!=1) return exr_fail(e,header ? EXR_FORMAT : EXR_LIMIT,"Expected a baseline gray or 4:2:0 JPEG");
  const uint32_t rw=(width+7)/8,rh=(height+7)/8;
  const size_t bytes=(size_t)rw*rh*components;
  stbi__jpeg *jpeg=calloc(1,sizeof(*jpeg));
  if(!jpeg) return exr_fail(e,EXR_MEMORY,"JPEG preview state allocation failed");
  exr_image_budget_reset();
  stbi__start_mem(&context,data,(int)size);
  jpeg->s=&context; stbi__setup_jpeg(jpeg);
  if(!stbi__decode_jpeg_header(jpeg,STBI__SCAN_header) || jpeg->progressive ||
     context.img_x!=width || context.img_y!=height || (unsigned)context.img_n!=components) goto done;
  while((marker=stbi__get_marker(jpeg))!=0xda) {
    if(marker==STBI__MARKER_none || !stbi__process_marker(jpeg,marker)) goto done;
  }
  if(!stbi__process_scan_header(jpeg) || (unsigned)jpeg->scan_n!=components ||
     context.img_buffer!=context.img_buffer_original+layout.entropy_start) goto done;
  for(unsigned k=0;k<components;k++) if((unsigned)jpeg->order[k]!=layout.scan_order[k]) goto done;
  output=image_allocate(bytes);
  if(!output) { status=allocation_limited ? EXR_LIMIT : EXR_MEMORY;goto done; }
  jpeg_preview_bits bits={(const unsigned char *)data+layout.entropy_start,(const unsigned char *)data+size,0,0};
  const unsigned total=layout.mcu_x*layout.mcu_y;
  for(unsigned mcu=0;mcu<total;mcu++) {
    unsigned char y[4],cb[4],cr[4],rgba[16];
    if(!(mcu&63) && exr_control_cancel(control,e)!=EXR_OK) { status=EXR_CANCELLED;goto done; }
    for(unsigned k=0;k<components;k++) {
      unsigned c=layout.scan_order[k],blocks=c || components==1 ? 1 : 4;
      for(unsigned b=0;b<blocks;b++) {
        if(!jpeg_preview_block(&bits,jpeg,c,pred)) goto done;
        unsigned char sample=jpeg_preview_dc_sample(pred[c]*jpeg->dequant[jpeg->img_comp[c].tq][0]);
        if(c) memset(c==1 ? cb : cr,sample,4);
        else y[b]=sample;
      }
    }
    int rgb=transform==EXR_JPEG_DIRECT;
    if(components==1) output[mcu]=y[0];
    else if(!rgb) jpeg->YCbCr_to_RGB_kernel(rgba,y,cb,cr,4,4);
    for(unsigned i=0;components==3 && i<4;i++) {
      unsigned x=2*(mcu%layout.mcu_x)+(i&1),row=2*(mcu/layout.mcu_x)+(i>>1);
      if(x>=rw || row>=rh) continue;
      unsigned char *dst=output+((size_t)row*rw+x)*3;
      if(rgb) { dst[0]=y[i];dst[1]=cb[i];dst[2]=cr[i]; }
      else memcpy(dst,rgba+4*i,3);
    }
    if(mcu+1==total || (layout.restart_interval && (mcu+1)%layout.restart_interval==0)) {
      if(!jpeg_preview_read_marker(&bits,&marker)) goto done;
      if(mcu+1==total) { if(marker!=0xd9 || bits.p!=bits.end) goto done; }
      else if(marker!=0xd0+(rst++&7)) goto done;
      bits.bits=bits.buffer=0;
      memset(pred,0,sizeof(pred));
    }
  }
  *samples=exr_image_take_pixels(output,bytes); output=NULL;
  status=*samples ? EXR_OK : EXR_LIMIT;
done:
  image_free(output); free(jpeg);
  return exr_fail(e,status,status==EXR_OK ? "" : "JPEG coefficient preview failed");
}
/* Reuse the pinned stb entropy/IDCT and row resamplers. Its public JPEG loader
   converts CMYK to RGB too early for PDF Decode, color keys and ICCBased.
   Row reconstruction follows stb_image's load_jpeg_image (dual MIT/public domain). */
exr_status exr_pdf_jpeg_decode(const void *data,size_t size,unsigned components,exr_jpeg_transform transform,
                              const exr_control *control,exr_bitmap *out,exr_error *e) {
  stbi__context context; stbi__jpeg *jpeg=NULL; stbi__resample rows[4];
  unsigned char *planes[4]; uint32_t width,height,y,x; unsigned k;
  exr_status status;
  memset(out,0,sizeof(*out));
  status=exr_image_dimensions(data,size,&width,&height,e); if(status!=EXR_OK) return status;
  if(exr_control_cancel(control,e)!=EXR_OK) return EXR_CANCELLED;
  jpeg=calloc(1,sizeof(*jpeg)); if(!jpeg) return exr_fail(e,EXR_MEMORY,"JPEG component state allocation failed");
  stbi__start_mem(&context,data,(int)size); context.img_n=0; jpeg->s=&context; jpeg_setup_planes(jpeg);
  status=EXR_FORMAT;
  if(!stbi__decode_jpeg_image(jpeg)) goto done;
  if((components!=3 && components!=4) || context.img_n!=(int)components ||
     context.img_x!=width || context.img_y!=height ||
     (components==4 && jpeg->app14_color_transform!=-1 &&
      jpeg->app14_color_transform!=0 && jpeg->app14_color_transform!=2)) goto done;
  if(transform==EXR_JPEG_AUTO)
    transform=jpeg->rgb==3 || (jpeg->app14_color_transform==0 && !jpeg->jfif) ? EXR_JPEG_DIRECT : EXR_JPEG_YCC;
  if(exr_control_cancel(control,e)!=EXR_OK) { status=EXR_CANCELLED; goto done; }
  /* Progressive scans have completed IDCT. Their coefficient planes no
     longer participate in upsampling, so release them before allocating
     RGBA. Clear the owners for stb's normal cleanup on every exit. */
  for(k=0;k<components;k++) {
    image_free(jpeg->img_comp[k].raw_coeff);
    jpeg->img_comp[k].raw_coeff=NULL; jpeg->img_comp[k].coeff=NULL;
  }
  for(k=0;k<components;k++) {
    stbi__resample *r=&rows[k];
    jpeg->img_comp[k].linebuf=image_allocate((size_t)width+3);
    if(!jpeg->img_comp[k].linebuf) goto done;
    r->hs=jpeg->img_h_max/jpeg->img_comp[k].h; r->vs=jpeg->img_v_max/jpeg->img_comp[k].v;
    r->ystep=r->vs/2; r->w_lores=((int)width+r->hs-1)/r->hs; r->ypos=0;
    r->line0=r->line1=jpeg->img_comp[k].data;
    if(r->hs==1 && r->vs==1) r->resample=resample_row_1;
    else if(r->hs==1 && r->vs==2) r->resample=stbi__resample_row_v_2;
    else if(r->hs==2 && r->vs==1) r->resample=stbi__resample_row_h_2;
    else if(r->hs==2 && r->vs==2) r->resample=jpeg->resample_row_hv_2_kernel;
    else r->resample=stbi__resample_row_generic;
  }
  if((size_t)width*height*4>128*1024*1024-working_bytes) { status=EXR_LIMIT;goto done; }
  out->pixels=malloc((size_t)width*height*4);
  if(!out->pixels) { status=EXR_MEMORY; goto done; }
  /* A full-resolution first plane needs no interpolation. Store its rows
     in the untouched tail of the result and drop the padded IDCT plane
     before writing RGBA. For h remaining rows, input starts 3*h rows of
     width bytes ahead of output. Only the final row can overlap. */
  if(rows[0].hs==1 && rows[0].vs==1) {
    unsigned char *tail=out->pixels+(size_t)width*height*3;
    for(y=0;y<height;y++)
      memcpy(tail+(size_t)y*width,jpeg->img_comp[0].data+(size_t)y*jpeg->img_comp[0].w2,width);
    image_free(jpeg->img_comp[0].raw_data);
    jpeg->img_comp[0].raw_data=NULL; jpeg->img_comp[0].data=NULL;
    jpeg->img_comp[0].w2=(int)width;
    rows[0].line0=rows[0].line1=tail;
  }
  for(y=0;y<height;y++) {
    unsigned char *p=out->pixels+(size_t)y*width*4;
    if(!(y&63) && exr_control_cancel(control,e)!=EXR_OK) { status=EXR_CANCELLED; goto done; }
    for(k=0;k<components;k++) {
      stbi__resample *r=&rows[k]; int bottom=r->ystep>=r->vs/2;
      planes[k]=r->resample(jpeg->img_comp[k].linebuf,bottom ? r->line1 : r->line0,
                            bottom ? r->line0 : r->line1,r->w_lores,r->hs);
      if(++r->ystep>=r->vs) {
        r->ystep=0; r->line0=r->line1;
        if(++r->ypos<jpeg->img_comp[k].y) r->line1+=jpeg->img_comp[k].w2;
      }
    }
    if(y+1==height && !jpeg->img_comp[0].raw_data)
      planes[0]=memcpy(jpeg->img_comp[0].linebuf,planes[0],width);
    if(components==3) {
      if(transform==EXR_JPEG_DIRECT) {
        for(x=0;x<width;x++) {
          for(k=0;k<3;k++) p[x*4+k]=planes[k][x];
          p[x*4+3]=255;
        }
      } else jpeg->YCbCr_to_RGB_kernel(p,planes[0],planes[1],planes[2],(int)width,4);
    } else if(transform==EXR_JPEG_YCC) {
      jpeg->YCbCr_to_RGB_kernel(p,planes[0],planes[1],planes[2],(int)width,4);
      for(x=0;x<width;x++) { for(k=0;k<3;k++) p[x*4+k]=(unsigned char)(255-p[x*4+k]); p[x*4+3]=planes[3][x]; }
    } else for(x=0;x<width;x++) for(k=0;k<4;k++) p[x*4+k]=planes[k][x];
  }
  out->width=width; out->height=height; out->stride=width*4; out->channels=4; status=EXR_OK;
done:
  stbi__cleanup_jpeg(jpeg); free(jpeg);
  if(status!=EXR_OK) {
    free(out->pixels); memset(out,0,sizeof(*out));
    if(status!=EXR_CANCELLED) status=allocation_limited ? EXR_LIMIT : allocation_failed ? EXR_MEMORY : status;
    return exr_fail(e,status,components==4 ? "Four-component JPEG decoding failed" : "RGB JPEG decoding failed");
  }
  return exr_fail(e,EXR_OK,"");
}
#if defined(STBI_SSE2)
/* Sum four or eight RGBA pixels in 16-bit lanes. A complete output box
   adds at most 8 * 8 * 255 per lane, so adding rows as uint64_t cannot
   carry into another channel. */
static uint64_t jpeg_box_sum(const unsigned char *p,unsigned step) {
  const __m128i zero=_mm_setzero_si128();
  __m128i v=_mm_loadu_si128((const __m128i *)p);
  __m128i sum=_mm_add_epi16(_mm_unpacklo_epi8(v,zero),_mm_unpackhi_epi8(v,zero));
  if(step==8) {
    v=_mm_loadu_si128((const __m128i *)(p+16));
    sum=_mm_add_epi16(sum,_mm_add_epi16(_mm_unpacklo_epi8(v,zero),_mm_unpackhi_epi8(v,zero)));
  }
  sum=_mm_add_epi16(sum,_mm_srli_si128(sum,8));
  uint64_t lanes;
  _mm_storel_epi64((__m128i *)&lanes,sum);
  return lanes;
}
#endif
/* PDF display-only box reduction. The caller has already enforced PDF display
   admission limits. stb still stages full component planes inside the existing
   128 MiB image allocation budget, but reconstruction and averaging are row-wise
   and no full-size RGBA buffer is allocated. */
exr_status exr_pdf_jpeg_reduce_rgb(const void *data,size_t size,uint32_t width,uint32_t height,
                                  unsigned step,exr_jpeg_transform transform,const exr_control *control,unsigned char **samples,
                                  uint32_t *out_width,uint32_t *out_height,exr_error *e) {
  stbi__context context; stbi__jpeg *jpeg=NULL; stbi__resample rows[3];
  unsigned char *output=NULL,*rgba=NULL; uint64_t *sums=NULL;
  uint32_t rw,rh,ry=0,x,y; unsigned k,sy=0;
  size_t bytes=0; exr_status status;
  int info_w=0,info_h=0,short_read=0,info_components=0;
  if(samples) *samples=NULL;
  if(out_width) *out_width=0;
  if(out_height) *out_height=0;
  if(!data || !size || !width || !height || !step || !samples || !out_width || !out_height)
    return exr_fail(e,EXR_ARGUMENT,"Invalid reduced JPEG input/output");
  if(size>(size_t)32*1024*1024) return exr_fail(e,EXR_LIMIT,"Encoded image exceeds 32 MiB");
  if(width>16384 || height>16384 || width>(size_t)64*1024*1024/height || step>16384)
    return exr_fail(e,EXR_LIMIT,"JPEG dimensions exceed decoder limits");
  {
    uint64_t rw64=((uint64_t)width+step-1)/step;
    uint64_t rh64=((uint64_t)height+step-1)/step;
    if(!rw64 || !rh64 || rw64*rh64>(uint64_t)2048*2048 || rw64*rh64*3>(uint64_t)SIZE_MAX)
      return exr_fail(e,EXR_LIMIT,"Reduced JPEG exceeds display reduction limits");
    rw=(uint32_t)rw64; rh=(uint32_t)rh64;
  }
  exr_image_budget_reset();
  if(!exr_stb_info((const unsigned char *)data,(int)size,&info_w,&info_h,&short_read,&info_components) ||
     short_read || info_w!=(int)width || info_h!=(int)height || info_components!=3)
    return exr_fail(e,EXR_FORMAT,"Invalid RGB JPEG header");
  if(exr_control_cancel(control,e)!=EXR_OK) return EXR_CANCELLED;
  jpeg=calloc(1,sizeof(*jpeg));
  if(!jpeg) return exr_fail(e,EXR_MEMORY,"JPEG component state allocation failed");
  stbi__start_mem(&context,data,(int)size); context.img_n=0; jpeg->s=&context; jpeg_setup_planes(jpeg);
  status=EXR_FORMAT;
  if(!stbi__decode_jpeg_image(jpeg)) goto done;
  if(context.img_n!=3 || context.img_x!=width || context.img_y!=height) goto done;
  if(exr_control_cancel(control,e)!=EXR_OK) { status=EXR_CANCELLED; goto done; }
  for(k=0;k<3;k++) {
    image_free(jpeg->img_comp[k].raw_coeff);
    jpeg->img_comp[k].raw_coeff=NULL; jpeg->img_comp[k].coeff=NULL;
  }
  for(k=0;k<3;k++) {
    stbi__resample *r=&rows[k];
    jpeg->img_comp[k].linebuf=image_allocate((size_t)width+3);
    if(!jpeg->img_comp[k].linebuf) goto done;
    r->hs=jpeg->img_h_max/jpeg->img_comp[k].h; r->vs=jpeg->img_v_max/jpeg->img_comp[k].v;
    r->ystep=r->vs/2; r->w_lores=((int)width+r->hs-1)/r->hs; r->ypos=0;
    r->line0=r->line1=jpeg->img_comp[k].data;
    if(r->hs==1 && r->vs==1) r->resample=resample_row_1;
    else if(r->hs==1 && r->vs==2) r->resample=stbi__resample_row_v_2;
    else if(r->hs==2 && r->vs==1) r->resample=stbi__resample_row_h_2;
    else if(r->hs==2 && r->vs==2) r->resample=jpeg->resample_row_hv_2_kernel;
    else r->resample=stbi__resample_row_generic;
  }
  bytes=(size_t)rw*rh*3;
  output=image_allocate(bytes);
  if(!output) goto done;
  sums=image_allocate((size_t)rw*3*sizeof(*sums));
  rgba=image_allocate((size_t)width*4);
  if(!sums || !rgba) { status=EXR_MEMORY; goto done; }
  for(y=0;y<height;y++) {
    unsigned char *planes[3]; uint32_t rx=0; uint64_t edge=step;
    if(!(y&63) && exr_control_cancel(control,e)!=EXR_OK) { status=EXR_CANCELLED; goto done; }
    if(sy==0) memset(sums,0,(size_t)rw*3*sizeof(*sums));
    for(k=0;k<3;k++) {
      stbi__resample *r=&rows[k]; int bottom=r->ystep>=r->vs/2;
      planes[k]=r->resample(jpeg->img_comp[k].linebuf,bottom ? r->line1 : r->line0,
                            bottom ? r->line0 : r->line1,r->w_lores,r->hs);
      if(++r->ystep>=r->vs) {
        r->ystep=0; r->line0=r->line1;
        if(++r->ypos<jpeg->img_comp[k].y) r->line1+=jpeg->img_comp[k].w2;
      }
    }
    if(transform==EXR_JPEG_DIRECT) {
      for(x=0;x<width;x++) {
        rgba[x*4]=planes[0][x]; rgba[x*4+1]=planes[1][x];
        rgba[x*4+2]=planes[2][x]; rgba[x*4+3]=255;
      }
    } else jpeg->YCbCr_to_RGB_kernel(rgba,planes[0],planes[1],planes[2],(int)width,4);
#if defined(STBI_SSE2)
    if(step==4 || step==8) {
      for(x=0;x+step<=width;x+=step) sums[rx++]+=jpeg_box_sum(rgba+4*x,step);
      for(;x<width;x++) {
        const unsigned char *p=rgba+4*x;
        sums[rx]+=p[0]|((uint64_t)p[1]<<16)|((uint64_t)p[2]<<32);
      }
    } else
#endif
    for(x=0;x<width;x++) {
      uint64_t *s=sums+(size_t)rx*3; unsigned char *p=rgba+(size_t)x*4;
      s[0]+=p[0]; s[1]+=p[1]; s[2]+=p[2];
      if((uint64_t)x+1==edge) { rx++; edge+=(uint64_t)step; }
    }
    sy++;
    if(sy==step || y+1==height) {
      uint32_t ox;
      for(ox=0;ox<rw;ox++) {
        uint32_t sx=ox*step;
        uint32_t nx=width-sx<step ? width-sx : step;
        uint64_t area=(uint64_t)nx*sy;
        uint64_t *s=sums+(size_t)ox*3;
        unsigned char *dst=output+((size_t)ry*rw+ox)*3;
#if defined(STBI_SSE2)
        if(step==4 || step==8) {
          uint64_t lanes=sums[ox];
          unsigned count=nx*sy;
          for(k=0;k<3;k++) {
            unsigned channel=(unsigned)(lanes>>(16*k))&65535;
            dst[k]=(unsigned char)((channel+count/2)/count);
          }
          continue;
        }
#endif
        dst[0]=(unsigned char)((s[0]+area/2)/area);
        dst[1]=(unsigned char)((s[1]+area/2)/area);
        dst[2]=(unsigned char)((s[2]+area/2)/area);
      }
      ry++; sy=0;
    }
  }
  if(ry!=rh) goto done;
  status=EXR_OK;
done:
  stbi__cleanup_jpeg(jpeg); free(jpeg);
  image_free(sums); image_free(rgba);
  if(status==EXR_OK) {
    unsigned char *owned=exr_image_take_pixels(output,bytes);
    output=NULL;
    if(!owned) status=EXR_LIMIT;
    else { *samples=owned; *out_width=rw; *out_height=rh; }
  }
  if(output) image_free(output);
  if(status!=EXR_OK) {
    if(status!=EXR_CANCELLED) status=allocation_limited ? EXR_LIMIT : allocation_failed ? EXR_MEMORY : status;
    return exr_fail(e,status,"Reduced RGB JPEG decoding failed");
  }
  return exr_fail(e,EXR_OK,"");
}
void exr_image_budget_reset(void) { allocation_limited=allocation_failed=0; }
exr_status exr_image_budget_status(exr_status status,exr_error *e) {
  if(status==EXR_FORMAT && allocation_limited) return exr_fail(e,EXR_LIMIT,"Image decoding exceeds the working budget");
  if(status==EXR_FORMAT && allocation_failed) return exr_fail(e,EXR_MEMORY,"Image decoding allocation failed");
  return status;
}
exr_status exr_image_dimensions(const void *data,size_t n,uint32_t *width,uint32_t *height,exr_error *e) {
  uint32_t w=0,h=0; exr_status status;
  if(width) *width=0;
  if(height) *height=0;
  if(!width || !height) return exr_fail(e,EXR_ARGUMENT,"Invalid image header input/output");
  status=exr_image_page_dimensions(data,n,0,&w,&h,e);
  if(status!=EXR_OK) return status;
  *width=w; *height=h; return exr_fail(e,EXR_OK,"");
}
exr_status exr_image_decode(const void *data, size_t n, exr_bitmap *out, exr_error *e) {
  return exr_image_decode_page_control(data,n,0,NULL,out,e);
}
