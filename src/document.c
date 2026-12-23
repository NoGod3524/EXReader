/* SPDX-License-Identifier: MIT */
#include "memory_internal.h"
#include "document_internal.h"
#include "case_internal.h"
#include <expat.h>
#include <ctype.h>

/* Recognize the UTF8 spelling only inside the leading XML declaration.
   Set Expat's encoding before parsing so byte offsets are unchanged. */
int exr_xml_utf8_alias(const void *data, size_t n) {
  const unsigned char *s = data;
  size_t i = n >= 3 && !memcmp(s, "\xef\xbb\xbf", 3) ? 3 : 0;
  if (n < i + 6 || memcmp(s+i, "<?xml", 5) || !isspace(s[i+5])) return 0;
  for (i += 5; i + 8 < n && s[i] != '>'; i++) {
    if (!isspace(s[i]) || memcmp(s+i+1, "encoding", 8)) continue;
    i += 9;
    while (i < n && isspace(s[i])) i++;
    if (i == n || s[i++] != '=') return 0;
    while (i < n && isspace(s[i])) i++;
    return n-i >= 6 && (s[i] == '\'' || s[i] == '"') && s[i+5] == s[i] &&
           tolower(s[i+1]) == 'u' && tolower(s[i+2]) == 't' &&
           tolower(s[i+3]) == 'f' && s[i+4] == '8';
  }
  return 0;
}

static const char *local_name(const char *name) {
  const char *p = strrchr(name, '|');
  return p ? p + 1 : name;
}
const char *exr_html_tag(const exr_document *d, const exr_node *node) {
  const char prefix[] = "http://www.w3.org/1999/xhtml|";
  if (!node->name)
    return "";
  if (d->format != EXR_CUSTOM)
    return local_name(node->name);
  return !strncmp(node->name, prefix, sizeof(prefix) - 1) ? node->name + sizeof(prefix) - 1 : "";
}
static int whitespace(unsigned char c) { return c == ' ' || c == '\t' || c == '\n' || c == '\r'; }
#define token exr_has_token
char *exr_model_copy(exr_document *d, const char *s, size_t n) {
  char *copy;
  if (n >= EXR_MAX_TEXT - d->model_bytes)
    return NULL;
  copy = exr_copy(s, n);
  if (copy)
    d->model_bytes += n + 1;
  return copy;
}
size_t exr_model_node(exr_document *d, size_t parent, size_t chapter, exr_node_kind kind,
                      const char *name, const char *text, size_t length) {
  size_t index = d->node_count;
  exr_node *node;
  if (index >= EXR_MAX_NODES ||
      !exr_grow((void **)&d->nodes, &d->node_capacity, index + 1, sizeof(*d->nodes)) ||
      !exr_grow((void **)&d->last_children, &d->last_capacity, index + 1, sizeof(size_t)))
    return SIZE_MAX;
  node = &d->nodes[d->node_count++];
  memset(node, 0, sizeof(*node));
  node->kind = kind;
  node->parent = parent;
  node->chapter = chapter;
  node->first_child = node->next_sibling = node->start = node->end = SIZE_MAX;
  d->last_children[index] = SIZE_MAX;
  if (name && !(node->name = exr_model_copy(d, name, strlen(name))))
    return SIZE_MAX;
  if (text && !(node->text = exr_model_copy(d, text, length)))
    return SIZE_MAX;
  if (parent != SIZE_MAX) {
    size_t previous = d->last_children[parent];
    if (previous == SIZE_MAX)
      d->nodes[parent].first_child = index;
    else
      d->nodes[previous].next_sibling = index;
    d->last_children[parent] = index;
  }
  return index;
}
const exr_node *exr_document_nodes(const exr_document *d, size_t *n) {
  if (n)
    *n = d ? d->node_count : 0;
  return d ? d->nodes : NULL;
}
const exr_media_item *exr_document_media(const exr_document *d, size_t *n) {
  if (n)
    *n = d ? d->media_count : 0;
  return d && d->media_count ? d->media : NULL;
}
int exr_media_element(const char *s) {
  return !strcmp(s, "audio") || !strcmp(s, "video") || !strcmp(s, "object") || !strcmp(s, "embed");
}
size_t exr_media_placeholder_of(const exr_document *d, size_t element) {
  /* exr_media_scan appends at most one entry per element, in node order. */
  size_t lo = 0, hi = d ? d->media_count : 0;
  while (lo < hi) {
    size_t mid = lo + (hi - lo) / 2;
    if (d->media[mid].element < element) lo = mid + 1;
    else if (d->media[mid].element > element) hi = mid;
    else return d->media[mid].placeholder;
  }
  return SIZE_MAX;
}
int exr_media_placeholder(const exr_document *d, size_t node) {
  return d && d->media_count && node < d->node_count &&
         exr_media_placeholder_of(d, d->nodes[node].parent) == node;
}
const exr_chapter *exr_document_chapters(const exr_document *d, size_t *n) {
  if (n)
    *n = d ? d->chapter_count : 0;
  return d ? d->chapters : NULL;
}
const exr_resource *exr_document_resources(const exr_document *d, size_t *n) {
  if (n)
    *n = d ? d->resource_count : 0;
  return d ? d->resources : NULL;
}
const char *exr_node_attribute(const exr_node *node, const char *name) {
  size_t i;
  if (!node || !name)
    return NULL;
  for (i = 0; i < node->attribute_count; i++)
    if (!strcmp(node->attributes[i].name, name))
      return node->attributes[i].value;
  return NULL;
}
void exr_model_free(exr_document *d) {
  size_t i, j;
  for (i = 0; i < d->node_count; i++) {
    exr_node *node = &d->nodes[i];
    free((void *)node->name);
    free((void *)node->text);
    for (j = 0; j < node->attribute_count; j++) {
      free((void *)node->attributes[j].name);
      free((void *)node->attributes[j].value);
    }
    free((void *)node->attributes);
  }
  for (i = 0; i < d->resource_count; i++) {
    free((void *)d->resources[i].id);
    free((void *)d->resources[i].path);
    free((void *)d->resources[i].media_type);
    free((void *)d->resources[i].properties);
    if (d->resource_data)
      free(d->resource_data[i].bytes);
  }
  if (d->owns_chapter_strings)
    for (i = 0; i < d->chapter_count; i++) {
      free((void *)d->chapters[i].id);
      free((void *)d->chapters[i].path);
    }
  for (i = 0; i < d->media_count; i++) {
    free((void *)d->media[i].src);
    free((void *)d->media[i].path);
    free((void *)d->media[i].media_type);
    free((void *)d->media[i].poster);
    free((void *)d->media[i].label);
  }
  free(d->media);
  d->media = NULL;
  d->media_count = 0;
  free(d->nodes);
  free(d->last_children);
  free(d->chapters);
  free(d->resources);
  free(d->resource_data);
  if (d->shared_archive) {
    if (!--d->shared_archive->refs) {
      if (d->shared_archive->protection_free)
        d->shared_archive->protection_free(d->shared_archive->protection);
      if (d->shared_archive->source.release)
        d->shared_archive->source.release(d->shared_archive->source.context);
      free(d->shared_archive->bytes);
      free(d->shared_archive);
    }
  } else {
    free(d->archive);
  }
}
exr_node_kind exr_xml_element_kind(const char *name) {
  const char *s = local_name(name);
  if (!strcmp(s, "section") || !strcmp(s, "article"))
    return EXR_NODE_SECTION;
  if (!strcmp(s, "p"))
    return EXR_NODE_PARAGRAPH;
  if (s[0] == 'h' && s[1] >= '1' && s[1] <= '6' && !s[2])
    return EXR_NODE_HEADING;
  if (!strcmp(s, "ul") || !strcmp(s, "ol") || !strcmp(s, "dl"))
    return EXR_NODE_LIST;
  if (!strcmp(s, "li") || !strcmp(s, "dt") || !strcmp(s, "dd"))
    return EXR_NODE_LIST_ITEM;
  if (!strcmp(s, "a"))
    return EXR_NODE_LINK;
  if (!strcmp(s, "img") || !strcmp(s, "image"))
    return EXR_NODE_IMAGE;
  if (!strcmp(s, "table"))
    return EXR_NODE_TABLE;
  if (!strcmp(s, "tr"))
    return EXR_NODE_ROW;
  if (!strcmp(s, "td") || !strcmp(s, "th"))
    return EXR_NODE_CELL;
  if (!strcmp(s, "br"))
    return EXR_NODE_BREAK;
  return EXR_NODE_ELEMENT;
}
typedef struct exr_xml_tree_parser {
  exr_document *doc;
  XML_Parser parser;
  size_t chapter, stack[257], depth;
  size_t hidden;
  unsigned char prefix[256];
  size_t prefix_size;
  exr_buffer text;
  exr_status failed;
  const char *root_name;
  exr_xml_position_fn position;
  void *position_context;
  exr_error *error;
  size_t fed;
  int finished;
} tree_parser;
static void stop(tree_parser *p, exr_status code) {
  p->failed = code;
  XML_StopParser(p->parser, XML_FALSE);
}
static int tree_text_flush(tree_parser *p) {
  if (p->text.size && exr_model_node(p->doc, p->stack[p->depth], p->chapter, EXR_NODE_TEXT, NULL,
                                     p->text.data, p->text.size) == SIZE_MAX) {
    stop(p, EXR_LIMIT);
    return 0;
  }
  p->text.size = 0;
  return 1;
}
/* Keep only one buffer per chapter for text-only imports. Use line feeds
   exclusively for block boundaries, normalizing source wrapping to spaces. */
