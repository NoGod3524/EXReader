/* SPDX-License-Identifier: MIT */
#include "exreader.h"
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static exr_error error;
static unsigned checks;
static exr_font *font;
#define CHECK(x) do { checks++; if (!(x)) { \
  fprintf(stderr, "line %d: %s (%d: %s)\n", __LINE__, #x, (int)error.code, error.message); \
  exit(1); } } while (0)
#define OK(x) CHECK((x) == EXR_OK)

static void same_page(const exr_layout *actual, const exr_layout *expected) {
  size_t count, expected_count, i;
  const exr_page *a = exr_layout_pages(actual, &count);
  const exr_page *b = exr_layout_pages(expected, &expected_count);
  const exr_glyph *ga, *gb;
  exr_bitmap ba = {0}, bb = {0};
  CHECK(count == 1 && expected_count == 1);
  CHECK(a->start == b->start && a->end == b->end && a->line_count == b->line_count);
  ga = exr_layout_glyphs(actual, &count);
  gb = exr_layout_glyphs(expected, &expected_count);
  CHECK(count == expected_count);
  for (i = 0; i < count; i++) {
    CHECK(ga[i].start == gb[i].start && ga[i].end == gb[i].end);
    CHECK(ga[i].codepoint == gb[i].codepoint && ga[i].glyph == gb[i].glyph);
    CHECK(ga[i].x == gb[i].x && ga[i].baseline == gb[i].baseline && !ga[i].page);
  }
  OK(exr_render_page(actual, font, 0, &ba, &error));
  OK(exr_render_page(expected, font, 0, &bb, &error));
  CHECK(ba.width == bb.width && ba.height == bb.height && ba.stride == bb.stride);
  CHECK(!memcmp(ba.pixels, bb.pixels, (size_t)ba.stride * ba.height));
  exr_bitmap_free(&ba);
  exr_bitmap_free(&bb);
}

static exr_document *document(void) {
  const char *style = "margin:0;page-break-before:always;line-height:20px";
  exr_attribute attrs[5];
  exr_node_input nodes[12] = {
      {EXR_NODE_DOCUMENT, SIZE_MAX, NULL, NULL, NULL, 0},
      {EXR_NODE_CHAPTER, 0, NULL, NULL, NULL, 0}};
  char large[513];
  exr_chapter_input chapter = {"pages", "pages.unit", 1, 1};
  exr_document_input input = {"Page cache", nodes, 12, &chapter, 1, NULL, 0};
  exr_document *doc = NULL;
  size_t i;
  memset(large, 'A', sizeof(large) - 1);
  large[sizeof(large) - 1] = 0;
  for (i = 0; i < 5; i++) {
    size_t n = 2 + 2 * i;
    attrs[i] = (exr_attribute){"style", style};
    nodes[n] = (exr_node_input){EXR_NODE_PARAGRAPH, 1, NULL, NULL, &attrs[i], 1};
    nodes[n + 1] = (exr_node_input){EXR_NODE_TEXT, n, NULL, i == 2 ? large : "AAAA", NULL, 0};
  }
  OK(exr_document_create(&input, &doc, &error));
  return doc;
}

