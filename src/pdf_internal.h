/* SPDX-License-Identifier: MIT */
#ifndef EXR_PDF_INTERNAL_H
#define EXR_PDF_INTERNAL_H
#include "formats_internal.h"
#include "exr/pdf.h"
#include "vector_internal.h"
#include "buffer_pool_internal.h"
#define EXR_PDF_NONE UINT32_MAX
#ifdef EXR_ENABLE_DIAG_BENCH
typedef enum {
  EXR_DIAG_NONE,EXR_DIAG_IMAGE,EXR_DIAG_IMAGE_PAINT,EXR_DIAG_IMAGE_DECODE,
  EXR_DIAG_PATH,EXR_DIAG_GLYPH,EXR_DIAG_GROUP,EXR_DIAG_SHADING,EXR_DIAG_SOFTMASK
} exr_pdf_diag_mode;
int exr_pdf_diag_skip(exr_pdf_diag_mode mode);
double exr_pdf_diag_ms(void);
extern _Thread_local FILE *exr_pdf_diag_trace;
#else
#define exr_pdf_diag_skip(mode) 0
#endif
/* Consumes data on success and failure, like the CBZ owned adapter. */
exr_status exr_pptx_open_owned(unsigned char *data,size_t size,const char *title,
  const exr_fixed_open_options *options,exr_fixed_document **out,exr_error *error);
#define EXR_PDF_DECODE_WORK ((size_t)256 * 1024 * 1024)
#define EXR_PDF_DISPLAY_PIXELS ((size_t)32 * 1024 * 1024)
/* Only the streaming box filter for previews and cropped tiles can
   consume this many source pixels. The reduced texture is bounded separately. */
#define EXR_PDF_STREAMED_PIXELS ((size_t)64 * 1024 * 1024)
#define EXR_PDF_PARSE_WORK ((size_t)256 * 1024 * 1024)
#define EXR_PDF_MAX_OBJECTS 1048576u
#define EXR_PDF_MAX_VALUES 1048576u
typedef enum {
  EXR_PDF_NULL,EXR_PDF_BOOL,EXR_PDF_INT,EXR_PDF_REAL,EXR_PDF_NAME,
  EXR_PDF_STRING,EXR_PDF_ARRAY,EXR_PDF_DICT,EXR_PDF_REF,EXR_PDF_STREAM
} exr_pdf_kind;
typedef struct {
  exr_pdf_kind kind;
  /* REAL uses first for an internal retained number spelling; collections use
     it for their first child. Other scalar kinds keep it EXR_PDF_NONE. */
  uint32_t next,first;
  union { double number; int64_t integer; struct { uint32_t offset,length; } bytes; struct { uint32_t object,generation; } ref; } u;
} exr_pdf_value;
typedef struct exr_pdf_file exr_pdf_file;
/* A document operation borrows its authenticated parser. A failed lookup
   invalidates just the parser. The next operation reopens the same source. */
exr_status exr_pdf_snapshot_begin(exr_fixed_document *document,const exr_control *control,
  exr_pdf_file **file,exr_error *error);
void exr_pdf_snapshot_end(exr_fixed_document *document,exr_pdf_file *file,exr_status status);
exr_status exr_pdf_snapshot_bytes(exr_fixed_document *document,const exr_control *control,
  const unsigned char **data,size_t *size,unsigned char **owned,exr_error *error);
/* Lazy, document-owned decoded image state. The callback avoids coupling the
   object parser (also built alone) to image codecs. */
void **exr_pdf_image_cache_slot(exr_pdf_file *file,void (*release)(void *));
/* Borrowed by color spaces for the duration of one render operation. */
void **exr_pdf_palette_profile_slot(exr_pdf_file *file,uint32_t stream,void (*release)(void *));
void **exr_pdf_profile_cache_slot(exr_pdf_file *file,void (*release)(void *));
void **exr_pdf_cmyk_profile_slot(exr_pdf_file *file,void (*release)(void *));
void **exr_pdf_glyph_cache_slot(exr_pdf_file *file);
void **exr_pdf_type1_cache_slot(exr_pdf_file *file);
void **exr_pdf_face_cache_slot(exr_pdf_file *file,void (*release)(void *));
void **exr_pdf_outline_cache_slot(exr_pdf_file *file,void (*release)(void *));
void **exr_pdf_shape_cache_slot(exr_pdf_file *file,void (*release)(void *));
void **exr_pdf_unicode_cache_slot(exr_pdf_file *file,void (*release)(void *));
exr_status exr_pdf_display_cmyk(exr_pdf_file *file,const double values[4],unsigned intent,
  const exr_control *control,double rgb[3],exr_error *error);
exr_buffer_pool *exr_pdf_buffer_pool(exr_pdf_file *file);
/* The input is borrowed until close. IDs remain stable; value pointers may move
   when another indirect object is resolved. Public access uses the fixed-document adapter. */
exr_status exr_pdf_open_strict(const void *data,size_t size,exr_pdf_file **out,exr_error *error);
/* Read-only snapshots on unencrypted input resolve just the objects they
   inspect. Never use this entry point to copy a source revision. */
