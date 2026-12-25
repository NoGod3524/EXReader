// SPDX-License-Identifier: MIT
// Additional black-box consumers of the unchanged public C headers.
#include <exreader.h>
#include <exr/font_manager.h>
#include <algorithm>
#include <cstdlib>
#include <cstdio>
#include <cstring>
#include <fstream>
#include <iterator>
#include <string>
static exr_error err{};
static int checks;
#define CHECK(test) do { ++checks; if (!(test)) { std::fprintf(stderr,"engine.cpp:%d %s (%d %s)\n",__LINE__,#test,err.code,err.message); std::exit(1); } } while(0)
#define OK(expr) CHECK((expr)==EXR_OK)
static std::string bytes(const std::string &path) {
    std::ifstream f(path,std::ios::binary);
    CHECK(f.good());
    return {std::istreambuf_iterator<char>(f),std::istreambuf_iterator<char>()};
}
static void fonts(const std::string &dir) {
    const std::string file=dir+"/primary.ttf";
    exr_font_location paths[]={{file.c_str(),EXR_FONT_LOCATION_FILE,0},
        {"missing-optional-font.ttf",EXR_FONT_LOCATION_FILE,EXR_FONT_LOCATION_OPTIONAL}};
    exr_font_manager_options options{};
    options.struct_size=sizeof(options);
    options.locations=paths;
    options.location_count=2;
    exr_font_manager *m=nullptr;
    OK(exr_font_manager_create(&options,&m,&err));
    CHECK(exr_font_manager_face_count(m)==1);
    exr_font_manager_summary summary{sizeof(summary)};
    OK(exr_font_manager_summary_get(m,&summary,&err));
    CHECK(summary.files==1 && summary.families==1 && summary.skipped==1 && summary.parsed_files==1);
    exr_font_skip skip{};
    CHECK(exr_font_manager_skip(m,0,&skip) && skip.reason==EXR_FONT_SKIP_MISSING);
    exr_font_face_info info{sizeof(info)};
    OK(exr_font_manager_face(m,0,&info,&err));
    CHECK(*info.family && info.codepoints && exr_font_manager_has_family(m,info.family));
    CHECK(exr_font_manager_face_covers(m,0,'A'));
    size_t n=0;
    exr_font_chain_link *chain=nullptr;
    OK(exr_font_manager_chain(m,info.family,0,&chain,&n,&err));
    CHECK(n==1 && chain->step==EXR_FONT_STEP_REQUESTED);
    exr_font_pick_result pick{sizeof(pick)};
    OK(exr_font_manager_pick(m,info.family,0,'A',&pick,&err));
    CHECK(pick.face==chain->face && pick.chain_position==0);
    size_t *faces=nullptr;
    exr_font *font=nullptr;
    OK(exr_font_manager_create_font(m,info.family,0,&font,&faces,&n,&err));
    exr_font_manager_free(m);
    CHECK(n==1 && faces[0]==chain[0].face && exr_font_has_glyph(font,0,'A'));
    exr_free(faces);
    exr_free(chain);
    exr_font_input source{};
    OK(exr_font_source(font,0,&source,&err));
    auto original=bytes(file);
    CHECK(source.size==original.size() && !std::memcmp(source.data,original.data(),source.size));
    exr_font *copy=nullptr;
    OK(exr_font_create(&source,1,&copy,&err));
    exr_font_free(font);
    exr_shaped_glyph *glyphs=nullptr;
    OK(exr_shape_vertical(copy,0,"A",1,nullptr,&glyphs,&n,&err));
    CHECK(n==1 && glyphs->glyph && (glyphs->flags&EXR_GLYPH_VERTICAL) && glyphs->advance_y!=0);
    exr_free(glyphs);
    exr_font_free(copy);
    std::ofstream("engine-fonts.conf")<<"version = 1\nfont_file = "<<file<<"\n";
    OK(exr_font_manager_open("engine-fonts.conf",&m,&err));
    CHECK(exr_font_manager_face_count(m)==1);
    exr_font_manager_free(m);
    {
    auto var=bytes(dir+"/variable.ttf");
    exr_font_input vf{var.data(),var.size(),0};
    exr_font_coordinate axis{0,EXR_TAG('w','g','h','t'),700};
    OK(exr_font_create_variable(&vf,1,&axis,1,&font,&err));
    CHECK(exr_font_count(font)==1);
    exr_font_axis *axes=nullptr;
    OK(exr_font_axes(font,0,&axes,&n,&err));
    CHECK(n && axes[0].tag==axis.tag && axes[0].value==700);
    exr_free(axes);
    exr_font_cache_stats stats{sizeof(stats)};
    OK(exr_font_cache_stats_get(font,&stats,&err));
    CHECK(!stats.glyph_requests && !stats.shaping_requests);
    exr_font_free(font);
    }
    auto open=[&](const char *name){OK(exr_font_open((dir+"/"+name).c_str(),&font,&err));};
    open("color.ttf");
    size_t palettes=0,entries=0;
    OK(exr_font_color_palettes(font,0,&palettes,&entries,&err));
    CHECK(palettes==2 && entries==3);
    exr_font_color_info color{sizeof(color)};
    OK(exr_font_color_info_get(font,0,2,&color,nullptr,&err));
    CHECK(color.kind==EXR_FONT_COLOR_COLR_V0);
    exr_font_color_layer *layers=nullptr;
    OK(exr_font_color_layers(font,0,2,0,0x112233ffu,&layers,&n,nullptr,&err));
    exr_font_free(font);
    CHECK(n==3 && layers[0].color==0xff0000ffu && layers[2].color==0x112233ffu);
    exr_free(layers);
    open("bitmap.ttf");
    exr_glyph_image image{};
    OK(exr_font_glyph_image(font,0,3,100,&image,nullptr,&err));
    exr_font_free(font);
    CHECK(image.bitmap.width==8 && image.bitmap.channels==4 && image.scale==10);
    exr_bitmap_free(&image.bitmap);
    open("variable.ttf");
    exr_font_axis *axes=nullptr;
    OK(exr_font_axes(font,0,&axes,&n,&err));
    exr_font_free(font);
    CHECK(n==2 && axes[0].minimum<axes[0].maximum && axes[0].initial==axes[0].value);
    exr_free(axes);
}
static void text() {
    unsigned char *boundaries=nullptr;
    OK(exr_text_analyze("a\xcc\x81",3,&boundaries,&err));
    CHECK((boundaries[0]&EXR_BOUNDARY_GRAPHEME) && !boundaries[1] && !boundaries[2] && (boundaries[3]&EXR_BOUNDARY_MANDATORY));
    exr_free(boundaries);
    exr_bidi *b=nullptr;
    OK(exr_bidi_analyze("\xd7\x90\xd7\x91",4,EXR_DIRECTION_AUTO,&b,&err));
    size_t n=0,*order=nullptr;
    auto scalars=exr_bidi_scalars(b,&n);
    CHECK(n==2 && scalars[0].start==0 && scalars[1].end==4 && scalars[1].codepoint==0x5d1);
    CHECK(exr_bidi_base_level(b,0)==1 && exr_bidi_mirror('(')==')');
    OK(exr_bidi_reorder(b,0,2,&order,&n,&err));
    exr_bidi_free(b);
    CHECK(n==2 && order[0]==1 && order[1]==0);
    exr_free(order);
    exr_glyph glyph{};
    glyph.size=20; glyph.x=5; glyph.baseline=10;
    double matrix[6]{};
    OK(exr_glyph_matrix(&glyph,matrix,&err));
    CHECK(matrix[0]==.02 && matrix[3]==-.02 && matrix[4]==5 && matrix[5]==10);
    exr_hyphenator *h=nullptr;
    OK(exr_hyphenator_create_builtin(2,2,1,nullptr,&h,&err));
    unsigned char points[14]{};
    OK(exr_hyphenator_breaks(h,"en-US","hyphenation",11,points,nullptr,&err));
    CHECK(points[2] && points[6] && !points[0] && !points[11]);
    exr_hyphenator_free(h);
}
static exr_status paint(void*,double x,double,unsigned space,double *c,double *shape,double *opacity,exr_error*) {
    CHECK(space==EXR_GROUP_RGB);
    c[0]=x<1?1.:0.;c[1]=0;c[2]=x<1?0.:1.;*shape=*opacity=1;
    return EXR_OK;
}
static void canvas() {
    exr_canvas_config cfg{};
    cfg.width=2;cfg.height=1;
    exr_canvas *canvas=nullptr;
    OK(exr_canvas_create(&cfg,&canvas,&err));
    CHECK(exr_canvas_memory_size(canvas)>=8);
    exr_draw_sink sink{};
    OK(exr_canvas_get_sink(canvas,&sink,&err));
    CHECK(sink.path && sink.image && sink.clip && sink.state);
    OK(exr_canvas_set_layer_budget(canvas,1,&err));
    CHECK(exr_canvas_begin_layer(canvas,1,EXR_BLEND_NORMAL,&err)==EXR_LIMIT);
    exr_bitmap failed{};
    CHECK(exr_canvas_take(canvas,&failed,&err)==EXR_LIMIT && !failed.pixels);
    exr_canvas_free(canvas);
    OK(exr_canvas_create(&cfg,&canvas,&err));
    OK(exr_canvas_set_layer_budget(canvas,0,&err));
    OK(exr_canvas_begin_layer(canvas,1,EXR_BLEND_NORMAL,&err));
    OK(exr_canvas_end_layer(canvas,0,&err));
    OK(exr_canvas_save(canvas,&err));
    exr_path_segment box[]={{EXR_PATH_MOVE,{{0,0}}},{EXR_PATH_LINE,{{1,0}}},
        {EXR_PATH_LINE,{{1,1}}},{EXR_PATH_LINE,{{0,1}}},{EXR_PATH_CLOSE,{}}};
    OK(exr_canvas_clip(canvas,box,5,nullptr,EXR_FILL_NONZERO,&err));
    OK(exr_canvas_restore(canvas,&err));
    exr_paint_source source{sizeof(source),paint,nullptr};
    OK(exr_canvas_paint(canvas,&source,nullptr,1,&err));
    exr_bitmap bitmap{};
    OK(exr_canvas_take(canvas,&bitmap,&err));
    exr_canvas_free(canvas);
    const unsigned char expected[]={255,0,0,255,0,0,255,255};
    CHECK(!std::memcmp(bitmap.pixels,expected,sizeof(expected)));
    exr_bitmap_free(&bitmap);
}
static void forms(const std::string &dir) {
    auto input=bytes(dir+"/pdf-reader-form.pdf");
    auto opts=exr_pdf_form_defaults();
    CHECK(opts.max_fields==4096 && opts.max_depth==64);
    exr_pdf_form_field *items=nullptr;
    size_t n=0;
    OK(exr_pdf_form_read(input.data(),input.size(),&opts,&items,&n,&err));
    CHECK(n==1 && !std::strcmp(items->name,"name"));
    const char *values[]={"Ada"};
    exr_pdf_form_change change{items->name,values,1};
    void *out=nullptr;
    size_t size=0;
    auto write_options=exr_pdf_form_write_defaults();
    for(auto writer:{exr_pdf_form_write_ex,exr_pdf_form_write_calculated}) {
        OK(writer(input.data(),input.size(),&change,1,&write_options,&out,&size,&err));
        CHECK(size>input.size() && !std::memcmp(out,input.data(),input.size()));
        exr_free(out);
    }
    OK(exr_pdf_form_write(input.data(),input.size(),&change,1,nullptr,&out,&size,&err));
    exr_pdf_form_free(items,n);
    CHECK(size>input.size() && !std::memcmp(out,input.data(),input.size()));
    exr_fixed_document *d=nullptr;
    OK(exr_fixed_open_memory(EXR_PDF,out,size,nullptr,&d,&err));
    exr_free(out);
    OK(exr_pdf_document_forms(d,nullptr,&items,&n,&err));
    exr_pdf_signature_report report{};
    CHECK(exr_pdf_document_verify_signature_ex(d,0,nullptr,nullptr,&report,&err)==EXR_ARGUMENT);
    exr_fixed_free(d);
    CHECK(n==1 && items->value_count==1 && !std::strcmp(items->values[0],"Ada"));
    exr_pdf_form_free(items,n);
}
struct Paths { int count; bool fail; };
static exr_status path(void *ctx,const exr_path_segment *s,size_t n,const double *m,
                       const exr_draw_style *style,exr_error*) {
    auto &paths=*static_cast<Paths*>(ctx);
    CHECK(s && n>=4 && m && style);
    ++paths.count;
    return paths.fail?EXR_IO:EXR_OK;
}
static void pages(const std::string &dir) {
    for (auto name:{"/comic.cbz","/pptx-text/hello.pptx","/ppt-text/hello.ppt"}) {
        exr_fixed_document *d=nullptr;
        OK(exr_fixed_open((dir+name).c_str(),nullptr,&d,&err));
        CHECK(exr_fixed_page_count(d)>0);
        exr_bitmap image{};
        OK(exr_fixed_render(d,0,1,nullptr,&image,&err));
        CHECK(image.pixels && image.width && image.height);
        exr_bitmap_free(&image);
        exr_fixed_free(d);
    }
    const auto file=dir+"/pdf-page-view.pdf";
    const auto original=bytes(file);
    auto *sentinel=reinterpret_cast<exr_fixed_document*>(&err);
    exr_fixed_document *d=sentinel;
    CHECK(exr_fixed_open(file.c_str(),nullptr,&d,&err)==EXR_FORMAT);
    CHECK(!d && err.code==EXR_FORMAT);
    d=sentinel;
    CHECK(exr_fixed_open_memory(EXR_PDF,original.data(),original.size(),nullptr,&d,&err)==EXR_FORMAT);
    CHECK(!d && err.code==EXR_FORMAT);

    // Invalid embedded font data is a render-time failure on a valid page tree.
    const auto bad_font=bytes(dir+"/pdf-public.pdf");
    OK(exr_fixed_open_memory(EXR_PDF,bad_font.data(),bad_font.size(),nullptr,&d,&err));
    unsigned char marker=1;
    exr_bitmap image{};
    image.width=image.height=image.stride=image.channels=1;
    image.pixels=&marker;
    CHECK(exr_fixed_render(d,3,1,nullptr,&image,&err)==EXR_FORMAT && err.code==EXR_FORMAT);
    CHECK(!image.pixels && !image.width && !image.height && !image.stride && !image.channels);
    exr_fixed_free(d);

    // Repair only the last crop, preserving stream lengths and all xref offsets.
    auto valid=original;
    const std::string bad_crop="/CropBox [10 10 12 12]";
    const auto crop=valid.find(bad_crop);
    CHECK(crop!=std::string::npos);
    valid.replace(crop,bad_crop.size(),"/CropBox [00 00 06 06]");
    CHECK(valid.size()==original.size());
    OK(exr_fixed_open_memory(EXR_PDF,valid.data(),valid.size(),nullptr,&d,&err));
    CHECK(exr_fixed_page_count(d)==7);
    OK(exr_fixed_render(d,6,1,nullptr,&image,&err));
    CHECK(image.pixels && image.width==6 && image.height==6);
    exr_bitmap_free(&image);
    OK(exr_fixed_render(d,0,1,nullptr,&image,&err));
    CHECK(image.pixels && image.width==8 && image.height==4);
    exr_bitmap_free(&image);
    Paths paths{};
    exr_draw_sink_ex sink{};
    sink.struct_size=sizeof(sink);
    sink.base.path=path;
    sink.base.context=&paths;
    const double m[6]={1,0,0,1,0,0};
    OK(exr_fixed_draw_ex(d,0,m,&sink,nullptr,&err));
    CHECK(paths.count==5);
    paths={0,true};
    CHECK(exr_fixed_draw(d,0,m,&sink.base,nullptr,&err)==EXR_IO && paths.count==1);
    exr_fixed_free(d);
}
int main(int argc,char **argv) {
    CHECK(argc==2);
    std::string dir=argv[1];
    fonts(dir+"/fonts");
    text();
    canvas();
    forms(dir);
    pages(dir);
    std::printf("%d engine integration checks passed\n",checks);
}
