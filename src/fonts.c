/* SPDX-License-Identifier: MIT */
#include "font_internal.h"
#include "css_internal.h"
#include <ctype.h>

#include "opentype_internal.h"
#include FT_SYNTHESIS_H
#include FT_PARAMETER_TAGS_H
/* Font instances own their immutable face/variation identities. The LRU shares
   a 2 MiB ceiling across all faces, including metadata, and is optional on OOM. */
#define GLYPH_CACHE_LIMIT (2u * 1024u * 1024u)
struct exr_glyph_cache {
  exr_cached_glyph *buckets[256], *first, *last;
  size_t bytes;
};
static unsigned glyph_bucket(size_t face,uint32_t glyph,FT_F26Dot6 size,unsigned flags) {
  return (unsigned)(glyph*2654435761u+(uint32_t)size*2246822519u+face*31u+flags*17u)&255u;
}
static void glyph_unlink(struct exr_glyph_cache *cache,exr_cached_glyph *entry) {
  if(entry->previous) entry->previous->next=entry->next; else cache->first=entry->next;
  if(entry->next) entry->next->previous=entry->previous; else cache->last=entry->previous;
}
static void glyph_front(struct exr_glyph_cache *cache,exr_cached_glyph *entry) {
  entry->previous=NULL;entry->next=cache->first;
  if(cache->first) cache->first->previous=entry; else cache->last=entry;
  cache->first=entry;
}
exr_cached_glyph *exr_glyph_cache_find(exr_font *font,size_t face,uint32_t glyph,FT_F26Dot6 size,unsigned flags) {
  struct exr_glyph_cache *cache=font->raster_cache;
  exr_cached_glyph *entry;
  font->cache_stats.glyph_requests++;
  if(!cache) { font->cache_stats.glyph_misses++;return NULL; }
  for(entry=cache->buckets[glyph_bucket(face,glyph,size,flags)];entry;entry=entry->hash_next)
    if(entry->face==face && entry->glyph==glyph && entry->size==size && entry->flags==flags) {
      font->cache_stats.glyph_hits++;
      glyph_unlink(cache,entry);glyph_front(cache,entry);return entry;
    }
  font->cache_stats.glyph_misses++;
  return NULL;
}
void exr_glyph_cache_store(exr_font *font,size_t face,uint32_t glyph,FT_F26Dot6 size,unsigned flags,
                           FT_GlyphSlot slot,size_t work) {
  struct exr_glyph_cache *cache=font->raster_cache;
  exr_cached_glyph *entry;
  size_t pitch,bytes; unsigned row,bucket=glyph_bucket(face,glyph,size,flags);
  if(slot->bitmap.pixel_mode!=FT_PIXEL_MODE_GRAY && slot->bitmap.pixel_mode!=FT_PIXEL_MODE_MONO) return;
  if(slot->bitmap.pitch==INT_MIN) return;
  pitch=(size_t)abs(slot->bitmap.pitch);
  if(pitch>GLYPH_CACHE_LIMIT || slot->bitmap.rows>GLYPH_CACHE_LIMIT/(pitch ? pitch : 1)) return;
  bytes=sizeof(*entry)+pitch*slot->bitmap.rows;
  if(bytes>GLYPH_CACHE_LIMIT-sizeof(*cache)) return;
  if(!cache) {
    cache=calloc(1,sizeof(*cache));if(!cache) return;
    cache->bytes=sizeof(*cache);font->raster_cache=cache;
  }
  entry=malloc(bytes);if(!entry) return;
  while(cache->last && cache->bytes>GLYPH_CACHE_LIMIT-bytes) {
    exr_cached_glyph *old=cache->last,**link=&cache->buckets[old->bucket];
    while(*link!=old) link=&(*link)->hash_next;
    *link=old->hash_next;glyph_unlink(cache,old);cache->bytes-=old->bytes;free(old);
    font->cache_stats.glyph_evictions++;
  }
  memset(entry,0,sizeof(*entry));
  entry->face=face;entry->glyph=glyph;entry->size=size;entry->flags=flags;entry->bucket=bucket;
  entry->bytes=bytes;entry->work=work;entry->left=slot->bitmap_left;entry->top=slot->bitmap_top;
  entry->bitmap=slot->bitmap;entry->bitmap.buffer=(unsigned char *)(entry+1);entry->bitmap.pitch=(int)pitch;
  for(row=0;row<slot->bitmap.rows;row++)
    if(pitch) memcpy(entry->bitmap.buffer+row*pitch,slot->bitmap.buffer+(ptrdiff_t)row*slot->bitmap.pitch,pitch);
  entry->hash_next=cache->buckets[bucket];cache->buckets[bucket]=entry;
  glyph_front(cache,entry);cache->bytes+=bytes;
}
#include FT_TRUETYPE_TABLES_H

