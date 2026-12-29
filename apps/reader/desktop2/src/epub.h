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
    shared_ptr<exr_font> font;
    Owned<exr_publication,exr_publication_free> publication{nullptr,exr_publication_free};
    Owned<exr_document,exr_document_free> document{nullptr,exr_document_free};
    Owned<exr_layout,exr_layout_free> layout{nullptr,exr_layout_free};
    // The pager borrows the document. Use one cached page when retaining all
    // the decoded images of a chapter would exceed the SDK's memory budget.
    Owned<exr_pager,exr_pager_free> pager{nullptr,exr_pager_free};
    std::set<size_t> pagedParts;
    struct Plate { exr_box box; unsigned width, height; };
    struct Span {
        size_t chapter,page,start,end;
        size_t imageResource=SIZE_MAX;
        unsigned image=0;
        vector<unsigned> otherImages{};
    };
    struct TocItem { size_t part,offset; string fragment; wstring title; int depth; };
    vector<Span> pages;
    std::map<std::pair<size_t,string>,int> imageTargets;
    vector<TocItem> tocItems;
    vector<size_t> readingParts;
    std::map<size_t,string> textCache;
    size_t loaded=SIZE_MAX;
    size_t cachedBytes=0;
    exr_bitmap surface{};
    int rendered=-1;
    FlowParams params{};
    string userCss;
    bool originalRTL = false;
    // At each whitespace contraction, store the layout boundary and source byte.
    vector<std::pair<size_t,size_t>> textShifts;
    size_t sourceByte(size_t offset) const;
    exr_status verticalText(exr_document **out, exr_control control);
    float layoutScale=2.f,effH=44.f,effV=36.f;
    static bool cancelled(const exr_control &c){return c.cancelled && c.cancelled(c.context);}
    exr_layout_config makeConfig(exr_control control)const;
    exr_status select(size_t part,exr_control control);
    exr_status pageView(const Span &span,exr_control ctrl,const exr_layout *&view,size_t &local);
    static bool collectPlates(const exr_layout *view,size_t first,vector<Plate> &plates,
                              vector<size_t> &nodePages,bool gallery);
    vector<Span> illustrationPages(const vector<Plate> &plates,exr_control control)const;
    exr_status paginate(Book &book,const FlowParams &nextParams,const shared_ptr<exr_font> &nextFont,
                        exr_control control,bool initial);
    wstring snippetFromText(size_t part,size_t offset)const;
public:
    ~FlowDocument();
    exr_status open(Book &book,const shared_ptr<exr_font> &fallback,const exr_source &source,
                    const vector<uchar> &data,const FlowParams &initial);
    exr_status relayout(Book &book,const shared_ptr<exr_font> &nextFont,const FlowParams &nextParams,
                        TextPos anchor,exr_control ctrl,int &outPage,float &outFrac,
                        vector<FlowBookmark> &bookmarks);
    bool recolor(const FlowParams &nextParams);
    TextPos posForPage(int page,float yFrac=0.f)const;
    int pageForPos(TextPos pos, bool partStart=false)const;
    wstring snippetAt(TextPos pos)const;
    size_t totalTextBytes()const;
    size_t coveredTextBytes()const;
    exr_status render(const Key &key,Pixels &out,exr_control ctrl);
    exr_status extract(int index,PageText &out,exr_control ctrl,bool geometry);
    const FlowParams &currentParams()const{return params;}
};
} // namespace desk