static void preview_boundary(tree_parser *p, const char *name) {
  if (p->text.size && p->text.data[p->text.size-1] != '\n' &&
      exr_projection_boundary(exr_xml_element_kind(name), local_name(name)) &&
      !exr_append(&p->text, "\n", 1))
    stop(p, EXR_LIMIT);
}
static void XMLCALL tree_start(void *user, const char *name, const char **attrs) {
  tree_parser *p = user;
  exr_node *node;
  exr_attribute *a;
  size_t index, count = 0, i;
  int preview = p->doc->format == EXR_EPUB_TEXT;
  if (!preview && !tree_text_flush(p))
    return;
  if (p->depth == 256) {
    stop(p, EXR_LIMIT);
    return;
  }
  if (!p->depth && strcmp(local_name(name), p->root_name)) {
    stop(p, EXR_FORMAT);
    return;
  }
  while (attrs[count * 2])
    count++;
  if (count > 256) {
    stop(p, EXR_LIMIT);
    return;
  }
  if (preview) {
    const char *tag = local_name(name);
    p->depth++;
    if (p->hidden) return;
    for (i = 0; i < count; i++)
      if (!strcmp(attrs[i*2], "hidden")) break;
    if (i < count || !strcmp(tag, "head") || !strcmp(tag, "script") ||
        !strcmp(tag, "style") || !strcmp(tag, "template") || !strcmp(tag, "object"))
      p->hidden = p->depth;
    else
      preview_boundary(p, name);
    return;
  }
  index = exr_model_node(p->doc, p->stack[p->depth], p->chapter, exr_xml_element_kind(name), name, NULL, 0);
  if (index == SIZE_MAX) {
    stop(p, EXR_LIMIT);
    return;
  }
  p->stack[++p->depth] = index;
  a = count ? calloc(count, sizeof(*a)) : NULL;
  if (count && !a) {
    stop(p, EXR_MEMORY);
    return;
  }
  node = &p->doc->nodes[index];
  node->attributes = a;
  node->attribute_count = count;
  for (i = 0; i < count; i++) {
    a[i].name = exr_model_copy(p->doc, attrs[i * 2], strlen(attrs[i * 2]));
    a[i].value = exr_model_copy(p->doc, attrs[i * 2 + 1], strlen(attrs[i * 2 + 1]));
    if (!a[i].name || !a[i].value) {
      stop(p, EXR_LIMIT);
      return;
    }
  }
  if (token(exr_node_attribute(node, "http://www.idpf.org/2007/ops|type"), "footnote") ||
      token(exr_node_attribute(node, "http://www.idpf.org/2007/ops|type"), "endnote") ||
      token(exr_node_attribute(node, "role"), "doc-footnote") ||
      token(exr_node_attribute(node, "role"), "doc-endnote"))
    node->kind = EXR_NODE_NOTE;
  /* EPUB placeholders must stay in tree order for layout. Generic XML trees
     retain their source nodes so streaming chapter indexes remain equivalent. */
  if (p->doc->format == EXR_EPUB && exr_media_element(local_name(name)) &&
      exr_model_node(p->doc, index, p->chapter, EXR_NODE_TEXT, NULL, "", 0) == SIZE_MAX) {
    stop(p, EXR_LIMIT);
    return;
  }
  if (p->position) {
    int64_t offset = XML_GetCurrentByteIndex64(p->parser);
    exr_status status = offset < 0 ? EXR_FORMAT :
        p->position(p->position_context, (size_t)offset, index);
    if (status != EXR_OK) stop(p, status);
  }
}
static void XMLCALL tree_end(void *user, const char *name) {
  tree_parser *p = user;
  if (p->doc->format == EXR_EPUB_TEXT) {
    if (!p->hidden) preview_boundary(p, name);
    if (p->hidden == p->depth) p->hidden = 0;
    if (p->depth && !--p->depth && !p->failed) tree_text_flush(p);
    return;
  }
  if (tree_text_flush(p) && p->depth)
    p->depth--;
}
static void XMLCALL tree_text(void *user, const XML_Char *s, int n) {
  tree_parser *p = user;
  size_t start = p->text.size;
  if (p->hidden || (p->doc->format == EXR_EPUB_TEXT && !p->depth)) return;
  if (!exr_append(&p->text, s, (size_t)n))
    stop(p, EXR_LIMIT);
  else if (p->doc->format == EXR_EPUB_TEXT)
    for (; start < p->text.size; start++)
      if (p->text.data[start] == '\n' || p->text.data[start] == '\r')
        p->text.data[start] = ' ';
}
static void XMLCALL tree_entity(void *user, const XML_Char *name, int parameter,
                                const XML_Char *value, int length, const XML_Char *base,
                                const XML_Char *system, const XML_Char *public_id,
                                const XML_Char *notation) {
  tree_parser *p = user;
  (void)name;
  (void)parameter;
  (void)value;
  (void)length;
  (void)base;
  (void)system;
  (void)public_id;
  (void)notation;
  stop(p, EXR_FORMAT);
}
void exr_xml_tree_free(exr_xml_tree_parser *p) {
  if(!p) return;
  if(p->parser) XML_ParserFree(p->parser);
  free(p->text.data);free(p);
}
exr_status exr_xml_tree_begin(exr_document *d,size_t resource,int in_spine,int linear,
                              const char *root_name,exr_xml_position_fn position,void *context,
                              exr_xml_tree_parser **out,exr_error *e) {
  tree_parser *p;
  exr_chapter *chapter;
  exr_status result = EXR_OK;
  size_t root;
  if(!out) return exr_fail(e,EXR_ARGUMENT,"Missing XML parser output");
  *out=NULL;
  if(!d || resource>=d->resource_count || !root_name || !root_name[0])
    return exr_fail(e,EXR_ARGUMENT,"Invalid XML tree input");
  p=calloc(1,sizeof(*p));
  if(!p) return exr_fail(e,EXR_MEMORY,"XML state allocation failed");
  if (!d->node_count &&
      exr_model_node(d, SIZE_MAX, SIZE_MAX, EXR_NODE_DOCUMENT, NULL, NULL, 0) == SIZE_MAX) {
    result=EXR_MEMORY;goto failed;
  }
  if (d->chapter_count >= 10000 || !exr_grow((void **)&d->chapters, &d->chapter_capacity,
                                             d->chapter_count + 1, sizeof(*d->chapters))) {
    result=exr_fail(e,EXR_LIMIT,"Chapter limit exceeded");goto failed;
  }
  p->doc = d;
  p->root_name = root_name;
  p->position = position;
  p->position_context = context;
  p->chapter = d->chapter_count;
  p->error=e;
  root = exr_model_node(d, 0, p->chapter, EXR_NODE_CHAPTER, NULL, NULL, 0);
  if (root == SIZE_MAX) { result=EXR_LIMIT;goto failed; }
  chapter = &d->chapters[d->chapter_count++];
  chapter->root = root;
  chapter->resource = resource;
  chapter->id = d->resources[resource].id;
  chapter->path = d->resources[resource].path;
  chapter->in_spine = in_spine;
  chapter->linear = linear;
  p->stack[0] = root;
  p->parser = XML_ParserCreateNS(NULL, '|');
  if (!p->parser) { result=exr_fail(e,EXR_MEMORY,"XML allocation failed");goto failed; }
  XML_SetUserData(p->parser,p);
  XML_SetElementHandler(p->parser,tree_start,tree_end);
  XML_SetCharacterDataHandler(p->parser,tree_text);
  XML_SetEntityDeclHandler(p->parser,tree_entity);
  XML_SetParamEntityParsing(p->parser,XML_PARAM_ENTITY_PARSING_NEVER);
  *out=p;return EXR_OK;
failed:
  exr_xml_tree_free(p);
  return result;
}
exr_status exr_xml_tree_feed(exr_xml_tree_parser *p,const void *data,size_t n,int final) {
  size_t at=0;
  if(!p) return EXR_ARGUMENT;
  if(p->failed) return p->failed;
  if(p->finished || (!data && n)) return exr_fail(p->error,EXR_ARGUMENT,"Invalid XML feed state");
  if(n>EXR_MAX_INPUT-p->fed-p->prefix_size) {
    p->failed=exr_fail(p->error,EXR_LIMIT,"XML input exceeds 128 MiB");return p->failed;
  }
  if (!p->fed && (p->doc->format == EXR_EPUB || p->doc->format == EXR_EPUB_TEXT)) {
    if (p->prefix_size || (!final && n < sizeof(p->prefix))) {
      size_t copy = sizeof(p->prefix) - p->prefix_size;
      if (copy > n) copy = n;
      if (copy) memcpy(p->prefix + p->prefix_size, data, copy);
      p->prefix_size += copy;
      if (!final && p->prefix_size < sizeof(p->prefix)) return EXR_OK;
      size_t used = p->prefix_size;
      p->prefix_size = 0;
      exr_status status = exr_xml_tree_feed(p, p->prefix, used, final && copy == n);
      if (status != EXR_OK || copy == n) return status;
      at = copy;
    } else if (exr_xml_utf8_alias(data, n < sizeof(p->prefix) ? n : sizeof(p->prefix)) &&
               !XML_SetEncoding(p->parser, "UTF-8"))
      return p->failed = exr_fail(p->error, EXR_MEMORY, "XML encoding setup failed");
  }
  do {
    size_t chunk=n-at>32768 ? 32768 : n-at;
    enum XML_Status parsed=XML_Parse(p->parser,data ? (const char *)data+at : NULL,
                                     (int)chunk,final && at+chunk==n);
    p->fed+=chunk;at+=chunk;
    if(parsed!=XML_STATUS_OK || p->failed) {
      p->failed=exr_fail(p->error,p->failed ? p->failed : EXR_FORMAT,"XML tree rejected: %s",
                         XML_ErrorString(XML_GetErrorCode(p->parser)));
      return p->failed;
    }
  } while(at<n);
  p->finished=final!=0;
  return EXR_OK;
}
static exr_status xml_tree(exr_document *d,const void *data,size_t n,size_t resource,int in_spine,
                            int linear,const char *root_name,exr_xml_position_fn position,
                            void *context,exr_error *e) {
  exr_xml_tree_parser *p=NULL;
  exr_status status=exr_xml_tree_begin(d,resource,in_spine,linear,root_name,position,context,&p,e);
  if(status==EXR_OK) status=exr_xml_tree_feed(p,data,n,1);
  exr_xml_tree_free(p);return status;
}
exr_status exr_xml_tree(exr_document *d, const void *data, size_t n, size_t resource, int in_spine,
                         int linear, const char *root_name, exr_error *e) {
  return xml_tree(d,data,n,resource,in_spine,linear,root_name,NULL,NULL,e);
}
exr_status exr_xhtml_positions(exr_document *d,const void *data,size_t n,size_t resource,
                                 exr_xml_position_fn position,void *context,exr_error *e) {
  return xml_tree(d,data,n,resource,1,1,"html",position,context,e);
}
exr_status exr_xhtml(exr_document *d, const void *data, size_t n, size_t resource, int in_spine,
                     int linear, exr_error *e) {
  return exr_xml_tree(d, data, n, resource, in_spine, linear, "html", e);
}

