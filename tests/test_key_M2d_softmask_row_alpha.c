/* SPDX-License-Identifier: MIT */
/* Cache-key sensitivity test for M2d (#267 soft-mask row-key alpha,
   src/pdf_softmask.c:118).
   Verifies that build_mask's row-reuse key incorporates the alpha byte of every
   RGBA pixel: two adjacent rows with identical RGB bytes that differ only in
   alpha must NOT collide in the row cache. */
#include "exreader.h"
#include "pdf_raster_internal.h"
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static exr_error error;
static unsigned checks;
#define CHECK(x) do { checks++; if(!(x)) { fprintf(stderr,"M2d FAIL line %d: %s (%d: %s)\n",__LINE__,#x,error.code,error.message); exit(1); } } while(0)
#define OK(x) CHECK((x)==EXR_OK)

enum { M2D_W = 16, M2D_H = 8 };

typedef struct {
  char data[8192];
  size_t len;
} pdf_buf;

static void pdf_append(pdf_buf *b,const char *fmt,...) {
  va_list ap;
  int n;
  va_start(ap,fmt);
  n=vsnprintf(b->data+b->len,sizeof(b->data)-b->len,fmt,ap);
  va_end(ap);
  CHECK(n>0 && (size_t)n<sizeof(b->data)-b->len);
  b->len+=(size_t)n;
}

/* Build a minimal valid 16x8 PDF with an /S /Alpha soft mask whose /G Form
   XObject executes form_stream inside an isolated DeviceRGB transparency group.
   If tr_stream is non-NULL, attach object 7 as a Type-4 /TR function. */
static void build_alpha_mask_pdf(pdf_buf *b,const char *form_stream,const char *tr_stream) {
  size_t offsets[8]={0};
  const char *page_stream="/M gs 0 g 0 0 16 8 re f";
  unsigned count=tr_stream ? 7u : 6u;
  b->len=0;
  pdf_append(b,"%%PDF-1.4\n");

  offsets[1]=b->len;
  pdf_append(b,"1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n");

  offsets[2]=b->len;
  pdf_append(b,"2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n");

  offsets[3]=b->len;
  pdf_append(b,"3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 16 8] "
               "/Resources << /ExtGState << /M 5 0 R >> >> /Contents 4 0 R >>\nendobj\n");

  offsets[4]=b->len;
  pdf_append(b,"4 0 obj\n<< /Length %zu >>\nstream\n%s\nendstream\nendobj\n",
             strlen(page_stream),page_stream);

  offsets[5]=b->len;
  if(tr_stream)
    pdf_append(b,"5 0 obj\n<< /Type /ExtGState /SMask << /S /Alpha /G 6 0 R /TR 7 0 R >> >>\nendobj\n");
  else
    pdf_append(b,"5 0 obj\n<< /Type /ExtGState /SMask << /S /Alpha /G 6 0 R >> >>\nendobj\n");

  offsets[6]=b->len;
  pdf_append(b,"6 0 obj\n<< /Type /XObject /Subtype /Form /BBox [0 0 16 8] "
               "/Resources << /ExtGState << /A1 << /ca 1 >> /A2 << /ca 0.5 >> >> >> "
               "/Group << /S /Transparency /CS /DeviceRGB /I true >> /Length %zu >>\n"
               "stream\n%s\nendstream\nendobj\n",
             strlen(form_stream),form_stream);

  if(tr_stream) {
    offsets[7]=b->len;
    pdf_append(b,"7 0 obj\n<< /FunctionType 4 /Domain [0 1] /Range [0 1] /Length %zu >>\n"
                 "stream\n%s\nendstream\nendobj\n",
               strlen(tr_stream),tr_stream);
  }

  {
    size_t xref_pos=b->len;
    pdf_append(b,"xref\n0 %u\n0000000000 65535 f \n",count+1u);
    for(unsigned i=1;i<=count;i++)
      pdf_append(b,"%010zu 00000 n \n",offsets[i]);
    pdf_append(b,"trailer\n<< /Size %u /Root 1 0 R >>\nstartxref\n%zu\n%%%%EOF\n",
               count+1u,xref_pos);
  }
}