static void modes(exr_document *doc, const exr_layout_config *config) {
  exr_pager *pager = NULL;
  exr_layout *owned = (exr_layout *)(uintptr_t)1;
  const exr_layout *borrowed = (const exr_layout *)(uintptr_t)1;
  CHECK(!exr_pager_cached_count(NULL) && !exr_pager_cached_bytes(NULL));
  CHECK(exr_pager_set_cache(NULL, 1, 0, &error) == EXR_ARGUMENT);
  CHECK(exr_pager_get(NULL, 0, &borrowed, &error) == EXR_ARGUMENT && !borrowed);
  OK(exr_pager_create(doc, font, config, &pager, &error));
  CHECK(exr_pager_set_cache(pager, 0, 0, &error) == EXR_ARGUMENT);
  CHECK(exr_pager_set_cache(pager, 65, 0, &error) == EXR_ARGUMENT);
  OK(exr_pager_next(pager, &owned, &error));
  CHECK(owned && !exr_pager_cached_count(pager));
  CHECK(exr_pager_get(pager, 0, &borrowed, &error) == EXR_ARGUMENT && !borrowed);
  CHECK(exr_pager_set_cache(pager, 1, 0, &error) == EXR_ARGUMENT);
  exr_layout_free(owned);
  exr_pager_free(pager);
  OK(exr_pager_create(doc, font, config, &pager, &error));
  OK(exr_pager_set_cache(pager, 2, 0, &error));
  CHECK(exr_pager_next(pager, &owned, &error) == EXR_ARGUMENT && !owned);
  CHECK(exr_pager_get(pager, 0, NULL, &error) == EXR_ARGUMENT);
  OK(exr_pager_get(pager, 0, &borrowed, &error));
  CHECK(borrowed && exr_pager_cached_count(pager) == 1);
  CHECK(exr_pager_next(pager, &owned, &error) == EXR_ARGUMENT && !owned);
  exr_pager_free(pager);
}

static void continuation(exr_document *doc, const exr_layout_config *config,
                           exr_layout *const *expected) {
  exr_pager *pager = NULL;
  const exr_layout *page = NULL, *first;
  size_t before, bytes;
  OK(exr_pager_create(doc, font, config, &pager, &error));
  OK(exr_pager_get(pager, 0, &page, &error));
  first = page;
  bytes = exr_layout_memory_size(page);
  CHECK(exr_pager_cached_count(pager) == 1 && exr_pager_cached_bytes(pager) == bytes);
  same_page(page, expected[0]);
  before = exr_pager_position(pager);
  OK(exr_pager_get(pager, 0, &page, &error));
  CHECK(page == first && exr_pager_position(pager) == before);
  CHECK(exr_pager_cached_bytes(pager) == bytes);
  OK(exr_pager_get(pager, 1, &page, &error));
  CHECK(exr_pager_position(pager) > before && exr_pager_cached_count(pager) == 1);
  same_page(page, expected[1]);
  OK(exr_pager_get(pager, 3, &page, &error));
  same_page(page, expected[3]);
  before = exr_pager_position(pager);
  OK(exr_pager_get(pager, 0, &page, &error));
  CHECK(exr_pager_position(pager) < before);
  same_page(page, expected[0]);
  first = page;
  bytes = exr_pager_cached_bytes(pager);
  CHECK(exr_pager_get(pager, 5, &page, &error) == EXR_ARGUMENT && !page);
  CHECK(exr_pager_cached_count(pager) == 1 && exr_pager_cached_bytes(pager) == bytes);
  same_page(first, expected[0]);
  before = exr_pager_position(pager);
  OK(exr_pager_get(pager, 0, &page, &error));
  CHECK(page == first && exr_pager_position(pager) == before);
  OK(exr_pager_get(pager, 2, &page, &error));
  same_page(page, expected[2]);
  exr_pager_free(pager);
}

