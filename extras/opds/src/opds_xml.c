/* SPDX-License-Identifier: MIT */
/* Small bounded XML and JSON parsers. XML: namespaces, entities, CDATA; DTDs are
   refused (no entity expansion, no external resources). Both are iterative or
   depth-limited and count elements against the caller's budget. */
#include "opds_internal.h"
#include "opds_xml_reader.h"
#include <ctype.h>
#include <math.h>

static int is_space(int c) { return c == ' ' || c == '\t' || c == '\r' || c == '\n'; }

static int utf8_put(opds_buf *b, unsigned long cp) {
  unsigned char t[4];
  size_t n;
  if (cp < 0x80) { t[0] = (unsigned char)cp; n = 1; }
  else if (cp < 0x800) { t[0] = (unsigned char)(0xC0 | cp >> 6); t[1] = (unsigned char)(0x80 | (cp & 63)); n = 2; }
  else if (cp < 0x10000) { t[0] = (unsigned char)(0xE0 | cp >> 12); t[1] = (unsigned char)(0x80 | ((cp >> 6) & 63)); t[2] = (unsigned char)(0x80 | (cp & 63)); n = 3; }
  else { t[0] = (unsigned char)(0xF0 | cp >> 18); t[1] = (unsigned char)(0x80 | ((cp >> 12) & 63)); t[2] = (unsigned char)(0x80 | ((cp >> 6) & 63)); t[3] = (unsigned char)(0x80 | (cp & 63)); n = 4; }
  return buf_append(b, t, n);
}

/* ---- XML ---- */
typedef struct { opds_xnode *node; opds_buf text; } xml_frame;
typedef struct {
  struct opds_arena *arena;
  xml_frame *frames;
  opds_xnode *root;
  size_t depth, max_depth, elements, max_elements, declarations;
  opds_status status;
  opds_error *error;
} xml_tree;

static void xml_stop(XML_Parser parser, opds_status status, const char *message) {
  xml_tree *tree = XML_GetUserData(parser);
  tree->status = opds_fail(tree->error, status, "%s", message);
  XML_StopParser(parser, XML_FALSE);
}

static int xml_name(struct opds_arena *arena, const char *qualified, const char **ns, const char **name) {
  const char *bar = strrchr(qualified, '|');
  *ns = bar ? arena_strndup(arena, qualified, (size_t)(bar - qualified)) : "";
  *name = arena_strdup(arena, bar ? bar + 1 : qualified);
  return *ns && *name;
}

static void XMLCALL xml_namespace(void *p, const char *prefix, const char *uri) {
  xml_tree *t = XML_GetUserData((XML_Parser)p);
  (void)prefix; (void)uri;
  if (++t->declarations > 64) xml_stop(p, OPDS_LIMIT, "too many attributes");
}

static void XMLCALL xml_start(void *p, const char *qname, const char **attrs) {
  xml_tree *t = XML_GetUserData((XML_Parser)p);
  if (t->status != OPDS_OK) return;
  if (t->depth == t->max_depth) { xml_stop(p, OPDS_LIMIT, "XML nesting exceeds limit"); return; }
  if (t->elements++ == t->max_elements) { xml_stop(p, OPDS_LIMIT, "XML element budget exceeded"); return; }
  size_t count = 0;
  while (attrs[2 * count]) count++;
  if (count + t->declarations > 64) { xml_stop(p, OPDS_LIMIT, "too many attributes"); return; }
  t->declarations = 0;
  opds_xnode *n = arena_alloc(t->arena, sizeof *n);
  if (!n) goto memory;
  memset(n, 0, sizeof *n);
  if (!xml_name(t->arena, qname, &n->ns, &n->name)) goto memory;
  if (count) {
    n->attrs = arena_alloc(t->arena, count * sizeof(*n->attrs));
    if (!n->attrs) goto memory;
    for (size_t i = 0; i < count; i++) {
      opds_xattr *a = &n->attrs[i];
      if (!xml_name(t->arena, attrs[2 * i], &a->ns, &a->name)) goto memory;
      a->value = arena_strdup(t->arena, attrs[2 * i + 1]);
      if (!a->value) goto memory;
    }
    n->attr_count = count;
  }
  if (t->depth) {
    n->parent = t->frames[t->depth - 1].node;
    if (n->parent->last) n->parent->last->next = n; else n->parent->first = n;
    n->parent->last = n;
  } else t->root = n;
  t->frames[t->depth++].node = n;
  return;
memory:
  xml_stop(p, OPDS_MEMORY, "out of memory");
}

