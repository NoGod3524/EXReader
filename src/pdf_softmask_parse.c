/* SPDX-License-Identifier: MIT */
/* Validation of ISO 32000-1 11.6.5.2 soft-mask dictionaries; no raster deps. */
#include "pdf_internal.h"
#include <math.h>

static exr_status fail(exr_error *e, exr_status code, const char *message) { return exr_fail(e, code, "%s", message); }
#define name_is exr_pdf_name_is
static int number(exr_pdf_file *file, uint32_t id, double *out) {
  const exr_pdf_value *v = exr_pdf_value_at(file, id);
  if (!v || (v->kind != EXR_PDF_INT && v->kind != EXR_PDF_REAL)) return 0;
  *out = v->kind == EXR_PDF_INT ? (double)v->u.integer : v->u.number;
  return isfinite(*out) && fabs(*out) <= 1e7;
}

exr_status exr_pdf_soft_mask_parse(exr_pdf_file *file, uint32_t mask, exr_pdf_soft_mask *out, exr_error *e) {
  uint32_t id, group; const exr_pdf_value *v;
  *out = (exr_pdf_soft_mask){0};
  if (exr_pdf_resolve(file, mask, &mask, e) != EXR_OK) return e->code;
  v = exr_pdf_value_at(file, mask);
  if (!v || v->kind != EXR_PDF_DICT) return fail(e, EXR_FORMAT, "PDF soft mask is not a dictionary");
  if (exr_pdf_resolve(file, exr_pdf_get(file, mask, "S"), &id, e) != EXR_OK) return e->code;
  if (name_is(file, id, "Luminosity")) out->kind = 1;
  else if (!name_is(file, id, "Alpha")) return fail(e, EXR_FORMAT, "PDF soft mask subtype must be Alpha or Luminosity");
  if (exr_pdf_resolve(file, exr_pdf_get(file, mask, "G"), &out->form, e) != EXR_OK) return e->code;
  v = exr_pdf_value_at(file, out->form);
  if (!v || v->kind != EXR_PDF_STREAM) return fail(e, EXR_FORMAT, "PDF soft mask group must be a form stream");
  if (exr_pdf_resolve(file, exr_pdf_get(file, mask, "TR"), &id, e) != EXR_OK) return e->code;
  if (id != EXR_PDF_NONE && exr_pdf_value_at(file, id)->kind != EXR_PDF_NULL && !name_is(file, id, "Identity")) {
    const exr_pdf_value *tr=exr_pdf_value_at(file,id);uint32_t type;double probe;
    if(tr->kind!=EXR_PDF_DICT && tr->kind!=EXR_PDF_STREAM)
      return fail(e,EXR_FORMAT,"PDF soft mask transfer must be Identity or a function");
    if(exr_pdf_resolve(file,exr_pdf_get(file,id,"FunctionType"),&type,e)!=EXR_OK) return e->code;
    if(!number(file,type,&probe)) return fail(e,EXR_FORMAT,"Invalid PDF soft mask function type");
    if(probe!=0 && probe!=2 && probe!=3 && probe!=4)
      return fail(e,EXR_UNSUPPORTED,"Unsupported PDF soft mask function type");
  }
  /* Table 144: Alpha starts transparent and never consults BC, even when a
     producer has left a stale backdrop from a luminosity mask. */
  if (out->kind) {
    if (exr_pdf_resolve(file, exr_pdf_get(file, mask, "BC"), &id, e) != EXR_OK) return e->code;
    v = exr_pdf_value_at(file, id);
    if (v && v->kind != EXR_PDF_NULL) {
      if (v->kind != EXR_PDF_ARRAY) return fail(e, EXR_FORMAT, "PDF soft mask backdrop must be an array");
      for (uint32_t at = v->first; at != EXR_PDF_NONE; at = exr_pdf_value_at(file, at)->next) {
        uint32_t value;
        double sample;
        if (exr_pdf_resolve(file, at, &value, e) != EXR_OK) return e->code;
        if (out->count == 4 || !number(file, value, &sample)) return fail(e, EXR_FORMAT, "Invalid PDF soft mask backdrop");
        out->backdrop[out->count++] = fmax(0, fmin(1, sample));
      }
      if (out->count != 1 && out->count != 3 && out->count != 4)
        return fail(e, EXR_FORMAT, "Invalid PDF soft mask backdrop length");
    }
  }
  if (exr_pdf_resolve(file, exr_pdf_get(file, out->form, "Group"), &group, e) != EXR_OK) return e->code;
  if (exr_pdf_mask_group(file, group, &out->group, out->count == 3 ? out->backdrop : NULL, e) != EXR_OK) return e->code;
  unsigned components = out->group & EXR_PDF_GROUP_GRAY ? 1 : out->group & EXR_PDF_GROUP_RGB ? 3 :
                        out->group & EXR_PDF_GROUP_CMYK ? 4 : 0;
  if (out->count && components && out->count != components)
    return fail(e, EXR_FORMAT, "Invalid PDF soft mask backdrop length");
  /* Table 144 defaults to initial black, with K = 1 in CMYK. */
  if (out->kind && !out->count && components == 4) {
    out->count = 4;
    out->backdrop[3] = 1;
  }
  return EXR_OK;
}


