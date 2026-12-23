/* SPDX-License-Identifier: MIT */
#include "exreader.h"
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
static exr_error error; static unsigned checks;
#define CHECK(x) do { checks++; if(!(x)) { fprintf(stderr,"line %d: %s (%d: %s)\n",__LINE__,#x,error.code,error.message); exit(1); } } while(0)
#define OK(x) CHECK((x)==EXR_OK)
static unsigned char *load(const char *dir,const char *name,size_t *size) {
  char path[4096]; FILE *f; long n; unsigned char *bytes;
  snprintf(path,sizeof(path),"%s/%s.pdf",dir,name); f=fopen(path,"rb"); CHECK(f);
  CHECK(!fseek(f,0,SEEK_END)); n=ftell(f); CHECK(n>0); rewind(f); *size=(size_t)n;
  bytes=malloc(*size); CHECK(bytes && fread(bytes,1,*size,f)==*size); fclose(f); return bytes;
}
static int cancel(void *context) { return *(int *)context; }
static int cancel_later(void *context) { unsigned *count=context; return ++*count>=12; }
static exr_status open_bytes(const void *bytes,size_t size,const char *password,exr_pdf_security_info *info,exr_fixed_document **out) {
  exr_fixed_open_options options={0}; options.struct_size=sizeof(options);
  options.pdf_password=password; options.pdf_password_size=password ? strlen(password) : 0; options.pdf_security=info;
  return exr_fixed_open_memory(EXR_PDF,bytes,size,&options,out,&error);
}
#ifdef EXR_ENABLE_PDF_CRYPTO
static void usable(exr_fixed_document *d) {
  exr_fixed_text *t=NULL; size_t n,count,i,green=0; const char *text; exr_bitmap bitmap={0};
  exr_metadata_entry *entries=NULL; exr_page_annotation *notes=NULL;
  CHECK(exr_fixed_pages(d,&count) && count==2);
  OK(exr_fixed_load_text(d,0,NULL,&t,&error)); text=exr_fixed_text_string(t,&n); CHECK(n==11 && !memcmp(text,"Secret text",n)); exr_fixed_text_free(t);
  OK(exr_fixed_load_metadata(d,NULL,&entries,&count,&error)); CHECK(count==1 && !strcmp(entries[0].value,"Private title")); exr_metadata_free(entries,count);
  OK(exr_fixed_load_annotations(d,0,NULL,&notes,&count,&error)); CHECK(count==1 && !strcmp(notes[0].kind,"Text"));
  for(i=0;i<notes[0].property_count;i++) if(!strcmp(notes[0].properties[i].value,"Private note")) break;
  CHECK(i<notes[0].property_count); exr_page_annotations_free(notes,count);
  OK(exr_fixed_render(d,0,1,NULL,&bitmap,&error));
  for(i=0;i<bitmap.width*bitmap.height;i++) if(bitmap.pixels[i*4]==0 && bitmap.pixels[i*4+1]==255 && bitmap.pixels[i*4+2]==0) green++;
  CHECK(green>=80); exr_bitmap_free(&bitmap);
  /* A failed lazy page drops the parser. Page 0 must reopen with a derived key,
     after the caller's password/input buffers have already gone away. */
  CHECK(exr_fixed_load_text(d,1,NULL,&t,&error)==EXR_FORMAT && !t);
  OK(exr_fixed_load_text(d,0,NULL,&t,&error)); text=exr_fixed_text_string(t,&n); CHECK(n==11 && !memcmp(text,"Secret text",n)); exr_fixed_text_free(t);
}
static void padded_records(const char *dir) {
  size_t n;
  unsigned char *data=load(dir,"r6",&n);
  exr_fixed_document *d=NULL;
  /* Expand the two hex records in the fixture and relocate its last
     two objects and classic cross-reference table. */
  CHECK(n==2326 && !memcmp(data+1179,"/O <",4) && !memcmp(data+1281,"/U <",4));
  unsigned char *p=malloc(n+316);CHECK(p);
  memcpy(p,data,1279);memset(p+1279,'0',158);
  memcpy(p+1437,data+1279,102);memset(p+1539,'0',158);
  memcpy(p+1697,data+1381,n-1381);
  free(data);n+=316;
  for(size_t i=2194;i+4<=n;i++) {
    if(!memcmp(p+i,"1691",4)) memcpy(p+i,"2007",4);
    else if(!memcmp(p+i,"1778",4)) memcpy(p+i,"2094",4);
    else if(!memcmp(p+i,"1878",4)) memcpy(p+i,"2194",4);
  }
  OK(open_bytes(p,n,"reader",NULL,&d));usable(d);exr_fixed_free(d);d=NULL;
  CHECK(open_bytes(p,n,"incorrect",NULL,&d)==EXR_PASSWORD && !d);
  p[1696]='1';
  CHECK(open_bytes(p,n,"reader",NULL,&d)==EXR_FORMAT && !d);
  free(p);
}
static void inspect_open(const char *dir) {
  size_t size,n=0,n_fields=0,n_notes=0,n_layers=0,n_refs=0;
  unsigned char *data=load(dir,"r6-inspect",&size);
  exr_fixed_document *d=NULL;exr_pdf_ocg_item *layers=NULL;
  exr_pdf_form_field *fields=NULL;exr_metadata_entry *notes=NULL;
  exr_pdf_signature_info *sigs=NULL;exr_pdf_signature_check decision;
  exr_pdf_navigation_item *nav=NULL;exr_pdf_mcid_ref *refs=NULL;
  int stop=1;exr_control control={cancel,NULL,&stop};
  /* Raw reads/writes retain their original unauthenticated contract. */
  CHECK(exr_pdf_ocg_read(data,size,&layers,&n_layers,&error)==EXR_FORMAT && !layers && !n_layers);
  CHECK(exr_pdf_signatures_read(data,size,&sigs,&n,&error)==EXR_FORMAT && !sigs && !n);
  CHECK(exr_pdf_form_read(data,size,NULL,&fields,&n_fields,&error)==EXR_FORMAT && !fields && !n_fields);
  CHECK(exr_pdf_xfa_read(data,size,NULL,&notes,&n_notes,&error)==EXR_FORMAT && !notes && !n_notes);
  CHECK(open_bytes(data,size,NULL,NULL,&d)==EXR_PASSWORD && !d);
  OK(open_bytes(data,size,"reader",NULL,&d));free(data);
  CHECK(exr_pdf_document_ocgs(d,&control,&layers,&n_layers,&error)==EXR_CANCELLED && !layers && !n_layers);
  stop=0;
  OK(exr_pdf_document_ocgs(d,&control,&layers,&n_layers,&error));
  CHECK(n_layers==1 && !strcmp(layers[0].name,"Diagram") && !layers[0].visible);
  OK(exr_pdf_set_layer_visibility(d,layers[0].object_number,1,&error));
  OK(exr_pdf_document_forms(d,NULL,&fields,&n_fields,&error));
  CHECK(n_fields==2 && fields[0].value_count==1 && fields[0].widget_count==1 && fields[0].widgets[0].page==0);
  OK(exr_pdf_document_xfa(d,NULL,&notes,&n_notes,&error));
  CHECK(n_notes==1 && !strcmp(notes[0].key,"note[0]"));
  OK(exr_pdf_document_signatures(d,NULL,&sigs,&n,&error));
  CHECK(n==1 && !sigs[0].has_value);
  CHECK(exr_pdf_document_verify_signature(d,1,NULL,&decision,&error)==EXR_ARGUMENT);
  OK(exr_pdf_document_verify_signature(d,0,NULL,&decision,&error));
  CHECK(decision.state==EXR_PDF_SIG_UNSIGNED);
  size_t n_nav=0;
  OK(exr_pdf_document_navigation(d,NULL,&nav,&n_nav,&refs,&n_refs,&error));
  CHECK(n_nav==1 && nav[0].page==0 && !n_refs);
  exr_fixed_free(d);
  CHECK(!strcmp(layers[0].name,"Diagram") && !strcmp(nav[0].title,"Contents"));
  CHECK(!strcmp(sigs[0].field_name,"Approval") && !strcmp(notes[0].value,"Blue"));
  CHECK(!strcmp(fields[0].name,"note[0]") && !strcmp(fields[0].values[0],"Blue"));
  exr_pdf_ocg_free(layers,n_layers);exr_pdf_form_free(fields,n_fields);
  exr_pdf_signatures_free(sigs,n);exr_metadata_free(notes,n_notes);
  exr_pdf_navigation_free(nav,n_nav);exr_free(refs);
}
static void standard(const char *dir,const char *name,unsigned revision,const char *password,int owner) {
  size_t size; unsigned char *bytes=load(dir,name,&size); exr_fixed_document *d=NULL;
  exr_pdf_security_info info={0}; char pw[512]; info.struct_size=sizeof(info);
  if(password) { CHECK(strlen(password)<sizeof(pw)); strcpy(pw,password); }
  { exr_status status=open_bytes(bytes,size,password ? pw : NULL,&info,&d);
    if(status!=EXR_OK) fprintf(stderr,"fixture %s role %s failed\n",name,owner ? "owner" : "user");
    CHECK(status==EXR_OK);
  }
  free(bytes); memset(pw,0xa5,sizeof(pw));
  CHECK(info.encrypted && info.revision==revision && info.owner_authenticated==(unsigned)owner);
  CHECK(info.key_bits==(revision==2 ? 40u : revision<=4 ? 128u : 256u));
  CHECK(info.permissions==0xfffff0c4u); CHECK(info.metadata_encrypted==!strstr(name,"metadata-clear"));
  usable(d); exr_fixed_free(d);
}
static void wrong(const char *dir,const char *name,const char *password,exr_status expected) {
  size_t size; unsigned char *bytes=load(dir,name,&size); exr_fixed_document *d=(exr_fixed_document *)(uintptr_t)1;
  exr_pdf_security_info info={0}; info.struct_size=sizeof(info); info.revision=0xabcdefu;
  CHECK(open_bytes(bytes,size,password,&info,&d)==expected && !d && error.code==expected); CHECK(info.revision==0xabcdefu);
  free(bytes);
}
static void contracts(const char *dir) {
  exr_fixed_open_options options={0}; exr_fixed_document *d=NULL; exr_pdf_security_info info={0};
  size_t n,size; unsigned char *bytes=load(dir,"r6",&size); exr_control control={0}; int stop=1;
  options.struct_size=sizeof(options); options.pdf_password="reader"; options.pdf_password_size=6;
  options.control.cancelled=cancel; options.control.context=&stop;
  CHECK(exr_fixed_open_memory(EXR_PDF,bytes,size,&options,&d,&error)==EXR_CANCELLED && !d);
  options.control=control; options.pdf_password=NULL;
  CHECK(exr_fixed_open_memory(EXR_PDF,bytes,size,&options,&d,&error)==EXR_ARGUMENT && !d);
  options.pdf_password="x"; options.pdf_password_size=1025;
  CHECK(exr_fixed_open_memory(EXR_PDF,bytes,size,&options,&d,&error)==EXR_LIMIT && !d);
  options.pdf_password="reader"; options.pdf_password_size=6; options.pdf_security=&info;
  CHECK(exr_fixed_open_memory(EXR_PDF,bytes,size,&options,&d,&error)==EXR_ARGUMENT && !d);
  options.pdf_security=NULL;
  { unsigned polls=0;
    options.control.cancelled=cancel_later; options.control.context=&polls;
    CHECK(exr_fixed_open_memory(EXR_PDF,bytes,size,&options,&d,&error)==EXR_CANCELLED && !d && polls==12);
    options.control=control;
  }
  for(n=offsetof(exr_fixed_open_options,pdf_password)+1;n<sizeof(options);n++) {
    if(n==offsetof(exr_fixed_open_options,pdf_password_size) || n==offsetof(exr_fixed_open_options,pdf_security)) continue;
    options.struct_size=n; CHECK(exr_fixed_open_memory(EXR_PDF,bytes,size,&options,&d,&error)==EXR_ARGUMENT && !d);
  }
  { void *output=(void *)(uintptr_t)1; size_t out_size=123;
    CHECK(exr_pdf_annotation_remove(bytes,size,0,"missing",NULL,&output,&out_size,&error)==EXR_FORMAT && !output && !out_size);
  }
  free(bytes);
}
#endif
int main(int argc,char **argv) {
  CHECK(argc==2);
#ifdef EXR_ENABLE_PDF_CRYPTO
  {
    CHECK(exr_pdf_crypto_available());
    inspect_open(argv[1]);
    padded_records(argv[1]);
    unsigned revision; char name[80]; const char *suffixes[]={"-objects","-metadata-clear","-identity","-crypt"}; size_t i;
    for(revision=2;revision<=6;revision++) {
      snprintf(name,sizeof(name),"r%u",revision); standard(argv[1],name,revision,"reader",0); standard(argv[1],name,revision,"owner",1);
      wrong(argv[1],name,NULL,EXR_PASSWORD); wrong(argv[1],name,"incorrect",EXR_PASSWORD);
      snprintf(name,sizeof(name),"r%u-empty",revision); standard(argv[1],name,revision,NULL,0);
      for(i=0;i<4;i++) {
        if(revision<4 && i) continue;
        snprintf(name,sizeof(name),"r%u%s",revision,suffixes[i]); standard(argv[1],name,revision,"reader",0);
      }
    }
  }
  /* RFC 4013 mapping, compatibility composition, Hangul composition, canonical
     combining order and bidirectional owner passwords. UTF-8 escapes keep MSVC exact. */
  standard(argv[1],"r6-unicode",6,"I\xc2\xadX\xe2\x85\xa8\xc2\xaa\xc2\xa0\xe1\x84\x80\xe1\x85\xa1\xe1\x86\xa8\xc3\xa9",0);
  standard(argv[1],"r6-unicode",6,"IXIXa \xea\xb0\x81" "e\xcc\x81",0);
  standard(argv[1],"r6-unicode",6,"\xd8\xa7\xd8\xa8",1);
  standard(argv[1],"r4-incremental",4,"reader",0);
  { char pw[141]; memset(pw,'x',140); pw[140]=0; standard(argv[1],"r6-long",6,pw,0); pw[127]=0; standard(argv[1],"r6-long",6,pw,0); }
  wrong(argv[1],"r6","\x07",EXR_ENCODING); wrong(argv[1],"r6","\xff",EXR_ENCODING);
  wrong(argv[1],"r6","\xd8\xa7" "a\xd8\xa8",EXR_ENCODING); wrong(argv[1],"r6"," \xd8\xa7",EXR_ENCODING);
  wrong(argv[1],"r6","\xf0\x9f\x98\x80",EXR_ENCODING); /* unassigned in Unicode 3.2 */
  wrong(argv[1],"r6-bad-perms","reader",EXR_FORMAT); wrong(argv[1],"unsupported-handler","reader",EXR_UNSUPPORTED);
  { size_t size; unsigned char *bytes=load(argv[1],"r6-bad-padding",&size); exr_fixed_document *d=NULL; exr_fixed_text *t=NULL;
    OK(open_bytes(bytes,size,"reader",NULL,&d)); free(bytes);
    CHECK(exr_fixed_load_text(d,0,NULL,&t,&error)==EXR_FORMAT && !t); exr_fixed_free(d);
  }
  contracts(argv[1]);
#else
  CHECK(!exr_pdf_crypto_available());
  { size_t size; unsigned char *bytes=load(argv[1],"r6",&size); exr_fixed_document *d=NULL;
    CHECK(open_bytes(bytes,size,"reader",NULL,&d)==EXR_UNSUPPORTED && !d); free(bytes);
  }
#endif
  printf("%u PDF authentication checks passed\n",checks); return 0;
}