/* This text projection keeps the existing layout/search API working. Raw tree text and
   all attributes remain available for the stylesheet-driven layout implementation. */
typedef struct {
  exr_document *doc;
  exr_buffer text;
  size_t block;
  int pending_space;
  uint32_t previous;
} projection;
int exr_projection_space(uint32_t cp) {
  return (cp < 0x80 && whitespace((unsigned char)cp)) || cp == 0x3000 || cp == 0x00a0;
}
int exr_projection_cjk(uint32_t cp) {
  return (cp >= 0x3400 && cp <= 0x4dbf) || (cp >= 0x4e00 && cp <= 0x9fff) ||
         (cp >= 0xf900 && cp <= 0xfaff) || (cp >= 0x20000 && cp <= 0x2ee5f) ||
         (cp >= 0x2f800 && cp <= 0x2fa1f) || (cp >= 0x30000 && cp <= 0x3347f) ||
         (cp >= 0x3001 && cp <= 0x303f) || (cp >= 0xfe10 && cp <= 0xfe1f) ||
         (cp >= 0xfe30 && cp <= 0xfe4f) || (cp >= 0xff00 && cp <= 0xffef) ||
         (cp >= 0x2018 && cp <= 0x201d) || cp == 0x2026 ||
         cp == 0x2014 || cp == 0x2015 || cp == 0x00b7;
}
static void end_block(projection *p) {
  p->block = SIZE_MAX;
  p->pending_space = 0;
}
static int project_text(projection *p, exr_node *node, unsigned heading) {
  const char *s = node->text;
  size_t i = 0, length = s ? strlen(s) : 0;
  node->start = SIZE_MAX;
  while (i < length) {
    size_t start = i;
    uint32_t cp;
    if (!exr_next(s, length, &i, &cp))
      return 0;
    if (cp == '\n' && p->doc->format == EXR_EPUB_TEXT) {
      end_block(p);
      continue;
    }
    if (exr_projection_space(cp)) {
      if (p->block != SIZE_MAX)
        p->pending_space = 1;
      continue;
    }
    if (p->block == SIZE_MAX) {
      exr_block *b;
      if (p->text.size && !exr_append(&p->text, "\n", 1))
        return 0;
      if (p->doc->count >= EXR_MAX_ITEMS || !exr_grow((void **)&p->doc->blocks, &p->doc->capacity,
                                                      p->doc->count + 1, sizeof(exr_block)))
        return 0;
      p->block = p->doc->count++;
      b = &p->doc->blocks[p->block];
      b->start = b->end = p->text.size;
      b->heading = heading;
    }
    if (node->start == SIZE_MAX)
      node->start = p->text.size;
    /* Source wrapping and literal spaces share the same rule, across inline nodes. */
    if (p->pending_space && !(exr_projection_cjk(p->previous) && exr_projection_cjk(cp)) &&
        !exr_append(&p->text, " ", 1))
      return 0;
    p->pending_space = 0;
    if (!exr_append(&p->text, s + start, i - start))
      return 0;
    p->previous = cp;
    p->doc->blocks[p->block].end = p->text.size;
  }
  if (node->start == SIZE_MAX)
    node->start = p->text.size;
  node->end = p->text.size;
  return 1;
}
int exr_projection_boundary(exr_node_kind kind, const char *tag) {
  return kind == EXR_NODE_CHAPTER || kind == EXR_NODE_SECTION ||
         kind == EXR_NODE_PARAGRAPH || kind == EXR_NODE_HEADING ||
         kind == EXR_NODE_LIST || kind == EXR_NODE_LIST_ITEM ||
         kind == EXR_NODE_TABLE || kind == EXR_NODE_ROW ||
         kind == EXR_NODE_CELL || kind == EXR_NODE_BREAK ||
         kind == EXR_NODE_NOTE || !strcmp(tag, "div") || !strcmp(tag, "blockquote") ||
         !strcmp(tag, "pre");
}
static int project_node(projection *p, size_t index, unsigned heading) {
  exr_node *node = &p->doc->nodes[index];
  const char *tag = exr_html_tag(p->doc, node);
  size_t child, start = SIZE_MAX, end = 0;
  int boundary;
  size_t placeholder;
  if (node->kind == EXR_NODE_TEXT)
    return project_text(p, node, heading);
  if (!strcmp(tag, "head") || !strcmp(tag, "script") || !strcmp(tag, "style") ||
      !strcmp(tag, "template") || exr_node_attribute(node, "hidden"))
    return 1;
  placeholder = exr_media_placeholder_of(p->doc, index);
  /* An <object> shows only its engine placeholder; other objects stay hidden. */
  if (!strcmp(tag, "object") && placeholder == SIZE_MAX)
    return 1;
  /* The placeholder replaces the element's fallback content, which would
     otherwise contradict a playable file's label. */
  boundary = exr_projection_boundary(node->kind, tag) || placeholder != SIZE_MAX;
  if (boundary)
    end_block(p);
  if (node->kind == EXR_NODE_HEADING)
    heading =
        tag[0] == 'h' && tag[1] >= '1' && tag[1] <= '6' && !tag[2] ? (unsigned)(tag[1] - '0') : 1;
  for (child = node->first_child; child != SIZE_MAX; child = p->doc->nodes[child].next_sibling) {
    exr_node *v = &p->doc->nodes[child];
    if (placeholder != SIZE_MAX && child != placeholder)
      continue;
    if (!project_node(p, child, heading))
      return 0;
    if (v->start != SIZE_MAX && v->end > v->start) {
      if (start == SIZE_MAX)
        start = v->start;
      end = v->end;
    }
  }
  node->start = start == SIZE_MAX ? p->text.size : start;
  node->end = start == SIZE_MAX ? p->text.size : end;
  if (boundary)
    end_block(p);
  return 1;
}
/* A parsed document is immutable after finish, so the geometric growth slack of
   the text, node, block and directory arrays is dead weight in the retained parse
   workspace.  Return it to the allocator; append paths grow again from the exact
   size if a later format step adds content. */
