/* SPDX-License-Identifier: MIT */
#if !defined(_WIN32) && !defined(_POSIX_C_SOURCE)
#define _POSIX_C_SOURCE 200809L
#endif
/* JPEG decode paths on the exact payload bytes of one PDF page's images.
   Usage: exreader-jpeg-decode-probe file.pdf page rounds
   staged:   exr_image_decode, stb's own buffer then a full-size copy (the former render path).
   direct:   exr_jpeg_rgba_decode (the render path now); must be byte-identical to staged.
   fresh:    malloc, write and free one buffer of the output size: the new-page cost alone.
   wic_bgr:  Windows Imaging Component in its native 24bpp BGR (decode-only lower bound).
   wic_rgba: the same converted to 32bpp RGBA, with channel differences against direct.
   One JSON line per image with per-path medians; the path order rotates every round.
   A last line (Windows, two or more JPEGs) is the page: all direct decodes one after another
   versus one thread each, with outputs compared, plus the one-off cost of finding the images. */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include "../src/pdf_raster_internal.h"
#include "../src/graphics_internal.h"
#ifdef _WIN32
#define COBJMACROS
#include <windows.h>
#include <initguid.h>
#include <wincodec.h>
#endif

static double now_ms(void) {
#ifdef _WIN32
  LARGE_INTEGER t,frequency;QueryPerformanceCounter(&t);QueryPerformanceFrequency(&frequency);
  return (double)t.QuadPart*1000/(double)frequency.QuadPart;
#else
  struct timespec t;clock_gettime(CLOCK_MONOTONIC,&t);return (double)t.tv_sec*1000+t.tv_nsec/1e6;
#endif
}
static void check(exr_status status,const exr_error *error) {
  if(status!=EXR_OK) { fprintf(stderr,"%d: %s\n",status,error->message);exit(1); }
}
typedef struct { uint32_t ids[64];size_t count; } image_list;
static exr_status collect(void *context,exr_pdf_file *file,uint32_t id,exr_pdf_file *resource_file,uint32_t resources,const exr_pdf_paint_state *paint,exr_error *error) {
  image_list *list=context;uint32_t value;size_t i;
  (void)resources;(void)paint;
  if(resource_file!=file) return EXR_OK; /* inline images are not cached JPEG XObjects */
  if(exr_pdf_resolve(file,id,&value,error)!=EXR_OK) return error->code;
  for(i=0;i<list->count;i++) if(list->ids[i]==value) return EXR_OK;
  if(list->count<64) list->ids[list->count++]=value;
  return EXR_OK;
}
static int compare_ms(const void *a,const void *b) {
  double x=*(const double *)a,y=*(const double *)b;return x<y ? -1 : x>y;
}
static double median(double *values,unsigned count) {
  qsort(values,count,sizeof(*values),compare_ms);
  return count%2 ? values[count/2] : (values[count/2-1]+values[count/2])/2;
}

#ifdef _WIN32
static IWICImagingFactory *wic;
static unsigned char *wic_decode(const unsigned char *data,size_t size,const GUID *format,UINT bpp,UINT *width,UINT *height) {
  IWICStream *stream=NULL;IWICBitmapDecoder *decoder=NULL;IWICBitmapFrameDecode *frame=NULL;IWICBitmapSource *source=NULL;
  unsigned char *pixels=NULL;HRESULT hr=IWICImagingFactory_CreateStream(wic,&stream);
  if(SUCCEEDED(hr)) hr=IWICStream_InitializeFromMemory(stream,(BYTE *)data,(DWORD)size);
  if(SUCCEEDED(hr)) hr=IWICImagingFactory_CreateDecoderFromStream(wic,(IStream *)stream,NULL,WICDecodeMetadataCacheOnDemand,&decoder);
  if(SUCCEEDED(hr)) hr=IWICBitmapDecoder_GetFrame(decoder,0,&frame);
  if(SUCCEEDED(hr)) hr=WICConvertBitmapSource(format,(IWICBitmapSource *)frame,&source);
  if(SUCCEEDED(hr)) hr=IWICBitmapSource_GetSize(source,width,height);
  if(SUCCEEDED(hr)) {
    size_t bytes=(size_t)*width*bpp**height;
    pixels=malloc(bytes);
    hr=pixels ? IWICBitmapSource_CopyPixels(source,NULL,*width*bpp,(UINT)bytes,pixels) : E_OUTOFMEMORY;
  }
  if(source) IWICBitmapSource_Release(source);
  if(frame) IWICBitmapFrameDecode_Release(frame);
  if(decoder) IWICBitmapDecoder_Release(decoder);
  if(stream) IWICStream_Release(stream);
  if(FAILED(hr)) { free(pixels);return NULL; }
  return pixels;
}
/* The direct decoder keeps its allocation accounting and stb's failure reason per thread. */
typedef struct { const unsigned char *bytes;size_t size;exr_bitmap out;exr_status status; } decode_job;
static DWORD WINAPI decode_worker(LPVOID context) {
  decode_job *job=context;exr_error error={0};
  job->status=exr_jpeg_rgba_decode(job->bytes,job->size,NULL,&job->out,&error);
  return 0;
}
#endif