static void budgets(exr_document *doc, const exr_layout_config *config,
                      exr_layout *const *expected) {
  exr_pager *pager = NULL;
  const exr_layout *page = NULL, *first, *second;
  size_t small = exr_layout_memory_size(expected[0]);
  size_t other = exr_layout_memory_size(expected[1]);
  size_t large = exr_layout_memory_size(expected[2]);
  size_t third = exr_layout_memory_size(expected[3]), before;
  CHECK(large > small + other && small == other && small == third);
  OK(exr_pager_create(doc, font, config, &pager, &error));
  OK(exr_pager_set_cache(pager, 3, 0, &error));
  OK(exr_pager_get(pager, 0, &page, &error));
  first = page;
  OK(exr_pager_get(pager, 1, &page, &error));
  OK(exr_pager_get(pager, 3, &page, &error));
  CHECK(exr_pager_cached_count(pager) == 3 && exr_pager_cached_bytes(pager) == small + other + third);
  OK(exr_pager_get(pager, 0, &page, &error));
  CHECK(page == first);
  OK(exr_pager_set_cache(pager, 2, 0, &error));
  CHECK(exr_pager_cached_count(pager) == 2 && exr_pager_cached_bytes(pager) == small + third);
  OK(exr_pager_set_cache(pager, 2, small, &error));
  CHECK(exr_pager_cached_count(pager) == 1 && exr_pager_cached_bytes(pager) == small);
  OK(exr_pager_get(pager, 0, &page, &error));
  CHECK(page == first);
  OK(exr_pager_set_cache(pager, 2, small - 1, &error));
  CHECK(!exr_pager_cached_count(pager) && !exr_pager_cached_bytes(pager));
  CHECK(exr_pager_get(pager, 0, &page, &error) == EXR_LIMIT && !page);
  CHECK(!exr_pager_cached_bytes(pager));
  OK(exr_pager_set_cache(pager, 2, small + other, &error));
  OK(exr_pager_get(pager, 0, &page, &error));
  first = page;
  OK(exr_pager_get(pager, 1, &page, &error));
  second = page;
  CHECK(exr_pager_cached_count(pager) == 2 && exr_pager_cached_bytes(pager) == small + other);
  OK(exr_pager_get(pager, 0, &page, &error));
  CHECK(page == first);
  CHECK(exr_pager_get(pager, 2, &page, &error) == EXR_LIMIT && !page);
  CHECK(exr_pager_cached_count(pager) == 2 && exr_pager_cached_bytes(pager) == small + other);
  same_page(first, expected[0]);
  same_page(second, expected[1]);
  /* The failed request did not change LRU: page 1 is still the oldest entry. */
  OK(exr_pager_get(pager, 3, &page, &error));
  same_page(page, expected[3]);
  before = exr_pager_position(pager);
  OK(exr_pager_get(pager, 0, &page, &error));
  CHECK(page == first && exr_pager_position(pager) == before);
  OK(exr_pager_set_cache(pager, 2, 0, &error));
  OK(exr_pager_get(pager, 2, &page, &error));
  same_page(page, expected[2]);
  first = page;
  OK(exr_pager_set_cache(pager, 1, large, &error));
  CHECK(exr_pager_cached_count(pager) == 1 && exr_pager_cached_bytes(pager) == large);
  OK(exr_pager_get(pager, 2, &page, &error));
  CHECK(page == first);
  OK(exr_pager_set_cache(pager, 1, small, &error));
  CHECK(!exr_pager_cached_count(pager));
  OK(exr_pager_get(pager, 0, &page, &error));
  CHECK(exr_pager_get(pager, 2, &page, &error) == EXR_LIMIT && !page);
  OK(exr_pager_set_cache(pager, 1, large, &error));
  OK(exr_pager_get(pager, 2, &page, &error));
  same_page(page, expected[2]);
  exr_pager_free(pager);
}

