/* SPDX-License-Identifier: MIT. Exercise the exact adapter with the native SDK. */
#include "../wasm/bridge.c"
#define CHECK(x) do { if(!(x)) { fprintf(stderr,"line %d: %s (%s)\n",__LINE__,#x,web_error()); exit(1); } } while(0)
#include "pdf_reader_fixture.h"
static unsigned char input[65536];
static size_t load(const char *path) {
    FILE *f=fopen(path,"rb");
    CHECK(f);
    size_t n=fread(input,1,sizeof(input),f);
    CHECK(feof(f) && n);
    fclose(f);
    CHECK(!web_open(input,n) && web_pages()==1);
    return n;
}
static void inspect(int kind,size_t size) {
    CHECK(!web_inspect(kind,0,input,size));
    CHECK(web_result_size() && web_result());
    fwrite(web_result(),1,web_result_size(),stdout); putchar('\n');
    web_release_result();
    if (kind==1) web_release_text();
}
static int contains_result(const char *needle) {
    size_t n=strlen(needle);
    for (size_t i=0;i+n<=web_result_size();i++)
        if (!memcmp((const char *)web_result()+i,needle,n)) return 1;
    return 0;
}
static int stop_render(void *context) { return ++*(unsigned *)context>=4; }
static void interrupt_render(void) {
    unsigned calls=0;
    operation=(exr_control){stop_render,NULL,&calls};
    CHECK(web_render(0,320)==EXR_CANCELLED && !web_pixels());
    calls=0;
    CHECK(web_tile(0,2,0,0,24,24)==EXR_CANCELLED && !web_pixels());
    operation=(exr_control){0};
    CHECK(!web_render(0,320) && web_pixels());
    web_release_pixels();
}
static void reader_snapshots(void) {
    sample_tagged(tagged_ops,tagged_kids);
    CHECK(!web_open(sample_pdf,sample_length) && web_pages()==2);
    CHECK(!web_inspect(0,0,NULL,0) && contains_result("\"label\":\"i\""));
    CHECK(!web_inspect(0,1,NULL,0) && contains_result("\"label\":\"A-1\""));
    CHECK(!web_inspect(5,0,sample_pdf,sample_length));
    CHECK(contains_result("\"mcids\":[{\"mcid\":0,\"stream\":0,\"page\":0},{\"mcid\":7,\"stream\":0,\"page\":1},"
                          "{\"mcid\":0,\"stream\":11,\"page\":0},{\"mcid\":5,\"stream\":0,\"page\":0}]"));
    CHECK(contains_result("\"parent\":1,\"mcids\":[{\"mcid\":7,\"stream\":0,\"page\":0}]"));
    CHECK(!web_inspect(1,0,NULL,0) && web_text_size()==12);
    CHECK(contains_result("\"readingOrder\":[{\"word\":"));
    CHECK(contains_result("{\"mcid\":0,\"stream\":11,\"start\":7,\"end\":8}"));
    CHECK(!web_inspect(1,1,NULL,0) && web_text_size()==8);
    CHECK(contains_result("\"mcids\":[{\"mcid\":7,\"stream\":0,\"start\":0,\"end\":8}]"));
    unsigned char flags=EXR_READING_RTL;
    CHECK(!web_inspect(1,1,&flags,1) && contains_result("\"readingOrder\":[{\"word\":1,\"line\":0,\"column\":0}"));
    flags=EXR_READING_BIDI;
    CHECK(!web_inspect(1,1,&flags,1) && contains_result("\"readingOrder\":[{\"word\":"));
    flags=16; /* first unassigned bit */
    CHECK(web_inspect(1,1,&flags,1)==EXR_ARGUMENT);
    web_release_text();
    CHECK(!web_edit(sample_pdf,sample_length,"city","New town",9,1));
    size_t size=web_result_size();
    CHECK(size>sample_length && size<sizeof(input));
    memcpy(input,web_result(),size);
    CHECK(!web_open(input,size) && !web_inspect(4,0,input,size));
    CHECK(contains_result("\"values\":[\"New town\"]"));
    CHECK(!web_edit(input,size,"notes","one two three",14,1));
    CHECK(contains_result("<6F6E65> Tj ET") && contains_result("<74776F> Tj ET") && contains_result("<7468726565> Tj ET"));
    size=web_result_size();
    CHECK(size<sizeof(input)); memcpy(input,web_result(),size);
    CHECK(!web_open(input,size) && !web_inspect(4,0,input,size));
    CHECK(contains_result("\"values\":[\"one two three\"]") && contains_result("\"values\":[\"New town\"]"));
    web_close();
}
int main(int argc,char **argv) {
    CHECK(argc==4);
    reader_snapshots();
    size_t n=load(argv[1]);
    interrupt_render();
    inspect(0,n); inspect(2,n); inspect(3,n); inspect(5,n);
    CHECK(!web_tile(0,8,51,41,32,64) && web_width()==32 && web_height()==64);
    CHECK(web_tile(0,8,0,0,4097,1)==EXR_LIMIT && !web_pixels());
    CHECK(web_open("bad",3)!=EXR_OK && web_pages()==1);
    n=load(argv[2]); inspect(1,n);
    n=load(argv[3]); inspect(4,n);
    CHECK(web_edit(input,n,"name","oops",4,1)==EXR_ARGUMENT);
    CHECK(!web_edit(input,n,"name","A\"B",4,1));
    CHECK(web_result_size()>n && web_result_size()<sizeof(input));
    n=web_result_size(); memcpy(input,web_result(),n);
    CHECK(!web_open(input,n));
    inspect(4,n);
    web_close(); web_close();
    CHECK(!web_pages() && !web_result_size());
    return 0;
}