static void shrink_array(void **data, size_t *capacity, size_t count, size_t element) {
  void *smaller;
  if (!*data || !count || *capacity <= count || !element || count > SIZE_MAX / element)
    return;
  smaller = realloc(*data, count * element);
  if (smaller) {
    *data = smaller;
    *capacity = count;
  }
}
static void model_shrink(exr_document *d) {
  shrink_array((void **)&d->text, &d->text_capacity, d->size + 1, 1);
  shrink_array((void **)&d->nodes, &d->node_capacity, d->node_count, sizeof(*d->nodes));
  shrink_array((void **)&d->blocks, &d->capacity, d->count, sizeof(*d->blocks));
  shrink_array((void **)&d->chapters, &d->chapter_capacity, d->chapter_count,
               sizeof(*d->chapters));
  shrink_array((void **)&d->resources, &d->resource_capacity, d->resource_count,
               sizeof(*d->resources));
}
exr_status exr_model_finish(exr_document *d, exr_error *e) {
  size_t i;
  if (d->node_count) {
    projection p = {0};
    p.doc = d;
    p.block = SIZE_MAX;
    for (i = 0; i < d->chapter_count; i++) {
      exr_chapter *chapter = &d->chapters[i];
      if (chapter->in_spine && chapter->linear && !project_node(&p, chapter->root, 0)) {
        free(p.text.data);
        return exr_fail(e, EXR_LIMIT, "Projected text exceeds limit");
      }
    }
    if (!p.text.data && !exr_append(&p.text, "", 0))
      return EXR_MEMORY;
    d->text = p.text.data;
    d->size = p.text.size;
    d->text_capacity = p.text.capacity;
    d->nodes[0].start = 0;
    d->nodes[0].end = d->size;
  } else if (d->count) {
    /* Other decoders retain their current paragraph fidelity through the same tree API. */
    size_t root;
    if (exr_model_node(d, SIZE_MAX, SIZE_MAX, EXR_NODE_DOCUMENT, NULL, NULL, 0) == SIZE_MAX)
      return EXR_MEMORY;
    root = exr_model_node(d, 0, 0, EXR_NODE_CHAPTER, NULL, NULL, 0);
    if (root == SIZE_MAX)
      return EXR_LIMIT;
    d->chapters = calloc(1, sizeof(*d->chapters));
    if (!d->chapters)
      return EXR_MEMORY;
    d->chapter_count = d->chapter_capacity = 1;
    d->chapters[0].id = d->chapters[0].path = "";
    d->chapters[0].root = root;
    d->chapters[0].resource = SIZE_MAX;
    d->chapters[0].in_spine = d->chapters[0].linear = 1;
    d->nodes[0].start = d->nodes[root].start = 0;
    d->nodes[0].end = d->nodes[root].end = d->size;
    for (i = 0; i < d->count; i++) {
      exr_block *b = &d->blocks[i];
      size_t block, text;
      char name[3] = "p";
      if (b->heading) {
        name[0] = 'h';
        name[1] = (char)('0' + b->heading);
        name[2] = 0;
      }
      block = exr_model_node(d, root, 0, b->heading ? EXR_NODE_HEADING : EXR_NODE_PARAGRAPH, name,
                             NULL, 0);
      if (block == SIZE_MAX)
        return EXR_LIMIT;
      text =
          exr_model_node(d, block, 0, EXR_NODE_TEXT, NULL, d->text + b->start, b->end - b->start);
      if (text == SIZE_MAX)
        return EXR_LIMIT;
      d->nodes[block].start = d->nodes[text].start = b->start;
      d->nodes[block].end = d->nodes[text].end = b->end;
    }
  }
  free(d->last_children);
  d->last_children = NULL;
  d->last_capacity = 0;
  model_shrink(d);
  return EXR_OK;
}