typedef struct {
  exr_pager *pager;
  unsigned decoded, released;
} image_provider;
static exr_status decode(void *context, const exr_resource *resource,
                           const void *encoded, size_t size, exr_bitmap *rgba, exr_error *e) {
  static unsigned char pixels[] = {19, 77, 155, 255};
  image_provider *source = context;
  const exr_layout *borrowed = (const exr_layout *)(uintptr_t)1;
  exr_layout *owned = (exr_layout *)(uintptr_t)1;
  exr_error nested;
  (void)e;
  CHECK(resource && encoded && size == 1);
  source->decoded++;
  CHECK(exr_pager_get(source->pager, 0, &borrowed, &nested) == EXR_ARGUMENT && !borrowed);
  CHECK(exr_pager_next(source->pager, &owned, &nested) == EXR_ARGUMENT && !owned);
  CHECK(exr_pager_set_cache(source->pager, 2, 0, &nested) == EXR_ARGUMENT);
  *rgba = (exr_bitmap){1, 1, 4, pixels, 4};
  return EXR_OK;
}
static void release(void *context, exr_bitmap *rgba) {
  image_provider *source = context;
  source->released++;
  memset(rgba, 0, sizeof(*rgba));
}
static void images(void) {
  unsigned char encoded = 1;
  exr_attribute src = {"src", "assets/pixel.custom"};
  exr_attribute after = {"style", "page-break-before:always"};
  exr_node_input nodes[] = {
      {EXR_NODE_DOCUMENT, SIZE_MAX, NULL, NULL, NULL, 0},
      {EXR_NODE_CHAPTER, 0, NULL, NULL, NULL, 0},
      {EXR_NODE_IMAGE, 1, NULL, NULL, &src, 1},
      {EXR_NODE_PARAGRAPH, 1, NULL, NULL, &after, 1},
      {EXR_NODE_TEXT, 3, NULL, "AAAA", NULL, 0}};
  exr_chapter_input chapter = {"image", "image.unit", 1, 1};
  exr_resource_input resource = {{"pixel", "assets/pixel.custom", "image/custom", ""}, &encoded, 1};
  exr_document_input input = {"Image cache", nodes, 5, &chapter, 1, &resource, 1};
  exr_layout_config config = exr_layout_config_defaults();
  image_provider source = {0};
  exr_document *doc = NULL;
  const exr_layout *page = NULL;
  const exr_bitmap *bitmap;
  exr_bitmap rendered = {0};
  config.decode_image = decode;
  config.release_image = release;
  config.image_context = &source;
  OK(exr_document_create(&input, &doc, &error));
  OK(exr_pager_create(doc, font, &config, &source.pager, &error));
  OK(exr_pager_get(source.pager, 0, &page, &error));
  CHECK(source.decoded == 1 && source.released == 1);
  bitmap = exr_layout_image(page, 0);
  CHECK(bitmap && bitmap->width == 1 && bitmap->pixels[0] == 19 && bitmap->pixels[2] == 155);
  OK(exr_pager_get(source.pager, 1, &page, &error));
  OK(exr_pager_get(source.pager, 0, &page, &error));
  CHECK(source.decoded == 1 && source.released == 1);
  bitmap = exr_layout_image(page, 0);
  CHECK(bitmap && bitmap->pixels[0] == 19);
  OK(exr_render_page_color(page, font, 0, &rendered, &error));
  exr_bitmap_free(&rendered);
  exr_pager_free(source.pager);
  exr_document_free(doc);
}