/* Locate the /SMask dictionary inside page 0's /Resources /ExtGState /M. */
static uint32_t find_smask_dict(exr_pdf_file *file,const exr_pdf_page_info *page) {
  uint32_t res=EXR_PDF_NONE,egs=EXR_PDF_NONE,m=EXR_PDF_NONE,smask=EXR_PDF_NONE;
  OK(exr_pdf_resolve(file,page->resources,&res,&error));
  OK(exr_pdf_resolve(file,exr_pdf_get(file,res,"ExtGState"),&egs,&error));
  OK(exr_pdf_resolve(file,exr_pdf_get(file,egs,"M"),&m,&error));
  OK(exr_pdf_resolve(file,exr_pdf_get(file,m,"SMask"),&smask,&error));
  CHECK(smask!=EXR_PDF_NONE);
  return smask;
}

static void check_softmask_scene(const char *label,const char *form_stream,const char *tr_stream,
                                 const unsigned char expected_mask[M2D_H * M2D_W]) {
  pdf_buf pdf;
  exr_pdf_file *file=NULL;
  exr_pdf_page_info *pages=NULL;
  size_t page_count=0,active_bytes=0;exr_raster_work work={0};
  unsigned char *mask=NULL;
  const double set_matrix[6]={1,0,0,-1,0,M2D_H};
  exr_pdf_raster_config cfg={0};
  exr_bitmap page_bmp={0};

  build_alpha_mask_pdf(&pdf,form_stream,tr_stream);
  OK(exr_pdf_open(pdf.data,pdf.len,&file,&error));
  OK(exr_pdf_pages(file,&pages,&page_count,&error));
  CHECK(page_count==1);

  /* 1. Direct build_mask() verification: every mask byte must match expected_mask. */
  {
    uint32_t smask=find_smask_dict(file,&pages[0]);
    OK(exr_pdf_soft_mask_build(file,smask,set_matrix,M2D_W,M2D_H,&mask,&work,0,&active_bytes,NULL,&error));
    CHECK(mask!=NULL);
    for(unsigned y=0;y<M2D_H;y++) for(unsigned x=0;x<M2D_W;x++) {
      unsigned got=mask[y*M2D_W+x],want=expected_mask[y*M2D_W+x];
      if(got!=want) {
        fprintf(stderr,"M2d FAIL %s direct mask (x=%u,y=%u): got %u want %u (row-key alpha collision)\n",
                label,x,y,got,want);
        exr_buffer_put(exr_pdf_buffer_pool(file),mask,(size_t)M2D_W*M2D_H);
        free(pages);
        exr_pdf_close(file);
        exit(1);
      }
      checks++;
    }
    exr_buffer_put(exr_pdf_buffer_pool(file),mask,(size_t)M2D_W*M2D_H);
  }

  /* 2. Full page render verification: black rect through /S /Alpha over white. */
  cfg.width=M2D_W; cfg.height=M2D_H; cfg.channels=4; cfg.background=0xffffffffu;
  OK(exr_pdf_raster_page(file,&pages[0],1,&cfg,NULL,&page_bmp,&error));
  CHECK(page_bmp.width==M2D_W && page_bmp.height==M2D_H && page_bmp.channels==4);
  for(unsigned y=0;y<M2D_H;y++) for(unsigned x=0;x<M2D_W;x++) {
    const unsigned char *p=page_bmp.pixels+(size_t)y*page_bmp.stride+x*4;
    unsigned mval=expected_mask[y*M2D_W+x];
    /* Source-over black (0,0,0,255) with mask coverage mval onto white (255,255,255,255):
       (255*(255 - mval) + 127)/255 = 255 - mval. */
    unsigned want=(255u*(255u-mval)+127u)/255u;
    if(p[0]!=want || p[1]!=want || p[2]!=want || p[3]!=255) {
      fprintf(stderr,"M2d FAIL %s page pixel (x=%u,y=%u): got %u,%u,%u,%u want %u,%u,%u,255\n",
              label,x,y,p[0],p[1],p[2],p[3],want,want,want);
      free(page_bmp.pixels);
      free(pages);
      exr_pdf_close(file);
      exit(1);
    }
    checks++;
  }

  free(page_bmp.pixels);
  free(pages);
  exr_pdf_close(file);
}