exr_status exr_pdf_open_snapshot(const void *data,size_t size,const exr_control *control,
                                 exr_pdf_file **out,exr_error *error);
#ifdef EXR_PDF_VALIDATE_EDIT_INPUT
/* Writers preflight stream framing and Flate data before copying a source
   revision. Ordinary object consumers validate lazily. */
static inline exr_status exr_pdf_open(const void *data,size_t size,exr_pdf_file **out,exr_error *error) {
  return exr_pdf_open_strict(data,size,out,error);
}
#else
exr_status exr_pdf_open(const void *data,size_t size,exr_pdf_file **out,exr_error *error);
#endif

/* Reader-only reconstruction. Probes use the object parser's PDF grammar and
   discard speculative values, retaining only raw trailer dictionaries. */
typedef enum {
  EXR_PDF_REC_OBJECT,EXR_PDF_REC_CATALOG,EXR_PDF_REC_OBJSTM,EXR_PDF_REC_SECURITY,EXR_PDF_REC_TRAILER
} exr_pdf_recovery_kind;
typedef struct {
  size_t offset;
  uint32_t object,generation,dict;
  exr_pdf_recovery_kind kind;
} exr_pdf_candidate;
typedef struct {
  exr_pdf_candidate *items;
  size_t count;
  uint32_t root,info,id,encrypt;
} exr_pdf_recovery;
exr_status exr_pdf_recovery_probe(exr_pdf_file *file,exr_pdf_candidate *item,size_t *end);
exr_status exr_pdf_recover_xref(exr_pdf_file *file,const unsigned char *data,size_t size,size_t prefix,
  exr_pdf_recovery *index,size_t *work,const exr_control *control,exr_error *error);
exr_status exr_pdf_recover_stream(const unsigned char *data,size_t size,size_t start,size_t *length,
  size_t *after,size_t *work,const exr_control *control,exr_error *error);
/* CCITT Group 3/4 decode to packed 1-bpp rows (ISO 32000-1 7.4.6). */
exr_status exr_pdf_ccitt_decode(const unsigned char *data,size_t size,int k,unsigned columns,unsigned rows,
  int black_is_1,int byte_align,int end_of_line,int end_of_block,size_t *consumed,size_t *work,const exr_control *control,
  unsigned char **out,size_t *out_size,exr_error *error);
/* Sequential embedded T.88. Returns owned packed PDF samples (0 = black). */
exr_status exr_pdf_jbig2_decode(const unsigned char *data,size_t size,const unsigned char *globals,size_t globals_size,
  unsigned width,unsigned height,size_t available,size_t *work,const exr_control *control,
  unsigned char **out,size_t *out_size,exr_error *error);
void exr_pdf_close(exr_pdf_file *file);
/* Borrowed only for the duration of one synchronous adapter operation. */
void exr_pdf_control(exr_pdf_file *file,const exr_control *control);
/* End a synchronous fixed-document operation, after all borrowed stream/font
   bytes and nested painters have been released. Parsed object IDs stay valid.
   Cache and work limits apply to each operation, not all pages ever visited;
   retained streams (at most PDF_RETAINED_STREAMS bytes) are charged to the
   next operation's cache budget. */
void exr_pdf_operation_end(exr_pdf_file *file);
exr_status exr_pdf_metadata_string(exr_pdf_file *file,uint32_t id,char **out,exr_error *error);
/* Patch document-subject XMP without flattening unknown RDF structures. */
exr_status exr_pdf_xmp_write(const void *data,size_t size,const exr_metadata_entry *changes,size_t count,
  const exr_control *control,exr_buffer *out,exr_error *error);
uint32_t exr_pdf_info(const exr_pdf_file *file);
typedef struct {
  uint32_t id,object;
  size_t index;
  int visible,locked,initial;
} exr_pdf_layer;
typedef struct { exr_pdf_layer *groups; size_t count; } exr_pdf_layer_table;
exr_status exr_pdf_check_cms(const void *input,size_t size,const exr_pdf_signature_info *item,
  const unsigned char *contents,const exr_pdf_trust_options *policy,exr_pdf_signature_report *out,exr_error *error);
exr_status exr_pdf_check_trust_options(const exr_pdf_trust_options *policy,exr_error *error);
exr_status exr_pdf_check_certificates(const unsigned char *leaf,size_t leaf_size,const unsigned char *certs,size_t certs_size,
  const exr_pdf_trust_options *policy,exr_pdf_signature_report *out,exr_error *error);
int exr_pdf_utc_time(const unsigned char *bytes,size_t size);
exr_pdf_layer_table **exr_pdf_layer_slot(exr_pdf_file *file);
exr_status exr_pdf_prepare_layers(exr_pdf_file *file,exr_pdf_layer_table *table,exr_error *error);
exr_status exr_pdf_layer_hidden(exr_pdf_file *file,uint32_t raw,const exr_control *control,
                                 size_t *steps,unsigned *hidden,exr_error *e);
exr_status exr_pdf_show_group(exr_pdf_file *file,exr_pdf_layer_table *table,exr_pdf_layer *target,exr_error *e);
uint32_t exr_pdf_root(const exr_pdf_file *file);
/* Effective latest trailer values are borrowed and deliberately not resolved.
   Missing Info/ID are EXR_PDF_NONE. size is the latest declared /Size. */