static void XMLCALL xml_chars(void *p, const char *s, int length) {
  xml_tree *t = XML_GetUserData((XML_Parser)p);
  if (t->status == OPDS_OK && t->depth && !buf_append(&t->frames[t->depth - 1].text, s, (size_t)length))
    xml_stop(p, OPDS_MEMORY, "out of memory");
}

static void XMLCALL xml_end(void *p, const char *qname) {
  xml_tree *t = XML_GetUserData((XML_Parser)p);
  (void)qname;
  if (t->status != OPDS_OK) return;
  xml_frame *f = &t->frames[--t->depth];
  size_t start = 0, end = f->text.size;
  while (start < end && is_space(f->text.data[start])) start++;
  while (end > start && is_space(f->text.data[end - 1])) end--;
  f->node->text = end == start ? "" : arena_strndup(t->arena, (const char *)f->text.data + start, end - start);
  buf_free(&f->text);
  if (!f->node->text) xml_stop(p, OPDS_MEMORY, "out of memory");
}

static void XMLCALL xml_decl(void *p, const char *version, const char *encoding, int standalone) {
  (void)version; (void)standalone;
  if (encoding && !opds_ascii_ieq(encoding, "utf-8") && !opds_ascii_ieq(encoding, "us-ascii") && !opds_ascii_ieq(encoding, "ascii"))
    xml_stop(p, OPDS_UNSUPPORTED, "only UTF-8 XML is supported");
}

opds_status opds_xml_parse(struct opds_arena *arena, const char *data, size_t size,
                           const opds_limits *lim, opds_xnode **root, opds_error *error) {
  xml_tree t = {0};
  *root = NULL;
  t.arena = arena; t.error = error; t.max_elements = lim->max_elements;
  t.max_depth = lim->max_depth ? lim->max_depth : 48;
  if (t.max_depth > size / 3 + 1) t.max_depth = size / 3 + 1;
  t.frames = calloc(t.max_depth, sizeof(*t.frames));
  if (!t.frames) return opds_fail(error, OPDS_MEMORY, "out of memory");
  XML_Parser p = opds_xml_begin(&t, xml_start, xml_end, xml_chars, 1);
  if (!p) t.status = opds_fail(error, OPDS_MEMORY, "out of memory");
  else {
    XML_SetXmlDeclHandler(p, xml_decl);
    XML_SetStartNamespaceDeclHandler(p, xml_namespace);
    enum XML_Error xml = opds_xml_read(p, data, size);
    if (xml != XML_ERROR_NONE && t.status == OPDS_OK)
      t.status = opds_fail(error, xml == XML_ERROR_NO_MEMORY ? OPDS_MEMORY : OPDS_FORMAT, "%s", XML_ErrorString(xml));
    XML_ParserFree(p);
  }
  for (size_t i = 0; i < t.depth; i++) buf_free(&t.frames[i].text);
  free(t.frames);
  if (t.status == OPDS_OK) *root = t.root;
  return t.status;
}

const char *opds_xattr_get(const opds_xnode *n, const char *ns, const char *name) {
  for (size_t i = 0; i < n->attr_count; i++)
    if (!strcmp(n->attrs[i].name, name) && !strcmp(n->attrs[i].ns, ns)) return n->attrs[i].value;
  return NULL;
}
int opds_xis(const opds_xnode *n, const char *ns, const char *name) {
  return !strcmp(n->ns, ns) && !strcmp(n->name, name);
}

/* ---- JSON ---- */
typedef struct {
  struct opds_arena *a; const char *p, *end; size_t nodes, max_nodes, max_depth;
  opds_error *err; opds_status st;
} jctx;