/* Leading margins consume cover space; preceding text/images still turn pages. */
static void leading_image(void) {
  unsigned char encoded = 1;
  exr_attribute margin = {"style", "margin:8px 0 0 0"};
  exr_attribute image[] = {{"src", "pixel.custom"}, {"style", "width:128px;height:128px"}};
  exr_attribute text = {"style", "margin:0;line-height:20px"};
  exr_chapter_input chapter = {"cover", "cover.unit", 1, 1};
  exr_resource_input resource = {{"pixel", "pixel.custom", "image/custom", ""}, &encoded, 1};
  size_t mode;
  for (mode = 0; mode < 3; mode++) {
    exr_node_input nodes[6] = {
      {EXR_NODE_DOCUMENT, SIZE_MAX, NULL, NULL, NULL, 0},
      {EXR_NODE_CHAPTER, 0, NULL, NULL, NULL, 0},
      {EXR_NODE_PARAGRAPH, 1, NULL, NULL, &margin, 1}};
    size_t n = 3, count, images = 0, j;
    exr_document *doc = NULL;
    exr_layout *page = NULL;
    image_provider source = {0};
    exr_layout_config config = exr_layout_config_defaults();
    if (mode == 1) {
      nodes[n++] = (exr_node_input){EXR_NODE_PARAGRAPH, 2, NULL, NULL, &text, 1};
      nodes[n++] = (exr_node_input){EXR_NODE_TEXT, 3, NULL, "AAAA", NULL, 0};
    } else if (mode == 2) {
      nodes[n++] = (exr_node_input){EXR_NODE_IMAGE, 2, NULL, NULL, image, 2};
    }
    nodes[n++] = (exr_node_input){EXR_NODE_IMAGE, 2, NULL, NULL, image, 2};
    exr_document_input input = {"Leading image", nodes, n, &chapter, 1, &resource, 1};
    config.page = (exr_layout_options){128, 128, 0, 16, 1.25f, 0};
    config.decode_image = decode; config.release_image = release; config.image_context = &source;
    OK(exr_document_create(&input, &doc, &error));
    OK(exr_pager_create(doc, font, &config, &source.pager, &error));
    OK(exr_pager_next(source.pager, &page, &error)); CHECK(page);
    const exr_box *boxes = exr_layout_boxes(page, &count);
    for (j = 0; j < count; j++) if (boxes[j].kind == EXR_BOX_IMAGE) {
      images++;
      CHECK(boxes[j].y == 8 && boxes[j].height == 120);
    }
    CHECK(images == (mode == 1 ? 0u : 1u));
    exr_layout_free(page); page = NULL;
    if (mode) {
      OK(exr_pager_next(source.pager, &page, &error)); CHECK(page);
      images = 0; boxes = exr_layout_boxes(page, &count);
      for (j = 0; j < count; j++) if (boxes[j].kind == EXR_BOX_IMAGE) {
        images++;
        CHECK(boxes[j].y == 0 && boxes[j].height == 128);
      }
      CHECK(images == 1);
      exr_layout_free(page); page = NULL;
    }
    OK(exr_pager_next(source.pager, &page, &error)); CHECK(!page);
    exr_pager_free(source.pager); exr_document_free(doc);
  }
}

/* Eight 16 MiB images must fit a sequential reader which releases old pages,
   while retained pages and the 64 MiB per-operation limit remain protected. */
static exr_status large_decode(void *context, const exr_resource *resource,
                               const void *encoded, size_t size, exr_bitmap *out, exr_error *e) {
  (void)resource; (void)e;
  if (context) ++*(unsigned *)context;
  CHECK(encoded && size == 1);
  out->width = out->height = 2048; out->stride = 8192; out->channels = 4;
  out->pixels = malloc((size_t)out->stride * out->height);
  CHECK(out->pixels);
  memset(out->pixels, *(const unsigned char *)encoded, (size_t)out->stride * out->height);
  return EXR_OK;
}
static void large_release(void *context, exr_bitmap *bitmap) {
  (void)context; exr_bitmap_free(bitmap);
}
static exr_document *image_book(int split, size_t count) {
  exr_node_input nodes[20] = {{EXR_NODE_DOCUMENT, SIZE_MAX, NULL, NULL, NULL, 0},
                             {EXR_NODE_CHAPTER, 0, NULL, NULL, NULL, 0}};
  exr_resource_input resources[8];
  exr_attribute attributes[9][2];
  exr_attribute page = {"style", "page-break-before:always"};
  exr_chapter_input chapter = {"images", "images.unit", 1, 1};
  exr_document_input input = {"Bounded image cache", nodes, 2 + count * 2,
                              &chapter, 1, resources, 8};
  exr_document *doc = NULL;
  char paths[8][32]; unsigned char encoded[8]; size_t i;
  CHECK(count <= 9);
  for (i = 0; i < 8; i++) {
    snprintf(paths[i], sizeof(paths[i]), "image%zu.custom", i);
    encoded[i] = (unsigned char)(31 + i);
    resources[i] = (exr_resource_input){{paths[i], paths[i], "image/custom", ""}, &encoded[i], 1};
  }
  for (i = 0; i < count; i++) {
    size_t parent = 2 + i * 2;
    attributes[i][0] = (exr_attribute){"src", paths[i % 8]};
    attributes[i][1] = (exr_attribute){"style", split ? "width:80px;height:80px" : "width:8px;height:8px"};
    nodes[parent] = (exr_node_input){EXR_NODE_PARAGRAPH, 1, NULL, NULL, split ? &page : NULL, split ? 1 : 0};
    nodes[parent + 1] = (exr_node_input){EXR_NODE_IMAGE, parent, NULL, NULL, attributes[i], 2};
  }
  OK(exr_document_create(&input, &doc, &error));
  return doc;
}
static void check_large_image(const exr_layout *page, size_t resource) {
  const exr_bitmap *image = exr_layout_image(page, resource);
  exr_bitmap rendered = {0};
  CHECK(image && image->width == 2048 && image->height == 2048);
  CHECK(image->pixels[0] == 31 + resource &&
        image->pixels[(size_t)image->stride * image->height - 1] == 31 + resource);
  OK(exr_render_page_color(page, font, 0, &rendered, &error));
  exr_bitmap_free(&rendered);
}
static int cancel_images(void *context) { (void)context; return 1; }
/* Three images fit under the hard cap. Once page 0 leaves the one-page
   cache, the next decode should release its stale 16 MiB bitmap. */
