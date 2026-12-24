// SPDX-License-Identifier: MIT
#pragma once
#include "reader.h"
#include <exr/render.h>
#include <exr/formats.h>

namespace desk {
// Shares the PDF worker, display cache and UTF-16 selection model. Keep a
// single chapter layout and a single native bitmap, never a book of bitmaps.
class FlowDocument {
    template<class T, auto release> using Owned = std::unique_ptr<T,decltype(release)>;
    Owned<exr_publication,exr_publication_free> publication{nullptr,exr_publication_free};
    Owned<exr_document,exr_document_free> document{nullptr,exr_document_free};
    Owned<exr_layout,exr_layout_free> layout{nullptr,exr_layout_free};
    struct Span { size_t chapter,page,start,end; };
    vector<Span> pages;
    std::map<size_t,string> textCache;
    size_t loaded=SIZE_MAX;
    exr_font *font=nullptr; // worker owns the fallback catalogue
    exr_bitmap surface{};
    int rendered=-1;
    static constexpr int width=1200,height=1664;
    static bool cancelled(const exr_control &c){return c.cancelled && c.cancelled(c.context);}
    exr_status select(size_t part,exr_control control){
        if(cancelled(control))return EXR_CANCELLED;
        if(loaded==part)return EXR_OK;
        loaded=SIZE_MAX;
        layout.reset();
        exr_error err{};
        exr_status status=EXR_OK;
        if(publication){
            document.reset();
            exr_document *chapter=nullptr;
            status=exr_publication_load(publication.get(),part,&chapter,&err);
            if(status!=EXR_OK)return status;
            document.reset(chapter);
        }
        auto doc=document.get();
        if(!doc)return EXR_FORMAT;
        auto cfg=exr_layout_config_defaults();
        cfg.page={width,height,90,32,1.55f,14};
        cfg.control=control;
        exr_layout *view=nullptr;
        status=exr_layout_create_ex(doc,font,&cfg,&view,&err);
        if(status!=EXR_OK)return status;
        layout.reset(view);
        loaded=part;
        return EXR_OK;
    }
public:
    ~FlowDocument(){exr_bitmap_free(&surface);}
    exr_status open(Book &book,exr_font *fallback,const exr_source &source,const vector<uchar> &data){
        exr_error err{};
        exr_publication *raw=nullptr;
        font=fallback;
        size_t n=0,tocCount=0;
        exr_part single{};
        const exr_part *parts=nullptr;
        exr_status status=EXR_OK;
        if(book.kind==EXR_EPUB || book.kind==EXR_MOBI || book.kind==EXR_FB2){
            status=book.kind==EXR_EPUB ? exr_publication_open_source(&source,&raw,&err)
                : exr_publication_open_memory(book.kind,data.data(),data.size(),&raw,&err);
            if(status!=EXR_OK)return status;
            publication.reset(raw);
            book.title=oneLine(fromUTF8(exr_publication_title(raw)));
            parts=exr_publication_parts(raw,&n);
        }else{
            exr_document *doc=nullptr;
            status=exr_document_open_memory(book.kind,data.data(),data.size(),&doc,&err);
            if(status!=EXR_OK)return status;
            document.reset(doc);
            single.in_reading_order=1;
            single.title=exr_document_title(doc);
            book.title=oneLine(fromUTF8(single.title));
            n=1;parts=&single;
        }
        if(book.title.empty())book.title=shortTitle(book.path);
        if(!parts || !n)return EXR_FORMAT;
        if(n>100000)return EXR_LIMIT;
        const exr_toc_entry *toc=nullptr;
        if(!raw || exr_publication_toc(raw,&toc,&tocCount,&err)!=EXR_OK || !toc)tocCount=0;
        if(tocCount>100000)return EXR_LIMIT;
        vector<vector<size_t>> byPart(n);
        for(size_t k=0;k<tocCount;++k)
            if(toc[k].target.part<n)byPart[toc[k].target.part].push_back(k);
        vector<Chapter> entries(tocCount),fallbackEntries;
        size_t cached=0;
        for(size_t part=0;part<n;++part){
            if(!parts[part].in_reading_order)continue;
            status=select(part,source.control);
            if(status!=EXR_OK)return status;
            size_t count=0,bytes=0;
            auto list=exr_layout_pages(layout.get(),&count);
            if(!list || !count)continue;
            if(count>200000-pages.size())return EXR_LIMIT;
            auto text=exr_document_text(document.get(),&bytes);
            if(text && bytes<=32*1024*1024-cached){
                textCache.emplace(part,string(text,bytes));
                cached+=bytes;
            }
            int first=int(pages.size());
            for(size_t j=0;j<count;++j){
                auto &p=list[j];
                if(p.start>p.end || p.end>bytes)return EXR_FORMAT;
                pages.push_back({part,j,p.start,p.end});
                Paper paper;paper.width=width/2;paper.height=height/2;
                book.pages.push_back(std::move(paper));
            }
            wstring title=oneLine(fromUTF8(parts[part].title));
            if(title.empty())title=L"第 "+to_wstring(fallbackEntries.size()+1)+L" 节";
            fallbackEntries.push_back({std::move(title),first,0});
            for(auto k:byPart[part]){
                auto &item=toc[k];
                size_t at=item.target.offset;
                if(item.target.fragment && *item.target.fragment){
                    exr_location loc{};
                    if(exr_document_locate(document.get(),item.target.fragment,&loc,&err)==EXR_OK &&
                       loc.state==EXR_LINK_FOUND)at=loc.offset;
                }
                size_t local=at<bytes ? exr_layout_page_at(layout.get(),at) : 0;
                if(local>=count)local=0;
                entries[k]={oneLine(fromUTF8(item.title)),first+int(local),int(min<size_t>(item.level?item.level-1:0,10))};
            }
        }
        if(pages.empty())return EXR_FORMAT;
        for(auto &c:entries)if(c.page>=0 && !c.title.empty())book.chapters.push_back(std::move(c));
        if(book.chapters.empty())book.chapters=std::move(fallbackEntries);
        return cancelled(source.control)?EXR_CANCELLED:EXR_OK;
    }

