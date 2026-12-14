/* SPDX-License-Identifier: MIT */
/* Compare the built-in display transform with the unmodified full
   LittleCMS pipeline, before raster quantization hides small differences. */
#include "../src/icc_internal.h"
#include <stdio.h>
#include <string.h>

#define CHECK(x) do { if(!(x)) { fprintf(stderr,"line %d: %s (%s)\n",__LINE__,#x,error.message);return 1; } } while(0)
int main(void) {
  exr_error error={0};
  exr_icc *full=NULL,*display=NULL;
  CHECK(exr_icc_default_cmyk(NULL,&full,&error)==EXR_OK && full);
  CHECK(exr_icc_default_cmyk_forward(NULL,&display,&error)==EXR_OK && display);
  /* Sweep every 16-bit input and its rounding boundary on each
     channel, permuting the others with distinct odd multipliers. */
  const unsigned step[4]={1,1543,32749,54371};
  for(unsigned pass=0;pass<5;pass++) {
    unsigned intent=pass<2 ? 1 : pass==2 ? 0 : pass-1;
    unsigned length=pass<2 ? 65536 : 256;
    for(unsigned i=0;i<length;i+=64) {
      double a[256],b[256],expected[192],actual[192],single[3];
      for(unsigned j=0;j<64;j++) for(unsigned k=0;k<4;k++) {
        unsigned v=((i+j)*step[k]+k*12345u)&65535u;
        a[4*j+k]=(v+(pass==1 ? .5 : 0))/65535.;
      }
      memcpy(b,a,sizeof(a));
      CHECK(exr_icc_rgb_intent(display,a,single,intent,&error)==EXR_OK);
      CHECK(exr_icc_rgb_batch(full,a,64,expected,intent,NULL,&error)==EXR_OK);
      CHECK(exr_icc_rgb_batch(display,b,64,actual,intent,NULL,&error)==EXR_OK);
      CHECK(!memcmp(actual,expected,sizeof(actual)));
      CHECK(!memcmp(single,expected,sizeof(single)));
      CHECK(!memcmp(a,b,sizeof(a)));
    }
  }
  exr_icc_free(display);
  exr_icc_free(full);
  return 0;
}