/* 1. Identical non-zero RGB (204,102,51) across all 8 rows; rows 0..3 have
   alpha 255 and rows 4..7 have alpha 128. Row 4 must not reuse row 3. */
static void test_M2d_full_row_alpha_no_collision(void) {
  unsigned char expected[M2D_H * M2D_W];
  for(unsigned y=0;y<M2D_H;y++) for(unsigned x=0;x<M2D_W;x++)
    expected[y*M2D_W+x]=(unsigned char)(y<4 ? 255 : 128);
  /* PDF Y is up: [4,8) -> raster rows 0..3; [0,4) -> raster rows 4..7. */
  check_softmask_scene("full-row-rgb-same-alpha-diff",
                       "/A1 gs 0.8 0.4 0.2 rg 0 4 16 4 re f /A2 gs 0.8 0.4 0.2 rg 0 0 16 4 re f",
                       NULL,expected);
}

/* 2. Identical RGB everywhere and identical alpha on x=0..14; only tail pixel
   x=15 drops from alpha 255 (rows 0..3) to alpha 128 (rows 4..7). */
static void test_M2d_tail_pixel_alpha_no_collision(void) {
  unsigned char expected[M2D_H * M2D_W];
  for(unsigned y=0;y<M2D_H;y++) for(unsigned x=0;x<M2D_W;x++)
    expected[y*M2D_W+x]=(unsigned char)(x==15 && y>=4 ? 128 : 255);
  check_softmask_scene("tail-pixel-alpha-diff",
                       "/A1 gs 0.8 0.4 0.2 rg 0 4 16 4 re f "
                       "/A1 gs 0.8 0.4 0.2 rg 0 0 15 4 re f "
                       "/A2 gs 0.8 0.4 0.2 rg 15 0 1 4 re f",
                       NULL,expected);
}

/* 3. Black RGB (0,0,0) painted opaque on rows 0..3 vs unpainted transparent
   background (0,0,0,0) on rows 4..7: RGB bytes are all zero everywhere. */
static void test_M2d_black_opaque_vs_transparent_no_collision(void) {
  unsigned char expected[M2D_H * M2D_W];
  for(unsigned y=0;y<M2D_H;y++) for(unsigned x=0;x<M2D_W;x++)
    expected[y*M2D_W+x]=(unsigned char)(y<4 ? 255 : 0);
  check_softmask_scene("black-opaque-vs-transparent",
                       "/A1 gs 0 g 0 4 16 4 re f",
                       NULL,expected);
}

/* 4. With /TR inverting function {1 exch sub}: alpha-differing rows must still
   re-evaluate /TR instead of reusing the prior row's transformed output. */
static void test_M2d_transfer_function_alpha_no_collision(void) {
  unsigned char expected[M2D_H * M2D_W];
  for(unsigned y=0;y<M2D_H;y++) for(unsigned x=0;x<M2D_W;x++)
    expected[y*M2D_W+x]=(unsigned char)(y<4 ? 0 : 127);
  check_softmask_scene("tr-inverted-alpha-diff",
                       "/A1 gs 0.8 0.4 0.2 rg 0 4 16 4 re f /A2 gs 0.8 0.4 0.2 rg 0 0 16 4 re f",
                       "{1 exch sub}",expected);
}

int main(void) {
  test_M2d_full_row_alpha_no_collision();
  test_M2d_tail_pixel_alpha_no_collision();
  test_M2d_black_opaque_vs_transparent_no_collision();
  test_M2d_transfer_function_alpha_no_collision();
  printf("M2d soft-mask row-key alpha: %u checks passed\n",checks);
  return 0;
}