static void released_images(void) {
  exr_document *doc = image_book(1, 3);
  exr_layout_config config = exr_layout_config_defaults();
  exr_pager *pager = NULL;
  const exr_layout *page = NULL;
  unsigned decoded = 0;
  size_t i;
  config.page = (exr_layout_options){128, 128, 8, 16, 1.25f, 0};
  config.decode_image = large_decode; config.release_image = large_release;
  config.image_context = &decoded;
  OK(exr_pager_create(doc, font, &config, &pager, &error));
  for (i = 0; i < 3; ++i) {
    OK(exr_pager_get(pager, i, &page, &error));
    check_large_image(page, i);
  }
  CHECK(decoded == 3);
  OK(exr_pager_get(pager, 2, &page, &error));
  CHECK(decoded == 3);
  OK(exr_pager_get(pager, 0, &page, &error));
  CHECK(decoded == 4);
  check_large_image(page, 0);
  exr_pager_free(pager);
  exr_document_free(doc);
}
/* Small 1-bit BMPs with large, distinct RGBA surfaces. The encoded files
   fit in a few MiB, so the limit below must come from decoded images. */
static void bitmap_u32(unsigned char *p, uint32_t x) {
  p[0] = (unsigned char)x; p[1] = (unsigned char)(x >> 8);
  p[2] = (unsigned char)(x >> 16); p[3] = (unsigned char)(x >> 24);
}
static exr_document *adjacent_images(unsigned side, size_t count, int repeat) {
  exr_node_input nodes[5] = {{EXR_NODE_DOCUMENT, SIZE_MAX, NULL, NULL, NULL, 0},
                             {EXR_NODE_CHAPTER, 0, NULL, NULL, NULL, 0}};
  const char *paths[] = {"red.bmp", "green.bmp", "blue.bmp"};
  exr_attribute attrs[3][2];
  exr_resource_input resources[3];
  exr_chapter_input chapter = {"images", "images.unit", 1, 1};
  exr_document_input input = {"Adjacent images", nodes, 2 + count, &chapter, 1, resources, count};
  exr_document *doc = NULL;
  unsigned char *data[3];
  uint32_t bytes = ((side + 31) / 32 * 4) * side;
  size_t i;
  CHECK(count <= 3 && side <= 3000);
  for (i = 0; i < count; ++i) {
    unsigned char *p = data[i] = calloc(62 + bytes, 1);
    CHECK(p);
    p[0] = 'B'; p[1] = 'M'; bitmap_u32(p + 2, 62 + bytes);
    bitmap_u32(p + 10, 62); bitmap_u32(p + 14, 40);
    bitmap_u32(p + 18, side); bitmap_u32(p + 22, side);
    p[26] = p[28] = 1;
    bitmap_u32(p + 34, bytes); bitmap_u32(p + 46, 2);
    bitmap_u32(p + 54, (uint32_t)(0x00664420u + i));
    bitmap_u32(p + 58, 0x00ffffffu);
    resources[i] = (exr_resource_input){{paths[i], paths[i], "image/bmp", ""}, p, 62 + bytes};
    attrs[i][0] = (exr_attribute){"src", paths[repeat ? 0 : i]};
    attrs[i][1] = (exr_attribute){"style", "display:block;margin:0"};
    nodes[2 + i] = (exr_node_input){EXR_NODE_IMAGE, 1, NULL, NULL, attrs[i], 2};
  }
  OK(exr_document_create(&input, &doc, &error));
  for (i = 0; i < count; ++i) free(data[i]);
  return doc;
}
static void check_adjacent_page(const exr_layout *page, size_t resource, unsigned side) {
  const exr_bitmap *bmp;
  size_t count, i, images = 0;
  const exr_box *boxes;
  CHECK(page);
  bmp = exr_layout_image(page, resource);
  CHECK(bmp && bmp->width == side && bmp->height == side);
  CHECK(bmp->pixels[2] == 32 + resource);
  boxes = exr_layout_boxes(page, &count);
  for (i = 0; i < count; ++i) {
    if (boxes[i].kind != EXR_BOX_IMAGE) continue;
    CHECK(boxes[i].resource == resource && !boxes[i].flags);
    CHECK(boxes[i].width == 1024 && boxes[i].height == 1024);
    ++images;
  }
  CHECK(images == 1);
}
static void image_lookahead(void) {
  exr_document *doc = adjacent_images(3000, 2, 0);
  exr_layout_config config = exr_layout_config_defaults();
  exr_layout *page = NULL;
  exr_pager *pager = NULL;
  const exr_layout *cached = NULL;
  size_t i, j;
  /* Leave space for either less or more than a damaged image's placeholder. */
  for (i = 0; i < 2; ++i) {
    config.page = (exr_layout_options){1024, i ? 1400.f : 1060.f, 0, 16, 1.25f, 0};
    OK(exr_pager_create(doc, font, &config, &pager, &error));
    for (j = 0; j < 2; ++j) {
      OK(exr_pager_next(pager, &page, &error));
      check_adjacent_page(page, j, 3000);
      exr_layout_free(page); page = NULL;
    }
    OK(exr_pager_next(pager, &page, &error)); CHECK(!page);
    exr_pager_free(pager); pager = NULL;
  }
  CHECK(exr_layout_create_ex(doc, font, &config, &page, &error) == EXR_LIMIT && !page);
  /* Two different images genuinely on the same page are still over budget. */
  config.page.height = 2200;
  OK(exr_pager_create(doc, font, &config, &pager, &error));
  CHECK(exr_pager_next(pager, &page, &error) == EXR_LIMIT && !page);
  exr_pager_free(pager); pager = NULL;
  exr_document_free(doc);
  doc = adjacent_images(3000, 2, 1);
  OK(exr_pager_create(doc, font, &config, &pager, &error));
  OK(exr_pager_next(pager, &page, &error));
  CHECK(page && exr_layout_image(page, 0) && !exr_layout_image(page, 1));
  exr_layout_free(page); page = NULL;
  OK(exr_pager_next(pager, &page, &error)); CHECK(!page);
  exr_pager_free(pager); pager = NULL;
  exr_document_free(doc);
  /* A cached and a visible bitmap fit. Speculation must not retain a third. */
  doc = adjacent_images(2500, 3, 0);
  config.page.height = 1060;
  OK(exr_pager_create(doc, font, &config, &pager, &error));
  OK(exr_pager_set_cache(pager, 1, 0, &error));
  for (i = 0; i < 3; ++i) {
    OK(exr_pager_get(pager, i, &cached, &error));
    check_adjacent_page(cached, i, 2500);
  }
  exr_pager_free(pager);
  exr_document_free(doc);
}
static void bounded_images(void) {
  exr_document *doc = image_book(1, 9);
  exr_layout_config config = exr_layout_config_defaults();
  exr_layout *first = NULL, *page = NULL, *whole = NULL;
  exr_pager *pager = NULL; const exr_layout *cached = NULL; size_t i;
  config.page = (exr_layout_options){128, 128, 8, 16, 1.25f, 0};
  config.decode_image = large_decode; config.release_image = large_release;
  OK(exr_pager_create(doc, font, &config, &pager, &error));
  for (i = 0; i < 9; i++) {
    OK(exr_pager_next(pager, &page, &error)); CHECK(page);
    check_large_image(page, i % 8);
    if (!i) first = page; else exr_layout_free(page);
    page = NULL;
    check_large_image(first, 0);
  }
  OK(exr_pager_next(pager, &page, &error)); CHECK(!page);
  exr_pager_free(pager); pager = NULL;
  OK(exr_pager_create(doc, font, &config, &pager, &error));
  OK(exr_pager_set_cache(pager, 2, 48 * 1024 * 1024, &error));
  for (i = 9; i-- > 0;) {
    OK(exr_pager_get(pager, i, &cached, &error)); CHECK(cached);
    check_large_image(cached, i % 8);
  }
  exr_pager_free(pager); pager = NULL;
  /* Whole-layout output still retains all images and must respect 64 MiB. */
  CHECK(exr_layout_create_ex(doc, font, &config, &whole, &error) == EXR_LIMIT && !whole);
  OK(exr_pager_create(doc, font, &config, &pager, &error));
  OK(exr_pager_next(pager, &page, &error)); CHECK(page);
  { exr_control control = {0}; control.cancelled = cancel_images;
    OK(exr_pager_set_control(pager, &control, &error)); }
  CHECK(exr_pager_next(pager, &whole, &error) == EXR_CANCELLED && !whole);
  exr_pager_free(pager); exr_document_free(doc);
  check_large_image(first, 0); check_large_image(page, 0);
  exr_layout_free(first); exr_layout_free(page);
  doc = image_book(0, 5);
  CHECK(exr_layout_create_ex(doc, font, &config, &whole, &error) == EXR_LIMIT && !whole);
  exr_document_free(doc);
}

