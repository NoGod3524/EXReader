/* SPDX-License-Identifier: MIT */
/* Included by vector.c once for the default target and once for AVX2.
   Keep double clipping, float accumulation order and work charges identical. */
#ifdef EXR_SPAN_SSE2
/* Clip [a,b) against each pixel in double precision. Partial endpoints
   are rounded to float once before adding to coverage, as in clamp_span. */
EXR_FILL_TARGET static inline __m128 EXR_FILL_NAME(cover_four)(__m128 sum,int left,double a,double b) {
#ifdef EXR_WIDE_FILL
  __m256d lo=_mm256_add_pd(_mm256_set1_pd(left),_mm256_setr_pd(0,1,2,3));
  __m256d hi=_mm256_add_pd(lo,_mm256_set1_pd(1));
  __m256d v=_mm256_sub_pd(_mm256_min_pd(_mm256_set1_pd(b),hi),_mm256_max_pd(_mm256_set1_pd(a),lo));
  return _mm_add_ps(sum,_mm_max_ps(_mm256_cvtpd_ps(v),_mm_setzero_ps()));
#else
  __m128d l=_mm_set1_pd(a),r=_mm_set1_pd(b);
  __m128d low=_mm_set_pd(left+1,left),high=_mm_set_pd(left+2,left+1);
  __m128d v=_mm_sub_pd(_mm_min_pd(r,high),_mm_max_pd(l,low));
  low=_mm_add_pd(low,_mm_set1_pd(2));
  high=_mm_add_pd(high,_mm_set1_pd(2));
  __m128d w=_mm_sub_pd(_mm_min_pd(r,high),_mm_max_pd(l,low));
  __m128 values=_mm_movelh_ps(_mm_cvtpd_ps(v),_mm_cvtpd_ps(w));
  return _mm_add_ps(sum,_mm_max_ps(values,_mm_setzero_ps()));
#endif
}
#endif
EXR_FILL_TARGET static inline void EXR_FILL_NAME(small_span)(small_row *row,int left,unsigned width,double a,double b) {
#ifdef EXR_SPAN_SSE2
  if(width<=8) {
    row->first4=EXR_FILL_NAME(cover_four)(row->first4,left,a,b);
    if(width>4) row->last4=EXR_FILL_NAME(cover_four)(row->last4,left+4,a,b);
    return;
  }
#endif
  float *coverage=row->coverage;
  clamped_span span;
  if(!clamp_span(left,width,a,b,&span)) return;
  coverage[span.first]+=span.c_first;
  for(int k=span.first+1;k<span.last;k++) coverage[k]+=1;
  if(span.first!=span.last) coverage[span.last]+=span.c_last;
}
EXR_FILL_TARGET static inline void EXR_FILL_NAME(put_small_row)(exr_bitmap *bitmap,int left,int row,unsigned width,
                                 uint32_t color,exr_composite_state *state,const float *coverage) {
  unsigned char fill_rgba[4]={(unsigned char)(color>>24),(unsigned char)(color>>16),(unsigned char)(color>>8),0};
  unsigned char *dst=bitmap->pixels+(size_t)row*bitmap->stride+4*left;
#ifdef EXR_SPAN_SSE2
  if(!state && color==255) {
    /* On solid white, opaque black reduces all channels by coverage.
       On transparent black, only alpha changes. Leave mixed backdrops
       and incomplete blocks to the ordinary source-over loop. */
    __m128i zero=_mm_setzero_si128(),white=_mm_set1_epi32(-1);
    __m128 half=_mm_set1_ps(.5f);
    while(width>=4) {
      __m128i old=_mm_loadu_si128((const __m128i *)dst);
      __m128i light=_mm_cmpeq_epi32(old,white);
      if(_mm_movemask_epi8(_mm_or_si128(light,_mm_cmpeq_epi32(old,zero)))!=65535) break;
      __m128 v=_mm_mul_ps(_mm_loadu_ps(coverage),_mm_set1_ps(63.75f));
      v=_mm_and_ps(_mm_cmpge_ps(v,half),_mm_min_ps(v,_mm_set1_ps(255.f)));
      __m128i a=_mm_cvttps_epi32(_mm_add_ps(v,half));
      __m128i rgb=_mm_or_si128(a,_mm_or_si128(_mm_slli_epi32(a,8),_mm_slli_epi32(a,16)));
      __m128i pixel=_mm_or_si128(_mm_andnot_si128(rgb,light),
                                _mm_andnot_si128(light,_mm_slli_epi32(a,24)));
      _mm_storeu_si128((__m128i *)dst,pixel);
      dst+=16;coverage+=4;left+=4;width-=4;
    }
  }
  if(!state && (color&255)==255 && color!=255) {
    /* Colored opaque coverage on a still-transparent destination. The
       isolated page layer is usually zero here, so batch four pixels
       with the same float coverage rounding as the scalar loop. */
    __m128i zero=_mm_setzero_si128();
    __m128 half=_mm_set1_ps(.5f),limit=_mm_set1_ps(255.f),scale=_mm_set1_ps(63.75f);
    __m128i base=_mm_set1_epi32((int)((color>>24)|(((color>>16)&255)<<8)|(((color>>8)&255)<<16)));
    while(width>=4) {
      __m128i old=_mm_loadu_si128((const __m128i *)dst);
      if(_mm_movemask_epi8(_mm_cmpeq_epi32(old,zero))!=65535) break;
      __m128 v=_mm_mul_ps(_mm_loadu_ps(coverage),scale);
      v=_mm_and_ps(_mm_cmpge_ps(v,half),_mm_min_ps(v,limit));
      __m128i a=_mm_cvttps_epi32(_mm_add_ps(v,half));
      __m128i pixel=_mm_or_si128(base,_mm_slli_epi32(a,24));
      _mm_storeu_si128((__m128i *)dst,_mm_andnot_si128(_mm_cmpeq_epi32(a,zero),pixel));
      dst+=16;coverage+=4;left+=4;width-=4;
    }
  }
#endif
  for(unsigned x=0;x<width;x++) if(coverage[x]>0) {
#if defined(FLT_EVAL_METHOD) && FLT_EVAL_METHOD == 0
    /* Multiplication by 255 and scaling by 1/4 round once in float.
       Values just below 0.5 must not round up when adding 0.5f. */
    float value=coverage[x]*63.75f;
    unsigned a=value<.5f ? 0 : value>=255 ? 255 : (unsigned)(value+.5f);
#else
    /* On extended-precision targets an assignment to float here
       could move a value across a half-byte rounding boundary. */
    unsigned a=coverage[x]>=4 ? 255 : (unsigned)(coverage[x]*255/4+.5);
#endif
    if(!a) continue;
    unsigned char *p=dst+4*x;
    if(state) {
      exr_pixel_composite(bitmap,left+(int)x,row,color,a,EXR_BLEND_NORMAL,state);
    } else if(!p[3] || a==255) {
      fill_rgba[3]=(unsigned char)a;
      memcpy(p,fill_rgba,4);
    } else if(color==255) {
      uint32_t back;
      memcpy(&back,p,sizeof(back));
      if(back==UINT32_MAX) memset(p,255-a,3);
      else exr_pixel(bitmap,left+(int)x,row,color,a);
    } else exr_pixel(bitmap,left+(int)x,row,color,a);
  }
}
/* Only opaque sources with normal blending reach this path.
   Gather glyph crossings before touching the bitmap. A dense line
   falls back without charging work or painting a partial glyph. */
