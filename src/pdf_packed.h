/* SPDX-License-Identifier: MIT */
#ifndef EXR_PDF_PACKED_H
#define EXR_PDF_PACKED_H
#include "miniz.h"

/* WebAssembly stores integers in little-endian order. Only immutable build
   data reach this decoder. Every direct engine and Worker owns its tables. */
typedef struct {
  unsigned char *dest;
  uint16_t n;
  uint8_t columns,width;
} exr_pdf_plane;

static int unpack_planes(const exr_pdf_plane *layout,size_t count,const unsigned char *packed,
                         size_t length,mz_ulong expected) {
  mz_ulong size=expected;
  unsigned char *data=malloc(size);
  if(!data) return 0;
  if(mz_uncompress(data,&size,packed,length)!=MZ_OK || size!=expected) {
    free(data);return 0;
  }
  const unsigned char *p=data;
  for(size_t k=0;k<count;k++) {
    unsigned n=layout[k].n,width=layout[k].width,cols=layout[k].columns;
    for(unsigned c=0;c<cols;c++,p+=n*width) {
      uint32_t value=0;
      for(unsigned i=0;i<n;i++) {
        for(unsigned j=0;j<width;j++) value+=(uint32_t)p[i+n*j]<<(8*j);
        memcpy(layout[k].dest+(i*cols+c)*width,&value,width);
      }
    }
  }
  free(data);return 1;
}
#endif