enum { STAGED,DIRECT,FRESH,WIC_BGR,WIC_RGBA,PATHS };
static const char *path_names[PATHS]={"staged","direct","fresh","wic_bgr","wic_rgba"};

int main(int argc,char **argv) {
  FILE *input;long length;unsigned char *data;unsigned rounds,round;size_t count,page,i;
  exr_pdf_file *file=NULL;exr_pdf_page_info *pages=NULL;exr_error error={0};image_list list={0};
  exr_viewport view;exr_buffer content={0};exr_pdf_draw_callbacks callbacks={0};
  struct { unsigned char *bytes;size_t size;uint32_t id; } jpegs[64];size_t jpeg_count=0;double discovery_ms;
  if(argc!=4 || !(page=(size_t)atoi(argv[2])) || !(rounds=(unsigned)atoi(argv[3]))) return 2;
  input=fopen(argv[1],"rb");if(!input || fseek(input,0,SEEK_END) || (length=ftell(input))<=0) return 2;
  rewind(input);data=malloc((size_t)length);if(!data || fread(data,1,(size_t)length,input)!=(size_t)length) return 2;fclose(input);
  check(exr_pdf_open(data,(size_t)length,&file,&error),&error);
  check(exr_pdf_pages(file,&pages,&count,&error),&error);exr_pdf_operation_end(file);
  if(page>count) return 2;
  check(exr_pdf_page_viewport(pages+page-1,1,&view,&error),&error);
  /* What a decode-ahead pass would add before painting: read the content and walk it for images. */
  discovery_ms=now_ms();
  check(exr_pdf_content(file,pages[page-1].contents,&content,&error),&error);
  callbacks.image=collect;
  check(exr_pdf_draw_ops(file,pages[page-1].resources,content.data,content.size,view.matrix,&callbacks,&list,NULL,&error),&error);
  discovery_ms=now_ms()-discovery_ms;
  free(content.data);
  for(i=0;i<list.count;i++) {
    const unsigned char *payload;size_t size;exr_pdf_stream_codec codec;uint32_t parameters;
    check(exr_pdf_image_payload(file,list.ids[i],&payload,&size,&codec,&parameters,&error),&error);
    if(codec!=EXR_PDF_STREAM_JPEG) continue;
    jpegs[jpeg_count].bytes=malloc(size);if(!jpegs[jpeg_count].bytes) return 1;
    memcpy(jpegs[jpeg_count].bytes,payload,size);jpegs[jpeg_count].size=size;jpegs[jpeg_count].id=list.ids[i];jpeg_count++;
  }
  exr_pdf_operation_end(file);
#ifdef _WIN32
  if(FAILED(CoInitializeEx(NULL,COINIT_MULTITHREADED)) ||
     FAILED(CoCreateInstance(&CLSID_WICImagingFactory,NULL,CLSCTX_INPROC_SERVER,&IID_IWICImagingFactory,(void **)&wic))) wic=NULL;
#endif
  for(i=0;i<jpeg_count;i++) {
    double *ms[PATHS];unsigned n[PATHS]={0},j;int identical=1,available[PATHS]={1,1,1,0,0};
    unsigned max_diff=0,alpha_ok=1;double sum_diff=0;size_t differing=0,over2=0;
    exr_bitmap reference={0};
    check(exr_jpeg_rgba_decode(jpegs[i].bytes,jpegs[i].size,NULL,&reference,&error),&error);
#ifdef _WIN32
    available[WIC_BGR]=available[WIC_RGBA]=wic!=NULL;
#endif
    for(j=0;j<PATHS;j++) if(!(ms[j]=calloc(rounds,sizeof(double)))) return 1;
    for(round=0;round<rounds;round++) for(j=0;j<PATHS;j++) {
      unsigned path=(j+round)%PATHS;double started;
      if(!available[path]) continue;
      if(path==STAGED || path==DIRECT) {
        exr_bitmap out={0};exr_status status;
        started=now_ms();
        status=path==STAGED ? exr_image_decode(jpegs[i].bytes,jpegs[i].size,&out,&error)
                            : exr_jpeg_rgba_decode(jpegs[i].bytes,jpegs[i].size,NULL,&out,&error);
        ms[path][n[path]++]=now_ms()-started;
        check(status,&error);
        if(out.width!=reference.width || out.height!=reference.height || out.stride!=reference.stride ||
           memcmp(out.pixels,reference.pixels,(size_t)out.stride*out.height)) identical=0;
        free(out.pixels);
      } else if(path==FRESH) {
        size_t bytes=(size_t)reference.stride*reference.height;unsigned char *buffer;
        started=now_ms();buffer=malloc(bytes);if(!buffer) return 1;memset(buffer,round&255,bytes);
        ms[path][n[path]++]=now_ms()-started; /* free stays outside, as a decoded bitmap is retained */
        free(buffer);
      }
#ifdef _WIN32
      else {
        UINT width=0,height=0;unsigned char *pixels;
        started=now_ms();
        pixels=wic_decode(jpegs[i].bytes,jpegs[i].size,path==WIC_BGR ? &GUID_WICPixelFormat24bppBGR : &GUID_WICPixelFormat32bppRGBA,
                          path==WIC_BGR ? 3 : 4,&width,&height);
        ms[path][n[path]++]=now_ms()-started;
        if(!pixels || width!=reference.width || height!=reference.height) { available[path]=0;free(pixels);continue; }
        if(path==WIC_RGBA && !round) {
          size_t p,pixels_count=(size_t)width*height;
          for(p=0;p<pixels_count;p++) {
            unsigned k,worst=0;
            for(k=0;k<3;k++) {
              int a=pixels[p*4+k],b=reference.pixels[p*4+k];unsigned d=(unsigned)(a>b ? a-b : b-a);
              sum_diff+=d;if(d>worst) worst=d;
            }
            if(pixels[p*4+3]!=255) alpha_ok=0;
            if(worst) differing++;
            if(worst>2) over2++;
            if(worst>max_diff) max_diff=worst;
          }
        }
        free(pixels);
      }
#endif
    }
    printf("{\"image\":%u,\"bytes\":%zu,\"width\":%u,\"height\":%u,\"rounds\":%u,\"staged_equals_direct\":%s",
           (unsigned)jpegs[i].id,jpegs[i].size,(unsigned)reference.width,(unsigned)reference.height,rounds,identical ? "true" : "false");
    for(j=0;j<PATHS;j++) {
      if(available[j] && n[j]) printf(",\"%s_ms\":%.4f",path_names[j],median(ms[j],n[j]));
      else printf(",\"%s_ms\":null",path_names[j]);
      free(ms[j]);
    }
    if(available[WIC_RGBA]) {
      size_t pixels_count=(size_t)reference.width*reference.height;
      printf(",\"wic_vs_direct\":{\"max_channel_diff\":%u,\"mean_channel_diff\":%.5f,\"pixels_differing\":%.5f,\"pixels_over_2\":%.5f,\"alpha_opaque\":%s}",
             max_diff,sum_diff/(3.0*pixels_count),(double)differing/pixels_count,(double)over2/pixels_count,alpha_ok ? "true" : "false");
    }
    printf("}\n");
    free(reference.pixels);
  }
#ifdef _WIN32
  if(jpeg_count>1) {
    double *serial=calloc(rounds,sizeof(double)),*concurrent=calloc(rounds,sizeof(double));
    exr_bitmap outs[64];decode_job jobs[64];HANDLE threads[64];SYSTEM_INFO system;int same=1;
    if(!serial || !concurrent) return 1;
    GetSystemInfo(&system);
    for(round=0;round<rounds;round++) {
      unsigned pass;
      memset(outs,0,sizeof(outs));memset(jobs,0,sizeof(jobs));
      for(pass=0;pass<2;pass++) {
        double started=now_ms();
        if((pass+round)%2==0) {
          for(i=0;i<jpeg_count;i++) check(exr_jpeg_rgba_decode(jpegs[i].bytes,jpegs[i].size,NULL,outs+i,&error),&error);
          serial[round]=now_ms()-started;
        } else {
          for(i=0;i<jpeg_count;i++) {
            jobs[i].bytes=jpegs[i].bytes;jobs[i].size=jpegs[i].size;
            if(!(threads[i]=CreateThread(NULL,0,decode_worker,jobs+i,0,NULL))) return 1;
          }
          WaitForMultipleObjects((DWORD)jpeg_count,threads,TRUE,INFINITE);
          concurrent[round]=now_ms()-started; /* thread start-up included */
          for(i=0;i<jpeg_count;i++) CloseHandle(threads[i]);
        }
      }
      for(i=0;i<jpeg_count;i++) {
        if(jobs[i].status!=EXR_OK || jobs[i].out.stride!=outs[i].stride || jobs[i].out.height!=outs[i].height ||
           memcmp(jobs[i].out.pixels,outs[i].pixels,(size_t)outs[i].stride*outs[i].height)) same=0;
        free(jobs[i].out.pixels);free(outs[i].pixels);
      }
    }
    printf("{\"page_images\":%zu,\"rounds\":%u,\"logical_processors\":%lu,\"discovery_ms\":%.4f,"
           "\"serial_ms\":%.4f,\"concurrent_ms\":%.4f,\"concurrent_identical\":%s}\n",
           jpeg_count,rounds,(unsigned long)system.dwNumberOfProcessors,discovery_ms,
           median(serial,rounds),median(concurrent,rounds),same ? "true" : "false");
    free(serial);free(concurrent);
  }
  if(wic) IWICImagingFactory_Release(wic);
  CoUninitialize();
#else
  (void)discovery_ms;
#endif
  for(i=0;i<jpeg_count;i++) free(jpegs[i].bytes);
  free(pages);exr_pdf_close(file);free(data);return jpeg_count ? 0 : 3;
}