/* Shared semantic construction helpers used by format adapters. */
size_t exr_model_html(exr_document *d, size_t parent, size_t chapter, exr_node_kind kind,
                       const char *tag, const char *text) {
  exr_buffer expanded = {0}; size_t index;
  if (tag) {
    const char prefix[] = "http://www.w3.org/1999/xhtml|";
    if (!exr_append(&expanded, prefix, sizeof(prefix)-1) || !exr_append(&expanded, tag, strlen(tag))) {
      free(expanded.data); return SIZE_MAX;
    }
    tag = expanded.data;
  }
  index = exr_model_node(d, parent, chapter, kind, tag, text, text ? strlen(text) : 0);
  free(expanded.data); return index;
}
int exr_model_attribute(exr_document *d, size_t index, const char *key, const char *value) {
  exr_node *v = &d->nodes[index]; exr_attribute *a = (exr_attribute *)v->attributes; size_t i;
  for (i=0; i<v->attribute_count; i++) if (!strcmp(a[i].name,key)) break;
  if (i==v->attribute_count) {
    exr_attribute *grown;
    if (i>=256) return 0;
    grown = realloc(a,(i+1)*sizeof(*a)); if (!grown) return 0;
    a=grown; v->attributes=a; a[i].name=a[i].value=NULL; v->attribute_count++;
    a[i].name=exr_model_copy(d,key,strlen(key)); if (!a[i].name) return 0;
  }
  {
    if(a[i].value && !strcmp(a[i].value,value)) return 1;
    char *copy=exr_model_copy(d,value,strlen(value)); if(!copy) return 0;
    free((void *)a[i].value); a[i].value=copy; return 1;
  }
}
exr_status exr_xml_memory_tree(const void *data, size_t size, const char *root,
                                exr_document **out, exr_error *e) {
  exr_document *d = calloc(1,sizeof(*d)); exr_resource *r; exr_status status;
  *out=NULL;
  if (!d) return exr_fail(e,EXR_MEMORY,"XML tree allocation failed");
  d->resources=calloc(1,sizeof(*d->resources));
  if (!d->resources) { exr_document_free(d); return EXR_MEMORY; }
  d->resource_count=d->resource_capacity=1; r=d->resources;
  r->id=exr_copy("source",6); r->path=exr_copy("source.xml",10);
  r->media_type=exr_copy("application/xml",15); r->properties=exr_copy("",0);
  if (!r->id || !r->path || !r->media_type || !r->properties) { exr_document_free(d); return EXR_MEMORY; }
  status=exr_xml_tree(d,data,size,0,1,1,root,e);
  if(status!=EXR_OK) { exr_document_free(d); return status; }
  *out=d; return EXR_OK;
}

