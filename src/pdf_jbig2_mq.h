/* SPDX-License-Identifier: MIT */
/* Inline MQ arithmetic decoder state transitions shared by the hot bitmap
   and integer paths. Each entry is indexed by context byte (state*2+MPS). */
#ifndef EXR_PDF_JBIG2_MQ_H
#define EXR_PDF_JBIG2_MQ_H
#include "pdf_jbig2.h"

typedef struct { uint16_t qe; unsigned char nmps,nlps; } jb_mq_state;
static const jb_mq_state exr_jb_mq_states[94]={
  {22017,2,3},{22017,3,2},{13313,4,12},{13313,5,13},
  {6145,6,18},{6145,7,19},{2753,8,24},{2753,9,25},
  {1313,10,58},{1313,11,59},{545,76,66},{545,77,67},
  {22017,14,13},{22017,15,12},{21505,16,28},{21505,17,29},
  {18433,18,28},{18433,19,29},{14337,20,28},{14337,21,29},
  {12289,22,34},{12289,23,35},{9217,24,36},{9217,25,37},
  {7169,26,40},{7169,27,41},{5633,58,42},{5633,59,43},
  {22017,30,29},{22017,31,28},{21505,32,28},{21505,33,29},
  {20737,34,30},{20737,35,31},{18433,36,32},{18433,37,33},
  {14337,38,34},{14337,39,35},{13313,40,36},{13313,41,37},
  {12289,42,38},{12289,43,39},{10241,44,38},{10241,45,39},
  {9217,46,40},{9217,47,41},{8705,48,42},{8705,49,43},
  {7169,50,44},{7169,51,45},{6145,52,46},{6145,53,47},
  {5633,54,48},{5633,55,49},{5121,56,50},{5121,57,51},
  {4609,58,52},{4609,59,53},{4353,60,54},{4353,61,55},
  {2753,62,56},{2753,63,57},{2497,64,58},{2497,65,59},
  {2209,66,60},{2209,67,61},{1313,68,62},{1313,69,63},
  {1089,70,64},{1089,71,65},{673,72,66},{673,73,67},
  {545,74,68},{545,75,69},{321,76,70},{321,77,71},
  {273,78,72},{273,79,73},{133,80,74},{133,81,75},
  {73,82,76},{73,83,77},{37,84,78},{37,85,79},
  {21,86,80},{21,87,81},{9,88,82},{9,89,83},
  {5,90,84},{5,91,85},{1,90,86},{1,91,87},
  {22017,92,92},{22017,93,93},
};
static inline void exr_jb_byte_in(jb_mq *m) {
  if(m->p==m->end) {
    m->c+=0xff00; m->ct=8;
  } else if(*m->p==0xff) {
    m->c+=(uint32_t)*++m->p<<9; m->ct=7;
  } else {
    m->c+=(uint32_t)*++m->p<<8; m->ct=8;
  }
}
static inline unsigned exr_jb_bit(jb_mq *m,unsigned char *cx) {
  unsigned code=*cx,qe=exr_jb_mq_states[code].qe,lps,mps=code&1;
  m->a-=qe;
  if((m->c>>16)>=qe) {
    m->c-=(uint32_t)qe<<16;
    if(m->a>=0x8000) return mps;
    lps=m->a<qe;
  } else {
    lps=m->a>=qe;
    m->a=qe;
  }
  *cx=(unsigned char)(lps ? exr_jb_mq_states[code].nlps : exr_jb_mq_states[code].nmps);
  uint32_t a=m->a;
  if(a<0x4000) {
#if defined(__GNUC__) || defined(__clang__)
    unsigned n=(unsigned)__builtin_clz(a)-16;
#else
    unsigned n=0; uint32_t v=a;
    while(!(v&0x8000)) { v<<=1; n++; }
#endif
    do {
      if(!m->ct) exr_jb_byte_in(m);
      unsigned k=m->ct<n ? m->ct : n;
      m->ct-=k; m->c<<=k; a<<=k; n-=k;
    } while(n);
    m->a=a;
  } else {
    if(!m->ct) exr_jb_byte_in(m);
    m->ct--; m->c<<=1; m->a=a<<1;
  }
  return mps^lps;
}
#endif