static opds_jnode *j_value(jctx *c, size_t depth);
static void j_ws(jctx *c) { while (c->p < c->end && is_space(*c->p)) c->p++; }
static opds_jnode *j_new(jctx *c, opds_jtype t) {
  opds_jnode *n;
  if (++c->nodes > c->max_nodes) { c->st = opds_fail(c->err, OPDS_LIMIT, "JSON value budget exceeded"); return NULL; }
  n = (opds_jnode *)arena_alloc(c->a, sizeof *n);
  if (!n) { c->st = OPDS_MEMORY; return NULL; }
  memset(n, 0, sizeof *n); n->type = t;
  return n;
}
static int j_hex4(const char *p, unsigned long *out) {
  unsigned long v = 0;
  for (int i = 0; i < 4; i++) {
    int ch = (unsigned char)p[i], d;
    if (ch >= '0' && ch <= '9') d = ch - '0'; else if (ch >= 'a' && ch <= 'f') d = ch - 'a' + 10;
    else if (ch >= 'A' && ch <= 'F') d = ch - 'A' + 10; else return 0;
    v = v * 16 + (unsigned long)d;
  }
  *out = v; return 1;
}
static const char *j_string(jctx *c) {
  opds_buf b = {0};
  const char *r;
  c->p++; /* opening quote */
  for (;;) {
    unsigned char ch;
    if (c->p >= c->end) { c->st = opds_fail(c->err, OPDS_FORMAT, "unterminated JSON string"); buf_free(&b); return NULL; }
    ch = (unsigned char)*c->p++;
    if (ch == '"') break;
    if (ch < 0x20) { c->st = opds_fail(c->err, OPDS_FORMAT, "control character in JSON string"); buf_free(&b); return NULL; }
    if (ch != '\\') { if (!buf_append(&b, &ch, 1)) { c->st = OPDS_MEMORY; buf_free(&b); return NULL; } continue; }
    if (c->p >= c->end) { c->st = opds_fail(c->err, OPDS_FORMAT, "bad JSON escape"); buf_free(&b); return NULL; }
    ch = (unsigned char)*c->p++;
    switch (ch) {
      case '"': case '\\': case '/': break;
      case 'b': ch = '\b'; break;
      case 'f': ch = '\f'; break;
      case 'n': ch = '\n'; break;
      case 'r': ch = '\r'; break;
      case 't': ch = '\t'; break;
      case 'u': {
        unsigned long cp, lo;
        if (c->end - c->p < 4 || !j_hex4(c->p, &cp)) { c->st = opds_fail(c->err, OPDS_FORMAT, "bad \\u escape"); buf_free(&b); return NULL; }
        c->p += 4;
        if (cp >= 0xD800 && cp <= 0xDBFF) {
          if (c->end - c->p < 6 || c->p[0] != '\\' || c->p[1] != 'u' || !j_hex4(c->p + 2, &lo) || lo < 0xDC00 || lo > 0xDFFF)
            { c->st = opds_fail(c->err, OPDS_FORMAT, "unpaired surrogate"); buf_free(&b); return NULL; }
          c->p += 6; cp = 0x10000 + ((cp - 0xD800) << 10) + (lo - 0xDC00);
        } else if (cp >= 0xDC00 && cp <= 0xDFFF) { c->st = opds_fail(c->err, OPDS_FORMAT, "unpaired surrogate"); buf_free(&b); return NULL; }
        if (!cp) { c->st = opds_fail(c->err, OPDS_FORMAT, "invalid \\u escape"); buf_free(&b); return NULL; }
        if (!utf8_put(&b, cp)) { c->st = OPDS_MEMORY; buf_free(&b); return NULL; }
        continue;
      }
      default: c->st = opds_fail(c->err, OPDS_FORMAT, "bad JSON escape"); buf_free(&b); return NULL;
    }
    if (!buf_append(&b, &ch, 1)) { c->st = OPDS_MEMORY; buf_free(&b); return NULL; }
  }
  r = arena_strndup(c->a, b.data ? (const char *)b.data : "", b.size);
  buf_free(&b);
  if (!r) c->st = OPDS_MEMORY;
  return r;
}
static opds_jnode *j_value(jctx *c, size_t depth) {
  opds_jnode *n;
  j_ws(c);
  if (c->p >= c->end) { c->st = opds_fail(c->err, OPDS_FORMAT, "unexpected end of JSON"); return NULL; }
  if (depth > c->max_depth) { c->st = opds_fail(c->err, OPDS_LIMIT, "JSON nesting exceeds %zu", c->max_depth); return NULL; }
  switch (*c->p) {
    case '{': case '[': {
      int obj = *c->p == '{';
      char close = obj ? '}' : ']';
      n = j_new(c, obj ? OJ_OBJ : OJ_ARR);
      if (!n) return NULL;
      c->p++; j_ws(c);
      if (c->p < c->end && *c->p == close) { c->p++; return n; }
      for (;;) {
        const char *key = NULL;
        opds_jnode *v;
        j_ws(c);
        if (obj) {
          if (c->p >= c->end || *c->p != '"') { c->st = opds_fail(c->err, OPDS_FORMAT, "object key expected"); return NULL; }
          key = j_string(c); if (!key) return NULL;
          j_ws(c);
          if (c->p >= c->end || *c->p != ':') { c->st = opds_fail(c->err, OPDS_FORMAT, "':' expected"); return NULL; }
          c->p++;
        }
        v = j_value(c, depth + 1); if (!v) return NULL;
        v->key = key;
        if (n->last) n->last->next = v; else n->first = v;
        n->last = v;
        j_ws(c);
        if (c->p < c->end && *c->p == ',') { c->p++; continue; }
        if (c->p < c->end && *c->p == close) { c->p++; return n; }
        c->st = opds_fail(c->err, OPDS_FORMAT, "',' or '%c' expected", close); return NULL;
      }
    }
    case '"':
      n = j_new(c, OJ_STR); if (!n) return NULL;
      n->str = j_string(c); return n->str ? n : NULL;
    case 't': case 'f': case 'n': {
      size_t l = *c->p == 'f' ? 5 : 4;
      const char *lit = *c->p == 't' ? "true" : *c->p == 'f' ? "false" : "null";
      if ((size_t)(c->end - c->p) < l || memcmp(c->p, lit, l)) { c->st = opds_fail(c->err, OPDS_FORMAT, "bad JSON literal"); return NULL; }
      n = j_new(c, *lit == 'n' ? OJ_NULL : OJ_BOOL); if (!n) return NULL;
      n->boolean = *lit == 't'; c->p += l; return n;
    }
    default: {
      const char *s = c->p;
      char tmp[48], *endp;
      size_t l;
      if (*c->p != '-' && !isdigit((unsigned char)*c->p)) { c->st = opds_fail(c->err, OPDS_FORMAT, "unexpected JSON character"); return NULL; }
      while (c->p < c->end && (isdigit((unsigned char)*c->p) || *c->p == '+' || *c->p == '-' || *c->p == '.' || *c->p == 'e' || *c->p == 'E')) c->p++;
      l = (size_t)(c->p - s);
      if (l == 0 || l >= sizeof tmp) { c->st = opds_fail(c->err, OPDS_FORMAT, "bad JSON number"); return NULL; }
      memcpy(tmp, s, l); tmp[l] = 0;
      n = j_new(c, OJ_NUM); if (!n) return NULL;
      n->num = strtod(tmp, &endp);
      if (*endp || !isfinite(n->num)) { c->st = opds_fail(c->err, OPDS_FORMAT, "bad JSON number"); return NULL; }
      n->str = arena_strndup(c->a, tmp, l);
      if (!n->str) { c->st = OPDS_MEMORY; return NULL; }
      return n;
    }
  }
}
opds_status opds_json_parse(struct opds_arena *a, const char *d, size_t n, const opds_limits *lim,
                            opds_jnode **root, opds_error *err) {
  jctx c;
  c.a = a; c.p = d; c.end = d + n; c.nodes = 0; c.max_nodes = lim->max_elements;
  c.max_depth = lim->max_depth ? lim->max_depth : 48; c.err = err; c.st = OPDS_OK;
  *root = NULL;
  if (n >= 3 && !memcmp(d, "\xEF\xBB\xBF", 3)) c.p += 3;
  *root = j_value(&c, 0);
  if (c.st == OPDS_MEMORY) return opds_fail(err, c.st, "out of memory");
  if (!*root) return c.st ? c.st : OPDS_FORMAT;
  j_ws(&c);
  if (c.p != c.end) { *root = NULL; return opds_fail(err, OPDS_FORMAT, "trailing data after JSON value"); }
  return OPDS_OK;
}
opds_jnode *opds_jget(const opds_jnode *o, const char *key) {
  if (!o || o->type != OJ_OBJ) return NULL;
  for (opds_jnode *c = o->first; c; c = c->next) if (c->key && !strcmp(c->key, key)) return c;
  return NULL;
}
const char *opds_jstr(const opds_jnode *n) { return n && n->type == OJ_STR ? n->str : NULL; }