EXR_FILL_TARGET static int EXR_FILL_NAME(small_fill)(exr_bitmap *bitmap,const exr_vector_edge *edges,size_t count,
                      int left,int top,unsigned width,unsigned height,uint32_t color,exr_composite_state *state,
                      exr_raster_work *work,const exr_control *control,exr_error *error,
                      exr_status *status) {
  enum { ROWS=24, COLS=32, MAX_HITS=8 };
  static const unsigned char costs[MAX_HITS+1]={0,1,4,9,12,20,24,28,32};
  /* Separate the signs from the coordinates to avoid crossing padding.
     Single strokes need only their two endpoints, in either order. */
  double hits[ROWS*4][MAX_HITS];
  signed char signs[ROWS*4][MAX_HITS];
  unsigned char sizes[ROWS*4]={0};
  /* Four sample rows plus the regular fill_blend composition charge. */
  size_t row_work=4*count+(size_t)width*(5+(state ? 20+state->depth*4 : 0));
  if(width>COLS || height>ROWS || count>128 ||
     !exr_vector_work_fits(work,height*(row_work+4*costs[MAX_HITS]))) return 0;
  for(size_t i=0;i<count;i++) {
    const exr_vector_edge *edge=edges+i;
    double dy=edge->y1-edge->y0,dx=edge->x1-edge->x0;
    if(!dy) continue;
    /* Coordinates were bounded by 1e7 in fill_blend. Truncation already
       rounds negative values up and leaves integral endpoints unchanged. */
    int first,end;
#ifdef EXR_SPAN_SSE2
    /* Convert both endpoints to quarter rows. Correct truncation
       independently in each lane, including negative coordinates. */
    __m128d y=_mm_set_pd(edge->y1,edge->y0);
    __m128d limits=_mm_sub_pd(_mm_mul_pd(y,_mm_set1_pd(4)),_mm_set1_pd(.5));
#ifdef EXR_WIDE_FILL
    __m128i index=_mm_sub_epi32(_mm_cvttpd_epi32(_mm_ceil_pd(limits)),_mm_set1_epi32(4*top));
#else
    __m128i trunc=_mm_cvttpd_epi32(limits);
    __m128d inc=_mm_cmplt_pd(_mm_cvtepi32_pd(trunc),limits);
    __m128i rounded=_mm_sub_epi32(trunc,_mm_shuffle_epi32(_mm_castpd_si128(inc),_MM_SHUFFLE(2,0,2,0)));
    __m128i index=_mm_sub_epi32(rounded,_mm_set1_epi32(4*top));
#endif
    int u=_mm_cvtsi128_si32(index),v=_mm_cvtsi128_si32(_mm_srli_si128(index,4));
    first=u<v ? u : v;
    end=u<v ? v : u;
#else
    double lo=(dy>0 ? edge->y0 : edge->y1)*4-.5;
    double hi=(dy>0 ? edge->y1 : edge->y0)*4-.5;
    first=(int)lo+((int)lo<lo)-4*top;
    end=(int)hi+((int)hi<hi)-4*top;
#endif
    if(first<0) first=0;
    if(end>(int)height*4) end=(int)height*4;
    if(first>=end) continue;
    signed char sign=dy>0 ? 1 : -1;
    if(dx==0) {
      for(int line=first;line<end;line++) {
        unsigned j=sizes[line];
        if(j==MAX_HITS) return 0;
        hits[line][j]=edge->x0;signs[line][j]=sign;
        sizes[line]++;
      }
      continue;
    }
#ifdef EXR_WIDE_FILL
    /* Four quarter-row crossings per division in the AVX2 specialization.
       Keep the scalar subtract/divide/multiply/add order and no-FMA target
       so every intersection is bit-identical to the scalar expression. */
    for(;first+3<end;first+=4) {
      unsigned j0=sizes[first],j1=sizes[first+1],j2=sizes[first+2],j3=sizes[first+3];
      if(j0==MAX_HITS || j1==MAX_HITS || j2==MAX_HITS || j3==MAX_HITS) return 0;
      double y=top+.125+first*.25;
      __m256d scan=_mm256_set_pd(y+.75,y+.5,y+.25,y);
      __m256d q=_mm256_div_pd(_mm256_sub_pd(scan,_mm256_set1_pd(edge->y0)),_mm256_set1_pd(dy));
      __m256d v=_mm256_add_pd(_mm256_set1_pd(edge->x0),_mm256_mul_pd(q,_mm256_set1_pd(dx)));
      double vals[4]; _mm256_storeu_pd(vals,v);
      hits[first][j0]=vals[0];signs[first][j0]=sign;sizes[first]++;
      hits[first+1][j1]=vals[1];signs[first+1][j1]=sign;sizes[first+1]++;
      hits[first+2][j2]=vals[2];signs[first+2][j2]=sign;sizes[first+2]++;
      hits[first+3][j3]=vals[3];signs[first+3][j3]=sign;sizes[first+3]++;
    }
#elif defined(EXR_SPAN_SSE2) && !defined(__FMA__) && !defined(__FMA4__) && \
    !defined(_M_FP_FAST) && !defined(__FAST_MATH__) && !defined(__AVX2__)
    /* Quarter-row heights are exact. Compute two intersections in the
       same subtract, divide, multiply, add order as a scalar line. */
    for(;first+1<end;first+=2) {
      unsigned j=sizes[first],k=sizes[first+1];
      if(j==MAX_HITS || k==MAX_HITS) return 0;
      double y=top+.125+first*.25;
      __m128d scan=_mm_set_pd(y+.25,y);
      __m128d q=_mm_div_pd(_mm_sub_pd(scan,_mm_set1_pd(edge->y0)),_mm_set1_pd(dy));
      __m128d v=_mm_add_pd(_mm_set1_pd(edge->x0),_mm_mul_pd(q,_mm_set1_pd(dx)));
      _mm_storel_pd(&hits[first][j],v);
      _mm_storeh_pd(&hits[first+1][k],v);
      signs[first][j]=signs[first+1][k]=sign;
      sizes[first]++;sizes[first+1]++;
    }
#endif
    for(int line=first;line<end;line++) {
      unsigned j=sizes[line];
      if(j==MAX_HITS) return 0;
      double scan=top+.125+line*.25;
      hits[line][j]=edge->x0+(scan-edge->y0)/dy*dx;
      signs[line][j]=sign;
      sizes[line]++;
    }
  }
  for(unsigned y=0;y<height;y++) {
    if(control && control->cancelled) {
      *status=exr_control_cancel(control,error);if(*status!=EXR_OK) return 1;
    }
    const unsigned char *ns=sizes+4*y;
    work->used+=row_work+costs[ns[0]]+costs[ns[1]]+costs[ns[2]]+costs[ns[3]];
    if((ns[0]|ns[1]|ns[2]|ns[3])<2) continue;
    small_row current;
#ifdef EXR_SPAN_SSE2
    if(width<=8) current.first4=current.last4=_mm_setzero_ps();
    else
#endif
      memset(current.coverage,0,sizeof(current.coverage));
    for(unsigned line=y*4;line<y*4+4;line++) {
      double *row=hits[line];
      signed char *sign=signs[line];
      unsigned n=sizes[line];
      int winding=0;
      if(n<2) continue;
      if(n==2) {
        /* Either initial sign produces nonzero winding for the sole span. */
        double a=row[0],b=row[1];
        EXR_FILL_NAME(small_span)(&current,left,width,a<b ? a : b,a<b ? b : a);
        continue;
      }
      if(n==4) {
        /* Two strokes have three intervals after sorting. An odd
           number of signed crossings always leaves nonzero winding.
           Only the middle interval depends on the first pair of signs. */
        double a=row[0],b=row[1],c=row[2],d=row[3];
        double l0=a<b ? a : b,h0=a<b ? b : a,l1=c<d ? c : d,h1=c<d ? d : c;
        double l=l0<l1 ? l0 : l1,r=h0>h1 ? h0 : h1;
        double m=l0<l1 ? l1 : l0,t=h0>h1 ? h1 : h0;
        double u=m<t ? m : t,v=m<t ? t : m;
        int span=h0<=l1 ? sign[0]==sign[1] : h1<=l0 ? sign[2]==sign[3] :
                 sign[a>b]==sign[2+(c>d)];
        EXR_FILL_NAME(small_span)(&current,left,width,l,u);
        if(span) EXR_FILL_NAME(small_span)(&current,left,width,u,v);
        EXR_FILL_NAME(small_span)(&current,left,width,v,r);
        continue;
      }
      for(unsigned i=1;i<n;i++) {
        double x=row[i];signed char direction=sign[i];unsigned j=i;
        while(j && x<row[j-1]) { row[j]=row[j-1];sign[j]=sign[j-1];j--; }
        row[j]=x;sign[j]=direction;
      }
      for(unsigned j=0;j+1<n;j++) {
        winding+=sign[j];
        if(winding) EXR_FILL_NAME(small_span)(&current,left,width,row[j],row[j+1]);
      }
    }
#ifdef EXR_SPAN_SSE2
    if(width<=8) {
      _mm_storeu_ps(current.coverage,current.first4);
      _mm_storeu_ps(current.coverage+4,current.last4);
    }
#endif
    EXR_FILL_NAME(put_small_row)(bitmap,left,top+(int)y,width,color,state,current.coverage);
  }
  *status=exr_fail(error,EXR_OK,"");return 1;
}