int exr_add_block(exr_document *d, const char *text, size_t n, unsigned heading) {
  exr_block *b;
  while (n && (text[0] == ' ' || text[0] == '\t' || text[0] == '\n' || text[0] == '\r')) {
    text++;
    n--;
  }
  while (n &&
         (text[n - 1] == ' ' || text[n - 1] == '\t' || text[n - 1] == '\n' || text[n - 1] == '\r'))
    n--;
  if (!n)
    return 1;
  if (d->count >= EXR_MAX_ITEMS || n > EXR_MAX_TEXT - d->size - 1)
    return 0;
  if (!exr_grow((void **)&d->text, &d->text_capacity, d->size + n + 2, 1) ||
      !exr_grow((void **)&d->blocks, &d->capacity, d->count + 1, sizeof(*d->blocks)))
    return 0;
  if (d->size)
    d->text[d->size++] = '\n';
  b = &d->blocks[d->count++];
  b->start = d->size;
  b->end = d->size + n;
  b->heading = heading;
  memcpy(d->text + d->size, text, n);
  d->size += n;
  d->text[d->size] = 0;
  return 1;
}
int exr_viewport_parse(const char *content, float *width, float *height) {
  float w = 0, h = 0;
  const char *at = content;
  while (at && *at) {
    char key[16]; size_t k = 0; double value; char *end;
    while (*at == ' ' || *at == ',' || *at == ';' || *at == '\t' || *at == '\n' || *at == '\r') at++;
    while (*at && *at != '=' && *at != ',' && *at != ';' && *at != ' ' && k + 1 < sizeof(key)) key[k++] = *at++;
    key[k] = 0;
    while (*at == ' ') at++;
    if (*at != '=') { while (*at && *at != ',' && *at != ';') at++; continue; }
    at++; while (*at == ' ') at++;
    value = exr_strtod(at, &end);
    if (end != at && isfinite(value)) {
      if (!strcmp(key, "width")) w = (float)value;
      else if (!strcmp(key, "height")) h = (float)value;
    }
    at = end != at ? end : at + (*at != 0);
    while (*at && *at != ',' && *at != ';') at++;
  }
  if (!(w >= 1 && w <= 16384 && h >= 1 && h <= 16384)) return 0;
  *width = w; *height = h; return 1;
}
void exr_document_free(exr_document *d) {
  if (d) {
    free(d->text);
    free(d->title);
    free(d->language);
    free(d->blocks);
    free(d->renditions);
    exr_model_free(d);
    free(d);
  }
}
const char *exr_document_text(const exr_document *d, size_t *n) {
  if (n)
    *n = d ? d->size : 0;
  return d ? d->text : NULL;
}
const char *exr_document_title(const exr_document *d) { return d && d->title ? d->title : ""; }
exr_direction exr_document_page_progression(const exr_document *d) {
  static const char *const rtl[]={"ar","he","iw","fa","ur","yi","ps","sd","dv"};
  size_t i;
  if(d && d->page_progression!=EXR_DIRECTION_AUTO) return d->page_progression;
  /* EPUB default is reading-system defined. Use the primary language subtag;
     explicit spine ltr/rtl always wins, and text direction is never changed. */
  if(d && d->language) for(i=0;i<sizeof(rtl)/sizeof(*rtl);i++) {
    const char *s=d->language;
    if((s[0]|32)==rtl[i][0] && s[1] && (s[1]|32)==rtl[i][1] && (!s[2] || s[2]=='-'))
      return EXR_DIRECTION_RTL;
  }
  return EXR_DIRECTION_LTR;
}
const exr_block *exr_document_blocks(const exr_document *d, size_t *n) {
  if (n)
    *n = d ? d->count : 0;
  return d ? d->blocks : NULL;
}
exr_format exr_document_format(const exr_document *d) { return d ? d->format : 0; }
exr_status exr_document_find(const exr_document *d, const char *q, size_t from, size_t *start,
                             size_t *end, exr_error *e) {
  if(!d) { if(start) *start=SIZE_MAX; if(end) *end=SIZE_MAX; return exr_fail(e,EXR_ARGUMENT,"Missing search document"); }
  return exr_find_bytes(d->text,d->size,q,q ? strlen(q) : 0,from,NULL,start,end,e);
}

