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
int exr_pdf_form_decimal(const char **p,double *out);
int exr_pdf_form_number(const char *s,double *value);
int exr_pdf_form_format(char *text,size_t size,double value);
typedef struct {
  uint32_t container,slot,stream;
  exr_buffer xml;
} exr_pdf_xfa_packet;
exr_status exr_pdf_prepare_xfa(form_reader *r,const exr_pdf_form_change *changes,size_t n,
                               const size_t *indices,exr_pdf_xfa_packet *p);
exr_status exr_pdf_xfa_packets(exr_pdf_file *file,const exr_control *control,const unsigned char **xml,
  size_t *length,exr_metadata_entry **values,size_t *count,exr_error *e);
typedef struct {
  const char *script;
  unsigned language,state;
} exr_pdf_xfa_formula;
exr_status exr_pdf_xfa_calculate(exr_pdf_xfa_field *fields,exr_pdf_xfa_formula *formulas,size_t count,
  const exr_metadata_entry *data,size_t leaves,const exr_pdf_form_change *changes,size_t edits,
  int preview,const exr_control *control,exr_error *e);
exr_status exr_pdf_xfa_widgets(exr_pdf_file *file,exr_pdf_xfa_field *fields,size_t count,
  const exr_control *control,exr_error *e);
#endif