    exr_status render(const Key &key,Pixels &out,exr_control ctrl){
        if(key.width<=0 || key.w<=0 || key.h<=0 || key.x<0 || key.y<0 ||
           size_t(key.w)*key.h>32*1024*1024)return EXR_LIMIT;
        auto span=pages.at(key.page);
        if(rendered!=key.page){
            auto status=select(span.chapter,ctrl);
            if(status!=EXR_OK)return status;
            exr_bitmap_free(&surface);surface={};rendered=-1;
            exr_error err{};
            status=exr_render_page_ex(layout.get(),exr_layout_font(layout.get()),span.page,4,&ctrl,&surface,&err);
            if(status!=EXR_OK)return status;
            if(!surface.pixels || surface.channels!=4 || !surface.width || !surface.height)return EXR_FORMAT;
            rendered=key.page;
        }
        // Map pixel centres in page coordinates, including the tile origin.
        out.width=key.w;out.height=key.h;out.bytes.resize(size_t(key.w)*key.h*4);
        double sx=double(surface.width)/key.width,sy=double(surface.height)*width/(double(height)*key.width);
        for(int y=0;y<key.h;++y){
            if(cancelled(ctrl))return EXR_CANCELLED;
            double v=clamp((double(key.y)+y+.5)*sy-.5,0.,double(surface.height-1));
            unsigned iy=unsigned(v);double fy=v-iy;
            auto r0=surface.pixels+size_t(iy)*surface.stride;
            auto r1=iy+1<surface.height?r0+surface.stride:r0;
            auto dst=out.bytes.data()+size_t(y)*key.w*4;
            for(int x=0;x<key.w;++x){
                double u=clamp((double(key.x)+x+.5)*sx-.5,0.,double(surface.width-1));
                unsigned ix=unsigned(u),a=ix*4,b=ix+1<surface.width?a+4:a;
                double fx=u-ix;
                for(unsigned c=0;c<3;++c){
                    double top=r0[a+c]*(1-fx)+r0[b+c]*fx;
                    double bottom=r1[a+c]*(1-fx)+r1[b+c]*fx;
                    dst[2-c]=uchar(top*(1-fy)+bottom*fy+.5);
                }
                dst[3]=255;dst+=4;
            }
        }
        return EXR_OK;
    }