FT_Error exr_font_face_open(FT_Library library,const void *data,size_t size,unsigned face_index,FT_Face *out) {
  FT_Parameter parameter={FT_PARAM_TAG_IGNORE_SBIX,NULL}; FT_Open_Args open={0};
  open.flags=FT_OPEN_MEMORY|FT_OPEN_PARAMS; open.memory_base=data; open.memory_size=(FT_Long)size;
  open.num_params=1; open.params=&parameter;
  return FT_Open_Face(library,&open,(FT_Long)face_index,out);
}
int exr_font_face_supported(FT_Face face) {
  FT_ULong data=0,locations=0;
  return FT_IS_SCALABLE(face) || (FT_IS_SFNT(face) && FT_HAS_COLOR(face) && face->num_fixed_sizes>0 && face->num_fixed_sizes<=256 &&
    !FT_Load_Sfnt_Table(face,FT_MAKE_TAG('C','B','D','T'),0,NULL,&data) && data>=4 &&
    !FT_Load_Sfnt_Table(face,FT_MAKE_TAG('C','B','L','C'),0,NULL,&locations) && locations>=8);
}
static int bitmap_metrics(exr_face *face) {
  const TT_Header *head=FT_Get_Sfnt_Table(face->face,ft_sfnt_head);
  const TT_HoriHeader *hori=FT_Get_Sfnt_Table(face->face,ft_sfnt_hhea);
  const TT_VertHeader *vert=FT_Get_Sfnt_Table(face->face,ft_sfnt_vhea); FT_ULong size=0;
  if(!head || !head->Units_Per_EM || !hori || !hori->number_Of_HMetrics || hori->number_Of_HMetrics>face->face->num_glyphs) return 0;
  face->design_units=head->Units_Per_EM; face->hmetrics=hori->number_Of_HMetrics;
  if(FT_Load_Sfnt_Table(face->face,FT_MAKE_TAG('h','m','t','x'),0,NULL,&size) ||
     size<4*(uint64_t)face->hmetrics+2*((uint64_t)face->face->num_glyphs-face->hmetrics)) return 0;
  if(vert) {
    size=0;
    face->vmetrics=vert->number_Of_VMetrics;
    if(!face->vmetrics || face->vmetrics>(uint64_t)face->face->num_glyphs ||
       FT_Load_Sfnt_Table(face->face,FT_MAKE_TAG('v','m','t','x'),0,NULL,&size) ||
       size<4*(uint64_t)face->vmetrics+2*((uint64_t)face->face->num_glyphs-face->vmetrics)) return 0;
  }
  return 1;
}
static exr_status create_font(const exr_font_input *inputs,exr_font_blob *const *blobs,size_t borrowed,
                              size_t count,int unicode,size_t limit,exr_font **out,exr_error *e) {
  exr_font *font;
  size_t i, total = 0;
  exr_status status = EXR_FONT;
  const char *message = unicode ? "Font must contain a supported Unicode face" : "Font must contain a supported face";
  if (!out)
    return exr_fail(e, EXR_ARGUMENT, "Missing font output");
  *out = NULL;
  if (!inputs || !count)
    return exr_fail(e, EXR_ARGUMENT, "Missing font inputs");
  if (count > 32)
    return exr_fail(e, EXR_LIMIT, "Font list exceeds 32 faces");
  for (i = 0; i < count; i++) {
    if (!inputs[i].data || !inputs[i].size || inputs[i].face_index > INT_MAX)
      return exr_fail(e, EXR_ARGUMENT, "Invalid font input");
    if (inputs[i].size > limit - total)
      return exr_fail(e, EXR_LIMIT, "Font bytes exceed %u MiB", (unsigned)(limit / (1024 * 1024)));
    total += inputs[i].size;
  }
  font = calloc(1, sizeof(*font));
  if (!font)
    return exr_fail(e, EXR_MEMORY, "Font allocation failed");
  font->refs = 1;
  font->faces = calloc(count, sizeof(*font->faces));
  if (!font->faces) {
    status = EXR_MEMORY;
    message = "Font list allocation failed";
    goto bad;
  }
  font->count = font->base_count = count;
  font->borrowed_count = borrowed;
  if (FT_Init_FreeType(&font->library))
    goto bad;
  for (i = 0; i < count; i++) {
    exr_face *face = &font->faces[i];
    if (i < borrowed) {
      face->bytes = (unsigned char *)inputs[i].data;
    } else if (blobs) {
      face->blob = blobs[i]; blobs[i]->refs++;
      face->bytes = blobs[i]->data;
    } else {
      face->bytes = malloc(inputs[i].size);
      if (!face->bytes) {
        status = EXR_MEMORY;
        message = "Font data allocation failed";
        goto bad;
      }
      memcpy(face->bytes, inputs[i].data, inputs[i].size);
    }
    face->bytes_size = inputs[i].size;
    face->scope = SIZE_MAX;
    /* sbix images use the shared PNG/JPEG decoder; keep scalable text metrics. */
    if (exr_font_face_open(font->library,face->bytes,inputs[i].size,inputs[i].face_index,&face->face) ||
        !exr_font_face_supported(face->face))
      goto bad;
    face->bitmap_only=!FT_IS_SCALABLE(face->face); face->bitmap_scale_y=1;
    face->design_units=face->face->units_per_EM;
    if((face->bitmap_only && !bitmap_metrics(face)) || !face->design_units) goto bad;
    if (FT_Select_Charmap(face->face, FT_ENCODING_UNICODE)) {
      if (unicode) goto bad;
      /* Codepoint lookup must not mistake an arbitrary encoding for Unicode. */
      face->face->charmap = NULL;
    }
    if (face->face->family_name)
      snprintf(face->family, sizeof(face->family), "%s", face->face->family_name);
    face->style_flags = ((face->face->style_flags & FT_STYLE_FLAG_BOLD) ? 1u : 0u) |
                         ((face->face->style_flags & FT_STYLE_FLAG_ITALIC) ? 2u : 0u);
    if (face->face->num_glyphs > 0 && face->face->num_glyphs <= 65536) {
      face->metric_count = (size_t)face->face->num_glyphs;
      face->advances = calloc(face->metric_count, sizeof(*face->advances));
      face->measured = calloc(face->metric_count, 1);
      if (!face->advances || !face->measured) {
        status = EXR_MEMORY;
        message = "Font metrics allocation failed";
        goto bad;
      }
    }
  }
  *out = font;
  return exr_fail(e, EXR_OK, "");
bad:
  exr_font_free(font);
  return exr_fail(e, status, "%s", message);
}
exr_status exr_font_create(const exr_font_input *inputs,size_t count,exr_font **out,exr_error *e) {
  return create_font(inputs,NULL,0,count,1,EXR_MAX_INPUT,out,e);
}
exr_status exr_font_create_borrowed(const exr_font_input *inputs,size_t count,
                                    void *context,exr_context_release_fn release,exr_font **out,exr_error *e) {
  exr_status status;
  if (!release) {
    if (out) *out = NULL;
    return exr_fail(e,EXR_ARGUMENT,"Missing font release callback");
  }
  status = create_font(inputs,NULL,count,count,1,EXR_MAX_INPUT,out,e);
  if (status == EXR_OK) {
    (*out)->source_context = context;
    (*out)->source_release = release;
  }
  return status;
}
/* An embedded book font needs its own face state but can share immutable
   bytes with the retained base font. The tail is decoded from the book. */
