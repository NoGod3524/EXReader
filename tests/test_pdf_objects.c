/* SPDX-License-Identifier: MIT */
#include "exreader.h"
#include "../src/pdf_internal.h"
#include "../src/pdf_crypto.h"
#include "../src/pdf_stream_internal.h"
#include <float.h>
#include <locale.h>
#include <stdlib.h>
#include <miniz.h>
static exr_error error; static unsigned checks;
static int cancelled(void *context);
#define CHECK(x) do { checks++; if(!(x)) { fprintf(stderr,"line %d: %s (%d: %s)\n",__LINE__,#x,error.code,error.message); exit(1); } } while(0)
#define OK(x) CHECK((x)==EXR_OK)
static unsigned char *read_fixture(const char *dir,const char *name,size_t *size) {
  char path[4096]; FILE *file; long length; unsigned char *data;
  snprintf(path,sizeof(path),"%s/%s",dir,name); file=fopen(path,"rb"); CHECK(file);
  CHECK(!fseek(file,0,SEEK_END)); length=ftell(file); CHECK(length>0); rewind(file);
  *size=(size_t)length; data=malloc(*size); CHECK(data && fread(data,1,*size,file)==*size); fclose(file); return data;
}
static uint32_t get(exr_pdf_file *file,uint32_t dict,const char *key) {
  uint32_t out; OK(exr_pdf_resolve(file,exr_pdf_get(file,dict,key),&out,&error)); CHECK(out!=EXR_PDF_NONE); return out;
}
static void bytes(exr_pdf_file *file,uint32_t id,const void *expected,size_t length) {
  size_t size; const unsigned char *data=exr_pdf_bytes(file,id,&size); CHECK(data && size==length && !memcmp(data,expected,length));
}
static void repeated_resource(void) {
  const char input[]="1 0 obj << /Item 11 /Other 20 /Item 99 /Child << /Item 77 >> >> endobj";
  exr_pdf_file *file=NULL;
  size_t end;
  OK(exr_pdf_prefix_dict(input,sizeof(input)-1,&file,&end,&error));
  CHECK(end==sizeof(input)-1);
  uint32_t root=exr_pdf_root(file),child=exr_pdf_get(file,root,"Child");
  exr_pdf_last_resource entry={0};
  char key[8]="Item";
  uint32_t item=exr_pdf_resource_get(file,root,key,&entry);
  CHECK(entry.work==4 && exr_pdf_value_at(file,item)->u.integer==99);
  key[0]='Z';
  CHECK(exr_pdf_resource_get(file,root,key,&entry)==EXR_PDF_NONE);
  CHECK(exr_pdf_resource_get(file,root,"Item",&entry)==item);
  uint32_t nested=exr_pdf_resource_get(file,child,"Item",&entry);
  CHECK(entry.work==1 && exr_pdf_value_at(file,nested)->u.integer==77);
  CHECK(exr_pdf_resource_get(file,root,"Item",&entry)==item && entry.work==4);
  exr_pdf_operation_end(file);
  CHECK(exr_pdf_repeat_lookup_work(file,EXR_PDF_PARSE_WORK-4));
  CHECK(exr_pdf_resource_get(file,root,"Item",&entry)==item);
  CHECK(!exr_pdf_repeat_lookup_work(file,1));
  CHECK(exr_pdf_resource_get(file,root,"Item",&entry)==EXR_PDF_NONE);
  CHECK(exr_pdf_resolve(file,item,&nested,&error)==EXR_LIMIT);
  exr_pdf_close(file);
}
static void basic(const char *dir,const char *name) {
  size_t size,n,again; unsigned char *data=read_fixture(dir,name,&size); const unsigned char *stream,*same;
  exr_pdf_file *file=NULL; uint32_t root,dict,value,array; const exr_pdf_value *v;
  OK(exr_pdf_open(data,size,&file,&error)); root=exr_pdf_root(file); CHECK(root!=EXR_PDF_NONE);
  { exr_pdf_revision_info revision; exr_buffer out={0}; uint32_t object,generation;
    exr_pdf_revision(file,&revision); CHECK(revision.size>0 && revision.startxref<size);
    v=exr_pdf_value_at(file,revision.root); CHECK(v && v->kind==EXR_PDF_REF);
    OK(exr_pdf_object_identity(file,root,&object,&generation,&error));
    CHECK(object==v->u.ref.object && generation==v->u.ref.generation && object<revision.size);
    OK(exr_pdf_serialize(file,revision.root,NULL,0,&out,NULL,&error));
    CHECK(strstr(out.data," R") && !strstr(out.data,"Catalog")); free(out.data);
    CHECK(exr_pdf_object_identity(file,EXR_PDF_NONE,&object,&generation,&error)==EXR_ARGUMENT && object==EXR_PDF_NONE);
  }
  dict=get(file,root,"Data"); CHECK(exr_pdf_value_at(file,dict)->kind==EXR_PDF_DICT);
  { exr_buffer out={0}; const char *skip[]={"Duplicate"}; size_t saved,stop=1; exr_control control={0};
    OK(exr_pdf_serialize(file,dict,skip,1,&out,NULL,&error)); saved=out.size;
    CHECK(!strstr(out.data,"/Duplicate ") && strstr(out.data,"/EscapedName /A#20B") && strstr(out.data,"<FEFF4E8C>"));
    CHECK(strstr(out.data,"9223372036854775807") && strstr(out.data,"-9223372036854775808") && strstr(out.data," R"));
    value=get(file,root,"Raw"); CHECK(exr_pdf_serialize(file,value,NULL,0,&out,NULL,&error)==EXR_FORMAT);
    CHECK(out.size==saved && out.data[saved]==0);
    control.context=&stop; control.cancelled=cancelled;
    CHECK(exr_pdf_serialize(file,dict,NULL,0,&out,&control,&error)==EXR_CANCELLED && out.size==saved);
    CHECK(exr_pdf_serialize(file,dict,NULL,1,&out,NULL,&error)==EXR_ARGUMENT && out.size==saved);
    free(out.data);
  }
  bytes(file,get(file,dict,"EscapedName"),"A B",3);
  bytes(file,get(file,dict,"Text"),"a(b)A\nlinecontinued\nend",sizeof("a(b)A\nlinecontinued\nend")-1);
  bytes(file,get(file,dict,"Nested"),"nested (inner)",14);
  bytes(file,get(file,dict,"Hex"),"AB@",3); bytes(file,get(file,dict,"UTF16"),"\xfe\xff\x4e\x8c",4);
  value=get(file,dict,"Duplicate"); CHECK(exr_pdf_value_at(file,value)->u.integer==2);
  value=get(file,dict,"I64"); CHECK(exr_pdf_value_at(file,value)->u.integer==INT64_MAX);
  value=get(file,dict,"Min"); CHECK(exr_pdf_value_at(file,value)->u.integer==INT64_MIN);
  value=get(file,dict,"Null"); CHECK(exr_pdf_value_at(file,value)->kind==EXR_PDF_NULL);
  value=get(file,dict,"Bool"); CHECK(exr_pdf_value_at(file,value)->kind==EXR_PDF_BOOL && exr_pdf_value_at(file,value)->u.integer==1);
  array=get(file,dict,"Values"); v=exr_pdf_value_at(file,array); CHECK(v->kind==EXR_PDF_ARRAY);
  value=v->first; v=exr_pdf_value_at(file,value); CHECK(v->kind==EXR_PDF_INT && v->u.integer==-2);
  value=v->next; v=exr_pdf_value_at(file,value); CHECK(v->kind==EXR_PDF_REAL && v->u.number==0.5);
  value=v->next; v=exr_pdf_value_at(file,value); CHECK(v->kind==EXR_PDF_REAL && v->u.number==1.25);
  value=v->next; v=exr_pdf_value_at(file,value); CHECK(v->kind==EXR_PDF_INT && !v->u.integer);
  value=v->next; OK(exr_pdf_resolve(file,value,&value,&error)); CHECK(value==dict);
  OK(exr_pdf_resolve(file,exr_pdf_get(file,root,"Unknown"),&value,&error)); CHECK(value==EXR_PDF_NONE);
  OK(exr_pdf_resolve(file,exr_pdf_get(file,root,"WrongGeneration"),&value,&error)); CHECK(value==EXR_PDF_NONE);
  value=get(file,root,"Raw"); OK(exr_pdf_stream_data(file,value,&stream,&n,&error));
  CHECK(n==sizeof("Raw\0\nendstream-not-a-token\n")-1 && !memcmp(stream,"Raw\0\nendstream-not-a-token\n",n));
  OK(exr_pdf_stream_data(file,value,&same,&again,&error)); CHECK(same==stream && again==n);
  value=get(file,root,"Flate"); OK(exr_pdf_stream_data(file,value,&stream,&n,&error));
  CHECK(n==strlen("BT /F1 12 Tf (Hello native PDF.) Tj ET\n") && !memcmp(stream,"BT /F1 12 Tf (Hello native PDF.) Tj ET\n",n));
  OK(exr_pdf_stream_data(file,value,&same,&again,&error)); CHECK(same==stream && again==n);
  /* Retained decodes (font programs) survive the per-operation cache reset. */
  OK(exr_pdf_stream_data_retained(file,value,&same,&again,&error)); CHECK(same==stream && again==n);
  exr_pdf_operation_end(file);
  OK(exr_pdf_stream_data(file,value,&same,&again,&error)); CHECK(same==stream && again==n);
  CHECK(!memcmp(same,"BT /F1 12 Tf (Hello native PDF.) Tj ET\n",n));
  CHECK(exr_pdf_resolve(file,exr_pdf_get(file,root,"Cycle"),&value,&error)==EXR_FORMAT);
  exr_pdf_close(file); free(data);
}
static void incremental(const char *dir,const char *name) {
  unsigned char *data; size_t size; exr_pdf_file *file=NULL; uint32_t root,id;
  data=read_fixture(dir,name,&size); OK(exr_pdf_open(data,size,&file,&error)); root=exr_pdf_root(file);
  bytes(file,get(file,root,"Revision"),"Updated",7); bytes(file,get(file,root,"Extra"),"Extra object",12);
  OK(exr_pdf_resolve(file,exr_pdf_get(file,root,"Deleted"),&id,&error)); CHECK(id==EXR_PDF_NONE);
  id=get(file,root,"Pages"); CHECK(exr_pdf_value_at(file,id)->kind==EXR_PDF_DICT);
  exr_pdf_close(file); free(data);
}
static void bad_open(const char *dir,const char *name,exr_status expected) {
  unsigned char *data; size_t size; exr_pdf_file *file=(exr_pdf_file *)(uintptr_t)1; exr_status status;
  data=read_fixture(dir,name,&size); status=exr_pdf_open(data,size,&file,&error);
  if(status!=expected) fprintf(stderr,"fixture %s returned %d\n",name,status);
  CHECK(status==expected && !file && error.code==expected && error.message[0]); free(data);
}
static void bad_stream(const char *dir,const char *name,exr_status expected) {
  unsigned char *data; size_t size,n; exr_pdf_file *file=NULL; uint32_t id; const unsigned char *stream=(const unsigned char *)(uintptr_t)1;
  data=read_fixture(dir,name,&size); OK(exr_pdf_open(data,size,&file,&error)); id=exr_pdf_get(file,exr_pdf_root(file),"Flate");
  CHECK(exr_pdf_stream_data(file,id,&stream,&n,&error)==expected && !stream && !n && error.code==expected);
  exr_pdf_close(file); free(data);
}
static void filter_case(const char *dir,const char *name,const void *expected,size_t length) {
  char path[256]; unsigned char *data; size_t size,n,again; const unsigned char *decoded,*same;
  exr_pdf_file *file=NULL; uint32_t id;
  snprintf(path,sizeof(path),"pdf-filter-%s.pdf",name); data=read_fixture(dir,path,&size);
  OK(exr_pdf_open(data,size,&file,&error)); id=exr_pdf_get(file,exr_pdf_root(file),"Flate");
  if(exr_pdf_stream_data(file,id,&decoded,&n,&error)!=EXR_OK) { fprintf(stderr,"filter %s\n",name); CHECK(0); }
  CHECK(n==length && (!n || !memcmp(decoded,expected,n)));
  OK(exr_pdf_stream_data(file,id,&same,&again,&error)); CHECK(same==decoded && again==n);
  exr_pdf_close(file); free(data);
}
static void filter_cases(const char *dir) {
  const char *plain[]={"lzw","hex","a85","runlength","chain","chain-hex","empty-array","tiff8"};
  const char *bad[]={"lzw-bad-code","lzw-first-reference","lzw-no-clear","lzw-no-end","lzw-tail","lzw-bad-early","png-short","png-bad-tag","tiff-short","bad-bits","bad-colors","bad-columns","bad-predictor","bad-hex","hex-tail","hex-end","a85-overflow","a85-z","a85-one","a85-tail","a85-end","rl-short","rl-repeat","rl-end","rl-tail","params-short","params-shape","filter-value","filter-depth"};
  const char text[]="BT /F1 12 Tf (Hello native PDF.) Tj ET\n"; size_t i; char repeated[sizeof(text)*5],runs[128];
  for(i=0;i<sizeof(plain)/sizeof(*plain);i++) filter_case(dir,plain[i],text,sizeof(text)-1);
  filter_case(dir,"hex-odd","A@",2); filter_case(dir,"empty-hex","",0);
  for(i=1;i<=4;i++) { char name[64]; snprintf(name,sizeof(name),"a85-tail%u",(unsigned)i); filter_case(dir,name,"\0\0\0\0",i); }
  memset(runs,'X',sizeof(runs)); filter_case(dir,"repeat",runs,sizeof(runs));
  for(i=0;i<5;i++) memcpy(repeated+i*(sizeof(text)-1),text,sizeof(text)-1);
  filter_case(dir,"lzw-png",repeated,5*(sizeof(text)-1)); filter_case(dir,"lzw-empty","",0);
  { char *large=malloc(20000); unsigned early; CHECK(large); memset(large,'A',1000); filter_case(dir,"lzw-special",large,1000);
    for(early=0;early<=1;early++) { char name[64];
      for(i=0;i<10000;i++) large[i]=(char)(i%256); snprintf(name,sizeof(name),"lzw-wide%u",early); filter_case(dir,name,large,10000);
      for(i=0;i<20000;i++) large[i]=(char)(i%251); snprintf(name,sizeof(name),"lzw-dictionary%u",early); filter_case(dir,name,large,20000);
      for(i=0;i<2000;i++) large[i]=(char)((i%1000)%256); snprintf(name,sizeof(name),"lzw-reset%u",early); filter_case(dir,name,large,2000);
    } free(large);
  }
  filter_case(dir,"png",repeated,5*(sizeof(text)-1)); filter_case(dir,"png-chain",repeated,5*(sizeof(text)-1));
  filter_case(dir,"tiff1","\xb4",1); filter_case(dir,"tiff2","\x4d\x10",2);
  filter_case(dir,"tiff4","\x10\xf1\x01",3); filter_case(dir,"tiff16","\0\1\0\0\xff\xff\0\1\0\0\0\1",12);
  for(i=0;i<sizeof(bad)/sizeof(*bad);i++) { char name[256]; snprintf(name,sizeof(name),"pdf-filter-%s.pdf",bad[i]); bad_stream(dir,name,EXR_FORMAT); }
}
static exr_status inspect_operation(void *context,exr_pdf_file *arena,const char *name,const uint32_t *values,size_t count,exr_error *e) {
  static const char *names[]={"q","cm","BT","Tf","TJ","DP","ET","Q"};
  size_t *step=context; const exr_pdf_value *v; uint32_t at;
  (void)e; CHECK(*step<8 && !strcmp(name,names[*step]));
  if(*step==1) CHECK(count==6 && exr_pdf_value_at(arena,values[4])->u.integer==10 && exr_pdf_value_at(arena,values[5])->u.integer==20);
  else if(*step==3) { CHECK(count==2); bytes(arena,values[0],"F1",2); CHECK(exr_pdf_value_at(arena,values[1])->u.integer==12); }
  else if(*step==4) {
    CHECK(count==1); v=exr_pdf_value_at(arena,values[0]); CHECK(v->kind==EXR_PDF_ARRAY); at=v->first;
    bytes(arena,at,"A+",2); at=exr_pdf_value_at(arena,at)->next; CHECK(exr_pdf_value_at(arena,at)->u.integer==-120);
    at=exr_pdf_value_at(arena,at)->next; bytes(arena,at,"B",1); CHECK(exr_pdf_value_at(arena,at)->next==EXR_PDF_NONE);
  } else if(*step==5) {
    CHECK(count==5 && exr_pdf_value_at(arena,values[0])->kind==EXR_PDF_BOOL && exr_pdf_value_at(arena,values[1])->kind==EXR_PDF_BOOL);
    CHECK(exr_pdf_value_at(arena,values[2])->kind==EXR_PDF_NULL); bytes(arena,values[3],"tag",3);
    CHECK(exr_pdf_value_at(arena,exr_pdf_get(arena,values[4],"K"))->kind==EXR_PDF_ARRAY);
  } else CHECK(!count);
  (*step)++; return EXR_OK;
}
static exr_status count_operation(void *context,exr_pdf_file *arena,const char *name,const uint32_t *values,size_t count,exr_error *e) {
  size_t *operations=context; (void)e;
  if(!strcmp(name,"Tj")) { CHECK(count==1 && values[0]==0); bytes(arena,values[0],"abc",3); }
  (*operations)++; return EXR_OK;
}
static exr_status stop_operation(void *context,exr_pdf_file *arena,const char *name,const uint32_t *values,size_t count,exr_error *e) {
  (void)context; (void)arena; (void)name; (void)values; (void)count; (void)e; return EXR_CANCELLED;
}
static int cancelled(void *context) { return *(size_t *)context>0; }
static exr_status serialize_operand(void *context,exr_pdf_file *arena,const char *name,const uint32_t *values,size_t count,exr_error *e) {
  (void)name; CHECK(count==1); return exr_pdf_serialize(arena,values[0],NULL,0,context,NULL,e);
}
static void serialization(void) {
  const char input[]="<< /Bin <00FF2380> /Name /A#00#23#2F /Values [null true false -9223372036854775808 9223372036854775807 0.00000000125 0 1000000000000000000000000000000000000000000000000000000000000.0] /Nested << /Annots /Keep >> >> Check";
  const double reals[]={0.0,-0.0,1.25,1e-9,1e60,1e-300,DBL_MIN,DBL_MAX};
  const char *locales[]={"de_DE.UTF-8","de-DE","German_Germany.1252","fr_FR.UTF-8"};
  exr_buffer first={0},second={0},real={0}; char *saved; size_t size,i;
  OK(exr_pdf_content_ops(input,sizeof(input)-1,serialize_operand,&first,NULL,&error)); size=first.size;
  CHECK(strstr(first.data,"/Bin <00FF2380>") && strstr(first.data,"/Name /A#00#23#2F") &&
    strstr(first.data,"/Annots /Keep") && strstr(first.data,"0.00000000125"));
  CHECK(exr_append(&first," Check",6));
  OK(exr_pdf_content_ops(first.data,first.size,serialize_operand,&second,NULL,&error));
  CHECK(size==second.size && !memcmp(first.data,second.data,size));
  for(i=0;i<sizeof(reals)/sizeof(*reals);i++) {
    real.size=0; OK(exr_pdf_real(&real,reals[i],&error)); CHECK(strchr(real.data,'.') && !strchr(real.data,'e') && !strchr(real.data,'E'));
    CHECK(strtod(real.data,NULL)==reals[i]);
  }
  saved=exr_copy(setlocale(LC_NUMERIC,NULL),strlen(setlocale(LC_NUMERIC,NULL))); CHECK(saved);
  for(i=0;i<sizeof(locales)/sizeof(*locales);i++) if(setlocale(LC_NUMERIC,locales[i])) {
    real.size=0; OK(exr_pdf_real(&real,1.25,&error)); CHECK(!strcmp(real.data,"1.25")); break;
  }
  CHECK(setlocale(LC_NUMERIC,saved)); free(saved);
  CHECK(exr_pdf_real(&real,INFINITY,&error)==EXR_ARGUMENT && exr_pdf_real(&real,NAN,&error)==EXR_ARGUMENT);
  free(first.data); free(second.data); free(real.data);
}
static exr_status inspect_numbers(void *context,exr_pdf_file *arena,const char *name,
                                  const uint32_t *ids,size_t n,exr_error *e) {
  (void)e;
  CHECK(!strcmp(name,"Check") && n==12);
  const int64_t integers[]={999999999999999LL,1000000000000001LL,-123456,INT64_MIN,INT64_MAX};
  for(unsigned i=0;i<5;i++) {
    const exr_pdf_value *v=exr_pdf_value_at(arena,ids[i]);
    CHECK(v && v->kind==EXR_PDF_INT && v->u.integer==integers[i]);
  }
  const double expected[]={.5,-.0,1.,999999999999999.5};
  for(unsigned i=0;i<4;i++) {
    const exr_pdf_value *v=exr_pdf_value_at(arena,ids[i+5]);
    CHECK(v && v->kind==EXR_PDF_REAL && v->u.number==expected[i]);
  }
  CHECK(signbit(exr_pdf_value_at(arena,ids[6])->u.number));
  const exr_pdf_value *real=exr_pdf_value_at(arena,ids[9]);
  CHECK(real->kind==EXR_PDF_REAL && real->u.number>0 && real->u.number<1e-32);
  CHECK(exr_pdf_value_at(arena,ids[10])->kind==EXR_PDF_BOOL);
  CHECK(exr_pdf_value_at(arena,ids[11])->kind==EXR_PDF_NULL);
  ++*(unsigned *)context;
  return EXR_OK;
}
typedef struct {
  char op[8];
  size_t count;
  exr_pdf_kind kinds[64];
  int64_t ints[64];
  double reals[64];
  exr_buffer serialized;
} coord_entry;
typedef struct {
  coord_entry entries[32];
  size_t count;
} coord_log;
static exr_status record_coords(void *context,exr_pdf_file *arena,const char *name,
                                const uint32_t *values,size_t count,exr_error *e) {
  coord_log *log=context;
  CHECK(log->count<32 && count<=64 && strlen(name)<sizeof(log->entries[0].op));
  coord_entry *entry=&log->entries[log->count++];
  memcpy(entry->op,name,strlen(name)+1);
  entry->count=count;
  for(size_t i=0;i<count;i++) {
    const exr_pdf_value *v=exr_pdf_value_at(arena,values[i]);
    CHECK(v!=NULL);
    entry->kinds[i]=v->kind;
    if(v->kind==EXR_PDF_INT) entry->ints[i]=v->u.integer;
    else if(v->kind==EXR_PDF_REAL) entry->reals[i]=v->u.number;
    if(i) CHECK(exr_append(&entry->serialized," ",1));
    OK(exr_pdf_serialize(arena,values[i],NULL,0,&entry->serialized,NULL,e));
  }
  return EXR_OK;
}
static exr_status count_short_op(void *context,exr_pdf_file *arena,const char *name,
                                 const uint32_t *values,size_t count,exr_error *e) {
  (void)arena; (void)name; (void)values; (void)count; (void)e;
  ++*(size_t *)context;
  return EXR_OK;
}
static exr_status check_special_coord(void *context,exr_pdf_file *arena,const char *name,
                                      const uint32_t *values,size_t count,exr_error *e) {
  unsigned *mode=context;
  (void)e;
  if(*mode==0) {
    const exr_pdf_value *v=exr_pdf_value_at(arena,values[0]);
    CHECK(!strcmp(name,"Check") && count==1 && v && v->kind==EXR_PDF_REAL && v->u.number<0);
  } else if(*mode==1) {
    const exr_pdf_value *v=exr_pdf_value_at(arena,values[0]);
    CHECK(!strcmp(name,"Tm") && count==1 && v && v->kind==EXR_PDF_REAL && v->u.number>=0x1p63);
  } else if(*mode==2) {
    double expected=0.0,fraction=0.1;
    expected+=1*fraction; fraction*=0.1; expected+=8*fraction; expected=-expected;
    const exr_pdf_value *v=exr_pdf_value_at(arena,values[0]);
    CHECK(!strcmp(name,"R") && count==3);
    CHECK(v && v->kind==EXR_PDF_REAL && !memcmp(&v->u.number,&expected,sizeof(double)));
    CHECK(exr_pdf_value_at(arena,values[1])->kind==EXR_PDF_INT && exr_pdf_value_at(arena,values[1])->u.integer==1);
    CHECK(exr_pdf_value_at(arena,values[2])->kind==EXR_PDF_INT && exr_pdf_value_at(arena,values[2])->u.integer==0);
  } else CHECK(0);
  (*mode)++;
  return EXR_OK;
}
static void short_content_numbers(void) {
  const char dict[]="1 0 obj << >> endobj";
  const char sample[]=
    "-.18 .24 -.3 .48 -.3 .84 c\n"
    "-.24 1.2 0 1.62 .42 2.04 c\n"
    ".84 2.46 1.2 2.7 1.56 2.76 c\n"
    "-10.86 12.54 -10.86 12.48 -10.92 12.54 c\n"
    "-11.16 12.78 l\n"
    "-11.28 12.84 -11.34 12.84 -11.4 12.78 c\n"
    "-12.6 11.58 l\n"
    "-11.82 10.8 l\n"
    "-.0 -0. -0.0 +0. .0 -0 +0 1. .5 0 999999999999999 1000000000000000 999999999999999.5 Check\n"
    "123456789012345.01234567890123456 123456789012345.012345678901234567 .000000000000000000000000000000000001 Check\n"
    "-.18/F1 .24(a)1.2[3]-.3%comment\n.48\0-.0 12.5<41>true false null Check\n";
  exr_pdf_file *owner=NULL; size_t end=0,step=0;
  coord_log *fallback=calloc(1,sizeof(*fallback)),*fast=calloc(1,sizeof(*fast));
  CHECK(fallback && fast);
  OK(exr_pdf_prefix_dict(dict,sizeof(dict)-1,&owner,&end,&error));
  CHECK(end==sizeof(dict)-1);
  OK(exr_pdf_content_ops(sample,sizeof(sample)-1,record_coords,fallback,NULL,&error));
  OK(exr_pdf_content_ops_resources(owner,EXR_PDF_NONE,sample,sizeof(sample)-1,record_coords,fast,NULL,NULL,&error));
  CHECK(fast->count==fallback->count && fast->count==11);
  for(size_t i=0;i<fast->count;i++) {
    const coord_entry *a=&fallback->entries[i],*b=&fast->entries[i];
    CHECK(!strcmp(a->op,b->op) && a->count==b->count);
    for(size_t j=0;j<a->count;j++) {
      CHECK(a->kinds[j]==b->kinds[j]);
      if(a->kinds[j]==EXR_PDF_INT) CHECK(a->ints[j]==b->ints[j]);
      else if(a->kinds[j]==EXR_PDF_REAL) CHECK(!memcmp(&a->reals[j],&b->reals[j],sizeof(double)));
    }
    CHECK(a->serialized.size==b->serialized.size &&
          (!a->serialized.size || !memcmp(a->serialized.data,b->serialized.data,a->serialized.size)));
    free(fallback->entries[i].serialized.data);
    free(fast->entries[i].serialized.data);
  }
  free(fallback); free(fast);

  unsigned mode=0;
  const char neg_zero_hack[]="0.0000000-37252903 Check";
  const char large_tm[]="100000000000000000000 Tm";
  const char non_ref[]="-.18 1 0 R";
  OK(exr_pdf_content_ops_resources(owner,EXR_PDF_NONE,neg_zero_hack,sizeof(neg_zero_hack)-1,check_special_coord,&mode,NULL,NULL,&error));
  CHECK(mode==1);
  OK(exr_pdf_content_ops_resources(owner,EXR_PDF_NONE,large_tm,sizeof(large_tm)-1,check_special_coord,&mode,NULL,NULL,&error));
  CHECK(mode==2);
  OK(exr_pdf_content_ops_resources(owner,EXR_PDF_NONE,non_ref,sizeof(non_ref)-1,check_special_coord,&mode,NULL,NULL,&error));
  CHECK(mode==3);

  char ops65[65*6+2]; size_t pos=0;
  for(unsigned i=0;i<64;i++) { memcpy(ops65+pos,"-.18  ",6); pos+=6; }
  ops65[pos]='c'; ops65[pos+1]=0;
  step=0;
  OK(exr_pdf_content_ops_resources(owner,EXR_PDF_NONE,ops65,pos+1,count_short_op,&step,NULL,NULL,&error));
  CHECK(step==1);
  memcpy(ops65+pos,"-.18  ",6); pos+=6;
  ops65[pos]='c'; ops65[pos+1]=0;
  step=0;
  CHECK(exr_pdf_content_ops_resources(owner,EXR_PDF_NONE,ops65,pos+1,count_short_op,&step,NULL,NULL,&error)==EXR_LIMIT && !step);

  const char *bad[]={"-.18 +. c","-.18 - c","-.18 1.2.3 c","-.18","-.18   ","-.18 -9223372036854775809 c"};
  for(size_t i=0;i<sizeof(bad)/sizeof(bad[0]);i++) {
    step=0;
    CHECK(exr_pdf_content_ops_resources(owner,EXR_PDF_NONE,bad[i],strlen(bad[i]),count_short_op,&step,NULL,NULL,&error)==
          (i<5 ? EXR_FORMAT : EXR_LIMIT) && !step);
  }

  char large_c[300*27];
  for(unsigned i=0;i<300;i++) memcpy(large_c+i*27,"-.18 .24 -.3 .48 -.3 .84 c\n",27);
  exr_control control={0};
  step=0; control.context=&step; control.cancelled=cancelled;
  CHECK(exr_pdf_content_ops_resources(owner,EXR_PDF_NONE,large_c,sizeof(large_c),count_short_op,&step,NULL,&control,&error)==EXR_CANCELLED && step==256);
  exr_pdf_close(owner);
}
static void number_boundaries(void) {
  const char input[]="999999999999999 1000000000000001 % next\r\n"
    "-123456 -9223372036854775808 9223372036854775807\0"
    ".5 -.0 +1. 999999999999999.5 .000000000000000000000000000000000001 true null Check";
  unsigned calls=0;
  OK(exr_pdf_content_ops(input,sizeof(input)-1,inspect_numbers,&calls,NULL,&error));
  CHECK(calls==1);
  const char *bad[]={"0 0 R Check","3 1 % ref\n R Check","123456789012345.2.0 Check",
                     "+. Check","-9223372036854775809 Check","9223372036854775808 Check"};
  for(unsigned i=0;i<sizeof(bad)/sizeof(bad[0]);i++) {
    CHECK(exr_pdf_content_ops(bad[i],strlen(bad[i]),inspect_numbers,&calls,NULL,&error)==
          (i<4 ? EXR_FORMAT : EXR_LIMIT));
    CHECK(calls==1);
  }
}
static void content_operations(void) {
  const char sample[]="% operators\nq 1 0 0 1 10 20 cm BT /F#31 12 Tf [(A\\053) -120 <42>] TJ true false null /tag << /K [1 2] >> DP ET Q";
  const char *bad[]={"1","1 0 R Do","[1 0 R] TJ","<< /Key 1 0 R >> DP","(open Tj","<GG> Tj","[1 2 TJ",">","/Name << DP","BI /W 1 ID x EI"};
  size_t i,step=0; char large[90000],operands[256]; exr_control control={0};
  OK(exr_pdf_content_ops(sample,sizeof(sample)-1,inspect_operation,&step,NULL,&error)); CHECK(step==8);
  step=0; for(i=0;i<sizeof(large);i+=9) memcpy(large+i,"(abc) Tj ",9);
  OK(exr_pdf_content_ops(large,sizeof(large),count_operation,&step,NULL,&error)); CHECK(step==10000);
  step=0; control.context=&step; control.cancelled=cancelled;
  CHECK(exr_pdf_content_ops(large,sizeof(large),count_operation,&step,&control,&error)==EXR_CANCELLED && step==256);
  CHECK(exr_pdf_content_ops(sample,sizeof(sample)-1,stop_operation,NULL,NULL,&error)==EXR_CANCELLED && error.code==EXR_CANCELLED);
  for(i=0;i<sizeof(bad)/sizeof(*bad);i++) CHECK(exr_pdf_content_ops(bad[i],strlen(bad[i]),count_operation,&step,NULL,&error)==EXR_FORMAT);
  for(i=0;i<65;i++) { operands[2*i]='1'; operands[2*i+1]=' '; }
  CHECK(exr_pdf_content_ops(operands,130,count_operation,&step,NULL,&error)==EXR_LIMIT);
  memset(operands,'x',128); CHECK(exr_pdf_content_ops(operands,128,count_operation,&step,NULL,&error)==EXR_LIMIT);
  step=0; OK(exr_pdf_content_ops(NULL,0,count_operation,&step,NULL,&error)); CHECK(!step);
  CHECK(exr_pdf_content_ops(NULL,1,count_operation,&step,NULL,&error)==EXR_ARGUMENT);
  CHECK(exr_pdf_content_ops(sample,sizeof(sample)-1,NULL,NULL,NULL,&error)==EXR_ARGUMENT);
}
static exr_status inspect_token_boundary(void *context,exr_pdf_file *arena,const char *name,const uint32_t *values,size_t count,exr_error *e) {
  unsigned char expected[257];
  (void)context; (void)e;
  CHECK(!strcmp(name,"Check") && count==2);
  memset(expected,'x',255); expected[255]='+';
  bytes(arena,values[0],expected,256);
  memset(expected,0xaa,256); expected[256]=0xb0;
  bytes(arena,values[1],expected,257);
  return EXR_OK;
}
static exr_status inspect_predicted_rgb(void *context,exr_pdf_file *arena,const char *name,const uint32_t *values,size_t count,exr_error *e) {
  static const unsigned char expected[]={250,10,200,5,250,100,20,5,150,3,222,10,2,4,250,1,70,5};
  const unsigned char *decoded; size_t size;
  (void)context;
  CHECK(!strcmp(name,"BI") && count==1);
  OK(exr_pdf_stream_data(arena,values[0],&decoded,&size,e));
  CHECK(size==sizeof(expected) && !memcmp(decoded,expected,size));
  return EXR_OK;
}
/* Speculative cover detection must not consume the following operands.
   Exercise a full match, a matrix-only tail, a near match and EOF. */