size_t exr_document_memory_size(const exr_document *d) {
  size_t total, i;
  if (!d)
    return 0;
  total = sizeof(*d);
  total = exr_memory_array(total, d->text, d->text_capacity, 1);
  total = exr_memory_array(total, d->blocks, d->capacity, sizeof(*d->blocks));
  total = exr_memory_array(total, d->nodes, d->node_capacity, sizeof(*d->nodes));
  total = exr_memory_array(total, d->last_children, d->last_capacity, sizeof(*d->last_children));
  total = exr_memory_array(total, d->chapters, d->chapter_capacity, sizeof(*d->chapters));
  total = exr_memory_array(total, d->resources, d->resource_capacity, sizeof(*d->resources));
  total = exr_memory_array(total, d->resource_data, d->resource_count, sizeof(*d->resource_data));
  total = exr_memory_array(total, d->media, d->media_count, sizeof(*d->media));
  total = exr_memory_add(total, d->model_bytes);
  /* Custom construction copies its title through exr_model_copy. Chapter strings
     either alias resource metadata or were copied through that same model path. */
  if (d->title && d->format != EXR_CUSTOM)
    total = exr_memory_add(exr_memory_add(total, strlen(d->title)), 1);
  if(d->language) total=exr_memory_add(exr_memory_add(total,strlen(d->language)),1);
  for (i = 0; i < d->node_count; i++)
    total = exr_memory_array(total, d->nodes[i].attributes, d->nodes[i].attribute_count,
                  sizeof(*d->nodes[i].attributes));
  if (d->resource_data)
    for (i = 0; i < d->resource_count; i++)
      if (d->resource_data[i].bytes)
        total = exr_memory_add(total, d->resource_data[i].size ? d->resource_data[i].size : 1);
  /* Publication indexes and chapter snapshots share their compressed source.
     Count a private archive only, rather than charging every cache entry. */
  if (!d->shared_archive)
    total = exr_memory_array(total, d->archive, d->archive_size, 1);
  return total;
}


