/* SPDX-License-Identifier: MIT */
#include "base_internal.h"
#include "pdf_jpx_internal.h"
#if defined(EXR_ENABLE_PDF_JPX) && EXR_ENABLE_PDF_JPX
#include <openjpeg.h>

#define JPX_PAYLOAD ((size_t)64*1024*1024)
#define JPX_MEMORY ((size_t)64*1024*1024)
static const unsigned char signature[12]={0,0,0,12,0x6a,0x50,0x20,0x20,13,10,0x87,10};
typedef struct {
  const unsigned char *data;
  size_t size,offset;
  const exr_control *control;
  int cancelled,invalid;
} jpx_input;
static int jpx_cancel(jpx_input *s) {
  if(s->control && s->control->cancelled && s->control->cancelled(s->control->context)) s->cancelled=1;
  return s->cancelled;
}
static OPJ_SIZE_T jpx_read(void *dst,OPJ_SIZE_T count,void *context) {
  jpx_input *s=(jpx_input *)context;
  size_t n;
  if(jpx_cancel(s) || s->offset==s->size) return (OPJ_SIZE_T)-1;
  n=s->size-s->offset;
  if(count<n) n=count;
  memcpy(dst,s->data+s->offset,n);s->offset+=n;
  return n;
}
static OPJ_OFF_T jpx_skip(OPJ_OFF_T count,void *context) {
  jpx_input *s=(jpx_input *)context;
  if(jpx_cancel(s)) return -1;
  if(count<0) {
    /* Avoid negating the minimum signed offset. */
    uint64_t n=(uint64_t)(-(count+1))+1;
    if(n>s->offset) { s->invalid=1;return -1; }
    s->offset-=(size_t)n;
  } else {
    if((uint64_t)count>s->size-s->offset) { s->invalid=1;return -1; }
    s->offset+=(size_t)count;
  }
  return count;
}
static OPJ_BOOL jpx_seek(OPJ_OFF_T offset,void *context) {
  jpx_input *s=(jpx_input *)context;
  if(jpx_cancel(s)) return OPJ_FALSE;
  if(offset<0 || (uint64_t)offset>s->size) { s->invalid=1;return OPJ_FALSE; }
  s->offset=(size_t)offset;return OPJ_TRUE;
}
static void jpx_message(const char *message,void *context) { (void)message;(void)context; }
static uint32_t jpx_u32(const unsigned char *p) {
  return (uint32_t)p[0]<<24|(uint32_t)p[1]<<16|(uint32_t)p[2]<<8|p[3];
}
static unsigned jpx_u16(const unsigned char *p) { return (unsigned)p[0]<<8|p[1]; }
typedef struct {
  unsigned color,bits,count,alpha_type,order[5];
} jpx_layout;
/* OpenJPEG's IGNORE_PCLR_CMAP_CDEF flag leaves the original planes intact.
   Accept a one-to-one colour mapping and one opacity plane for the image. */