int main(int argc, char **argv) {
  exr_document *doc;
  exr_pager *pager = NULL;
  exr_layout *expected[5], *eof = (exr_layout *)(uintptr_t)1;
  exr_layout_config config = exr_layout_config_defaults();
  char path[4096];
  size_t i;
  CHECK(argc == 2);
  CHECK(snprintf(path, sizeof(path), "%s/primary.ttf", argv[1]) > 0);
  OK(exr_font_open(path, &font, &error));
  doc = document();
  config.page = (exr_layout_options){900, 600, 16, 16, 1.25f, 0};
  OK(exr_pager_create(doc, font, &config, &pager, &error));
  for (i = 0; i < 5; i++) {
    OK(exr_pager_next(pager, &expected[i], &error));
    CHECK(expected[i]);
  }
  OK(exr_pager_next(pager, &eof, &error));
  CHECK(!eof);
  exr_pager_free(pager);
  modes(doc, &config);
  continuation(doc, &config, expected);
  budgets(doc, &config, expected);
  for (i = 0; i < 5; i++) exr_layout_free(expected[i]);
  exr_document_free(doc);
  images();
  leading_image();
  released_images();
  bounded_images();
  image_lookahead();
  exr_font_free(font);
  printf("%u page cache checks passed\n", checks);
  return 0;
}
