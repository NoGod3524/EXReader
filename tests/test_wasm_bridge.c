/* SPDX-License-Identifier: MIT. Exercise the exact adapter with the native SDK. */
#include "../wasm/bridge.c"
#define CHECK(x) do { if(!(x)) { fprintf(stderr,"line %d: %s (%s)\n",__LINE__,#x,web_error()); exit(1); } } while(0)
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
int main(int argc,char **argv) {
    CHECK(argc==4);
    size_t n=load(argv[1]);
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