typedef struct { size_t startxref,size; uint32_t root,info,id; } exr_pdf_revision_info;
void exr_pdf_revision(const exr_pdf_file *file,exr_pdf_revision_info *out);
/* Parser evidence, retained across operation_end; no global logging state. */
typedef struct { size_t hybrid_sections,last_xrefstm,encrypt_conflicts; } exr_pdf_xref_diagnostics;
void exr_pdf_xref_report(const exr_pdf_file *file,exr_pdf_xref_diagnostics *out);
exr_status exr_pdf_object_identity(const exr_pdf_file *file,uint32_t value,
  uint32_t *object,uint32_t *generation,exr_error *error);
/* Match a previously resolved reference to its terminal object. */
exr_status exr_pdf_resolved_identity(const exr_pdf_file *file,uint32_t raw,uint32_t value,
  uint32_t *object,uint32_t *generation,exr_error *error);
/* Appends a complete value without resolving references or copying streams.
   Keys are filtered only in the outermost dictionary. Failure restores size. */
exr_status exr_pdf_serialize(const exr_pdf_file *file,uint32_t value,
  const char *const *skip_keys,size_t skip_count,exr_buffer *out,
  const exr_control *control,exr_error *error);
/* Locale independent, finite PDF real syntax without exponent notation. */
exr_status exr_pdf_real(exr_buffer *out,double value,exr_error *error);
const exr_pdf_value *exr_pdf_value_at(const exr_pdf_file *file,uint32_t value);
const unsigned char *exr_pdf_bytes(const exr_pdf_file *file,uint32_t value,size_t *size);
int exr_pdf_name_is(const exr_pdf_file *file,uint32_t value,const char *name);
uint32_t exr_pdf_get(exr_pdf_file *file,uint32_t dict,const char *key);
size_t exr_pdf_ready_image_work(const exr_pdf_file *file,uint32_t image,size_t *values);
int exr_pdf_repeat_lookup_work(exr_pdf_file *file,size_t amount);
typedef struct { uint32_t dict,value; size_t work; char key[128]; } exr_pdf_last_resource;
uint32_t exr_pdf_resource_get(exr_pdf_file *file,uint32_t dict,const char *name,
                              exr_pdf_last_resource *last);
exr_status exr_pdf_resolve(exr_pdf_file *file,uint32_t value,uint32_t *out,exr_error *error);
exr_status exr_pdf_stream_data(exr_pdf_file *file,uint32_t stream,const unsigned char **data,
                                 size_t *size,exr_error *error);
/* Like stream_data, but the decoded bytes may survive exr_pdf_operation_end
   (bounded per file), so per-document resources such as font programs are not
   re-inflated on every page. */
exr_status exr_pdf_stream_data_retained(exr_pdf_file *file,uint32_t stream,const unsigned char **data,
                                          size_t *size,exr_error *error);
typedef enum { EXR_PDF_STREAM_RAW,EXR_PDF_STREAM_JPEG,EXR_PDF_STREAM_JPX } exr_pdf_stream_codec;
/* Decodes lossless prefixes and preserves a final image codec for the image
   decoder. Ordinary stream_data always rejects an encoded image tail. */
exr_status exr_pdf_image_payload(exr_pdf_file *file,uint32_t stream,const unsigned char **data,size_t *size,
                                  exr_pdf_stream_codec *codec,uint32_t *parameters,exr_error *error);
typedef struct { unsigned char *data; size_t capacity; } exr_pdf_image_buffer;
exr_status exr_pdf_preview_payload(exr_pdf_file *file,uint32_t image,size_t raster_bytes,const unsigned char **data,size_t *size,
                                  exr_pdf_stream_codec *codec,uint32_t *parameters,exr_pdf_image_buffer *buffer,exr_error *error);
unsigned char *exr_pdf_preview_take(exr_pdf_file *file,exr_pdf_image_buffer *buffer);
void exr_pdf_preview_release(exr_pdf_file *file,exr_pdf_image_buffer *buffer);
int exr_pdf_same_masked_image(exr_pdf_file *file,uint32_t a,uint32_t b,size_t *remaining);
/* Display-only box reduction of a simple 8-bit Flate image. The caller
   owns the reduced samples. Ordinary stream reads never see these bytes. */
exr_status exr_pdf_reduce_flate(exr_pdf_file *file,uint32_t stream,uint32_t *width,uint32_t *height,
                                unsigned channels,int tile,const unsigned char *palette,unsigned char **samples,exr_error *error);
/* Shared box-reduction grid and budget charge for display-only JPEG reduction. */
unsigned exr_pdf_reduce_step(uint32_t width,uint32_t height,int tile);
exr_status exr_pdf_reduce_room(exr_pdf_file *file,size_t encoded,size_t pixels,size_t bytes,exr_error *error);
typedef struct {
  uint32_t object,resources,contents,annotations;
  double media[4],crop[4],user_unit;
  unsigned rotation;
} exr_pdf_page_info;
exr_status exr_pdf_link_target(exr_pdf_file *file,uint32_t id,const exr_pdf_page_info *pages,size_t count,
  size_t *steps,char **target,int *external,exr_error *error);