static int jpx_cdef(const unsigned char *p,size_t size,jpx_layout *layout) {
  unsigned inputs=0,outputs=0,count;
  if(size<2 || layout->count) return 0;
  count=jpx_u16(p);
  if(size!=2+6*count) return 0;
  if(count!=2 && count!=4 && count!=5) return -1;
  for(unsigned k=0;k<count;k++) {
    const unsigned char *def=p+2+6*k;
    unsigned plane=jpx_u16(def),type=jpx_u16(def+2),association=jpx_u16(def+4),slot;
    if(plane>=count || (inputs&(1u<<plane))) return 0;
    if(type==0) {
      if(!association || association>=count) return -1;
      slot=association-1;
    } else {
      if((type!=1 && type!=2) || association!=0) return -1;
      slot=count-1;layout->alpha_type=type;
    }
    if(outputs&(1u<<slot)) return 0;
    inputs|=1u<<plane;outputs|=1u<<slot;layout->order[slot]=plane;
  }
  layout->count=count;
  return 1;
}
static int jpx_boxes(const unsigned char *p,size_t size,int indexed,int nested,jpx_layout *layout) {
  size_t at=0;
  while(at<size) {
    uint64_t length;
    uint32_t type;
    size_t header=8;
    if(size-at<8) return 0;
    length=jpx_u32(p+at);type=jpx_u32(p+at+4);
    if(length==1) {
      if(size-at<16) return 0;
      length=(uint64_t)jpx_u32(p+at+8)<<32|jpx_u32(p+at+12);header=16;
    } else if(!length) length=size-at;
    if(length<header || length>size-at) return 0;
    const unsigned char *body=p+at+header;
    size_t bytes=(size_t)length-header;
    if(type==0x63646566u) { /* cdef */
      if(!layout || !nested) return -1;
      int result=jpx_cdef(body,bytes,layout);
      if(result!=1) return result;
    }
    if(nested && layout && type==0x636f6c72u && !layout->color) { /* colr */
      if(bytes<3) return 0;
      layout->color=body[0]==1 && bytes==7 ? jpx_u32(body+3) : UINT32_MAX;
    }
    if(nested && layout && type==0x69686472u) { /* ihdr */
      if(bytes!=14) return 0;
      layout->bits=body[10]<128 ? body[10]+1u : 0;
    }
    if(!indexed && (type==0x70636c72u || type==0x636d6170u)) return -1;
    if(type==0x6a703268u) {
      int result;
      if(nested) return 0;
      result=jpx_boxes(body,bytes,indexed,1,layout);
      if(result!=1) return result;
    }
    at+=(size_t)length;
  }
  return 1;
}
exr_status exr_pdf_jpx_defaults(const void *data,size_t size,unsigned *components,unsigned *bits,
  const exr_control *control,exr_error *e) {
  jpx_layout layout={0};
  int result;
  if(!components || !bits || !data || !size) return exr_fail(e,EXR_ARGUMENT,"Invalid JPX metadata arguments");
  *components=*bits=0;
  if(exr_control_cancel(control,e)!=EXR_OK) return EXR_CANCELLED;
  if(size>JPX_PAYLOAD) return exr_fail(e,EXR_LIMIT,"JPX image exceeds decode budget");
  if(size<12 || memcmp(data,signature,12))
    return exr_fail(e,EXR_UNSUPPORTED,"Missing JP2 colour or precision metadata");
  result=jpx_boxes(data,size,0,0,&layout);
  if(result!=1) return exr_fail(e,result<0 ? EXR_UNSUPPORTED : EXR_FORMAT,"Invalid or unsupported JPX channel metadata");
  *components=layout.color==16 ? 3 : layout.color==17 ? 1 : 0;
  *bits=layout.bits;
  return EXR_OK;
}
exr_status exr_pdf_jpx_decode(const void *data,size_t size,unsigned width,
  unsigned height,unsigned components,unsigned bits,int indexed,const exr_pdf_jpx_alpha *alpha,
  const exr_control *control,unsigned char **samples,size_t *sample_size,exr_error *e) {
  jpx_layout layout={.order={0,1,2,3,4}};
  const unsigned char *bytes=(const unsigned char *)data;
  jpx_input input;
  opj_dparameters_t params;
  opj_codec_t *codec=NULL;
  opj_stream_t *stream=NULL;
  opj_image_t *image=NULL;
  unsigned char *packed=NULL;
  size_t pixels,row,total,planes,y,x;
  unsigned c,count=components+(alpha!=NULL),opacity=0;
  int jp2;
  exr_status status=EXR_FORMAT;
  if(samples) *samples=NULL;
  if(sample_size) *sample_size=0;
  if(!samples || !sample_size || !data || !size || !width || !height || !components ||
     (bits!=1 && bits!=2 && bits!=4 && bits!=8 && bits!=16))
    return exr_fail(e,EXR_ARGUMENT,"Invalid JPX decode arguments");
  if((status=exr_control_cancel(control,e))!=EXR_OK) return status;
  if(alpha) {
    if(indexed || (components!=1 && components!=3 && components!=4) || (alpha->mode!=1 && alpha->mode!=2))
      return exr_fail(e,EXR_UNSUPPORTED,"Unsupported JPX opacity layout");
    for(c=0;c<components;c++) if(!isfinite(alpha->matte[c]) || alpha->matte[c]<0 || alpha->matte[c]>1)
      return exr_fail(e,EXR_FORMAT,"Invalid JPX matte");
  }
  if(size>JPX_PAYLOAD || width>8192 || height>8192 || components>32 ||
     (size_t)width*height>16u*1024u*1024u)
    return exr_fail(e,EXR_LIMIT,"JPX image exceeds decode budget");
  pixels=(size_t)width*height;
  row=((size_t)width*components*bits+7)/8;
  total=row*height+(alpha ? pixels : 0);planes=pixels*count*sizeof(OPJ_INT32);
  if(total>JPX_PAYLOAD || planes>JPX_MEMORY-total)
    return exr_fail(e,EXR_LIMIT,"JPX component planes exceed decode budget");
  jp2=size>=12 && !memcmp(bytes,signature,12);
  if(!jp2 && !(size>=4 && bytes[0]==255 && bytes[1]==0x4f && bytes[2]==255 && bytes[3]==0x51))
    return exr_fail(e,EXR_FORMAT,"Invalid JPX stream signature");
  if(jp2) {
    int result=jpx_boxes(bytes,size,indexed,0,alpha ? &layout : NULL);
    if(result!=1) return exr_fail(e,result<0 ? EXR_UNSUPPORTED : EXR_FORMAT,"Invalid or unsupported JPX channel metadata");
    if(alpha && layout.count && (layout.count!=count || (layout.alpha_type==2 && alpha->mode!=2)))
      return exr_fail(e,EXR_FORMAT,"JPX channel definitions disagree with the image dictionary");
  }
  if(alpha) opacity=layout.order[components];
  memset(&input,0,sizeof(input));input.data=bytes;input.size=size;input.control=control;
  codec=opj_create_decompress(jp2 ? OPJ_CODEC_JP2 : OPJ_CODEC_J2K);
  stream=opj_stream_create(4096,OPJ_TRUE);
  if(!codec || !stream) { status=EXR_MEMORY;goto done; }
  opj_set_error_handler(codec,jpx_message,NULL);
  opj_set_warning_handler(codec,jpx_message,NULL);
  opj_set_info_handler(codec,jpx_message,NULL);
  opj_set_default_decoder_parameters(&params);
  params.flags|=OPJ_DPARAMETERS_IGNORE_PCLR_CMAP_CDEF_FLAG;
  /* Zero workers uses the calling thread. Stub builds already use this mode
     and intentionally return false from opj_codec_set_threads. */
  if(!opj_setup_decoder(codec,&params) || !opj_decoder_set_strict_mode(codec,OPJ_TRUE) ||
     (opj_has_thread_support() && !opj_codec_set_threads(codec,0))) { status=EXR_UNSUPPORTED;goto done; }
  opj_stream_set_user_data(stream,&input,NULL);
  opj_stream_set_user_data_length(stream,size);
  opj_stream_set_read_function(stream,jpx_read);
  opj_stream_set_skip_function(stream,jpx_skip);
  opj_stream_set_seek_function(stream,jpx_seek);
  status=EXR_FORMAT;
  if(!opj_read_header(stream,codec,&image)) goto done;
  if(!image || image->x0 || image->y0 || image->x1!=width || image->y1!=height || image->numcomps!=count) goto done;
  for(c=0;c<count;c++) {
    opj_image_comp_t *comp=&image->comps[c];
    if(comp->dx!=1 || comp->dy!=1 || comp->x0 || comp->y0 || comp->w!=width || comp->h!=height ||
       (alpha && c==opacity ? !comp->prec || comp->prec>16 : comp->prec!=bits) ||
       comp->sgnd || comp->alpha || comp->factor) {
      status=EXR_UNSUPPORTED;goto done;
    }
  }
  /* All component dimensions and allocation products are bounded before decode. */
  if(jpx_cancel(&input) || !opj_decode(codec,stream,image) || !opj_end_decompress(codec,stream) || input.invalid) goto done;
  packed=bits==8 ? malloc(total) : calloc(total,1);
  if(!packed) { status=EXR_MEMORY;goto done; }
  for(c=0;c<count;c++) if(!image->comps[c].data) goto done;
  for(y=0;y<height;y++) {
    size_t offset=y*width;
    if(jpx_cancel(&input)) goto done;
    if(alpha) {
      const opj_image_comp_t *mask=&image->comps[opacity];
      unsigned max_a=(1u<<mask->prec)-1,max_color=(1u<<bits)-1;
      size_t bit=y*row*8;
      for(x=0;x<width;x++) {
        unsigned a=(unsigned)mask->data[offset+x];
        if(a>max_a) goto done;
        packed[row*height+offset+x]=(unsigned char)((a*255+max_a/2)/max_a);
        for(c=0;c<components;c++) {
          unsigned value=(unsigned)image->comps[layout.order[c]].data[offset+x];
          if(value>max_color) goto done;
          /* Undo preblending in the original colour space, before ICC
             conversion, interpolation and the one compositing multiply. */
          if(alpha->mode==2 && a<max_a) {
            double straight=a ? (value*(double)max_a-alpha->matte[c]*max_color*(max_a-a))/a : 0;
            value=(unsigned)floor(fmax(0,fmin(max_color,straight))+.5);
          }
          if(bits==8) packed[y*row+x*components+c]=(unsigned char)value;
          else for(unsigned b=bits;b;b--,bit++) packed[bit>>3]|=(unsigned char)((value>>(b-1)&1)<<(7-(bit&7)));
        }
      }
    } else if(bits==8) {
      unsigned char *p=packed+y*row;
      for(x=0;x<width;x++) for(c=0;c<components;c++) {
        uint32_t value=(uint32_t)image->comps[c].data[offset+x];
        if(value>255u) goto done;
        *p++=(unsigned char)value;
      }
    } else {
      size_t bit=y*row*8;
      for(x=0;x<width;x++) for(c=0;c<components;c++) {
        uint32_t value=(uint32_t)image->comps[c].data[offset+x];
        unsigned b;
        if(value>=((uint32_t)1<<bits)) goto done;
        for(b=bits;b;b--,bit++) packed[bit>>3]|=(unsigned char)((value>>(b-1)&1)<<(7-(bit&7)));
      }
    }
  }
  *samples=packed;*sample_size=total;packed=NULL;status=EXR_OK;
done:
  free(packed);
  if(image) opj_image_destroy(image);
  if(stream) opj_stream_destroy(stream);
  if(codec) opj_destroy_codec(codec);
  if(input.cancelled) status=EXR_CANCELLED;
  if(status!=EXR_OK) return exr_fail(e,status,"JPX image decode failed");
  return EXR_OK;
}
#else
exr_status exr_pdf_jpx_defaults(const void *data,size_t size,unsigned *components,unsigned *bits,
  const exr_control *control,exr_error *e) {
  if(!components || !bits || !data || !size) return exr_fail(e,EXR_ARGUMENT,"Invalid JPX metadata arguments");
  *components=*bits=0;
  if(exr_control_cancel(control,e)!=EXR_OK) return EXR_CANCELLED;
  return exr_fail(e,EXR_UNSUPPORTED,"JPX image decoder is disabled");
}
exr_status exr_pdf_jpx_decode(const void *data,size_t size,unsigned width,
  unsigned height,unsigned components,unsigned bits,int indexed,const exr_pdf_jpx_alpha *alpha,
  const exr_control *control,unsigned char **samples,size_t *sample_size,exr_error *e) {
  exr_status status;
  (void)indexed;(void)alpha;
  if(samples) *samples=NULL;
  if(sample_size) *sample_size=0;
  if(!samples || !sample_size || !data || !size || !width || !height || !components ||
     (bits!=1 && bits!=2 && bits!=4 && bits!=8 && bits!=16))
    return exr_fail(e,EXR_ARGUMENT,"Invalid JPX decode arguments");
  if((status=exr_control_cancel(control,e))!=EXR_OK) return status;
  return exr_fail(e,EXR_UNSUPPORTED,"JPX image decoder is disabled");
}
#endif
