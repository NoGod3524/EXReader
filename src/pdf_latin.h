/* SPDX-License-Identifier: MIT */
#ifndef EXR_PDF_LATIN_H
#define EXR_PDF_LATIN_H

#include <stdint.h>
#include <ft2build.h>
#include FT_FREETYPE_H

/* A subset may retain the source GID order even after its character map
   and glyph names are stripped. Include the unencoded composite parts. */
enum { PDF_LATIN_LIMIT=256, PDF_LATIN_SKIP=0x8000 };
typedef struct { uint16_t first; uint8_t count,text; } pdf_latin_bucket;
#include "pdf_latin_data.h"

static inline uint64_t pdf_outline_key(const FT_Outline *o) {
  uint64_t h=(unsigned)o->n_contours;
  for(int i=0;i<o->n_points;i++) {
    h=h*65599+(uint32_t)o->points[i].x;
    h=h*65599+(uint32_t)o->points[i].y;
    h=h*5+FT_CURVE_TAG(o->tags[i]);
  }
  return h;
}
static inline uint64_t pdf_latin_key(const FT_Outline *o,FT_Pos advance) {
  uint64_t h=pdf_outline_key(o);
  for(int i=0;i<o->n_contours;i++) h=h*65599+(unsigned)o->contours[i];
  return h*65599+(uint32_t)advance;
}

/* A given outline may represent both a Latin letter and a non-Latin
   lookalike. Walk from each end to obtain the least and greatest feasible
   source GID per glyph. Only a forced choice can produce text. A missing
   shape or a reordering invalidates the entire ordering constraint. */
static inline int pdf_latin_order(const uint64_t *keys,unsigned count,int bold,
                                  unsigned char *out) {
  uint16_t row[PDF_LATIN_LIMIT],first[PDF_LATIN_LIMIT];
  unsigned prev=0,next=PDF_LATIN_SKIP;
  if(!count || count>PDF_LATIN_LIMIT) return 0;
  for(unsigned i=0;i<count;i++) {
    unsigned lo=bold ? PDF_LATIN_BOLD : 0;
    unsigned hi=bold ? sizeof(latin_keys)/sizeof(*latin_keys) : PDF_LATIN_BOLD;
    unsigned stop=hi;
    while(lo<hi) {
      unsigned mid=lo+(hi-lo)/2;
      if(latin_keys[mid]<keys[i]) lo=mid+1; else hi=mid;
    }
    if(lo==stop || latin_keys[lo]!=keys[i]) return 0;
    row[i]=(uint16_t)lo;
    pdf_latin_bucket b=latin_buckets[lo];
    unsigned j=b.first;
    while(j<b.first+b.count && (latin_ids[j]&0x7fffu)<=prev) j++;
    if(j==b.first+b.count) return 0;
    first[i]=(uint16_t)j;
    prev=latin_ids[j]&0x7fffu;
  }
  for(unsigned i=count;i--;) {
    pdf_latin_bucket b=latin_buckets[row[i]];
    unsigned j=b.first+b.count-1;
    while(j>first[i] && (latin_ids[j]&0x7fffu)>=next) j--;
    next=latin_ids[j]&0x7fffu;
    out[i]=j==first[i] && !(latin_ids[j]&PDF_LATIN_SKIP) ? b.text : 0;
  }
  return 1;
}
static inline uint32_t pdf_latin_scalar(unsigned token,int mapped,const char **run) {
  if(mapped) return 0;
  if(token<128) return token;
  if(token-128<sizeof(latin_runs)/sizeof(*latin_runs)) *run=latin_runs[token-128];
  return 0;
}
#endif