exr_status exr_pdf_page_annotations(exr_pdf_file *file,uint32_t id,const exr_pdf_page_info *pages,size_t page_count,const exr_control *control,
  exr_page_annotation **out,size_t *count,exr_error *error);
/* A single stream borrows the file's bytes until operation_end or close.
   Multiple streams can split a token. Their contiguous copy belongs to the
   caller. Read exactly size bytes and free owned in both cases. */
typedef struct {
  const unsigned char *data;
  size_t size;
  unsigned char *owned;
} exr_pdf_page_content;
/* Caller frees the page snapshot. Object IDs borrow file. */
exr_status exr_pdf_pages(exr_pdf_file *file,exr_pdf_page_info **pages,size_t *count,exr_error *error);
/* Page tree nodes passed by earlier selections, so that each is examined only
   once. Starts as NULL and is reset by a failed selection. It holds object IDs
   of one file: free it no later than that file. */
typedef struct exr_pdf_tree_index exr_pdf_tree_index;
void exr_pdf_tree_free(exr_pdf_tree_index *tree);
exr_status exr_pdf_page_select(exr_pdf_file *file,exr_pdf_tree_index **tree,size_t index,uint32_t first_object,
  exr_pdf_page_info *out,exr_error *error);
exr_status exr_pdf_directory_count(exr_pdf_file *file,size_t *count,exr_error *error);
exr_status exr_pdf_page_index(exr_pdf_file *file,exr_pdf_page_info **pages,size_t *count,exr_error *error);
/* The caller owns all assigned labels, including on partial failure. */
exr_status exr_pdf_page_labels(exr_pdf_file *file,exr_fixed_page *pages,size_t count,size_t title_size,
  const exr_control *control,exr_error *error);
void exr_pdf_mark_page_stream(exr_pdf_file *file,uint32_t id);
exr_status exr_pdf_content(exr_pdf_file *file,uint32_t contents,exr_pdf_page_content *out,exr_error *error);
/* Operand arena and its IDs/bytes are borrowed only for the callback. */
typedef exr_status (*exr_pdf_operator_fn)(void *context,exr_pdf_file *operands,const char *operator_name,
                                         const uint32_t *values,size_t count,exr_error *error);
exr_status exr_pdf_content_ops(const void *data,size_t size,exr_pdf_operator_fn operation,void *context,
                               const exr_control *control,exr_error *error);
/* Inline image dictionaries live in the operand arena; ColorSpace names are
   resolved against the current page/Form resource dictionary. */
exr_status exr_pdf_content_ops_resources(exr_pdf_file *owner,uint32_t resources,const void *data,size_t size,
  exr_pdf_operator_fn operation,void *context,size_t *decode_budget,const exr_control *control,exr_error *error);
exr_status exr_pdf_syntax_ops(const void *data,size_t size,exr_pdf_operator_fn operation,void *context,
                              size_t maximum_operands,const exr_control *control,exr_error *error);
exr_status exr_pdf_cmap_ops(const void *data,size_t size,exr_pdf_operator_fn operation,void *context,
                            const exr_control *control,exr_error *error);
typedef struct exr_pdf_cmap exr_pdf_cmap;
exr_status exr_pdf_cmap_parse_fixed(const void *data,size_t size,unsigned width,const exr_control *control,exr_pdf_cmap **out,exr_error *error);
typedef struct { uint32_t code; unsigned code_bytes; char utf8[256]; size_t size; } exr_pdf_mapping;
typedef int (*exr_pdf_ucs2_fn)(const char *ordering,uint32_t cid,exr_pdf_mapping *text);
int exr_pdf_cjk_ucs2(const char *ordering,uint32_t cid,exr_pdf_mapping *text);
exr_status exr_pdf_cmap_parse_stream(exr_pdf_file *file,uint32_t stream,unsigned width,int fixed,
  exr_pdf_ucs2_fn lookup,const exr_control *control,exr_pdf_cmap **out,exr_error *error);
exr_status exr_pdf_cmap_parse(const void *data,size_t size,const exr_control *control,exr_pdf_cmap **out,exr_error *error);
exr_status exr_pdf_cmap_parse_width(const void *data,size_t size,unsigned code_bytes,const exr_control *control,exr_pdf_cmap **out,exr_error *error);
exr_status exr_pdf_cmap_parse_identity(const void *data,size_t size,const uint32_t *reverse,const exr_control *control,exr_pdf_cmap **out,exr_error *error);
int exr_pdf_cmap_simple_gap(const exr_pdf_cmap *map,unsigned code);
void exr_pdf_cmap_free(exr_pdf_cmap *map);
exr_status exr_pdf_cmap_next(const exr_pdf_cmap *map,const unsigned char *data,size_t size,size_t *at,
                            exr_pdf_mapping *out,exr_error *error);
/* Apply an explicit target to a code already delimited by the font's
   Encoding. An in-codespace hole leaves the supplied text unchanged. */
