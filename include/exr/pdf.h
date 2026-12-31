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
/* Same ownership and index rules, using an already opened PDF. */
EXR_API exr_status exr_pdf_document_navigation(exr_fixed_document *document,const exr_control *control,
  exr_pdf_navigation_item **out,size_t *count,exr_pdf_mcid_ref **refs,size_t *ref_count,exr_error *error);
/* The original PDF destination, in default user space before page rotation.
   A set bit in present identifies a numeric operand, including zero.
   Null and omitted operands leave the bit clear and the value zero. */
typedef enum {
  EXR_PDF_DEST_XYZ=1,EXR_PDF_DEST_FIT,EXR_PDF_DEST_FIT_H,EXR_PDF_DEST_FIT_V,
  EXR_PDF_DEST_FIT_R,EXR_PDF_DEST_FIT_B,EXR_PDF_DEST_FIT_BH,EXR_PDF_DEST_FIT_BV
} exr_pdf_destination_mode;
#define EXR_PDF_DEST_LEFT   (1u<<0)
#define EXR_PDF_DEST_TOP    (1u<<1)
#define EXR_PDF_DEST_RIGHT  (1u<<2)
#define EXR_PDF_DEST_BOTTOM (1u<<3)
#define EXR_PDF_DEST_ZOOM   (1u<<4)
typedef struct {
  size_t page; /* Zero-based page index. */
  exr_pdf_destination_mode mode;
  unsigned present;
  double left,top,right,bottom,zoom;
} exr_pdf_destination;
/* An owned snapshot of the same items and MCIDs as navigation_read_ex.
   Use raw unencrypted bytes or an already opened PDF. Each successful
   read returns a snapshot, even for an empty outline and structure tree.
   The input or document may be released immediately after the call. */
typedef struct exr_pdf_navigation_snapshot exr_pdf_navigation_snapshot;
EXR_API exr_status exr_pdf_navigation_snapshot_read(const void *data,size_t size,
  exr_pdf_navigation_snapshot **out,exr_error *error);
EXR_API exr_status exr_pdf_document_navigation_snapshot(exr_fixed_document *document,const exr_control *control,
  exr_pdf_navigation_snapshot **out,exr_error *error);
EXR_API void exr_pdf_navigation_snapshot_free(exr_pdf_navigation_snapshot *snapshot);
/* Borrowed until snapshot_free. Empty arrays return NULL with count zero.
   The count pointer is optional. Passing NULL to snapshot_free is safe. */
EXR_API const exr_pdf_navigation_item *exr_pdf_navigation_items(const exr_pdf_navigation_snapshot *snapshot,
  size_t *count);
EXR_API const exr_pdf_mcid_ref *exr_pdf_navigation_mcids(const exr_pdf_navigation_snapshot *snapshot,
  size_t *count);
/* Index into navigation_items. Returns a borrowed local outline destination
   or NULL for a tag, invalid index, malformed destination or external action. */
EXR_API const exr_pdf_destination *exr_pdf_navigation_destination(const exr_pdf_navigation_snapshot *snapshot,
  size_t index);
/* Borrowed structure semantics at the same navigation_items index. Returns
   NULL for an outline or invalid index. The item retains /S, /Alt and /T.
   Missing strings are NULL. An explicit empty string remains present. */
typedef struct {
  const char *mapped_role;      /* Follow /RoleMap, keeping /S for absent, cyclic or invalid mappings. */
  const char *language;         /* Nearest /Lang on the element, an ancestor or the catalog. */
  const char *actual_text;      /* The element's own /ActualText. */
  const char *replacement_text; /* /ActualText if present, otherwise /Alt. Does not change page text. */
} exr_pdf_tag_info;
EXR_API const exr_pdf_tag_info *exr_pdf_navigation_tag(const exr_pdf_navigation_snapshot *snapshot,
  size_t index);
/* Borrowed nonempty [start,end) UTF-8 byte ranges in exr_fixed_text_string.
   Nested sequences may overlap. Match the page, stream and MCID to a ref.
   Ranges remain valid until exr_fixed_text_free. */
typedef struct {
  size_t start,end;
  uint32_t mcid,stream;
} exr_pdf_mcid_range;
EXR_API const exr_pdf_mcid_range *exr_pdf_text_mcids(const exr_fixed_text *text,size_t *count);
/* One item per optional content group in default /Order, then unlisted
   groups in /OCGs order. Labels do not consume indices. parent indexes
   this array, or is SIZE_MAX at the top level. Missing strings are NULL.
   Raw unencrypted PDF input. Free the snapshot with exr_pdf_ocg_free. */
typedef struct {
  uint32_t object_number; /* Zero for a direct dictionary. */
  size_t parent;
  const char *name,*intent; /* First name for an /Intent array. */
  int visible,locked; /* Initial /D state, then /ON and /OFF; /Locked membership. */
} exr_pdf_ocg_item;
EXR_API exr_status exr_pdf_ocg_read(const void *data,size_t size,
  exr_pdf_ocg_item **out,size_t *count,exr_error *error);
/* Use the already opened PDF's authentication and range source. Returns
   the initial layer configuration, independent of current view overrides.
   Same output ownership as exr_pdf_ocg_read. Serialize document calls. */
EXR_API exr_status exr_pdf_document_ocgs(exr_fixed_document *document,const exr_control *control,
  exr_pdf_ocg_item **out,size_t *count,exr_error *error);
EXR_API void exr_pdf_ocg_free(exr_pdf_ocg_item *items,size_t count);
/* Change one indirect optional-content group for subsequent page and tile
   renders and annotation snapshots. 0 hides, 1 shows, -1 restores this
   group's default. Showing it hides radio peers unless a visible peer
   is locked. Text extraction remains independent of layer visibility. */