    exr_status extract(int index,PageText &out,exr_control ctrl,bool geometry){
        auto span=pages.at(index);
        if(cancelled(ctrl))return EXR_CANCELLED;
        if(span.end-span.start>16*1024*1024)return EXR_LIMIT;
        auto it=textCache.find(span.chapter);
        if(geometry || it==textCache.end()){
            auto status=select(span.chapter,ctrl);
            if(status!=EXR_OK)return status;
        }
        size_t bytes=0;
        const char *text=nullptr;
        if(it==textCache.end())text=exr_document_text(document.get(),&bytes);
        else {text=it->second.data();bytes=it->second.size();}
        if(span.end>bytes || (bytes && !text))return EXR_FORMAT;
        if(span.start==span.end)return EXR_OK;
        text+=span.start;bytes=span.end-span.start;
        out.plain=fromUTF8(text,bytes);
        if(!geometry)return EXR_OK;
        vector<int> offsets(bytes+1);int units=0;
        for(size_t i=0;i<bytes;++i){
            offsets[i]=units;
            uchar ch=uchar(text[i]);
            if(ch>=240)units+=2;
            else if((ch&192)!=128)++units;
        }
        offsets[bytes]=units;
        if(units!=int(out.plain.size()))return EXR_ENCODING;
        size_t count=0,lineCount=0,glyphCount=0;
        auto list=exr_layout_pages(layout.get(),&count);
        auto lines=exr_layout_lines(layout.get(),&lineCount);
        auto glyphs=exr_layout_glyphs(layout.get(),&glyphCount);
        if(!list || span.page>=count)return EXR_FORMAT;
        auto &p=list[span.page];
        if(p.line_start>lineCount || p.line_count>lineCount-p.line_start)return EXR_FORMAT;
        for(size_t l=p.line_start;l<p.line_start+p.line_count;++l){
            if(cancelled(ctrl))return EXR_CANCELLED;
            auto &line=lines[l];
            if(line.glyph_start>glyphCount || line.glyph_count>glyphCount-line.glyph_start)return EXR_FORMAT;
            for(size_t j=line.glyph_start;j<line.glyph_start+line.glyph_count;++j){
                auto &g=glyphs[j];
                if(g.flags&EXR_GLYPH_HIDDEN)continue;
                size_t begin=g.cluster_end>g.cluster_start?g.cluster_start:g.start;
                size_t end=g.cluster_end>g.cluster_start?g.cluster_end:g.end;
                if(begin<span.start || end>span.end || begin>=end)continue;
                Glyph gl;
                gl.start=offsets[begin-span.start];gl.end=offsets[end-span.start];
                if(gl.end<=gl.start)continue;
                float left=g.x+g.offset_x+min(0.f,g.advance);
                auto r=box(left/2,(g.baseline-g.offset_y-g.size*.85f)/2,
                           max(g.size*.2f,std::abs(g.advance))/2,g.size*.55f);
                gl.area=r;
                gl.points={Point{r.l,r.t},Point{r.r,r.t},Point{r.r,r.b},Point{r.l,r.b}};
                out.glyphs.push_back(gl);
            }
        }
        return EXR_OK;
    }
};
} // namespace desk