exr_status exr_pdf_cmap_apply(const exr_pdf_cmap *map,exr_pdf_mapping *text,int *mapped,exr_error *error);
int exr_pdf_cmap_utf16(const unsigned char *data,size_t size,char out[256],size_t *length);
size_t exr_pdf_encode_scalar(uint32_t cp,char out[256]);
/* The Encoding CMap determines character boundaries and CIDs independently
   of ToUnicode. One allocation per composite font, released with free(). */
typedef struct exr_pdf_cjk exr_pdf_cjk;
exr_status exr_pdf_cjk_open(const char *encoding,const char *ordering,unsigned *vertical,
                            exr_pdf_cjk **out,exr_error *error);
size_t exr_pdf_cjk_memory(const exr_pdf_cjk *map);
exr_status exr_pdf_cjk_decode(const exr_pdf_cjk *map,const unsigned char *data,size_t size,
                              exr_pdf_mapping *text,uint32_t *cid,exr_error *error);
int exr_pdf_cjk_identity(const exr_pdf_cjk *map);
typedef struct exr_pdf_font exr_pdf_font;
typedef enum { EXR_PDF_TYPE1,EXR_PDF_TRUETYPE,EXR_PDF_CID_TYPE0,EXR_PDF_CID_TYPE2,EXR_PDF_TYPE3 } exr_pdf_font_kind;
typedef struct {
  exr_pdf_font_kind kind; const char *base_name,*encoding_name,*program_type;
  const unsigned char *program; size_t program_size; unsigned composite,vertical,flags;
  unsigned rejected_program,first_char,width_count,program_index;
  double ascent,descent; /* Logical cell height in 1000-em units; descriptor or estimated. */
  double cap_height; /* Optional descriptor or standard font metric, in 1000-em units. */
  double type3_quad[8]; /* Declared FontBBox after its full normalized FontMatrix. */
  uint32_t dictionary;
} exr_pdf_font_info;
typedef struct {
  exr_pdf_mapping text; uint32_t cid,glyph; unsigned glyph_known;
  unsigned declared_width; /* Explicit /Widths, /W or /DW. */
  unsigned standard_width:1; /* Adobe core font metric in lieu of /Widths. */
  unsigned unicode_mapped:1; /* An explicit ToUnicode entry wins over font inference. */
  uint32_t fallback_scalar; /* Glyph identity before a semantic ToUnicode override. */
  double width,vertical_advance,vertical_x,vertical_y;
  const char *glyph_name;
} exr_pdf_character;
/* Font metadata/mapping are owned; decoded program bytes borrow the PDF file
   until close or exr_pdf_operation_end, whichever comes first (retained bytes
   may outlive the operation, but callers must not rely on it). */
typedef struct {
  void *library;
  void **book_storage;
  void *(*book_prepare)(void **storage,const exr_pdf_font_info *info,unsigned *slot);
  void (*book_finish)(void **storage,unsigned slot);
  int retain_face;
  unsigned glyph_paint_only;
} exr_pdf_font_session;
exr_status exr_pdf_font_open(exr_pdf_file *file,uint32_t dictionary,const exr_control *control,exr_pdf_font **out,exr_error *error);
exr_status exr_pdf_font_open_session(exr_pdf_file *file,uint32_t dictionary,exr_pdf_font_session *session,const exr_control *control,exr_pdf_font **out,exr_error *error);
void exr_pdf_font_session_clear(exr_pdf_font_session *session);
void exr_pdf_font_close(exr_pdf_font *font);
const exr_pdf_font_info *exr_pdf_font_description(const exr_pdf_font *font);
unsigned exr_pdf_font_style(const exr_pdf_font_info *info);
exr_status exr_pdf_font_next(const exr_pdf_font *font,const unsigned char *data,size_t size,size_t *at,
                             exr_pdf_character *out,exr_error *error);
exr_status exr_pdf_font_next_paint(const exr_pdf_font *font,const unsigned char *data,size_t size,size_t *at,
                                   exr_pdf_character *out,exr_error *error);
size_t exr_pdf_cmap_memory(const exr_pdf_cmap *map);
size_t exr_pdf_font_memory(const exr_pdf_font *font);
int exr_pdf_same_roman_subset(const exr_pdf_font *a,const exr_pdf_font *b);
/* Type3 metrics stay in normalized 1000-em text units. Matrix maps raw
   CharProc glyph coordinates to those units; an absent glyph is NONE. */
uint32_t exr_pdf_direct_proc(exr_pdf_file *file,const exr_pdf_font *font,unsigned code);
exr_status exr_pdf_font_type3(exr_pdf_file *file,const exr_pdf_font *font,uint32_t code,
  uint32_t *stream,uint32_t *resources,double matrix[6],exr_error *error);
/* Immutable normative facts; glyph names and encoded byte values are distinct
   from ToUnicode's semantic text. Unknown names/metrics return no mapping. */
const char *exr_pdf_encoding_glyph(const char *encoding,unsigned code);
int exr_pdf_mac_roman_code(const char *name,unsigned *code);
size_t exr_pdf_glyph_unicode(const char *name,int dingbats,char out[256]);
int exr_pdf_standard_font(const char *name);
/* Returns an owned font or NULL when built without the annotation fallback. */
exr_status exr_pdf_annotation_default_font(exr_font **out,exr_error *error);
/* A glyph also emits q, cm, f and Q. Count them against the Form reader's
   operation limit, independently of the number of outline path segments. */
