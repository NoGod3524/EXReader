/* SPDX-License-Identifier: MIT */
#ifndef EXR_PDF_FORM_INTERNAL_H
#define EXR_PDF_FORM_INTERNAL_H
#include "pdf_internal.h"
#include "exr/pdf_edit.h"

typedef struct { uint32_t id,raw; } form_reference;
typedef struct { uint32_t id,raw,inherit[8]; form_reference *widgets; size_t widget_count; unsigned parent_actions; } form_entry;
typedef struct {
  exr_pdf_file *file; exr_pdf_form_options options; exr_error *error;
  exr_pdf_form_field *fields; form_entry *entries; size_t count,widgets,text_bytes,nodes;
  unsigned char *seen; uint32_t *pages; uint32_t acroform,acroform_raw; unsigned issues,xfa_only;
} form_reader;

/* Values from the host are borrowed. Generated decimal strings stay live
   through the incremental revision and all appearance streams. */
typedef struct {
  exr_pdf_form_change *changes;
  size_t count;
  struct calc_field *fields;
} exr_pdf_form_plan;
exr_status exr_pdf_form_evaluate(form_reader *r,const exr_pdf_form_change *changes,
                                  size_t *indices,size_t count,exr_pdf_form_plan *plan);
void exr_pdf_form_plan_free(exr_pdf_form_plan *plan,size_t fields);
typedef struct {
  uint32_t container,slot,stream;
  exr_buffer xml;
} exr_pdf_xfa_packet;
exr_status exr_pdf_prepare_xfa(form_reader *r,const exr_pdf_form_change *changes,size_t n,
                               const size_t *indices,exr_pdf_xfa_packet *p);
#endif