exr_status exr_font_extend(exr_font *fallback,const exr_font_input *inputs,size_t base,
                           size_t count,exr_font **out,exr_error *e) {
  size_t limit = fallback->manager_order ? EXR_FONT_MANAGER_MAX_BYTES : EXR_MAX_INPUT;
  exr_status status = create_font(inputs,NULL,base,count,1,limit,out,e);
  if (status == EXR_OK) {
    (*out)->base_count = base;
    (*out)->manager_order = fallback->manager_order;
    (*out)->manager_required = fallback->manager_required;
    (*out)->fallback = fallback;
    exr_font_ref(fallback);
  }
  return status;
}
exr_status exr_font_create_glyphs(const exr_font_input *inputs,size_t count,exr_font **out,exr_error *e) {
  return create_font(inputs,NULL,0,count,0,EXR_MAX_INPUT,out,e);
}
exr_status exr_font_create_managed(const exr_font_input *inputs,size_t count,exr_font **out,exr_error *e) {
  return create_font(inputs,NULL,0,count,1,EXR_FONT_MANAGER_MAX_BYTES,out,e);
}
exr_font_blob *exr_font_blob_take(unsigned char *data,size_t size) {
  exr_font_blob *blob=malloc(sizeof(*blob));
  if(!blob) { free(data); return NULL; }
  blob->refs=1; blob->size=size; blob->data=data; return blob;
}
void exr_font_blob_release(exr_font_blob *blob) {
  if(blob && !--blob->refs) { free(blob->data); free(blob); }
}
exr_status exr_font_create_shared(exr_font_blob *const *blobs,const unsigned *face_index,size_t count,exr_font **out,exr_error *e) {
  exr_font_input inputs[32]; size_t i;
  if(!blobs || !face_index || count>32) return exr_fail(e,EXR_ARGUMENT,"Invalid shared font inputs");
  for(i=0;i<count;i++) {
    if(!blobs[i]) return exr_fail(e,EXR_ARGUMENT,"Invalid shared font inputs");
    inputs[i]=(exr_font_input){blobs[i]->data,blobs[i]->size,face_index[i]};
  }
  /* Shared blobs are already charged once by their owner; each font only
     borrows them, so the per-font byte limit is not the residency limit. */
  return create_font(inputs,blobs,0,count,1,SIZE_MAX,out,e);
}
exr_status exr_font_open(const char *path, exr_font **out, exr_error *e) {
  unsigned char *bytes = NULL;
  size_t size;
  exr_status status;
  if (!out)
    return exr_fail(e, EXR_ARGUMENT, "Missing font output");
  *out = NULL;
  if (!path)
    return exr_fail(e, EXR_ARGUMENT, "Missing font path");
  status = exr_read(path, &bytes, &size, e);
  if (status == EXR_OK) {
    exr_font_input input = {bytes, size, 0};
    /* exr_read owns these bytes. Share them with the face instead of
       copying the entire file, including tables the face may never use. */
    exr_font_blob *blob = exr_font_blob_take(bytes, size);
    if (!blob)
      return exr_fail(e, EXR_MEMORY, "Font file allocation failed");
    status = create_font(&input, &blob, 0, 1, 1, EXR_MAX_INPUT, out, e);
    exr_font_blob_release(blob);
  }
  return status;
}
size_t exr_font_count(const exr_font *font) { return font ? font->count : 0; }
exr_status exr_font_cache_stats_get(const exr_font *font,exr_font_cache_stats *out,exr_error *e) {
  if(!font || !out || out->struct_size<sizeof(*out))
    return exr_fail(e,EXR_ARGUMENT,"Invalid font cache statistics output");
  *out=font->cache_stats;out->struct_size=sizeof(*out);
  return exr_fail(e,EXR_OK,"");
}
int exr_font_has_glyph(const exr_font *font, size_t index, uint32_t cp) {
  return font && index < font->count && cp <= 0x10ffff && !(cp >= 0xd800 && cp <= 0xdfff) &&
         FT_Get_Char_Index(font->faces[index].face, cp) != 0;
}
void exr_font_free(exr_font *f) {
  size_t i;
  if (f && --f->refs) return;
  if (f) {
    if(f->raster_cache) {
      exr_cached_glyph *entry=f->raster_cache->first;
      while(entry) { exr_cached_glyph *next=entry->next;free(entry);entry=next; }
      free(f->raster_cache);
    }
    for (i = 0; i < f->count; i++) {
      exr_face *face = &f->faces[i];
      exr_ot_free(face);
      exr_font_bitmaps_free(face);
      exr_font_svg_free(face);
      if (face->face)
        FT_Done_Face(face->face);
      free(face->advances);
      free(face->measured);
      if (face->blob) exr_font_blob_release(face->blob);
      else if (i >= f->borrowed_count) free(face->bytes);
    }
    if (f->library)
      FT_Done_FreeType(f->library);
    exr_font_free(f->fallback);
    if (f->source_release) f->source_release(f->source_context);
    free(f->faces);
    free(f);
  }
}
void exr_font_ref(exr_font *f) { if (f) f->refs++; }
exr_status exr_font_source(const exr_font *font, size_t index, exr_font_input *out, exr_error *e) {
  if (!out) return exr_fail(e, EXR_ARGUMENT, "Missing font source output");
  memset(out, 0, sizeof(*out));
  if (!font || index >= font->count) return exr_fail(e, EXR_ARGUMENT, "Invalid font source index");
  *out = (exr_font_input){font->faces[index].bytes, font->faces[index].bytes_size,
                           (size_t)font->faces[index].face->face_index};
  return exr_fail(e, EXR_OK, "");
}
int exr_font_size(exr_face *font, float pixels) {
  FT_F26Dot6 size = (FT_F26Dot6)lroundf(pixels * 64);
  if (font->metric_size == size)
    return 0;
  if(font->bitmap_only) {
    int i,selected=-1; double best=0;
    for(i=0;i<font->face->num_fixed_sizes;i++) {
      double ppem=font->face->available_sizes[i].y_ppem/64.0;
      if(ppem<=0) return 1;
      if(selected<0 || (ppem>=pixels && (best<pixels || ppem<best)) || (ppem<pixels && best<pixels && ppem>best)) { selected=i; best=ppem; }
    }
    if(selected<0 || FT_Select_Size(font->face,selected) || !font->face->size->metrics.x_ppem || !font->face->size->metrics.y_ppem) return 1;
    font->bitmap_scale_y=pixels/font->face->size->metrics.y_ppem;
  } else if(FT_Set_Char_Size(font->face,0,size,72,72)) return 1;
  font->metric_size = size;
  if (font->measured)
    memset(font->measured, 0, font->metric_count);
  return 0;
}
static int measure(exr_face *font, uint32_t glyph, unsigned flags, int vertical, float *advance) {
  unsigned key;
  flags &= EXR_GLYPH_BOLD | EXR_GLYPH_ITALIC;
  key = flags + 1 + (vertical ? 4u : 0u);
  if (glyph < font->metric_count && font->measured[glyph] == key) {
    *advance = font->advances[glyph];
    return 0;
  }
  if(font->bitmap_only) {
    unsigned metrics=vertical ? font->vmetrics : font->hmetrics;
    if(!metrics) *advance=(float)font->metric_size/64;
    else {
      unsigned char bytes[2]; FT_ULong n=2; uint32_t index=glyph<metrics ? glyph : metrics-1;
      if(FT_Load_Sfnt_Table(font->face,vertical ? FT_MAKE_TAG('v','m','t','x') : FT_MAKE_TAG('h','m','t','x'),(FT_Long)index*4,bytes,&n) || n!=2) return 1;
      *advance=((unsigned)bytes[0]*256+bytes[1])*(float)font->metric_size/(64*font->design_units);
    }
  } else {
    if (FT_Load_Glyph(font->face, glyph, vertical ? FT_LOAD_VERTICAL_LAYOUT : FT_LOAD_DEFAULT)) return 1;
    if(flags&1) FT_GlyphSlot_Embolden(font->face->glyph);
    *advance=(float)(vertical ? font->face->glyph->advance.y : font->face->glyph->advance.x)/64;
    if(vertical && !FT_HAS_VERTICAL(font->face)) *advance=(float)font->metric_size/64;
  }
  if (glyph < font->metric_count) {
    font->advances[glyph] = *advance;
    font->measured[glyph] = (unsigned char)key;
  }
  return 0;
}
int exr_measure(exr_face *font, uint32_t glyph, unsigned flags, float *advance) {
  return measure(font, glyph, flags, 0, advance);
}
int exr_measure_vertical(exr_face *font, uint32_t glyph, unsigned flags, float *advance) {
  return measure(font, glyph, flags, 1, advance);
}
float exr_kern(exr_face *f, uint32_t left, uint32_t right) {
  FT_Vector v = {0};
  if (left && right && FT_HAS_KERNING(f->face))
    FT_Get_Kerning(f->face,left,right,f->bitmap_only ? FT_KERNING_UNSCALED : FT_KERNING_DEFAULT,&v);
  return f->bitmap_only ? (float)v.x*(float)f->metric_size/(64*f->design_units) : (float)v.x/64;
}