static inline int exr_pdf_annotation_charge_glyph(size_t *used,size_t segments) {
  if(*used>1048576-4 || segments>1048576-4-*used) return 0;
  *used+=segments+4; return 1;
}
int exr_pdf_standard_width(const char *font,const char *glyph,double *width);
typedef enum { EXR_PDF_DEVICE_GRAY=1,EXR_PDF_DEVICE_RGB=3,EXR_PDF_DEVICE_CMYK=4 } exr_pdf_color_space;
typedef struct { exr_pdf_color_space space; double values[4],alpha; } exr_pdf_color;
/* Immutable source spaces shared by vector colours and image samples. CIE
   conversion targets fixed sRGB/D65; ICCBased uses its Alternate, not LUTs. */
typedef struct exr_pdf_colorspace exr_pdf_colorspace;
exr_status exr_pdf_colorspace_default(exr_pdf_file *file,uint32_t resources,exr_pdf_color_space device_space,
  const exr_control *control,exr_pdf_colorspace **out,exr_error *error);
exr_status exr_pdf_colorspace_open(exr_pdf_file *file,uint32_t value,exr_pdf_file *resource_file,
  uint32_t resources,const exr_control *control,exr_pdf_colorspace **out,exr_error *error);
/* Resolve the image's intent before opening its ICC profile. Call prepare
   before conversion unless the display path uses only the CMYK preview. */
exr_status exr_pdf_colorspace_open_image(exr_pdf_file *file,uint32_t value,exr_pdf_file *resource_file,
  uint32_t resources,unsigned intent,const exr_control *control,exr_pdf_colorspace **out,exr_error *error);
exr_status exr_pdf_colorspace_prepare_image(exr_pdf_colorspace *space,exr_pdf_file *resources,
  const exr_control *control,exr_error *error);
void exr_pdf_colorspace_free(exr_pdf_colorspace *space);
size_t exr_pdf_colorspace_memory(const exr_pdf_colorspace *space);
unsigned exr_pdf_colorspace_components(const exr_pdf_colorspace *space);
exr_pdf_color_space exr_pdf_colorspace_device(const exr_pdf_colorspace *space);
int exr_pdf_colorspace_indexed(const exr_pdf_colorspace *space);
int exr_pdf_colorspace_substituted(const exr_pdf_colorspace *space);
/* Resource-dependent colors cannot be reused by object ID alone. */
int exr_pdf_colorspace_cacheable(const exr_pdf_colorspace *space);
int exr_pdf_colorspace_uses_intent(const exr_pdf_colorspace *space);
int exr_pdf_colorspace_lazy_intent(const exr_pdf_colorspace *space);
#define EXR_PDF_MAX_COLORANTS 32u
void exr_pdf_colorspace_ranges(const exr_pdf_colorspace *space,double *ranges);
void exr_pdf_colorspace_initial(const exr_pdf_colorspace *space,double *values);
exr_status exr_pdf_colorspace_rgb(const exr_pdf_colorspace *space,const double *values,double rgb[3],exr_error *error);
exr_status exr_pdf_colorspace_rgb_intent(const exr_pdf_colorspace *space,const double *values,double rgb[3],unsigned intent,exr_error *error);
#define EXR_PDF_COLOR_BATCH 64u
int exr_pdf_colorspace_can_batch(const exr_pdf_colorspace *space);
int exr_pdf_colorspace_calrgb(const exr_pdf_colorspace *space);
typedef struct { uint16_t byte[3][256]; } exr_rgb8_levels;
int exr_pdf_colorspace_rgb8_levels(const exr_pdf_colorspace *space,const double *decode,
  unsigned intent,exr_rgb8_levels *levels);
/* Input scratch is count tightly packed samples, output is count RGB triples. */
exr_status exr_pdf_colorspace_rgb_batch(const exr_pdf_colorspace *space,double *samples,size_t count,double *rgb,
  unsigned intent,exr_error *error);
int exr_pdf_colorspace_display_batch_u8(const exr_pdf_colorspace *space,const double *samples,size_t count,
  unsigned char *rgb_u8,unsigned intent,exr_error *error,exr_status *out_status);
int exr_pdf_colorspace_rgb8_batch_u8(const exr_pdf_colorspace *space,const double *decode,
  const unsigned char *raw_rgb,size_t count,unsigned char *rgb_u8,unsigned intent,exr_error *error,exr_status *out_status);
int exr_pdf_colorspace_no_paint(const exr_pdf_colorspace *space);
size_t exr_pdf_colorspace_cost(const exr_pdf_colorspace *space);
/* One transfer function or four ordered output channels. The content
   walker owns the immutable lookup tables throughout a paint callback. */