static exr_status inspect_cover(void *context,exr_pdf_file *arena,const char *name,
                                const uint32_t *values,size_t count,exr_error *e) {
  unsigned *state=context;
  (void)values;(void)e;
  if(!state[0]) {
    double clip[4],fill[4];
    CHECK(!strcmp(name,"Do") && count==1);
    CHECK(exr_pdf_peek_image_cover(arena,clip,fill)==(int)state[1]);
    if(state[1]) CHECK(clip[0]==1 && clip[3]==4 && fill[0]==5 && fill[3]==8);
  }
  state[0]++;
  return EXR_OK;
}
static exr_status inspect_run(void *context,exr_pdf_file *arena,const char *name,
                              const uint32_t *values,size_t count,exr_error *e) {
  (void)values;(void)e;
  if(strcmp(name,"Probe")) return EXR_OK;
  double args[32];size_t left,after,work=0;
  const unsigned char *tail=exr_pdf_content_tail(arena,&left);
  unsigned mode=*(unsigned *)context;
  CHECK(count==0);
  if(mode<2) {
    /* A matrix before a resource name leaves the main parser at the
       original position. Speculation stops and pays through the space. */
    const unsigned char *slash=memchr(tail,'/',left);
    CHECK(slash!=NULL && !exr_pdf_path_run(arena,0,args,&work));
    CHECK(exr_pdf_content_tail(arena,&after)==tail && left==after);
    CHECK(work==(size_t)(slash-tail));
  } else if(mode==2) {
    CHECK(exr_pdf_path_run(arena,0,args,&work)==1 && work==left);
    CHECK(args[0]==1 && args[5]==6 && args[6]==7 && args[9]==10);
  } else if(mode==3) {
    CHECK(exr_pdf_path_run(arena,1,args,&work)==(16|32) && work==left);
    CHECK(args[0]==1 && args[29]==30 && args[31]==32);
  } else if(mode==4) {
    CHECK(exr_pdf_path_run(arena,1,args,&work)==(2|32) && work==left);
    CHECK(!args[0] && signbit(args[0]) && !args[1] && !signbit(args[1]));
    CHECK(args[2]==1.5 && args[3]==.5);
  } else {
    /* An operator ending at the probe limit still needs a delimiter
       in the original stream. The trailing x belongs to lx. */
    CHECK(left==513 && !exr_pdf_path_run(arena,1,args,&work) && work==512);
    CHECK(exr_pdf_content_tail(arena,&after)==tail && after==left);
  }
  return EXR_OK;
}
static void path_lookahead(void) {
  const char *const samples[]={
    "Probe q .1 +.3 -0 4. 5.8 9999999 cm/Name Do Q",
    "Probe q -1.3 2 3 4 5 % offset\n 6 cm /Name Do Q",
    "Probe q 1 2 3 4 5 6 cm 7 8 9 10 re f Q",
    "Probe 1 2 l 3 4 l 5 6 l 7 8 l 9 10 l 11 12 l 13 14 l 15 16 l "
    "17 18 l 19 20 l 21 22 l 23 24 l 25 26 l 27 28 l 29 30 l 31 32 l f",
    "Probe -.0 -0 l +1.5 .5 l f"
  };
  for(unsigned i=0;i<5;i++) OK(exr_pdf_content_ops(samples[i],strlen(samples[i]),inspect_run,&i,NULL,&error));
  char split[5+513];
  unsigned mode=5;
  memset(split,' ',sizeof(split));memcpy(split,"Probe",5);
  memcpy(split+sizeof(split)-6,"1 2 lx",6);
  OK(exr_pdf_content_ops(split,sizeof(split),inspect_run,&mode,NULL,&error));
}
static void content_boundaries(void) {
  static const char *const tails[]={
    "/I Do Q % comment\nq 1 2 3 4 re W* n 0 0 1 rg 5 6 7 8 re f*",
    "/I Do Q q 1 0 0 1 0 0 cm",
    "/I Do Q q 1 2 3 4 re W n 0 0 1 rg 5 6 7 8 re falseName",
    "/I Do"
  };
  static const unsigned counts[]={9,4,9,1};
  for(unsigned j=0;j<4;j++) {
    unsigned state[2]={0,j==0};
    OK(exr_pdf_content_ops(tails[j],strlen(tails[j]),inspect_cover,state,NULL,&error));
    CHECK(state[0]==counts[j]);
  }
  /* Two RGB rows, with modulo-256 horizontal differences. */
  static const char rgb[]="BI /W 3 /H 2 /CS /RGB /BPC 8 /F /Fl /DP << /Predictor 2 /Colors 3 /Columns 3 >> ID "
    "\x78\x9c\xfb\xc5\x75\x82\xfb\xc3\x1c\x7e\x6e\x23\xe6\x7b\x5c\xff\xd5\x3e\xfc\x77\xe2\x06\x00\x4c\xf7\x07\xfc" " EI";
  char tokens[784]; size_t at=0;
  tokens[at++]='(';
  memset(tokens+at,'x',255); at+=255;
  memcpy(tokens+at,"\\053) <",7); at+=7;
  memset(tokens+at,'a',512); at+=512;
  memcpy(tokens+at,"b> Check",8); at+=8;
  OK(exr_pdf_content_ops(tokens,at,inspect_token_boundary,NULL,NULL,&error));
  OK(exr_pdf_content_ops(rgb,sizeof(rgb)-1,inspect_predicted_rgb,NULL,NULL,&error));
}
static void fax_work_limit(void) {
  const unsigned char row=0x80;unsigned char *out=NULL;size_t bytes=0,consumed=0,work=EXR_PDF_DECODE_WORK-7;
  CHECK(exr_pdf_ccitt_decode(&row,1,-1,8,1,0,0,0,0,&consumed,&work,NULL,&out,&bytes,&error)==EXR_LIMIT);
  CHECK(!out && !bytes && work==EXR_PDF_DECODE_WORK-7);
  work--;
  OK(exr_pdf_ccitt_decode(&row,1,-1,8,1,0,0,0,0,&consumed,&work,NULL,&out,&bytes,&error));
  CHECK(bytes==1 && consumed==1 && work==EXR_PDF_DECODE_WORK && *out==255);free(out);
  exr_control control={0};control.cancelled=cancelled;control.context=&work;
  CHECK(exr_pdf_ccitt_decode(&row,1,-1,8,1,0,0,0,0,&consumed,&work,&control,&out,&bytes,&error)==EXR_CANCELLED);
  CHECK(!out && !bytes && !consumed);
}
#include "pdf_sample.h"
static void run_reduction(void) {
  /* Odd width splits homogeneous runs across box, history and row edges.
     Compare box averages against the original plane, including the last
     one-column box. A bad Adler or mismatched output length must fail. */
  enum { W=8193,H=4096 };
  unsigned char *plane=malloc((size_t)W*H),*encoded=malloc(400000);
  mz_ulong length=400000;
  CHECK(plane && encoded);
  for(unsigned y=0;y<H;y++) {
    memset(plane+(size_t)y*W,(unsigned char)(y/32),W);
    plane[(size_t)y*W+W-1]=235;
  }
  CHECK(mz_compress2(encoded,&length,plane,(mz_ulong)W*H,6)==MZ_OK);
  for(unsigned test=0;test<4;test++) {
    exr_pdf_file *file=NULL; unsigned char *samples=NULL;
    uint32_t w=W,h=test==2 ? H+1 : H;
    if(test==3) encoded[length-1]^=1;
    sample_begin(); sample_object(1,"<< /Type /Catalog /F 2 0 R >>");
    sample_offsets[2]=sample_length;
    size_t size=test==1 ? length-5 : length;
    sample_print("2 0 obj\n<< /Filter /FlateDecode /Length %zu >>\nstream\n",size);
    memcpy(sample_pdf+sample_length,encoded,size); sample_length+=size;
    sample_print("\nendstream\nendobj\n"); sample_end();
    OK(exr_pdf_open(sample_pdf,sample_length,&file,&error));
    exr_status status=exr_pdf_reduce_flate(file,exr_pdf_get(file,exr_pdf_root(file),"F"),&w,&h,1,0,NULL,&samples,&error);
    if(test) { CHECK(status==EXR_FORMAT && !samples); }
    else {
      CHECK(status==EXR_OK && w==1025 && h==512);
      for(unsigned y=0;y<h;y++) for(unsigned x=0;x<w;x++)
        CHECK(samples[y*w+x]==plane[(size_t)y*8*W+x*8]);
      free(samples);
    }
    exr_pdf_close(file);
  }
  free(encoded); free(plane);
}
static void rgb_run_plane(unsigned width,unsigned height,int uniform) {
  /* Feed complete rows to miniz without allocating the original plane. */
  enum { STEP=8,MAX=480000 };
  unsigned char row[16384*3],*encoded=malloc(MAX);
  CHECK(width<=16384 && (width>8192 || height>8192));
  CHECK(encoded);
  for(unsigned x=0;x<width;x++) for(unsigned k=0;k<3;k++) {
    row[3*x+k]=uniform || x<3101 ? 255 : x<4107 ? 0 : x<7655 ? (unsigned char)(69*k+35) : (unsigned char)(x*11+k*17);
  }
  mz_stream stream={0};
  CHECK(mz_deflateInit(&stream,6)==MZ_OK);
  stream.next_out=encoded;stream.avail_out=MAX;
  for(unsigned y=0;y<height;y++) {
    if(!uniform) row[width*3-1]=(unsigned char)(y&1 ? 255 : 17);
    stream.next_in=row;stream.avail_in=width*3;
    CHECK(mz_deflate(&stream,MZ_NO_FLUSH)==MZ_OK && !stream.avail_in);
  }
  CHECK(mz_deflate(&stream,MZ_FINISH)==MZ_STREAM_END);
  size_t n=stream.total_out;
  CHECK(mz_deflateEnd(&stream)==MZ_OK && n<MAX);
  sample_begin();sample_object(1,"<< /Type /Catalog /Runs 2 0 R >>");
  sample_offsets[2]=sample_length;
  sample_print("2 0 obj\n<< /Filter /FlateDecode /Length %zu >>\nstream\n",n);
  CHECK(n<sizeof(sample_pdf)-sample_length);
  size_t payload=sample_length;
  memcpy(sample_pdf+sample_length,encoded,n);sample_length+=n;
  sample_print("\nendstream\nendobj\n");sample_end();free(encoded);
  exr_pdf_file *file=NULL;unsigned char *result=NULL;
  uint32_t w=width,h=height;
  OK(exr_pdf_open(sample_pdf,sample_length,&file,&error));
  OK(exr_pdf_reduce_flate(file,exr_pdf_get(file,exr_pdf_root(file),"Runs"),&w,&h,3,0,NULL,&result,&error));
  CHECK(w==(width+STEP-1)/STEP && h==(height+STEP-1)/STEP);
  if(uniform) {
    for(size_t i=0;i<(size_t)w*h*3;i++) CHECK(result[i]==255);
  } else for(unsigned y=0;y<h;y++) for(unsigned x=0;x<w;x++) for(unsigned k=0;k<3;k++) {
    unsigned rows=height-y*STEP<STEP ? height-y*STEP : STEP;
    unsigned cols=width-x*STEP<STEP ? width-x*STEP : STEP;
    unsigned sum=0,area=rows*cols;
    for(unsigned i=0;i<cols;i++) {
      unsigned p=(x*STEP+i)*3+k;
      if(p==width*3-1) sum+=255*(rows/2)+17*((rows+1)/2);
      else sum+=row[p]*rows;
    }
    CHECK(result[3*(y*w+x)+k]==(sum+area/2)/area);
  }
  free(result);exr_pdf_close(file);
  if(uniform) {
    /* This plane would wrap an unreduced 64-bit Adler B exactly once.
       Its wrapped checksum must fail even though the samples are valid. */
    unsigned char *tail=(unsigned char *)sample_pdf+payload+n-4;
    unsigned b=tail[0]*256u+tail[1];
    b=(b+65521u-50625u)%65521u; /* 2^64 modulo 65521 is 50625. */
    tail[0]=(unsigned char)(b>>8);tail[1]=(unsigned char)b;
    w=width;h=height;result=NULL;
    OK(exr_pdf_open(sample_pdf,sample_length,&file,&error));
    CHECK(exr_pdf_reduce_flate(file,exr_pdf_get(file,exr_pdf_root(file),"Runs"),&w,&h,3,0,NULL,&result,&error)==EXR_FORMAT);
    CHECK(!result);
    exr_pdf_close(file);
  }
}
static void rgb_run_boundaries(void) {
  rgb_run_plane(8195,4095,0);
  rgb_run_plane(16384,8192,1);
}
static void rgb_box_reduction(void) {
  /* A band crosses the inflater ring. Use asymmetric component values,
     a partial last column and a partial last row, with and without PNG. */
  enum { W=4101,H=11 };
  unsigned char *plane=malloc((3*W+1)*H),*encoded=malloc(200000);
  CHECK(plane && encoded);
  for(unsigned png=0;png<=1;png++) {
    unsigned stride=3*W+png;
    for(unsigned y=0;y<H;y++) {
      if(png) plane[y*stride]=0;
      for(unsigned x=0;x<3*W;x++) plane[y*stride+png+x]=(unsigned char)(x*(x%3+5)+y*29);
    }
    mz_ulong length=200000;
    CHECK(mz_compress2(encoded,&length,plane,stride*H,6)==MZ_OK);
    exr_pdf_file *file=NULL;unsigned char *samples=NULL;
    uint32_t w=W,h=H;
    sample_begin();sample_object(1,"<< /Type /Catalog /F 2 0 R >>");
    sample_offsets[2]=sample_length;
    sample_print("2 0 obj\n<< /Filter /FlateDecode %s/Length %zu >>\nstream\n",
      png ? "/DecodeParms << /Predictor 15 /Colors 3 /Columns 4101 /BitsPerComponent 8 >> " : "",(size_t)length);
    CHECK(length<sizeof(sample_pdf)-sample_length);
    memcpy(sample_pdf+sample_length,encoded,length);sample_length+=length;
    sample_print("\nendstream\nendobj\n");sample_end();
    OK(exr_pdf_open(sample_pdf,sample_length,&file,&error));
    OK(exr_pdf_reduce_flate(file,exr_pdf_get(file,exr_pdf_root(file),"F"),&w,&h,3,0,NULL,&samples,&error));
    CHECK(w==(W+3)/4 && h==(H+3)/4);
    for(unsigned y=0;y<h;y++) for(unsigned x=0;x<w;x++) for(unsigned k=0;k<3;k++) {
      unsigned sum=0,n=0;
      for(unsigned j=y*4;j<y*4+4 && j<H;j++) for(unsigned i=x*4;i<x*4+4 && i<W;i++) {
        sum+=plane[j*stride+png+i*3+k];n++;
      }
      CHECK(samples[(y*w+x)*3+k]==(sum+n/2)/n);
    }
    free(samples);exr_pdf_close(file);
  }
  free(encoded);free(plane);
}
static unsigned png_paeth(unsigned left,unsigned up,unsigned upper_left) {
  int p=(int)left+(int)up-(int)upper_left;
  int a=abs(p-(int)left),b=abs(p-(int)up),c=abs(p-(int)upper_left);
  return a<=b && a<=c ? left : b<=c ? up : upper_left;
}
static void png_filter_rows(unsigned char *out,const unsigned char *pixels,
                            unsigned rows,unsigned columns,unsigned colors,unsigned shift) {
  size_t row=(size_t)columns*colors;
  for(unsigned y=0;y<rows;y++) {
    const unsigned char *current=pixels+(size_t)y*row;
    const unsigned char *above=y ? current-row : NULL;
    unsigned char *filtered=out+(size_t)y*(row+1);
    unsigned filter=(y+shift)%5;
    filtered[0]=(unsigned char)filter;
    for(size_t x=0;x<row;x++) {
      unsigned left=x>=colors ? current[x-colors] : 0;
      unsigned up=above ? above[x] : 0;
      unsigned upper_left=above && x>=colors ? above[x-colors] : 0;
      unsigned add=filter==0 ? 0 : filter==1 ? left : filter==2 ? up :
        filter==3 ? (left+up)>>1 : png_paeth(left,up,upper_left);
      filtered[1+x]=(unsigned char)(current[x]-add);
    }
  }
}
static void png_filtered_streams(void) {
  static const unsigned columns[]={1,2,3,4,5,7,8,15,16,17,31,32,33,47};
  unsigned rows=7;
  for(unsigned colors=1;colors<=4;colors++) for(size_t i=0;i<sizeof(columns)/sizeof(*columns);i++) {
    size_t row=(size_t)columns[i]*colors,size=row*rows;
    unsigned char *plane=malloc(size),*filtered=malloc((row+1)*rows);
    mz_ulong length=mz_compressBound((mz_ulong)((row+1)*rows));
    unsigned char *encoded=malloc(length);
    CHECK(plane && filtered && encoded);
    for(size_t x=0;x<size;x++) plane[x]=(unsigned char)(x*37+(x/row)*71+(x*13)%251);
    png_filter_rows(filtered,plane,rows,columns[i],colors,(unsigned)(i%5));
    CHECK(mz_compress2(encoded,&length,filtered,(mz_ulong)((row+1)*rows),6)==MZ_OK);
    for(unsigned corrupt=0;corrupt<2;corrupt++) {
      if(corrupt) encoded[length-1]^=1;
      exr_pdf_file *file=NULL;const unsigned char *data=NULL;size_t got=0;
      sample_begin();sample_object(1,"<< /Type /Catalog /F 2 0 R >>");
      sample_offsets[2]=sample_length;
      sample_print("2 0 obj\n<< /Filter /FlateDecode /DecodeParms << /Predictor 15 /Colors %u /Columns %u /BitsPerComponent 8 >> /Length %zu >>\nstream\n",colors,columns[i],(size_t)length);
      CHECK(length<sizeof(sample_pdf)-sample_length);
      memcpy(sample_pdf+sample_length,encoded,length);sample_length+=length;
      sample_print("\nendstream\nendobj\n");sample_end();
      OK(exr_pdf_open(sample_pdf,sample_length,&file,&error));
      exr_status status=exr_pdf_stream_data(file,exr_pdf_get(file,exr_pdf_root(file),"F"),&data,&got,&error);
      if(corrupt) CHECK(status==EXR_FORMAT);
      else CHECK(status==EXR_OK && got==size && !memcmp(data,plane,size));
      exr_pdf_close(file);
    }
    free(encoded);free(filtered);free(plane);
  }
}
static void png_reduced_rows(void) {
  static const unsigned widths[]={2049,2064,4097,4112};
  unsigned height=9;
  for(unsigned channels=1;channels<=3;channels+=2) for(size_t wi=0;wi<sizeof(widths)/sizeof(*widths);wi++) {
    unsigned width=widths[wi],step=width>4096 ? 4 : 2;
    size_t row=(size_t)width*channels,size=row*height;
    unsigned char *plane=malloc(size),*filtered=malloc((row+1)*height);
    mz_ulong length=mz_compressBound((mz_ulong)((row+1)*height));
    unsigned char *encoded=malloc(length);
    CHECK(plane && filtered && encoded);
    for(unsigned y=0;y<height;y++) for(unsigned x=0;x<width;x++) for(unsigned k=0;k<channels;k++)
      plane[(size_t)y*row+x*channels+k]=(unsigned char)(x*17+y*53+(x>>3)*11+k*89);
    png_filter_rows(filtered,plane,height,width,channels,(wi+channels)%5);
    CHECK(mz_compress2(encoded,&length,filtered,(mz_ulong)((row+1)*height),6)==MZ_OK);
    exr_pdf_file *file=NULL;unsigned char *samples=NULL;
    sample_begin();sample_object(1,"<< /Type /Catalog /F 2 0 R >>");
    sample_offsets[2]=sample_length;
    sample_print("2 0 obj\n<< /Filter /FlateDecode /DecodeParms << /Predictor 15 /Colors %u /Columns %u /BitsPerComponent 8 >> /Length %zu >>\nstream\n",channels,width,(size_t)length);
    CHECK(length<sizeof(sample_pdf)-sample_length);
    memcpy(sample_pdf+sample_length,encoded,length);sample_length+=length;
    sample_print("\nendstream\nendobj\n");sample_end();
    uint32_t w=width,h=height;
    OK(exr_pdf_open(sample_pdf,sample_length,&file,&error));
    OK(exr_pdf_reduce_flate(file,exr_pdf_get(file,exr_pdf_root(file),"F"),&w,&h,channels,0,NULL,&samples,&error));
    CHECK(w==(width+step-1)/step && h==(height+step-1)/step);
    for(unsigned y=0;y<h;y++) for(unsigned x=0;x<w;x++) for(unsigned k=0;k<channels;k++) {
      unsigned sum=0,area=0;
      for(unsigned j=y*step;j<height && j<(y+1)*step;j++)
        for(unsigned i=x*step;i<width && i<(x+1)*step;i++,area++)
          sum+=plane[(size_t)j*row+i*channels+k];
      CHECK(samples[((size_t)y*w+x)*channels+k]==(unsigned char)((sum+area/2)/area));
    }
    free(samples);exr_pdf_close(file);free(encoded);free(filtered);free(plane);
  }
}
static void single_filter_parameters(void) {
  const char *jpx[]={"<< /Quality 75 >>","<< >>","<< /Quality 101 >>",
                     "<< /Quality 75 /Extra 1 >>","<< /Quality /High >>"};
  for(size_t i=0;i<sizeof(jpx)/sizeof(*jpx);i++) {
    exr_pdf_file *file=NULL; const unsigned char *data=NULL; size_t size=0;
    char dict[128]; exr_pdf_stream_codec codec; uint32_t params;
    snprintf(dict,sizeof(dict),"/Filter /JPXDecode /DecodeParms %s",jpx[i]);
    sample_begin(); sample_object(1,"<< /Type /Catalog /F 2 0 R >>");
    sample_stream(2,dict,"payload"); sample_end();
    OK(exr_pdf_open_password(sample_pdf,sample_length,EXR_MAX_INPUT,NULL,0,NULL,NULL,&file,&error));
    exr_status status=exr_pdf_image_payload(file,exr_pdf_get(file,exr_pdf_root(file),"F"),&data,&size,&codec,&params,&error);
    if(i<2) { CHECK(status==EXR_OK && codec==EXR_PDF_STREAM_JPX && size==7); }
    else { CHECK(status==EXR_FORMAT); }
    exr_pdf_close(file);
  }
  const char *variants[]={
    "/Filter [/ASCIIHexDecode] /DecodeParms << >>",
    "/Filter /ASCIIHexDecode /DecodeParms [<< >>]",
    "/Filter /ASCIIHexDecode /DecodeParms [null]",
    "/Filter /ASCIIHexDecode /DecodeParms [null null]",
    "/Filter [/ASCIIHexDecode /FlateDecode] /DecodeParms << >>",
    "/Filter /ASCIIHexDecode /DecodeParms [/Wrong]"
  };
  for(size_t i=0;i<sizeof(variants)/sizeof(*variants);i++) {
    exr_pdf_file *file=NULL; const unsigned char *data=NULL; size_t size=0;
    sample_begin();
    sample_object(1,"<< /Type /Catalog /F 2 0 R >>");
    sample_stream(2,variants[i],"4142>"); sample_end();
    OK(exr_pdf_open_password(sample_pdf,sample_length,EXR_MAX_INPUT,NULL,0,NULL,NULL,&file,&error));
    exr_status status=exr_pdf_stream_data(file,exr_pdf_get(file,exr_pdf_root(file),"F"),&data,&size,&error);
    if(i<3) { CHECK(status==EXR_OK && size==2 && !memcmp(data,"AB",2)); }
    else { CHECK(status==EXR_FORMAT); }
    exr_pdf_close(file);
  }
}
static void indexed_duplicate(void) {
  for(unsigned slot=0;slot<3;slot++) {
    exr_pdf_file *file=NULL;
    sample_begin();
    sample_object(1,"<< /Type /Catalog /Chosen 2 0 R >>");
    sample_stream(3,"/Type /ObjStm /N 2 /First 8","2 0 2 3 11 22");
    sample_offsets[4]=sample_length;
    sample_print("4 0 obj\n<< /Type /XRef /Root 1 0 R /Size 5 /W [1 2 1] /Length 20 >>\nstream\n");
    for(unsigned i=0;i<5;i++) {
      unsigned offset=i==2 ? 3 : (unsigned)sample_offsets[i];
      sample_print("%c%c%c%c",i==2 ? 2 : i!=0,offset>>8,offset&255,i==2 ? slot : 0);
    }
    sample_print("\nendstream\nendobj\nstartxref\n%zu\n%%%%EOF\n",sample_offsets[4]);
    OK(exr_pdf_open_password(sample_pdf,sample_length,EXR_MAX_INPUT,NULL,0,NULL,NULL,&file,&error));
    uint32_t value;
    exr_status status=exr_pdf_resolve(file,exr_pdf_get(file,exr_pdf_root(file),"Chosen"),&value,&error);
    if(slot==2) { CHECK(status==EXR_FORMAT); }
    else { CHECK(status==EXR_OK && exr_pdf_value_at(file,value)->u.integer==(slot ? 22 : 11)); }
    exr_pdf_close(file);
  }
}
static void empty_flate_form(void) {
  for(unsigned i=0;i<5;i++) {
    exr_pdf_file *file=NULL; const unsigned char *data=NULL; size_t size=0;
    sample_begin();
    sample_object(1,"<< /Type /Catalog /F 2 0 R >>");
    sample_stream(2,i==3 ? "/Subtype /Form /Filter /FlateDecode /DecodeParms null" :
      i==4 ? "/Subtype /Form /Filter [/FlateDecode] /DecodeParms [null]" :
      i==1 ? "/Filter /FlateDecode" : "/Subtype /Form /Filter /FlateDecode",i==2 ? "x" : "");
    sample_end();
    OK(exr_pdf_open_password(sample_pdf,sample_length,EXR_MAX_INPUT,NULL,0,NULL,NULL,&file,&error));
    exr_status status=exr_pdf_stream_data(file,exr_pdf_get(file,exr_pdf_root(file),"F"),&data,&size,&error);
    if(i==1 || i==2) { CHECK(status==EXR_FORMAT); }
    else { CHECK(status==EXR_OK && !size); }
    exr_pdf_close(file);
  }
}
static void cff_hex_tail(void) {
  for(unsigned i=0;i<4;i++) {
    exr_pdf_file *file=NULL; const unsigned char *data=NULL; size_t size=0;
    sample_begin();
    sample_object(1,"<< /Type /Catalog /FontFile3 2 0 R >>");
    sample_stream(2,i==2 ? "/Filter /ASCIIHexDecode" : "/Filter /ASCIIHexDecode /Subtype /CIDFontType0C",
                  i==3 ? "0100>\r\nrandom" : "0100>\r\nendstr");
    sample_end();
    if(i==1) { OK(exr_pdf_open(sample_pdf,sample_length,&file,&error)); }
    else { OK(exr_pdf_open_password(sample_pdf,sample_length,EXR_MAX_INPUT,NULL,0,NULL,NULL,&file,&error)); }
    uint32_t id=exr_pdf_get(file,exr_pdf_root(file),"FontFile3");
    exr_status status=exr_pdf_stream_data(file,id,&data,&size,&error);
    if(!i) { CHECK(status==EXR_OK && size==2 && data[0]==1 && data[1]==0); }
    else { CHECK(status==EXR_FORMAT); }
    exr_pdf_close(file);
  }
}
int main(int argc,char **argv) {
  cff_hex_tail();
  empty_flate_form();
  indexed_duplicate();
  single_filter_parameters();
  run_reduction();rgb_run_boundaries();
  rgb_box_reduction();
  png_filtered_streams();png_reduced_rows();
  fax_work_limit();
  const char *bad[]={"object-header-duplicate","object-header-offset","object-header-order","object-header-tail","object-body","xref-indirect","xref-empty-index","xref-size","xref-nested-hybrid","xref-width","xref-overlap","xref-odd-index","xref-generation","object-stream-number","object-stream-index","object-stream-self","object-stream-missing","prev-cycle","prev-offset","encrypted","hybrid","xref-offset","header","eof","startxref","root-type","root-direct","size","token","root-reference","generation","string","key","hex"};
  const char *streams[]={"invalid-length","cycle-length","bad-flate","unsupported-filter","bad-parameters","unsupported-predictor","trailing"}; size_t i;
  CHECK(argc==2); short_content_numbers();number_boundaries();content_operations(); path_lookahead(); content_boundaries(); serialization(); filter_cases(argv[1]); repeated_resource(); basic(argv[1],"pdf-objects.pdf"); basic(argv[1],"pdf-objects-predictor-one.pdf"); basic(argv[1],"pdf-stream-whitespace.pdf");
  basic(argv[1],"pdf-stream-after-classic.pdf"); incremental(argv[1],"pdf-classic-after-stream.pdf");
  basic(argv[1],"pdf-xref-predictor.pdf"); basic(argv[1],"pdf-hybrid-predictor.pdf"); basic(argv[1],"pdf-xref-stream.pdf"); basic(argv[1],"pdf-object-stream.pdf"); basic(argv[1],"pdf-hybrid.pdf");
  basic(argv[1],"pdf-xref-index.pdf"); basic(argv[1],"pdf-xref-wide.pdf"); basic(argv[1],"pdf-xref-default-type.pdf");
  incremental(argv[1],"pdf-incremental.pdf"); incremental(argv[1],"pdf-incremental-inherit.pdf");
  for(i=0;i<sizeof(bad)/sizeof(*bad);i++) { char name[256]; snprintf(name,sizeof(name),"pdf-bad-%s.pdf",bad[i]); bad_open(argv[1],name,EXR_FORMAT); }
  bad_open(argv[1],"pdf-bad-nesting.pdf",EXR_LIMIT); bad_open(argv[1],"pdf-bad-string-depth.pdf",EXR_LIMIT);
  bad_open(argv[1],"pdf-bad-integer.pdf",EXR_LIMIT);
  for(i=0;i<sizeof(streams)/sizeof(*streams);i++) { char name[256]; snprintf(name,sizeof(name),"pdf-stream-%s.pdf",streams[i]); bad_stream(argv[1],name,EXR_FORMAT); }
  bad_stream(argv[1],"pdf-stream-expansion.pdf",EXR_LIMIT);
  { size_t size; unsigned char *data=read_fixture(argv[1],"pdf-objects.pdf",&size);
    for(i=1;i+6<size;i++) { exr_pdf_file *file=NULL; CHECK(exr_pdf_open(data,i,&file,&error)!=EXR_OK && !file); }
    free(data);
  }
  printf("%u native PDF object checks passed\n",checks); return 0;
}