/* The format provider owns package parsing; the model only routes the request. */
exr_status exr_document_package_tree(const exr_document *d,const exr_control *control,exr_document **out,exr_error *e) {
  if(!out) return exr_fail(e,EXR_ARGUMENT,"Missing package tree output");
  *out=NULL;
  if(!d || !d->load_package) return exr_fail(e,EXR_FORMAT,"Full CFI requires an original EPUB package");
  return d->load_package(d,control,out,e);
}

exr_status exr_document_locate(const exr_document *d,const char *fragment,
  exr_location *out,exr_error *e) {
  size_t i, found=SIZE_MAX, length=0,at=0; uint32_t cp;
  unsigned pass;
  if (out) *out=(exr_location){SIZE_MAX,SIZE_MAX,EXR_LINK_PART_MISSING};
  if (!d || !out || d->chapter_count!=1 || d->view)
    return exr_fail(e,EXR_ARGUMENT,"Link location requires a single-part snapshot");
  if (fragment) {
    while (length<=2046 && fragment[length]) length++;
    if (length>2046) return exr_fail(e,EXR_LIMIT,"Fragment exceeds 2046 bytes");
    while (at<length) if (!exr_next(fragment,length,&at,&cp))
      return exr_fail(e,EXR_ENCODING,"Fragment is not UTF-8");
  }
  *out=(exr_location){0,0,EXR_LINK_FOUND};
  if (!fragment || !*fragment) return exr_fail(e,EXR_OK,"");
  /* KF8's INDX positions address reconstructed markup bytes. The format
     loader records element positions; resolve to the preceding visible node
     without loading any other section or changing the text projection. */
  if(d->format==EXR_MOBI && !strncmp(fragment,"kf8-offset-",11)) {
    size_t wanted=0,best=0; const char *s=fragment+11;
    if(!*s) return exr_fail(e,EXR_FORMAT,"KF8_POSITION: empty source offset");
    for(;*s;s++) {
      if(*s<'0' || *s>'9' || wanted>(SIZE_MAX-(*s-'0'))/10)
        return exr_fail(e,EXR_FORMAT,"KF8_POSITION: invalid source offset");
      wanted=wanted*10+(*s-'0');
    }
    for(i=0;i<d->node_count;i++) {
      const char *value=exr_node_attribute(&d->nodes[i],"data-exr-kf8-offset"); size_t offset;
      if(!value || d->nodes[i].start==SIZE_MAX) continue;
      offset=(size_t)strtoull(value,NULL,10);
      if(offset<=wanted && (found==SIZE_MAX || offset>=best)) { found=i; best=offset; }
    }
    if(found!=SIZE_MAX) { out->offset=d->nodes[found].start; return exr_fail(e,EXR_OK,""); }
    out->state=EXR_LINK_ANCHOR_MISSING; out->offset=SIZE_MAX;
    return exr_fail(e,EXR_OK,"");
  }
  for (pass=0;pass<2;pass++) {
    size_t matches=0;
    for (i=0;i<d->node_count;i++) {
      const exr_node *v=&d->nodes[i];
      const char *ids[3]; size_t k;
      if (v->chapter!=0) continue;
      ids[0]=exr_node_attribute(v,"id");
      ids[1]=exr_node_attribute(v,"http://www.w3.org/XML/1998/namespace|id");
      ids[2]=!strcmp(exr_html_tag(d,v),"a") ? exr_node_attribute(v,"name") : NULL;
      for (k=0;k<3;k++) if (ids[k] &&
        (pass ? exr_link_case_equal(ids[k],fragment) : !strcmp(ids[k],fragment))) {
        found=i; matches++; break;
      }
      /* Malformed books repeat an exact id (often body + empty div). Match
         browser/document order; only the case-insensitive fallback is unique. */
      if (!pass && matches) break;
    }
    if (matches==1) {
      out->offset=d->nodes[found].start;
      if (out->offset==SIZE_MAX) {
        out->offset=d->size;
        for (i=found+1;i<d->node_count;i++)
          if (d->nodes[i].chapter==0 && d->nodes[i].start!=SIZE_MAX) {
            out->offset=d->nodes[i].start; break;
          }
      }
      while (out->offset<d->size && whitespace((unsigned char)d->text[out->offset])) out->offset++;
      return exr_fail(e,EXR_OK,"");
    }
    if (matches>1) break;
  }
  out->state=EXR_LINK_ANCHOR_MISSING;
  return exr_fail(e,EXR_OK,"");
}

int exr_link_case_equal(const char *a,const char *b) {
  size_t ai=0,bi=0,an=strlen(a),bn=strlen(b);
  uint32_t ac[3],bc[3],cp; unsigned ax=0,bx=0,az=0,bz=0;
  while (ai<an || bi<bn || ax<az || bx<bz) {
    if (ax==az) {
      if (!exr_next(a,an,&ai,&cp)) return 0;
      az=exr_case_map(&cp,1,0,EXR_CASE_UPPER,NULL,ac); ax=0;
    }
    if (bx==bz) {
      if (!exr_next(b,bn,&bi,&cp)) return 0;
      bz=exr_case_map(&cp,1,0,EXR_CASE_UPPER,NULL,bc); bx=0;
    }
    if (ac[ax++]!=bc[bx++]) return 0;
  }
  return 1;
}