typedef struct { unsigned char channel[4][256]; } exr_pdf_transfer;
typedef struct {
  exr_pdf_color fill,stroke; exr_vector_stroke_style line;exr_blend_mode blend;
  const exr_pdf_transfer *transfer;
  const double *dashes; size_t dash_count; double dash_phase,matrix[6];
  uint32_t smask; double smask_matrix[6]; /* 11.6.5.2 mask object and the CTM when it was set. */
  unsigned alpha_is_shape;
  unsigned intent; /* 8.6.5.8 rendering intent: 0 perceptual, 1 relative, 2 saturation, 3 absolute. */
  const int *image_cover; /* Borrowed device pixel rectangle, for native image callbacks only. */
  double page[2]; /* Translation of matrix on the whole page. Tracked only for callbacks.page. */
} exr_pdf_paint_state;
typedef struct {
  uint32_t form;
  int kind,group; /* Alpha (0) or Luminosity (1), and validated group flags. */
  unsigned count;
  double backdrop[4];
} exr_pdf_soft_mask;
exr_status exr_pdf_soft_mask_parse(exr_pdf_file *file,uint32_t mask,exr_pdf_soft_mask *out,exr_error *error);
exr_status exr_pdf_mask_group(exr_pdf_file *file,uint32_t group,int *flags,double *backdrop,exr_error *error);
exr_status exr_pdf_soft_mask_build(exr_pdf_file *file,uint32_t mask,const double set_matrix[6],
  unsigned width,unsigned height,unsigned char **out,exr_raster_work *work,size_t layer_budget,size_t *active_mask_bytes,const exr_control *control,exr_error *error);
typedef struct {
  const exr_pdf_font *font; exr_pdf_character character;
  double transform[6]; /* glyph coordinates in 1000 units to output space */
  size_t sequence; unsigned rendering_mode;
  char separator; /* Suggested separator before a repositioned horizontal glyph. */
  unsigned char paint_empty; /* Drawing-only: callback found no ink for this glyph. */
  exr_pdf_paint_state paint; /* Drawing walker only; text-only traversal skips paint state. */
} exr_pdf_text_glyph;
/* Glyph/font/name pointers are borrowed only during each streaming callback. */
typedef exr_status (*exr_pdf_text_fn)(void *context,const exr_pdf_text_glyph *glyph,exr_error *error);
enum { EXR_PDF_FILL=1,EXR_PDF_STROKE=2,EXR_PDF_CLIP=4 };
typedef struct {
  const exr_vector_segment *segments; size_t count; unsigned flags;
  exr_vector_rule rule; exr_pdf_paint_state paint;
} exr_pdf_path_paint;
typedef enum { EXR_PDF_SAVE,EXR_PDF_RESTORE,EXR_PDF_BEGIN_TEXT,EXR_PDF_END_TEXT } exr_pdf_state_event;
typedef exr_status (*exr_pdf_path_fn)(void *context,const exr_pdf_path_paint *path,exr_error *error);
typedef exr_status (*exr_pdf_state_fn)(void *context,exr_pdf_state_event event,exr_error *error);
typedef exr_status (*exr_pdf_group_begin_fn)(void *context,const exr_pdf_paint_state *paint,unsigned flags,exr_error *error);
typedef exr_status (*exr_pdf_image_fn)(void *context,exr_pdf_file *file,uint32_t image,exr_pdf_file *resource_file,uint32_t resources,const exr_pdf_paint_state *paint,exr_error *error);
/* A constant mesh with native inks and a partial outline arrives as its
   coverage: a one-channel bitmap of 0 or 255, with a 2 x 1 inks bitmap
   holding the CMYK inks and then the preview RGBA. Otherwise both bitmaps
   have four channels and the same size. */
typedef exr_status (*exr_pdf_shading_fn)(void *context,const exr_bitmap *bitmap,const exr_bitmap *inks,const double matrix[6],const exr_pdf_paint_state *paint,exr_error *error);
typedef exr_status (*exr_pdf_source_fn)(void *context,const exr_paint_source *source,const double matrix[6],const exr_pdf_paint_state *paint,exr_error *error);
exr_status exr_pdf_shading_mesh(exr_pdf_file *file,exr_pdf_file *resource_file,uint32_t resources,uint32_t value,int type,const double ctm[6],const exr_pdf_paint_state *paint,exr_raster_work *work,
  exr_pdf_shading_fn emit,void *context,unsigned native_cmyk,const exr_control *control,exr_error *error);
exr_status exr_pdf_shading_draw(exr_pdf_file *file,exr_pdf_file *resource_file,uint32_t resources,
  uint32_t value,const double ctm[6],const exr_pdf_paint_state *paint,exr_raster_work *work,exr_pdf_shading_fn emit,exr_pdf_source_fn source,void *context,unsigned native_cmyk,
  const exr_control *control,exr_error *error);
