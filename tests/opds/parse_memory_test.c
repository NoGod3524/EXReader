/* SPDX-License-Identifier: MIT */
#include "opds_internal.h"

/* Reject one allocation at a time while parsing the same ordinary documents. */
static size_t call, reject;
static void *test_alloc(struct opds_arena *a,size_t n) { return ++call==reject ? NULL : arena_alloc(a,n); }
static char *test_strndup(struct opds_arena *a,const char *s,size_t n) { return ++call==reject ? NULL : arena_strndup(a,s,n); }
static char *test_strdup(struct opds_arena *a,const char *s) { return ++call==reject ? NULL : arena_strdup(a,s); }
static int test_append(opds_buf *b,const void *s,size_t n) { return ++call!=reject && buf_append(b,s,n); }
#define arena_alloc test_alloc
#define arena_strndup test_strndup
#define arena_strdup test_strdup
#define buf_append test_append
#include "../../extras/opds/src/opds_xml.c"

int main(void) {
  const char *xml="<feed xmlns='urn:books' xmlns:t='urn:title' t:lang='en'><t:name>A &amp; B</t:name></feed>";
  const char *json="{\"name\":\"A\\n\\u0042\", \"count\":2}";
  opds_limits limits;opds_limits_defaults(&limits);
  for(int is_xml=0;is_xml<=1;is_xml++) {
    size_t allocations=0;
    for(reject=0;!reject || reject<=allocations;reject++) {
      struct opds_arena *a=arena_new();opds_error error={0};opds_status status;int has_root;
      if(!a) return 1;
      call=0;
      if(is_xml) {
        opds_xnode *root=NULL;
        status=opds_xml_parse(a,xml,strlen(xml),&limits,&root,&error);has_root=root!=NULL;
      } else {
        opds_jnode *root=NULL;
        status=opds_json_parse(a,json,strlen(json),&limits,&root,&error);has_root=root!=NULL;
      }
      arena_free(a);
      if(!reject) {
        if(status!=OPDS_OK || !has_root || !call) return 1;
        allocations=call;
      } else if(status!=OPDS_MEMORY || error.code!=OPDS_MEMORY || has_root) return 1;
    }
  }
  return 0;
}