EXR_API exr_status exr_pdf_set_layer_visibility(exr_fixed_document *document,
  uint32_t object_number,int visible,exr_error *error);
/* Read the current view state, including radio changes. */
EXR_API exr_status exr_pdf_get_layer_visibility(exr_fixed_document *document,
  uint32_t object_number,int *visible,exr_error *error);
/* One item per terminal AcroForm signature field, including unsigned fields.
   Missing strings are NULL. Structural inspection only. No cryptographic
   signature, certificate chain or trust verification is performed.
   Raw unencrypted PDF input. Free with exr_pdf_signatures_free. */
typedef struct {
  const char *field_name,*filter,*sub_filter; /* Dot-separated /T path and PDF names. */
  const char *signer_name,*reason,*location,*signing_time; /* /M retains PDF date syntax. */
  size_t page; /* Zero-based widget page, SIZE_MAX if invisible or unmatched. */
  double bounds[4]; /* Widget /Rect in PDF coordinates, otherwise zeros. */
  uint64_t byte_range[4]; /* Two offset/length pairs, otherwise zeros. */
  size_t contents_size; /* Decoded /Contents bytes, including padding. */
  int has_value; /* A /V dictionary is present. */
  int covers_document; /* Ranges cover this input except the exact /Contents string. */
} exr_pdf_signature_info;
EXR_API exr_status exr_pdf_signatures_read(const void *data,size_t size,
  exr_pdf_signature_info **out,size_t *count,exr_error *error);
/* Signed fields may require the complete original input for byte coverage.
   Unsigned fields can be inspected using the document's range reader. */
EXR_API exr_status exr_pdf_document_signatures(exr_fixed_document *document,const exr_control *control,
  exr_pdf_signature_info **out,size_t *count,exr_error *error);
EXR_API void exr_pdf_signatures_free(exr_pdf_signature_info *items,size_t count);
/* Cryptographic integrity of detached CMS or a document timestamp. A valid result
   authenticates the covered bytes under the included public key. Certificate
   chain validation, revocation and trusted signing time remain host policy. */
typedef enum {
  EXR_PDF_SIG_UNSIGNED,
  EXR_PDF_SIG_BAD_COVERAGE,
  EXR_PDF_SIG_UNSUPPORTED,
  EXR_PDF_SIG_MALFORMED,
  EXR_PDF_SIG_DIGEST_MISMATCH,
  EXR_PDF_SIG_INVALID,
  EXR_PDF_SIG_VALID
} exr_pdf_signature_state;
typedef struct {
  exr_pdf_signature_state state;
  unsigned digest_bits,rsa_bits;
  unsigned char certificate_sha256[32];
  int has_certificate,pss;
} exr_pdf_signature_check;
/* index is zero-based in exr_pdf_signatures_read order. EXR_OK indicates
   that a decision was returned. Check state separately. No network access.
   With PDF crypto disabled, signed fields report EXR_PDF_SIG_UNSUPPORTED. */
EXR_API exr_status exr_pdf_signature_verify(const void *data,size_t size,size_t index,
  exr_pdf_signature_check *out,exr_error *error);
EXR_API exr_status exr_pdf_document_verify_signature(exr_fixed_document *document,size_t index,
  const exr_control *control,exr_pdf_signature_check *out,exr_error *error);
/* Local X.509 policy. Each buffer is a concatenation of DER SEQUENCEs,
   at most 32 items and 4 MiB. Trust anchors must be selected by the host.
   With anchors, supply the verification instant as YYYYMMDDHHMMSSZ.
   No network requests, implicit trust store or clock access. */
typedef struct {
  size_t struct_size;
  const void *anchors;size_t anchors_size;
  const void *crls;size_t crls_size;
  char time_utc[16];
} exr_pdf_trust_options;
typedef enum {
  EXR_PDF_CHAIN_UNCHECKED,EXR_PDF_CHAIN_VALID,EXR_PDF_CHAIN_UNTRUSTED,
  EXR_PDF_CHAIN_EXPIRED,EXR_PDF_CHAIN_FUTURE,EXR_PDF_CHAIN_USAGE,EXR_PDF_CHAIN_INVALID
} exr_pdf_chain_state;
typedef enum {
  EXR_PDF_REVOCATION_UNCHECKED,EXR_PDF_REVOCATION_UNKNOWN,
  EXR_PDF_REVOCATION_CLEAR,EXR_PDF_REVOCATION_REVOKED
} exr_pdf_revocation_state;
typedef struct {
  exr_pdf_signature_check integrity;
  unsigned ec_bits,imprint_bits,chain_length;
  exr_pdf_chain_state chain;
  exr_pdf_revocation_state revocation;
  /* Present only for an integrity-verified RFC 3161 token. A timestamp
     assertion alone proves neither issuer trust nor certificate status. */
  char timestamp_utc[32];
} exr_pdf_signature_report;
/* NULL policy requests integrity only. Check integrity, chain and revocation
   separately. A valid path without complete current CRLs reports UNKNOWN. */
EXR_API exr_status exr_pdf_signature_verify_ex(const void *data,size_t size,size_t index,
  const exr_pdf_trust_options *policy,exr_pdf_signature_report *out,exr_error *error);
EXR_API exr_status exr_pdf_document_verify_signature_ex(exr_fixed_document *document,size_t index,
  const exr_pdf_trust_options *policy,const exr_control *control,exr_pdf_signature_report *out,exr_error *error);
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