static int ws(unsigned char c) { return c == ' ' || (c >= 9 && c <= 13); }
static int same(const char *s, size_t n, const char *word) {
  size_t i;
  if (strlen(word) != n) return 0;
  for (i = 0; i < n; i++)
    if (tolower((unsigned char)s[i]) != tolower((unsigned char)word[i])) return 0;
  return 1;
}
int exr_family_equal(const char *a, const char *b) { return same(a, strlen(a), b); }
int exr_family_next(const char *s, size_t *at, char out[128]) {
  size_t i = *at, start, end;
  int quote = 0;
  while (ws((unsigned char)s[i])) i++;
  if (!s[i]) return 0;
  if (s[i] == '\'' || s[i] == '"') quote = s[i++];
  start = i;
  while (s[i] && (quote ? s[i] != quote : s[i] != ',')) {
    if (s[i] == '\\' && s[i + 1]) i++;
    else if (!quote && (s[i] == '\'' || s[i] == '"' || s[i] == '(' ||
                       s[i] == ')' || s[i] == ';' || s[i] == '{' || s[i] == '}')) return -1;
    i++;
  }
  end = i;
  if (quote) { if (s[i] != quote) return -1; i++; }
  else while (end > start && ws((unsigned char)s[end - 1])) end--;
  while (ws((unsigned char)s[i])) i++;
  if (s[i] && s[i] != ',') return -1;
  if (!exr_css_unescape(s + start, end - start, out, 128)) return -1;
  if (!quote) {
    size_t a, b = 0;
    for (a = 0; out[a]; a++) {
      if (ws((unsigned char)out[a])) {
        if (b && out[b - 1] != ' ') out[b++] = ' ';
      } else out[b++] = out[a];
    }
    if (b && out[b - 1] == ' ') b--;
    out[b] = 0;
    if (!b) return -1;
  }
  if (s[i] == ',') {
    i++;
    while (ws((unsigned char)s[i])) i++;
    if (!s[i]) return -1;
  }
  *at = i;
  return 1;
}
size_t exr_font_order(const exr_font *f, const char *list, unsigned flags,
                       size_t chapter, size_t order[32]) {
  char family[128];
  size_t at = 0, count = 0, i;
  uint32_t seen = 0;
  unsigned score;
  while (list && exr_family_next(list, &at, family) == 1) {
    for (score = 0; score < 4; score++) {
      for (i = f->count; i; i--) {
        size_t index = i - 1 < f->base_count ? f->base_count - i : i - 1;
        const exr_face *face = &f->faces[index];
        if ((seen & (UINT32_C(1) << index)) ||
            (f->manager_order && index < f->base_count) ||
            (face->scope != SIZE_MAX && face->scope != chapter) ||
            !exr_family_equal(family, face->family) || ((flags ^ face->style_flags) & 3) != score)
          continue;
        seen |= UINT32_C(1) << index;
        order[count++] = index;
      }
    }
  }
  for (i = 0; i < f->base_count; i++)
    if (!(seen & (UINT32_C(1) << i))) order[count++] = i;
  return count;
}