typedef struct {
  exr_pdf_text_fn glyph;exr_pdf_path_fn path;exr_pdf_state_fn state;exr_pdf_image_fn image;
  exr_pdf_shading_fn shading; /* optional: PDF sh operator */
  exr_pdf_group_begin_fn begin_group;exr_draw_layer_end_fn end_layer;
  exr_draw_image_space_fn image_space;
  exr_raster_work *work; /* Shared with the canvas and recursive soft-mask painters. */
  exr_pdf_source_fn source; /* Optional clip-wide procedural shading. */
  unsigned image_coverage; /* Internal fixed bitmap renderer can skip fully overwritten pixels. */
  const double *page; /* Initial translation before a tile origin was subtracted, or NULL. */
  const exr_pdf_transfer *initial_transfer; /* Inherited by coloured pattern cells. */
  int (*defer_group_transfer)(void *context,const exr_pdf_transfer *map);
} exr_pdf_draw_callbacks;
int exr_pdf_peek_image_cover(const exr_pdf_file *operands,double clip[4],double fill[4]);
const unsigned char *exr_pdf_content_tail(const exr_pdf_file *arena,size_t *length);
int exr_pdf_match_content(exr_pdf_file *arena,const unsigned char *bytes,size_t length);
unsigned exr_pdf_path_run(exr_pdf_file *arena,int lines,double values[32],size_t *work);
enum { EXR_PDF_GROUP_ISOLATED=1,EXR_PDF_GROUP_NONISOLATED=2,EXR_PDF_GROUP_KNOCKOUT=4,EXR_PDF_GROUP_GRAY=8,EXR_PDF_GROUP_CMYK=16,EXR_PDF_GROUP_RGB=32 };
/* Share the mapping across page, Form, appearance and soft-mask roots. */
static inline unsigned exr_pdf_group_flags(unsigned group) {
  return (group&EXR_PDF_GROUP_ISOLATED ? EXR_GROUP_ISOLATED : 0)|
    (group&EXR_PDF_GROUP_KNOCKOUT ? EXR_GROUP_KNOCKOUT : 0)|
    (group&EXR_PDF_GROUP_GRAY ? EXR_GROUP_GRAY : 0)|
    (group&EXR_PDF_GROUP_CMYK ? EXR_GROUP_CMYK : 0)|
    (group&EXR_PDF_GROUP_RGB ? EXR_GROUP_RGB : 0);
}
enum { EXR_PDF_GROUP_FORM_CONTEXT=0,EXR_PDF_GROUP_PAGE_CONTEXT=1,EXR_PDF_GROUP_MASK_CONTEXT=2 };
exr_status exr_pdf_group_rgb(exr_pdf_file *file,uint32_t group,int page,int *present,exr_error *error);
exr_status exr_pdf_text_ops(exr_pdf_file *file,uint32_t resources,const void *data,size_t size,
                            exr_pdf_text_fn glyph,void *context,const exr_control *control,exr_error *error);
typedef struct { size_t start,end; } exr_pdf_text_cursor;
exr_status exr_pdf_marked_text_ops(exr_pdf_file *file,uint32_t resources,const void *data,size_t size,
  exr_pdf_text_fn glyph,void *context,const exr_pdf_text_cursor *cursor,exr_pdf_mcid_range **ranges,size_t *count,const exr_control *control,exr_error *error);
unsigned exr_pdf_tex_fragment(const exr_pdf_font_info *font,const exr_pdf_character *ch);
uint32_t exr_pdf_blackboard_scalar(exr_pdf_file *file,const exr_pdf_font *font,unsigned code);
uint32_t exr_pdf_component_scalar(const exr_pdf_font *font,unsigned id);
int exr_pdf_unmapped_identity(const exr_pdf_font *font);
uint32_t exr_pdf_supplement_scalar(const exr_pdf_font *font,unsigned code);
exr_status exr_pdf_tex_compose(exr_buffer *text,exr_text_region *regions,size_t *n,
  exr_pdf_mcid_range *ranges,size_t count,const exr_control *control,exr_error *error);
/* All event arrays/pointers are borrowed only during their callback. Path points
   already include construction-time CTMs; paint.matrix is the painting-time CTM. */
exr_status exr_pdf_draw_ops(exr_pdf_file *file,uint32_t resources,const void *data,size_t size,
                            const double initial[6],const exr_pdf_draw_callbacks *callbacks,void *context,
                            const exr_control *control,exr_error *error);
exr_status exr_pdf_draw_ops_session(exr_pdf_file *file,uint32_t resources,const void *data,size_t size,
                                    const double initial[6],const exr_pdf_draw_callbacks *callbacks,void *context,
                                    exr_pdf_font_session *fonts,const exr_control *control,exr_error *error);
/* CBZ memory takes ownership of bytes on every path. File keeps a lazy source. */
exr_status exr_cbz_open_owned(unsigned char *data,size_t size,const char *title,
  const exr_fixed_open_options *options,exr_fixed_document **out,exr_error *error);
exr_status exr_cbz_open_file(const char *path,const char *title,
  const exr_fixed_open_options *options,exr_fixed_document **out,exr_error *error);
exr_status exr_cbz_open_source(const exr_source *source,const char *title,
  const exr_fixed_open_options *options,int take_ownership,exr_fixed_document **out,exr_error *error);
exr_status exr_fixed_open_options_copy(const exr_fixed_open_options *input,exr_fixed_open_options *out,exr_error *error);
exr_status exr_fixed_open_mapped(exr_format format,exr_mapping *mapping,const exr_fixed_open_options *options,
                                 exr_fixed_document **out,exr_error *error);


#endif
