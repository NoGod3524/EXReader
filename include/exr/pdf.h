/* SPDX-License-Identifier: MIT */
#ifndef EXR_PDF_H
#define EXR_PDF_H
#include "document.h"
#define EXR_PDF_VERSION "3.38.3"
#ifdef __cplusplus
extern "C" {
#endif
/* Standard-security PDF permission bits from ISO 32000, /P (one-based bits).
   Query these before offering operations in an application. Owner authentication
   grants all operations. The SDK does not treat these flags as a security boundary. */
#define EXR_PDF_PERMIT_PRINT (1u<<2)
#define EXR_PDF_PERMIT_MODIFY (1u<<3)
#define EXR_PDF_PERMIT_COPY (1u<<4)
#define EXR_PDF_PERMIT_ANNOTATE (1u<<5)
#define EXR_PDF_PERMIT_FILL_FORMS (1u<<8)
#define EXR_PDF_PERMIT_ACCESSIBILITY (1u<<9)
#define EXR_PDF_PERMIT_ASSEMBLE (1u<<10)
#define EXR_PDF_PERMIT_PRINT_HIGH_QUALITY (1u<<11)
typedef struct {
  size_t struct_size;
  unsigned encrypted,revision,key_bits,owner_authenticated;
  uint32_t permissions; /* Raw /P; UINT32_MAX for an unencrypted document. */
  unsigned metadata_encrypted;
} exr_pdf_security_info;
typedef struct {
  size_t struct_size;
  exr_font *fallback_font; /* Optional ordered font set, retained until fixed_free. */
  exr_control control; /* Used only while opening. */
  const void *pdf_password; /* Borrowed for this call only; NULL tries empty password. */
  size_t pdf_password_size; /* Explicit bytes; R2-4 PDFDocEncoding, R5-6 UTF-8. */
  exr_pdf_security_info *pdf_security; /* Optional, initialize struct_size; written on success. */
} exr_fixed_open_options;
/* Flattened document outlines followed by the tagged structure in K order.
   parent and page are zero-based or SIZE_MAX. Missing strings are NULL.
   For tagged entries, role is the PDF structure type and alt is /Alt.
   Raw unencrypted PDF input. Free snapshots with exr_pdf_navigation_free. */
typedef struct {
  size_t parent,page;
  const char *title,*alt;
  char role[64];
  int tagged;
} exr_pdf_navigation_item;
EXR_API exr_status exr_pdf_navigation_read(const void *data,size_t size,
  exr_pdf_navigation_item **out,size_t *count,exr_error *error);
EXR_API void exr_pdf_navigation_free(exr_pdf_navigation_item *items,size_t count);
/* Direct /K integers and marked-content references in structure order.
   item indexes the returned navigation snapshot (including its outlines).
   page is zero-based or SIZE_MAX if unknown. stream is zero for page content
   or the PDF object number of a Form XObject referenced by /Stm. */
typedef struct {
  size_t item,page;
  uint32_t mcid,stream;
} exr_pdf_mcid_ref;
/* Both output pairs are required. /MCR and /OBJR are content items and do
   not consume element indices in this snapshot. Free out with
   exr_pdf_navigation_free and refs with exr_free. */
EXR_API exr_status exr_pdf_navigation_read_ex(const void *data,size_t size,
  exr_pdf_navigation_item **out,size_t *count,exr_pdf_mcid_ref **refs,size_t *ref_count,exr_error *error);
/* Borrowed nonempty [start,end) UTF-8 byte ranges in exr_fixed_text_string.
   Nested sequences may overlap. Match the page, stream and MCID to a ref.
   Ranges remain valid until exr_fixed_text_free. */
typedef struct {
  size_t start,end;
  uint32_t mcid,stream;
} exr_pdf_mcid_range;
EXR_API const exr_pdf_mcid_range *exr_pdf_text_mcids(const exr_fixed_text *text,size_t *count);
/* Link properties from exr_fixed_load_annotations, omitted for unsupported actions.
   exr:page is a zero-based decimal page index. URI schemes are http, https, mailto. */
#define EXR_PDF_LINK_PAGE "exr:page"
#define EXR_PDF_LINK_URI "exr:uri"
EXR_API int exr_pdf_crypto_available(void);
/* Inspect the first indirect dictionary only. A regular PDF returns EXR_OK
   with linearized=0. The caller checks file_length against the actual size. */
EXR_API exr_status exr_pdf_inspect_linearized(const void *prefix,size_t size,
                                              exr_pdf_linearized_info *out,exr_error *error);
/* PDF only. Synchronous reads can occur until exr_fixed_free. Use page_count
   and page_at for sparse access. The chunk budget excludes parser/decoder data. */
EXR_API exr_status exr_fixed_open_source(exr_format format,const exr_byte_source *source,
                                         const exr_fixed_open_options *options,
                                         exr_fixed_document **out,exr_error *error);
/* Built-in fixed-format readers (PDF, CBZ, legacy PPT and PPTX). Legacy PPT
   uses the OLE compound-document reader and paints solid rectangles, ellipses
   and lines; recoverable drawing defects carry counts in error->message.
   PPTX exposes slide order and point geometry with blank drawing, including
   zero slides. A successful PPTX open may carry skipped-slide warnings.
   Memory input is copied;
   file input uses UTF-8 paths. No system font lookup or eager page painting. */
EXR_API exr_status exr_fixed_open_memory(exr_format format,const void *data,size_t size,
                                          const exr_fixed_open_options *options,
                                          exr_fixed_document **out,exr_error *error);
EXR_API exr_status exr_fixed_open(const char *path,const exr_fixed_open_options *options,
                                   exr_fixed_document **out,exr_error *error);
#ifdef __cplusplus
}
#endif
#endif
