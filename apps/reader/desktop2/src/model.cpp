// SPDX-License-Identifier: MIT
#include "app.h"
#include <cstring>

namespace desk {
namespace {
constexpr unsigned stateVersion=0x45585004;
constexpr size_t maxRecords=48;
constexpr size_t maxBookmarks=4096;
template<class T>void put(std::ostream &s,const T &v){s.write(reinterpret_cast<const char*>(&v),sizeof(v));}
template<class T>T readValue(std::istream &in){
    T value{};
    if(!in.read(reinterpret_cast<char*>(&value),sizeof(value)))throw std::runtime_error("truncated state");
    return value;
}
}
int Settings::index(const fs::path &path)const{
    for(size_t i=0;i<items.size();i++)
        if(!_wcsicmp(items[i].path.c_str(),path.c_str()))return int(i);
    return -1;
}
void Settings::update(const Record &r){
    if(!remember || r.path.empty())return;
    int existing=index(r.path);
    if(existing>=0)items.erase(items.begin()+existing);
    items.insert(items.begin(),r);
    if(items.size()>maxRecords)items.resize(maxRecords);
}
void Settings::load(){
    std::ifstream stream(base/L"reading.dat",std::ios::binary);
    if(!stream)return;
    try{
        if(readValue<unsigned>(stream)!=stateVersion)return;
        auto flags=readValue<unsigned>(stream);
        unsigned count=readValue<unsigned>(stream);
        if(count>maxRecords)return;
        vector<Record> records;
        for(unsigned i=0;i<count;i++){
            Record r;
            auto n=readValue<unsigned>(stream);
            if(!n || n>131072)return;
            string path(n,0);
            if(!stream.read(path.data(),n) || path.find('\0')!=string::npos)return;
            r.path=fromUTF8(path.data(),n);
            r.pages=readValue<int>(stream);r.page=readValue<int>(stream);
            r.rotation=readValue<int>(stream);r.fraction=readValue<float>(stream);
            r.ratio=readValue<float>(stream);r.pan=readValue<float>(stream);
            r.zoom=Zoom(readValue<int>(stream));
            r.size=readValue<u64>(stream);r.stamp=readValue<u64>(stream);
            unsigned markCount=readValue<unsigned>(stream);
            if(markCount>maxBookmarks || r.pages<1 || r.pages>200000 ||
               r.rotation<0 || r.rotation>3 || r.page<0 || r.page>=r.pages ||
               !std::isfinite(r.fraction) || !std::isfinite(r.ratio) || !std::isfinite(r.pan) ||
               r.zoom<Zoom::Free || r.zoom>Zoom::Width)return;
            r.fraction=clamp(r.fraction,0.f,1.f);r.pan=clamp(r.pan,0.f,1.f);r.ratio=clamp(r.ratio,.1f,8.f);
            for(unsigned k=0;k<markCount;++k){int p=readValue<int>(stream);if(p>=0&&p<r.pages)r.marks.insert(p);}
            if(r.path.is_absolute() && supported(r.path))
                records.push_back(std::move(r));
        }
        dark=flags&1;sidebar=flags&2;remember=flags&4;
        if(remember)items=std::move(records);
    }catch(...){items.clear();}
}
bool Settings::save()const{
    // Replace a complete record set atomically. The PDF itself is never a write target.
    try{
        fs::create_directories(base);
        auto temp=base/(L"reading-"+to_wstring(GetCurrentProcessId())+L".tmp");
        {
            std::ofstream s(temp,std::ios::binary|std::ios::trunc);
            if(!s)return false;
            put(s,stateVersion);put(s,(dark?1u:0u)|(sidebar?2u:0u)|(remember?4u:0u));
            unsigned count=remember?unsigned(items.size()):0u;put(s,count);
            for(unsigned i=0;i<count;++i){
                auto &r=items[i];
                auto path=utf8(r.path.wstring());
                put(s,unsigned(path.size()));s.write(path.data(),path.size());
                put(s,r.pages);put(s,r.page);put(s,r.rotation);put(s,r.fraction);
                put(s,r.ratio);put(s,r.pan);put(s,int(r.zoom));put(s,r.size);put(s,r.stamp);
                put(s,unsigned(r.marks.size()));for(int p:r.marks)put(s,p);
            }
            s.close();
            if(!s){DeleteFileW(temp.c_str());return false;}
        }
        auto dest=base/L"reading.dat";
        if(!MoveFileExW(temp.c_str(),dest.c_str(),MOVEFILE_REPLACE_EXISTING|MOVEFILE_WRITE_THROUGH)){
            DeleteFileW(temp.c_str());return false;
        }
        return true;
    }catch(...){return false;}
}
double Scroll::position(float mouse,float grip,bool horiz)const{
    float start=horiz?rail.l:rail.t;
    float travel=horiz?rail.width()-thumb.width():rail.height()-thumb.height();
    return travel>0 ? limit()*clamp((mouse-start-grip)/travel,0.f,1.f) : 0.;
}
App::App(fs::path folder,bool headless):testing(headless),settings(folder),library(folder),
    guide(applicationRoot()/L"assets"/L"EXReader 阅读指南.pdf"){}
App::~App(){
    libWorker.reset();
    worker.reset();
    if(editFont)DeleteObject(editFont);
    if(editBrush)DeleteObject(editBrush);
}
void App::redraw(){if(hwnd)InvalidateRect(hwnd,nullptr,FALSE);}
void App::queueSave(){
    savePending=true;
    if(hwnd)SetTimer(hwnd,3,620,nullptr);
}
void App::remember(){
    if(!doc || pages.empty())return;
    auto a=anchor(center());
    record.page=current;
    record.fraction=clamp(a.y,0.f,1.f);record.pan=clamp(a.x,0.f,1.f);
    record.pages=doc->total();record.size=doc->bytes;record.stamp=doc->stamp;
    settings.update(record);
    if(library.recordProgress(doc->path,current,doc->total(),settings.remember))queueLibSave();
}
void App::save(){
    if(hwnd)KillTimer(hwnd,3);
    remember();
    if(savePending && !settings.save())notice(L"阅读记录未保存，请检查本地目录的写入权限。",3600);
    savePending=false;
}
void App::forgetImages(){images.clear();}
void App::resetDisplay(){
    forgetImages();tileEdges.clear();texts.clear();matches.clear();inView.clear();jumps.clear();selection={};
    searchEdit={};pageEdit={};passwordEdit={};matches.clear();searching=false;query.clear();
    ++findToken;
    activeMatch=-1;findPending=false;matchScan=0;matchSkipped=0;
    pages.clear();totalHeight=0;widest=0;offsetX=0;offsetY=0;sidebarY=0;
    thumbnailFocus=-1;current=0;panMode=false;tab=Tab::Pages;drag=Drag::None;
    if(hwnd){setEntry(Edit::Search,L"");setEntry(Edit::Password,L"");}
}
void App::open(const fs::path &path,const wstring &password){
    if(busy || path.empty())return;
    std::error_code ec;
    auto full=fs::absolute(path,ec).lexically_normal();
    if(ec || !supported(full)){
        notice(L"请选择支持的文档、电子书或漫画。");return;
    }
    if(doc)save();
    if(tab==Tab::Search)endSearch();
    setPopup(Popup::None);
    busy=true;opening=std::move(full);lastError.clear();infoTip.clear();
    wrongPass=!password.empty();failedCode=EXR_OK;
    generation=worker->open(opening,password);
    redraw();
}
void App::opened(shared_ptr<Book> b){
    resetDisplay();
    doc=std::move(b);busy=false;wrongPass=false;opening.clear();lastError.clear();
    record={};record.path=doc->path;record.pages=doc->total();record.size=doc->bytes;record.stamp=doc->stamp;
    int found=settings.index(doc->path);
    if(found>=0){
        record=settings.items[found];record.pages=doc->total();
        record.page=clamp(record.page,0,doc->total()-1);
        record.marks.erase(record.marks.lower_bound(doc->total()),record.marks.end());
    }
    current=record.page;
    recompute();
    if(found>=0)reflow(center(),{current,record.pan,record.fraction});
    else jump(0,false);
    sideFocus();buildWindowTitle();
    remember();queueSave();
    if(hwnd)DragAcceptFiles(hwnd,TRUE);
    redraw();
}
void App::closeBook(){
    if(!doc && !busy)return;
    save();
    saveLibrary();
    generation=worker->open({});
    resetDisplay();
    doc.reset();busy=false;wrongPass=false;record={};opening.clear();popup=Popup::None;homeY=0;
    clearFocus();
    refreshLibraryView(false);
    recompute();buildWindowTitle();redraw();
}
void App::collect(){
    auto batch=worker->take();
    if(batch.empty())return;
    for(auto &r:batch){
        if(r.generation!=generation)continue;
        switch(r.event){
        case Event::Opened:opened(std::move(r.book));break;
        case Event::Failed:
            busy=false;failedCode=r.code;
            if(r.code==EXR_PASSWORD){reveal=false;setPopup(Popup::Password);}
            else{
                wrongPass=false;
                lastError=messageFor(r.code);
                notice(L"无法打开文件。"+lastError,4600);
            }
            break;
        case Event::Closed:break;
        case Event::Extracted:
            if(!r.text)r.text=make_shared<PageText>();
            texts[r.key.page]={std::move(r.text),frame,r.code};
            if(findPending && activeMatch>=0 && matches[activeMatch].page==r.key.page)focusMatch();
            break;
        case Event::Rendered:{
            if(r.code==EXR_LIMIT && r.smallerEdge>0){
                // Recompute the visible grid before asking the worker for
                // replacements. Offscreen parts aren't scheduled at all.
                tileEdges[r.key.page]=r.smallerEdge;
                break;
            }
            auto bitmap=d.create(r.image);
            auto code=bitmap?r.code:(r.code==EXR_OK?EXR_MEMORY:r.code);
            bool nonwhite=false;
            if(testing && bitmap){
                for(size_t i=0;i+3<r.image.bytes.size();i+=4){
                    if(r.image.bytes[i]<252 || r.image.bytes[i+1]<252 || r.image.bytes[i+2]<252){
                        nonwhite=true;break;
                    }
                }
            }
            images[r.key]={std::move(bitmap),frame,u64(r.image.bytes.size()),code,nonwhite};
            break;
        }
        case Event::Matches:
            if(r.search!=findToken)break;
            matchScan=r.scanned;matchSkipped=r.unreadable;matchCapped=r.capped;searching=!r.complete;
            for(auto &m:r.matches)matches.push_back(std::move(m));
            if(activeMatch<0 && !matches.empty())goMatch(0);
            if(r.code!=EXR_OK)notice(L"部分页面的文字无法读取。");
            break;
        }
    }
    redraw();
}
void App::trim(){
    u64 full=0,small=0,words=0;
    for(auto &[k,v]:images)(k.type==Work::Thumb?small:full)+=v.cost;
    for(auto &[k,v]:texts)if(v.text)words+=v.text->memory();
    constexpr u64 MB=1024*1024;
    while(full>112*MB || small>20*MB || images.size()>192){
        auto victim=images.end();
        for(auto i=images.begin();i!=images.end();++i){
            if(inView.contains(i->first))continue;
            if(images.size()<=192 && (i->first.type==Work::Thumb ? small<=20*MB:full<=112*MB))continue;
            if(victim==images.end() || i->second.stamp<victim->second.stamp)victim=i;
        }
        if(victim==images.end())break;
        (victim->first.type==Work::Thumb?small:full)-=victim->second.cost;
        images.erase(victim);
    }
    while(words>24*MB || texts.size()>36){
        auto victim=texts.end();
        for(auto t=texts.begin();t!=texts.end();++t){
            if(inView.contains(Key{Work::Text,t->first}))continue;
            if(selection.active && (selection.start.page==t->first || selection.end.page==t->first))continue;
            if(victim==texts.end() || t->second.stamp<victim->second.stamp)victim=t;
        }
        if(victim==texts.end())break;
        words-=victim->second.text->memory();texts.erase(victim);
    }
}
void App::schedule(){
    if(!doc || busy || !worker)return;
    vector<Key> list;
    for(auto *group:{&urgent,&render,&thumbs,&prefetch})
        for(auto k:*group)if(std::find(list.begin(),list.end(),k)==list.end() && list.size()<90)list.push_back(k);
    worker->request(std::move(list));
    trim();
}
float App::zoomFor(const Paper &p)const{
    float w=p.w(record.rotation),h=p.h(record.rotation);
    float available=max(80.f,viewport.width()-54.f);
    float factor=record.zoom==Zoom::Free?record.ratio*96.f/72.f:available/max(w,.01f);
    if(record.zoom==Zoom::Page)factor=min(factor,(viewport.height()-46)/max(h,.01f));
    return clamp(factor,.00001f,10000.f);
}
float App::actualRatio()const{return pages.empty()?1:pages[current].scale*.75f;}
void App::recompute(){
    visibleSidebar=doc && (settings.sidebar || tab==Tab::Search) && W>=700;
    sidebarW=visibleSidebar ? (tab==Tab::Search ? clamp(W*.255f,246.f,342.f) :
                             clamp(W*.184f,206.f,270.f)) : 0;
    viewport={sidebarW,56,W,max(100.f,H-30)};
    if(!doc)return;
    pages.clear();pages.reserve(doc->pages.size());
    totalHeight=0;widest=0;
    for(auto &p:doc->pages){
        auto scale=zoomFor(p);
        float w=p.w(record.rotation)*scale,h=p.h(record.rotation)*scale;
        if(pages.empty())totalHeight=max(22.f,(viewport.height()-h)/2);
        pages.push_back({totalHeight,w,h,scale});
        widest=max(widest,w);
        totalHeight+=h+25;
    }
    totalHeight+=max(0.f,(viewport.height()-pages.back().h)/2-25);
    widest+=54;
    sidebarHeight=tab==Tab::Pages?doc->total()*193.f+12:
        tab==Tab::Outline?doc->chapters.size()*40.f+14:
        tab==Tab::Marks?record.marks.size()*52.f+14:matches.size()*65.f+8;
}
ViewAnchor App::anchor(Point p)const{
    if(!doc || pages.empty())return {};
    int index=pageAt(offsetY+p.y-viewport.t);
    auto r=paperRect(index);
    return {index,clamp((p.x-r.l)/max(.001f,r.width()),0.f,1.f),clamp((p.y-r.t)/max(.001f,r.height()),0.f,1.f)};
}
void App::reflow(Point at,ViewAnchor a){
    recompute();
    if(!doc || a.page<0 || a.page>=doc->total())return;
    auto &p=pages[a.page];
    float centerX=viewport.l+max(viewport.width(),widest)/2;
    setOffsets(p.top+a.y*p.h-(at.y-viewport.t),centerX+(a.x-.5f)*p.w-at.x,true);
}
void App::reflow(){
    auto a=anchor(center());
    recompute();
    reflow(center(),a);
}
void App::zoom(Zoom mode,float ratio,Point at){
    if(!doc)return;
    auto a=anchor(at);
    if(a.page<0)return;
    record.zoom=mode;
    record.ratio=clamp(ratio,.1f,8.f);
    if(mode==Zoom::Page){a.x=.5f;a.y=.5f;at=center();}
    if(mode==Zoom::Width)a.x=.5f;
    reflow(at,a);redraw();
}
void App::zoomBy(int dir,Point at){
    if(!doc)return;
    const float stops[]={.10f,.125f,.16f,.20f,.25f,.33f,.4f,.5f,.6f,.67f,.75f,.85f,.9f,1,
                         1.1f,1.25f,1.5f,1.75f,2,2.5f,3,4,5,6,8};
    float old=actualRatio();
    float value=dir>0?8.f:.1f;
    if(dir>0){for(float v:stops)if(v>old+.006f){value=v;break;}}
    else{for(float v:stops)if(v<old-.006f)value=v;}
    zoom(Zoom::Free,value,at);
}
void App::rotate(){
    if(!doc)return;
    auto a=anchor(center());
    record.rotation=(record.rotation+1)%4;
    reflow(center(),{current,1-a.y,a.x});
    if(record.zoom==Zoom::Page)jump(a.page,false);
    else redraw();
}
int App::pageAt(double y)const{
    if(pages.empty())return 0;
    auto it=std::upper_bound(pages.begin(),pages.end(),y+12.5,[](double value,const LayoutPage &p){return value<p.top;});
    return it==pages.begin()?0:int(it-pages.begin()-1);
}
int App::visibleFirst()const{return max(0,pageAt(offsetY)-1);}
Rect App::paperRect(int page)const{
    auto &p=pages[page];
    float x=viewport.l+(max(viewport.width(),widest)-p.w)/2-offsetX;
    // Snap the origin, viewport and raster to the same physical pixel grid.
    // The SDK rounds the scaled page up, so preserve that last partial row.
    auto &paper=doc->pages[page];
    double px=ceil(min(10000000.,paper.width*p.scale*dpi));
    double py=ceil(min(10000000.,paper.height*(px/paper.width)));
    if(record.rotation&1)std::swap(px,py);
    float y=viewport.t+float(p.top-offsetY);
    return box(roundf(x*dpi)/dpi,roundf(y*dpi)/dpi,float(px)/dpi,float(py)/dpi);
}
Point App::paperPoint(int i,Point point)const{
    auto &p=pages[i];
    auto r=paperRect(i);
    return doc->pages[i].inverse({(point.x-r.l)/p.scale,(point.y-r.t)/p.scale},record.rotation);
}
Point App::screenPoint(int i,Point native)const{
    auto &p=pages[i];
    auto r=paperRect(i);
    auto q=doc->pages[i].rotate(native,record.rotation);
    return {r.l+p.scale*q.x,r.t+p.scale*q.y};
}
void App::setOffsets(double y,float x,bool focusSide){
    if(!doc || pages.empty())return;
    offsetY=clamp(y,0.,max(0.,totalHeight-viewport.height()));
    offsetX=clamp(x,0.f,max(0.f,widest-viewport.width()));
    int old=current;current=pageAt(offsetY+viewport.height()*.5);
    if(current!=old || focusSide){sideFocus();buildWindowTitle();}
    queueSave();redraw();
}
void App::jump(int page,bool keep){
    if(!doc || page<0 || page>=doc->total())return;
    if(keep && page!=current){
        jumps.push_back({offsetY,offsetX,current});
        if(jumps.size()>80)jumps.erase(jumps.begin());
    }
    auto &p=pages[page];
    setOffsets(p.top-max(22.f,(viewport.height()-p.h)*.5f),max(0.f,(widest-viewport.width())*.5f),true);
}
void App::restoreJump(){
    if(!doc || jumps.empty())return;
    auto saved=jumps.back();jumps.pop_back();
    if(pageAt(saved.y+viewport.height()*.5)==saved.page)setOffsets(saved.y,saved.x,true);
    else jump(saved.page,false);
}
void App::sideFocus(){
    if(!doc || !visibleSidebar)return;
    float top=0,bottom=0;
    switch(tab){
        case Tab::Pages:top=current*193.f+5;bottom=top+187;break;
        case Tab::Marks:{
            auto it=record.marks.find(current);if(it==record.marks.end())return;
            top=float(std::distance(record.marks.begin(),it))*52+6;bottom=top+52;break;
        }
        case Tab::Outline:{
            int chosen=-1;
            for(size_t i=0;i<doc->chapters.size();i++)if(doc->chapters[i].page>=0 && doc->chapters[i].page<=current)chosen=int(i);
            if(chosen<0)return;
            top=chosen*40.f+7;bottom=top+40;break;
        }
        case Tab::Search:
            if(activeMatch<0)return;
            top=activeMatch*65.f;bottom=top+65;break;
    }
    float avail=tab==Tab::Search?viewport.height()-111:viewport.height()-55;
    if(top<sidebarY)sidebarY=max(0.f,top-5);
    if(bottom>sidebarY+avail)sidebarY=max(0.f,bottom-avail+6);
}
void App::adjustSide(double amount){
    sidebarY=clamp(sidebarY+amount,0.,max(0.,double(sidebarHeight-sideBody.height())));
    redraw();
}
void App::toggleSide(bool force){
    if(!doc)return;
    if(tab==Tab::Search && !force){endSearch();return;}
    settings.sidebar=force||!settings.sidebar;
    reflow();sideFocus();queueSave();redraw();
}
void App::chooseTab(Tab next){
    if(!doc)return;
    if(tab==Tab::Search)endSearch();
    tab=next;sidebarY=0;toggleSide(true);
}
void App::bookmark(int n){
    if(!doc || n<0 || n>=doc->total())return;
    if(record.marks.erase(n))notice(L"已移除第 "+to_wstring(n+1)+L" 页的书签");
    else if(record.marks.size()<maxBookmarks){
        record.marks.insert(n);
        notice((settings.remember?L"已添加书签":L"临时书签 · 已关闭阅读记录")+wstring(L" · 第 ")+to_wstring(n+1)+L" 页");
    }else notice(L"本书的书签数量已到上限");
    queueSave();redraw();
}
void App::beginSearch(){
    if(!doc)return;
    if(tab!=Tab::Search){
        sidebarWasOpen=settings.sidebar;
        priorTab=tab;tab=Tab::Search;sidebarY=0;
        reflow();sideFocus();
    }
    requestEdit(Edit::Search);
    redraw();
}
void App::find(const wstring &needle){
    query=oneLine(needle,180);
    ++findToken;
    matches.clear();activeMatch=-1;matchScan=0;matchSkipped=0;
    matchCapped=false;findPending=false;searching=!query.empty();sidebarY=0;
    worker->search(query,findToken);
    redraw();
}
void App::endSearch(){
    if(tab!=Tab::Search)return;
    if(hwnd)KillTimer(hwnd,4);
    clearFocus();setEntry(Edit::Search,L"");find({});
    tab=priorTab;sidebarY=0;settings.sidebar=sidebarWasOpen;reflow();sideFocus();redraw();
}
void App::goMatch(int index,bool move){
    int n=int(matches.size());if(!n || !doc)return;
    activeMatch=((index%n)+n)%n;
    auto &m=matches[activeMatch];
    if(move && m.page!=current)jump(m.page,false);
    findPending=true;
    focusMatch();sideFocus();redraw();
}
void App::focusMatch(){
    if(activeMatch<0 || activeMatch>=int(matches.size()) || !doc)return;
    auto &m=matches[activeMatch];
    auto i=texts.find(m.page);if(i==texts.end())return;
    findPending=false;
    for(auto &g:i->second.text->glyphs)if(m.overlaps(g)){
        auto p=screenPoint(m.page,{g.area.cx(),g.area.cy()});
        double y=offsetY;
        float x=offsetX;
        if(p.y<viewport.t+38 || p.y>viewport.b-38)y+=p.y-viewport.cy();
        if(p.x<viewport.l+35 || p.x>viewport.r-35)x+=p.x-viewport.cx();
        setOffsets(y,x,true);break;
    }
}
void App::clearSelection(){selection={};redraw();}
std::optional<Range> App::selected(int page)const{
    if(!selection.active || !selection.start.valid() || !selection.end.valid())return {};
    auto a=selection.start,b=selection.end;if(b<a)std::swap(a,b);
    if(page<a.page || page>b.page)return {};
    auto it=texts.find(page);
    if(it==texts.end() || !it->second.text || it->second.text->glyphs.empty())return {};
    auto &t=*it->second.text;
    if((page==a.page && a.idx>=int(t.glyphs.size())) || (page==b.page && b.idx>=int(t.glyphs.size())))return {};
    return Range{page==a.page?t.glyphs[a.idx].start:0,page==b.page?t.glyphs[b.idx].end:int(t.plain.size())};
}
Caret App::hitText(Point p,bool precise)const{
    if(!doc || !viewport.has(p))return {};
    int i=pageAt(offsetY+p.y-viewport.t);
    if(precise && !paperRect(i).has(p))return {};
    auto t=texts.find(i);
    if(t==texts.end() || !t->second.text)return {};
    return {i,t->second.text->nearest(paperPoint(i,p),precise)};
}
const Link *App::hitLink(Point point)const{
    if(!doc || !viewport.has(point))return nullptr;
    int i=pageAt(offsetY+point.y-viewport.t);
    auto t=texts.find(i);if(t==texts.end() || !t->second.text)return nullptr;
    auto p=paperPoint(i,point);
    for(auto &link:t->second.text->links)if(link.area.has(p))return &link;
    return nullptr;
}
wstring App::copiedText()const{
    if(!doc || !doc->canCopy || !selection.active)return {};
    int first=min(selection.start.page,selection.end.page),last=max(selection.start.page,selection.end.page);
    wstring result;
    for(int p=first;p<=last;++p){
        if(!texts.contains(p))return {};
        auto range=selected(p);if(!range || range->end<=range->start)continue;
        auto &s=texts.at(p).text->plain;
        if(!result.empty())result+=L"\r\n";
        result+=s.substr(range->start,range->end-range->start);
    }
    std::replace(result.begin(),result.end(),L'\0',L'\ufffd');
    return result;
}
bool App::chooseWord(Point point){
    auto c=hitText(point,true);if(!c.valid())return false;
    auto &t=*texts.at(c.page).text;
    Range range=t.word(c.idx);
    auto first=c, last=c;
    while(first.idx>0 && range.overlaps(t.glyphs[first.idx-1]))--first.idx;
    while(last.idx+1<int(t.glyphs.size()) && range.overlaps(t.glyphs[last.idx+1]))++last.idx;
    selection={first,last,true};redraw();return true;
}
void App::selectAll(){
    if(!doc)return;
    auto it=texts.find(current);
    if(it==texts.end() || it->second.text->glyphs.empty()){notice(L"当前页面没有可选择的文字。");return;}
    selection={{current,0},{current,int(it->second.text->glyphs.size())-1},true};
    redraw();
}
} // namespace desk
