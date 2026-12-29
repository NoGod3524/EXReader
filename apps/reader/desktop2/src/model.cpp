// SPDX-License-Identifier: MIT
#include "app.h"
#include <cstring>

namespace desk {
namespace {
constexpr unsigned stateVersion=0x45585004;
constexpr unsigned typoVersion=0x45585401;
constexpr unsigned fixedLayoutVersion=0x45584301;
constexpr unsigned bookViewVersion=0x45585601;
// Optional trailer of typography.dat and fixed_layout.dat: keys keep full-width characters.
constexpr unsigned exactKeysMark=0x45584B01;
constexpr unsigned imagePositionsMark=0x45584901;
constexpr size_t maxRecords=48;
constexpr size_t maxFlowEntries=256;
constexpr size_t maxFixedPrefEntries=256;
constexpr size_t maxBookViews=256;
constexpr size_t maxCropCache=512;
constexpr size_t maxBookmarks=4096;
template<class T>void put(std::ostream &s,const T &v){s.write(reinterpret_cast<const char*>(&v),sizeof(v));}
template<class T>T readValue(std::istream &in){
    T value{};
    if(!in.read(reinterpret_cast<char*>(&value),sizeof(value)))throw std::runtime_error("truncated state");
    return value;
}
void writeString(std::ostream &s,const wstring &w){
    auto u=utf8(w);
    put(s,unsigned(u.size()));
    if(!u.empty())s.write(u.data(),u.size());
}
wstring readString(std::istream &in,size_t maxLen=131072){
    auto n=readValue<unsigned>(in);
    if(n>maxLen)throw std::runtime_error("string too long");
    if(!n)return {};
    string buf(n,0);
    if(!in.read(buf.data(),n) || buf.find('\0')!=string::npos)throw std::runtime_error("bad string");
    return fromUTF8(buf.data(),n);
}
void writeFlowStyle(std::ostream &s,const FlowStyle &fs){
    put(s,fs.cjkFont);put(s,fs.latinFont);
    put(s,fs.fontSize);put(s,fs.lineHeight);put(s,fs.paraSpacing);
    put(s,fs.marginH);put(s,fs.marginV);put(s,fs.indent);
    put(s,int(fs.theme));put(s,fs.customBg);put(s,fs.customInk);
    unsigned flags=(fs.publisherCss?1u:0u)|(fs.embeddedFonts?2u:0u)|(fs.verticalRL?4u:0u);
    put(s,flags);put(s,int(fs.align));put(s,int(fs.mode));
}
FlowStyle readFlowStyle(std::istream &in){
    FlowStyle fs;
    fs.cjkFont=readValue<int>(in);fs.latinFont=readValue<int>(in);
    fs.fontSize=readValue<float>(in);fs.lineHeight=readValue<float>(in);fs.paraSpacing=readValue<float>(in);
    fs.marginH=readValue<float>(in);fs.marginV=readValue<float>(in);fs.indent=readValue<int>(in);
    fs.theme=ReaderTheme(readValue<int>(in));fs.customBg=readValue<unsigned>(in);fs.customInk=readValue<unsigned>(in);
    unsigned flags=readValue<unsigned>(in);
    fs.publisherCss=(flags&1u)!=0;fs.embeddedFonts=(flags&2u)!=0;fs.verticalRL=(flags&4u)!=0;
    fs.align=TextAlignMode(readValue<int>(in));fs.mode=FlowMode(readValue<int>(in));
    fs.normalize();
    return fs;
}
unsigned readMarker(std::istream &in){
    unsigned mark=0;
    return in.read(reinterpret_cast<char*>(&mark),sizeof(mark))?mark:0;
}
bool hasExactKeys(std::istream &in){return readMarker(in)==exactKeysMark;}
// Optional ordinals follow the existing positions and bookmarks in saved order.
// Check the whole payload before applying it, so a torn trailer loses no history.
void restoreImagePositions(std::istream &in,std::map<wstring,FlowBookState> &states){
    size_t count=0;
    for(const auto &[key,state]:states)count+=1+state.marks.size();
    if(!count || readMarker(in)!=count)return;
    vector<unsigned> images(count);
    if(!in.read(reinterpret_cast<char*>(images.data()),std::streamsize(count*sizeof(unsigned))))return;
    if(std::any_of(images.begin(),images.end(),[](unsigned n){return n>maxFlowPages;}))return;
    size_t i=0;
    auto apply=[&](TextPos &pos){
        if(pos.valid())pos.image=images[i];
        ++i;
    };
    for(auto &[key,state]:states){
        apply(state.pos);
        for(auto &mark:state.marks)apply(mark.pos);
    }
}
template<class T>void renameKey(std::map<wstring,T> &states,const wstring &from,const wstring &to){
    if(states.contains(to))return;
    auto node=states.extract(from);
    if(node.empty())return;
    node.key()=to;
    states.insert(std::move(node));
}
}
wstring Settings::flowKey(const fs::path &path)const{
    return pathKey(path.wstring());
}
void Settings::restorePathKeys(const vector<fs::path> &libraryPaths){
    if(!legacyFlowKeys && !legacyFixedKeys)return;
    std::map<wstring,wstring> known; // folded key -> real key, empty when several books share it
    auto add=[&](const fs::path &path){
        const auto key=flowKey(path);
        auto [it,fresh]=known.try_emplace(folded(key),key);
        if(!fresh && it->second!=key)it->second.clear();
    };
    for(const auto &r:items)add(r.path);
    for(const auto &p:libraryPaths)add(p);
    for(const auto &[old,key]:known){
        if(key.empty() || key==old || (!flowStates.contains(old) && !fixedPrefs.contains(old)))continue;
        // A file at the old spelling may be the real owner, so leave its state alone.
        if(!confirmedAbsent(old))continue;
        if(legacyFlowKeys)renameKey(flowStates,old,key);
        if(legacyFixedKeys)renameKey(fixedPrefs,old,key);
    }
    legacyFlowKeys=legacyFixedKeys=false;
}
FlowStyle Settings::styleFor(const fs::path &path)const{
    if(!path.empty()){
        auto it=flowStates.find(flowKey(path));
        if(it!=flowStates.end() && it->second.hasStyle){
            FlowStyle s=it->second.style;
            s.perBook=true;
            s.normalize();
            return s;
        }
    }
    FlowStyle g=globalFlow;
    g.perBook=false;
    g.normalize();
    return g;
}
void Settings::setStyleFor(const fs::path &path,const FlowStyle &s,bool perBook){
    FlowStyle clean=s;clean.normalize();clean.perBook=perBook;
    if(perBook && !path.empty()){
        auto &st=flowStates[flowKey(path)];
        st.hasStyle=true;st.style=clean;
    }else{
        clean.perBook=false;
        globalFlow=clean;
        if(!path.empty()){
            auto it=flowStates.find(flowKey(path));
            if(it!=flowStates.end())it->second.hasStyle=false;
        }
    }
}
void Settings::resetStyleFor(const fs::path &path,bool perBook){
    if(perBook && !path.empty()){
        auto it=flowStates.find(flowKey(path));
        if(it!=flowStates.end())it->second.hasStyle=false;
    }else{
        globalFlow=FlowStyle{};
        globalFlow.perBook=false;
    }
}
FlowBookState *Settings::findFlowState(const fs::path &path){
    if(path.empty())return nullptr;
    auto it=flowStates.find(flowKey(path));
    return it==flowStates.end()?nullptr:&it->second;
}
const FlowBookState *Settings::findFlowState(const fs::path &path)const{
    if(path.empty())return nullptr;
    auto it=flowStates.find(flowKey(path));
    return it==flowStates.end()?nullptr:&it->second;
}
void Settings::setFlowPos(const fs::path &path,TextPos pos){
    if(!remember || path.empty() || !pos.valid())return;
    flowStates[flowKey(path)].pos=pos;
    if(flowStates.size()>maxFlowEntries){
        for(auto it=flowStates.begin();it!=flowStates.end() && flowStates.size()>maxFlowEntries;){
            if(!it->second.hasStyle && it->second.marks.empty() && it->first!=flowKey(path))it=flowStates.erase(it);
            else ++it;
        }
    }
}
void Settings::setFlowMarks(const fs::path &path,const vector<FlowBookmark> &marks){
    if(!remember || path.empty())return;
    flowStates[flowKey(path)].marks=marks;
}
void Settings::eraseFlowHistory(const fs::path &path){
    if(path.empty())return;
    bookViews.erase(flowKey(path));
    auto it=flowStates.find(flowKey(path));
    if(it==flowStates.end())return;
    it->second.pos={};it->second.marks.clear();
    if(!it->second.hasStyle)flowStates.erase(it);
}
void Settings::clearAllFlowHistory(){
    bookViews.clear();
    for(auto it=flowStates.begin();it!=flowStates.end();){
        it->second.pos={};it->second.marks.clear();
        if(!it->second.hasStyle)it=flowStates.erase(it);
        else ++it;
    }
}
void Settings::loadTypography(){
    globalFlow={};flowStates.clear();legacyFlowKeys=false;
    std::ifstream in(base/L"typography.dat",std::ios::binary);
    if(!in)return;
    try{
        if(readValue<unsigned>(in)!=typoVersion)return;
        globalFlow=readFlowStyle(in);globalFlow.perBook=false;
        unsigned count=readValue<unsigned>(in);
        if(count>maxFlowEntries)return;
        std::map<wstring,FlowBookState> loaded;
        for(unsigned i=0;i<count;++i){
            wstring key=readString(in);
            FlowBookState st;
            st.hasStyle=readValue<unsigned>(in)!=0;
            if(st.hasStyle){st.style=readFlowStyle(in);st.style.perBook=true;}
            st.pos.part=readValue<int>(in);
            st.pos.offset=size_t(readValue<u64>(in));
            if(st.pos.part<-1 || st.pos.part>100000)st.pos={};
            unsigned mCount=readValue<unsigned>(in);
            if(mCount>maxBookmarks)return;
            for(unsigned k=0;k<mCount;++k){
                FlowBookmark bm;
                bm.pos.part=readValue<int>(in);
                bm.pos.offset=size_t(readValue<u64>(in));
                bm.label=readString(in,512);
                if(bm.pos.valid() && bm.pos.part<=100000)st.marks.push_back(std::move(bm));
            }
            if(!remember){st.pos={};st.marks.clear();}
            if(!key.empty() && (st.hasStyle || st.pos.valid() || !st.marks.empty()))
                loaded.emplace(std::move(key),std::move(st));
        }
        flowStates=std::move(loaded);
        unsigned trailer=readMarker(in);
        legacyFlowKeys=trailer!=exactKeysMark;
        if(!legacyFlowKeys)trailer=readMarker(in);
        if(remember && trailer==imagePositionsMark)restoreImagePositions(in,flowStates);
    }catch(...){flowStates.clear();}
}
bool Settings::saveTypography()const{
    try{
        fs::create_directories(base);
        auto temp=base/(L"typography-"+to_wstring(GetCurrentProcessId())+L".tmp");
        {
            std::ofstream s(temp,std::ios::binary|std::ios::trunc);
            if(!s)return false;
            put(s,typoVersion);
            writeFlowStyle(s,globalFlow);
            vector<std::pair<const wstring*,const FlowBookState*>> out;
            for(const auto &[k,st]:flowStates){
                bool keepPos=remember && st.pos.valid();
                bool keepMarks=remember && !st.marks.empty();
                if(st.hasStyle || keepPos || keepMarks)out.emplace_back(&k,&st);
                if(out.size()>=maxFlowEntries)break;
            }
            put(s,unsigned(out.size()));
            vector<unsigned> images;
            for(const auto &[k,st]:out){
                writeString(s,*k);
                put(s,st->hasStyle?1u:0u);
                if(st->hasStyle)writeFlowStyle(s,st->style);
                if(remember && st->pos.valid()){put(s,st->pos.part);put(s,u64(st->pos.offset));}
                else{put(s,-1);put(s,u64(0));}
                if(remember){
                    images.push_back(st->pos.valid()?st->pos.image:0);
                    unsigned mc=unsigned(min<size_t>(st->marks.size(),maxBookmarks));
                    put(s,mc);
                    for(unsigned j=0;j<mc;++j){
                        put(s,st->marks[j].pos.part);
                        put(s,u64(st->marks[j].pos.offset));
                        writeString(s,st->marks[j].label);
                        images.push_back(st->marks[j].pos.image);
                    }
                }else put(s,0u);
            }
            if(!legacyFlowKeys)put(s,exactKeysMark);
            if(std::any_of(images.begin(),images.end(),[](unsigned n){return n!=0;})){
                put(s,imagePositionsMark);
                put(s,unsigned(images.size()));
                s.write(reinterpret_cast<const char*>(images.data()),std::streamsize(images.size()*sizeof(unsigned)));
            }
            s.close();
            if(!s){DeleteFileW(temp.c_str());return false;}
        }
        auto dest=base/L"typography.dat";
        if(!MoveFileExW(temp.c_str(),dest.c_str(),MOVEFILE_REPLACE_EXISTING|MOVEFILE_WRITE_THROUGH)){
            DeleteFileW(temp.c_str());return false;
        }
        return true;
    }catch(...){return false;}
}
FixedPrefs Settings::fixedPrefsFor(const fs::path &path,exr_format kind)const{
    if(!path.empty()){
        auto it=fixedPrefs.find(flowKey(path));
        if(it!=fixedPrefs.end()){
            FixedPrefs p=it->second;
            p.normalize();
            return p;
        }
    }
    FixedPrefs def;
    def.mode=(kind==EXR_CBZ)?PageMode::Single:PageMode::Continuous;
    def.dir=ReadDir::LTR;
    def.coverAlone=true;
    def.autoCrop=false;
    def.showOriginal=false;
    def.cropSafety=0.015f;
    return def;
}
void Settings::setFixedPrefsFor(const fs::path &path,const FixedPrefs &p){
    if(path.empty())return;
    FixedPrefs clean=p;clean.normalize();
    fixedPrefs[flowKey(path)]=clean;
    while(fixedPrefs.size()>maxFixedPrefEntries)fixedPrefs.erase(fixedPrefs.begin());
}
void Settings::resetFixedPrefsFor(const fs::path &path){
    if(path.empty())return;
    fixedPrefs.erase(flowKey(path));
}
void Settings::loadFixedPrefs(){
    fixedPrefs.clear();legacyFixedKeys=false;
    std::ifstream in(base/L"fixed_layout.dat",std::ios::binary);
    if(!in)return;
    try{
        if(readValue<unsigned>(in)!=fixedLayoutVersion)return;
        unsigned count=readValue<unsigned>(in);
        if(count>maxFixedPrefEntries)return;
        std::map<wstring,FixedPrefs> loaded;
        for(unsigned i=0;i<count;++i){
            wstring key=readString(in);
            FixedPrefs p;
            p.mode=PageMode(readValue<int>(in));
            p.dir=ReadDir(readValue<int>(in));
            unsigned flags=readValue<unsigned>(in);
            p.coverAlone=(flags&1u)!=0;
            p.autoCrop=(flags&2u)!=0;
            p.showOriginal=(flags&4u)!=0;
            p.cropSafety=readValue<float>(in);
            p.normalize();
            if(!key.empty())loaded.emplace(std::move(key),p);
        }
        fixedPrefs=std::move(loaded);
        legacyFixedKeys=!hasExactKeys(in);
    }catch(...){fixedPrefs.clear();}
}
bool Settings::saveFixedPrefs()const{
    try{
        fs::create_directories(base);
        auto temp=base/(L"fixed_layout-"+to_wstring(GetCurrentProcessId())+L".tmp");
        {
            std::ofstream s(temp,std::ios::binary|std::ios::trunc);
            if(!s)return false;
            put(s,fixedLayoutVersion);
            unsigned count=unsigned(min<size_t>(fixedPrefs.size(),maxFixedPrefEntries));
            put(s,count);
            unsigned written=0;
            for(const auto &[k,p]:fixedPrefs){
                if(written++>=count)break;
                writeString(s,k);
                put(s,int(p.mode));
                put(s,int(p.dir));
                unsigned flags=(p.coverAlone?1u:0u)|(p.autoCrop?2u:0u)|(p.showOriginal?4u:0u);
                put(s,flags);
                put(s,p.cropSafety);
            }
            if(!legacyFixedKeys)put(s,exactKeysMark);
            s.close();
            if(!s){DeleteFileW(temp.c_str());return false;}
        }
        auto dest=base/L"fixed_layout.dat";
        if(!MoveFileExW(temp.c_str(),dest.c_str(),MOVEFILE_REPLACE_EXISTING|MOVEFILE_WRITE_THROUGH)){
            DeleteFileW(temp.c_str());return false;
        }
        return true;
    }catch(...){return false;}
}
void BookView::normalize(){
    if(mode<ReadMode::Standard || mode>ReadMode::Comic)mode=ReadMode::Standard;
    flow=clamp(flow,-1,1);novelFlow=clamp(novelFlow,-1,1);page=clamp(page,-1,3);
    if(across!=PageMode::Dual)across=PageMode::Single;
    if(down!=PageMode::Webtoon)down=PageMode::Continuous;
    if(zoom<Zoom::Free || zoom>Zoom::Width)zoom=Zoom::Page;
    ratio=std::isfinite(ratio)?clamp(ratio,.1f,8.f):1.f;
}
BookView Settings::bookViewFor(const fs::path &path)const{
    if(!remember || path.empty())return {};
    auto it=bookViews.find(flowKey(path));
    return it==bookViews.end()?BookView{}:it->second;
}
void Settings::setBookView(const fs::path &path,const BookView &view){
    if(!remember || path.empty())return;
    const auto key=flowKey(path);
    if(view.empty()){bookViews.erase(key);return;}
    bookViews[key]=view;
    for(auto it=bookViews.begin();it!=bookViews.end() && bookViews.size()>maxBookViews;){
        if(it->first==key)++it;
        else it=bookViews.erase(it);
    }
}
void Settings::loadBookViews(){
    bookViews.clear();
    if(!remember)return;
    std::ifstream in(base/L"book_view.dat",std::ios::binary);
    if(!in)return;
    try{
        if(readValue<unsigned>(in)!=bookViewVersion)return;
        unsigned count=readValue<unsigned>(in);
        if(count>maxBookViews)return;
        std::map<wstring,BookView> loaded;
        for(unsigned i=0;i<count;++i){
            wstring key=readString(in);
            BookView v;
            v.mode=ReadMode(readValue<int>(in));
            v.flow=readValue<int>(in);v.novelFlow=readValue<int>(in);v.page=readValue<int>(in);
            unsigned flags=readValue<unsigned>(in);
            v.picked=(flags&1u)!=0;v.ownNovel=(flags&2u)!=0;
            if(v.ownNovel)v.novel=readFlowStyle(in);
            v.across=PageMode(readValue<int>(in));v.down=PageMode(readValue<int>(in));
            v.zoom=Zoom(readValue<int>(in));v.ratio=readValue<float>(in);
            v.normalize();
            if(!key.empty() && !v.empty())loaded.emplace(std::move(key),v);
        }
        bookViews=std::move(loaded);
    }catch(...){bookViews.clear();}
}
bool Settings::saveBookViews()const{
    try{
        const auto dest=base/L"book_view.dat";
        std::error_code ec;
        const bool keep=remember && !bookViews.empty();
        if(!keep && !fs::exists(dest,ec) && !ec)return true;
        fs::create_directories(base);
        auto temp=base/(L"book_view-"+to_wstring(GetCurrentProcessId())+L".tmp");
        {
            std::ofstream s(temp,std::ios::binary|std::ios::trunc);
            if(!s)return false;
            put(s,bookViewVersion);
            put(s,keep?unsigned(bookViews.size()):0u);
            if(keep)for(const auto &[k,v]:bookViews){
                writeString(s,k);
                put(s,int(v.mode));put(s,v.flow);put(s,v.novelFlow);put(s,v.page);
                put(s,(v.picked?1u:0u)|(v.ownNovel?2u:0u));
                if(v.ownNovel)writeFlowStyle(s,v.novel);
                put(s,int(v.across));put(s,int(v.down));put(s,int(v.zoom));put(s,v.ratio);
            }
            s.close();
            if(!s){DeleteFileW(temp.c_str());return false;}
        }
        if(!MoveFileExW(temp.c_str(),dest.c_str(),MOVEFILE_REPLACE_EXISTING|MOVEFILE_WRITE_THROUGH)){
            DeleteFileW(temp.c_str());return false;
        }
        return true;
    }catch(...){return false;}
}
int Settings::index(const fs::path &path)const{
    for(size_t i=0;i<items.size();i++)
        if(CompareStringOrdinal(items[i].path.c_str(),-1,path.c_str(),-1,TRUE)==CSTR_EQUAL)return int(i);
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
    auto loadHistory=[&](){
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
                if(isFullFilePath(r.path) && supported(r.path))
                    records.push_back(std::move(r));
            }
            // Optional bitmap after legacy records. Only explicit image-ZIP opens set it.
            u64 zipMask=0;
            if(stream.read(reinterpret_cast<char*>(&zipMask),sizeof(zipMask)))
                for(size_t i=0;i<records.size() && i<64;++i)
                    records[i].comicZip=(zipMask&(1ull<<i)) && folded(records[i].path.extension().wstring())==L".zip";
            dark=(flags&1u)!=0;sidebar=(flags&2u)!=0;
            const bool savedRemember=(flags&4u)!=0;
            // EXReader 1.1.1 used this same stateVersion but only stored the
            // appearance bits. 2.0 always writes zero records when history is
            // disabled, so a legacy file with records must remain readable.
            const bool legacyHistory=!savedRemember && count>0;
            remember=savedRemember || legacyHistory;
            if(remember)items=std::move(records);
        }catch(...){items.clear();}
    };
    loadHistory();
    loadTypography();
    loadFixedPrefs();
    loadBookViews();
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
            u64 zipMask=0;
            for(unsigned i=0;i<count && i<64;++i)if(items[i].comicZip)zipMask|=1ull<<i;
            if(zipMask)put(s,zipMask);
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
App::App(fs::path folder,bool headless):testing(headless),settings(folder),library(folder),notes(folder),stats(folder),sync(folder),
    enhanceStore(folder),translateStore(folder),speechStore(folder),stateDir(folder),tracker(stats),
    guide(applicationRoot()/L"assets"/L"EXReader 阅读指南.pdf"),
    assetsFontsDir(applicationRoot()/L"assets"/L"fonts"){
    wchar_t winDir[MAX_PATH+1]{};
    if(GetWindowsDirectoryW(winDir,MAX_PATH))sysFontsDir=fs::path(winDir)/L"Fonts";
}
App::~App(){
    stopSpeech(true);
    cancelTranslation(true);
    speechEngine.reset();
    translateWorker.reset();
    if(!translateSessionKey.empty()){SecureZeroMemory(translateSessionKey.data(),translateSessionKey.size());translateSessionKey.clear();}
    translateSessionEndpoint.clear();
    clearSyncSessionSecret();
    syncWorker.reset();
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
    settings.setBookView(doc->path,bookView);
    if(flowDoc() && settings.remember){
        auto pos=currentTextPos();
        if(pos.valid())settings.setFlowPos(doc->path,pos);
        settings.setFlowMarks(doc->path,flowMarks);
    }
    // The shelf shows the last visible page, while history resumes at the exact anchor.
    if(library.recordProgress(doc->path,flowLast(),doc->total(),settings.remember))queueLibSave();
}
void App::save(){
    if(hwnd)KillTimer(hwnd,3);
    remember();
    bool ok=settings.save();
    bool okTypo=settings.saveTypography();
    bool okFixed=settings.saveFixedPrefs();
    bool okView=settings.saveBookViews();
    if(savePending && (!ok || !okTypo || !okFixed || !okView))notice(L"阅读记录未保存，请检查本地目录的写入权限。",3600);
    savePending=false;
    saveNotes();
    saveStats();
}
// Consecutive identical rows are common between lines of text. Store one
// copy per run and its original position, with the original height at the end.
void CachedImage::keepPixels(Pixels &&source){
    rowStarts.clear();
    backing=std::move(source);
    const size_t stride=size_t(backing.width)*4;
    try{
        vector<unsigned> starts{0};
        for(unsigned y=1;y<backing.height;++y){
            auto row=backing.bytes.data()+y*stride;
            if(std::memcmp(row,row-stride,stride))starts.push_back(y);
        }
        if(starts.size()*(stride+sizeof(unsigned))+sizeof(unsigned)>=backing.bytes.size())return;
        Pixels packed{backing.width,unsigned(starts.size()),{}};
        packed.bytes.resize(starts.size()*stride);
        for(size_t i=0;i<starts.size();++i)
            std::memcpy(packed.bytes.data()+i*stride,backing.bytes.data()+starts[i]*stride,stride);
        starts.push_back(backing.height);
        rowStarts=std::move(starts);
        backing=std::move(packed);
    }catch(const std::bad_alloc &){
        // The original pixels are still usable if packing needed too much memory.
    }
}
Bitmap CachedImage::restore(Draw &draw)const{
    if(rowStarts.empty())return draw.create(backing);
    const size_t stride=size_t(backing.width)*4;
    Pixels page{backing.width,rowStarts.back(),{}};
    try{page.bytes.resize(page.height*stride);}
    catch(const std::bad_alloc &){return {};}
    for(unsigned i=0;i<backing.height;++i)
        for(unsigned y=rowStarts[i];y<rowStarts[i+1];++y)
            std::memcpy(page.bytes.data()+y*stride,backing.bytes.data()+i*stride,stride);
    return draw.create(page);
}
void App::forgetImages(){images.clear();}
void App::resetDisplay(){
    stopSpeech();
    cancelTranslation(true);
    forgetImages();tileEdges.clear();texts.clear();matches.clear();inView.clear();jumps.clear();selection={};
    searchEdit={};pageEdit={};passwordEdit={};matches.clear();searching=false;query.clear();
    customBgEdit={};customInkEdit={};customColorError.clear();
    ++findToken;++relayoutToken;reflowing=false;relayoutQueued=false;
    if(hwnd){KillTimer(hwnd,8);KillTimer(hwnd,13);}
    bookView={};focusSide=false;gliding=false;wheelRest=0;
    flowMarks.clear();
    pageNoteBadges.clear();activeNoteId.clear();editingNoteId.clear();deleteNoteId.clear();contextNoteId.clear();
    noteJumpPending=false;noteResults.clear();noteSearchEdit={};noteTextEdit={};
    activeMatch=-1;matchToRestore=0;findPending=false;matchScan=0;matchSkipped=0;
    followSearchHit=false;
    transUrlEdit={};transKeyEdit={};translateResult.clear();translateError.clear();translateStatus.clear();
    pages.clear();totalHeight=0;widest=0;offsetX=0;offsetY=0;sidebarY=0;
    spreads.clear();crops.clear();cropStamps.clear();comic={};
    pinnedTextPos={};
    thumbnailFocus=-1;current=0;panMode=false;tab=Tab::Pages;drag=Drag::None;
    if(hwnd){setEntry(Edit::Search,L"");setEntry(Edit::Password,L"");}
}
FlowParams App::currentFlowParams(const FlowStyle &s,ReadMode mode,bool side)const{
    float availW=W>0?W:(1336.f);
    float availH=H>0?H:(838.f);
    bool showSide=(side || tab==Tab::Search) && availW>=700.f;
    float sideW=showSide ? (tab==Tab::Search ? clamp(availW*.255f,246.f,342.f) :
                            clamp(availW*.184f,206.f,270.f)) : 0.f;
    float vw=max(260.f,availW-sideW);
    float vh=max(280.f,availH-(mode==ReadMode::Standard?86.f:60.f));
    const bool facing=mode==ReadMode::Novel && s.mode==FlowMode::Paged && !s.verticalRL &&
                      vw>=1280.f && vw>=vh*1.18f;
    const float column=facing ? (vw-32.f-flowGutter)*.5f : vw-32.f;
    float pw=clamp(std::floor(column/8.f)*8.f,240.f,980.f);
    float ph=clamp(std::floor((vh-24.f)/8.f)*8.f,260.f,1400.f);
    return {s,pw,ph,max(1.f,dpi),facing};
}
FlowStyle App::viewFlow(FlowStyle base,const BookView &view,bool side)const{
    if(view.flow>=0)base.mode=FlowMode(view.flow);
    if(view.mode!=ReadMode::Novel)return base;
    if(view.novelFlow>=0)base.mode=FlowMode(view.novelFlow);
    if(view.ownNovel)return withReadingLayout(base,view.novel);
    const auto page=currentFlowParams(base,view.mode,side);
    auto fit=novelLayout(base,W,page.pageW,page.pageH,page.facing);
    // A serif pair suits long text. Fonts the reader picked stay in place.
    if(!fit.cjkFont && !fit.latinFont && fontOptionAvailable(findCjkFont(2),assetsFontsDir,sysFontsDir) &&
       fontOptionAvailable(findLatinFont(1),assetsFontsDir,sysFontsDir)){
        fit.cjkFont=2;fit.latinFont=1;
    }
    return fit;
}
// Writes activeFlow to its owners. Direction and novel typography belong to this book's
// view and must never reach the global or per-book typography.
void App::storeFlowStyle(const FlowStyle &prev){
    const FlowStyle saved=settings.styleFor(doc->path);
    const bool turned=activeFlow.mode!=prev.mode;
    FlowStyle manual=activeFlow;
    if(novelFlow()){
        if(turned)bookView.novelFlow=int(activeFlow.mode);
        if(!withReadingLayout(activeFlow,prev).sameLayout(activeFlow))bookView.ownNovel=true;
        if(bookView.ownNovel)bookView.novel=activeFlow;
        manual=withReadingLayout(activeFlow,saved);
    }else if(turned && bookView.flow>=0)bookView.flow=int(activeFlow.mode);
    if(novelFlow() || bookView.flow>=0)manual.mode=saved.mode;
    settings.setStyleFor(doc->path,manual,typoScopeBook);
    activeFlow.perBook=typoScopeBook;
}
TextPos App::currentTextPos()const{
    if(!flowDoc() || current<0 || current>=doc->total())return {};
    const auto &p=doc->pages[current];
    if(p.part<0)return {};
    // A taller viewport can combine images that used to have their own pages.
    if(pinnedTextPos.image && p.contains(pinnedTextPos))return pinnedTextPos;
    // A reflow can place the same byte in the middle of a new page. Preserve
    // it across successive style changes until navigation changes the location.
    size_t off=p.textStart;
    if(pinnedTextPos.part==p.part && pinnedTextPos.offset>=p.textStart && pinnedTextPos.offset<p.textEnd)
        off=pinnedTextPos.offset;
    if(!flowPaged() && !pages.empty() && current<int(pages.size()) && p.textEnd>p.textStart){
        float topY=float(pages[current].top-offsetY);
        if(topY<-12.f){
            // Anchor to a visible cluster, never inside a UTF-8 sequence.
            auto it=texts.find(current);
            if(it!=texts.end() && it->second.text){
                const auto &text=*it->second.text;
                float top=-topY/max(.01f,pages[current].scale);
                for(const auto &g:text.glyphs)if(g.area.b>top){
                    off=p.textStart+utf8ByteOffsetOfUtf16(text.plain,size_t(g.start));
                    break;
                }
            }
        }
    }
    return {p.part,off,p.image};
}
// Resolve the same text or illustration for bookmarks, history and back navigation.
static std::pair<int,bool> pageForTextPos(const Book &book,TextPos pos){
    int lastInPart=-1,emptyMatch=-1;
    for(int i=0;i<book.total();++i){
        const auto &p=book.pages[i];
        if(p.part==pos.part){
            lastInPart=i;
            if(!p.contains(pos))continue;
            if(pos.image || p.textStart<p.textEnd)return {i,true};
            if(emptyMatch<0)emptyMatch=i;
        }else if(p.part>pos.part && lastInPart<0)return {i,true};
    }
    if(emptyMatch>=0)return {emptyMatch,true};
    return {max(0,lastInPart),false};
}
void App::syncFlowMarksPages(){
    if(!flowDoc())return;
    record.marks.clear();
    for(auto &bm:flowMarks){
        bm.page=pageForTextPos(*doc,bm.pos).first;
        record.marks.insert(bm.page);
    }
}
void App::scheduleRelayout(bool colorOnly,bool immediate){
    if(!flowDoc() || busy || !worker)return;
    if(novelFlow() && !bookView.ownNovel)activeFlow=activeStyle(); // follow the available width
    if(immediate || colorOnly){
        if(hwnd)KillTimer(hwnd,8);
        relayoutQueued=false;
        // A previous layout can already be committed in the worker but not yet
        // in the UI. Rebuild the page geometry when superseding that request.
        colorOnly=colorOnly && !reflowing;
        reflowing=true;
        relayoutToken=worker->relayout(currentFlowParams(),currentTextPos(),flowMarks,colorOnly);
        redraw();
    }else{
        relayoutQueued=true;
        reflowing=true;
        if(hwnd)SetTimer(hwnd,8,120,nullptr);
        redraw();
    }
}
void App::applyFlowStyle(const FlowStyle &next,bool savePref,bool immediate){
    FlowStyle clean=next;clean.normalize();
    bool layoutChanged=!clean.sameLayout(activeFlow);
    bool colorChanged=(clean.theme!=activeFlow.theme || clean.customBg!=activeFlow.customBg ||
                       clean.customInk!=activeFlow.customInk);
    bool modeChanged=(clean.mode!=activeFlow.mode);
    // Scrolling and paged layouts keep the same text position.
    const TextPos here=modeChanged?currentTextPos():TextPos{};
    const FlowStyle prev=activeFlow;
    activeFlow=clean;
    if(savePref && doc){
        storeFlowStyle(prev);
        queueSave();
    }
    if(!flowDoc()){redraw();return;}
    if(here.valid())pinnedTextPos=here;
    // A pending request may still have the opposite direction even when the
    // new choice matches the last committed layout.
    if(modeChanged && novelFlow() && (reflowing || !currentFlowParams().sameLayout(doc->flowParams)))
        layoutChanged=true;
    if(layoutChanged){
        scheduleRelayout(false,immediate);
    }else if(colorChanged){
        scheduleRelayout(true,true);
    }else if(modeChanged){
        recompute();
        jump(current,false);
        pinnedTextPos=here;
        redraw();
    }else{
        redraw();
    }
}
void App::resetFlowStyle(){
    if(!doc){settings.resetStyleFor({},false);queueSave();redraw();return;}
    if(novelFlow()){
        bookView.ownNovel=false;
        activeFlow=activeStyle();
        queueSave();
        scheduleRelayout(false,true);
        notice(L"已恢复小说模式排版",1800);
        return;
    }
    bookView.flow=-1;
    if(typoScopeBook){
        settings.resetStyleFor(doc->path,true);
        typoScopeBook=false;
        activeFlow=settings.styleFor(doc->path);
    }else{
        settings.resetStyleFor({},false);
        activeFlow=settings.styleFor(doc->path);
    }
    queueSave();
    scheduleRelayout(false,true);
    notice(typoScopeBook?L"已恢复本书样式":L"已恢复默认排版样式",1800);
}
void App::toggleFlowMode(){
    if(!flowDoc())return;
    FlowStyle next=activeFlow;
    next.mode=next.mode==FlowMode::Scroll?FlowMode::Paged:FlowMode::Scroll;
    applyFlowStyle(next,true,true);
    notice(next.mode==FlowMode::Paged?L"已切换到翻页阅读":L"已切换到滚动阅读",1400);
}
void App::stepFlowFontSize(int delta){
    if(!flowDoc())return;
    FlowStyle next=activeFlow;
    next.fontSize=clamp(next.fontSize+float(delta),12.f,34.f);
    if(std::fabs(next.fontSize-activeFlow.fontSize)>.01f)applyFlowStyle(next,true,false);
}
void App::open(const fs::path &path,const wstring &password,bool comicOnly){
    if(busy || path.empty())return;
    std::error_code ec;
    auto full=absolutePath(path,ec);
    if(comicOnly && (!formatOf(full,true) || formatOf(full,true)->kind!=EXR_CBZ)){
        notice(L"请选择无加密的 CBZ、7Z、CB7 或图片 ZIP。");return;
    }
    if(ec || !supported(full)){
        notice(L"请选择支持的文档、电子书或漫画。");return;
    }
    if(doc)save();
    stopSpeech();
    cancelTranslation(true);
    if(tab==Tab::Search)endSearch();
    setPopup(Popup::None);
    // A deferred resize belongs to the old document. Dispatching it after
    // Worker::open would interrupt the load and discard its completion event.
    if(hwnd)KillTimer(hwnd,8);
    relayoutQueued=false;
    busy=true;opening=std::move(full);lastError.clear();infoTip.clear();
    wrongPass=!password.empty();failedCode=EXR_OK;
    auto fmt=formatOf(opening,comicOnly);
    FlowParams fp{};
    // Commit the candidate's style only in opened(), after successful loading.
    if(fmt && !isFixed(fmt->kind)){
        const auto view=settings.bookViewFor(opening);
        const bool side=view.mode==ReadMode::Standard && settings.sidebar;
        fp=currentFlowParams(viewFlow(settings.styleFor(opening),view,side),view.mode,side);
    }
    generation=worker->open(opening,password,fp,comicOnly);
    redraw();
}
void App::opened(shared_ptr<Book> b){
    resetDisplay();
    doc=std::move(b);busy=false;wrongPass=false;opening.clear();lastError.clear();
    enhanceShowOriginal=false;
    syncEnhanceToWorker();
    record={};record.path=doc->path;record.pages=doc->total();record.size=doc->bytes;record.stamp=doc->stamp;
    int found=settings.index(doc->path);
    if(found>=0){
        record=settings.items[found];record.pages=doc->total();
        record.page=clamp(record.page,0,doc->total()-1);
        record.marks.erase(record.marks.lower_bound(doc->total()),record.marks.end());
    }
    record.comicZip=doc->kind==EXR_CBZ && folded(doc->path.extension().wstring())==L".zip";
    if(int i=library.indexByPath(doc->path);i>=0 && library.items[i].comicZip!=record.comicZip){
        auto &it=library.items[i];it.comicZip=record.comicZip;
        library.invalidateCover(it.id);coverCache.erase(it.id);queueLibSave();
    }
    bookView=settings.bookViewFor(doc->path);
    if(!modeAvailable(bookView.mode) ||
       (fixedDoc() && (bookView.mode!=ReadMode::Standard)!=(bookView.page>=0)))bookView={};
    if(flowDoc()){
        activeFlow=activeStyle();
        typoScopeBook=activeFlow.perBook;
        if(auto st=settings.findFlowState(doc->path)){
            flowMarks=st->marks;
            syncFlowMarksPages();
            if(st->pos.valid()){
                const auto [page,matched]=pageForTextPos(*doc,st->pos);
                record.page=page;
                if(matched)pinnedTextPos=st->pos;
                record.fraction=0.f;
                found=max(found,0);
            }
        }else if(!record.marks.empty()){
            for(int mp:record.marks){
                if(mp>=0 && mp<doc->total()){
                    const auto &p=doc->pages[mp];
                    if(p.part>=0)flowMarks.push_back({p.startPos(),mp,{}});
                }
            }
        }
    }
    if(!flowDoc()){
        comic=settings.fixedPrefsFor(doc->path,doc->kind);
        if(bookView.page>=0)comic.mode=PageMode(bookView.page);
    }
    current=record.page;
    syncNotesPages();
    recompute();
    if(found>=0)reflow(center(),{current,record.pan,record.fraction});
    else jump(0,false);
    sideFocus();buildWindowTitle();
    remember();queueSave();
    auto nowStats=ReadingTracker::systemNow();
    tracker.onHistoryEnabledChanged(settings.remember,nowStats);
    tracker.onDocumentLoaded(currentBookKey(),doc->path.filename().wstring(),
                             doc->title.empty()?shortTitle(doc->path):doc->title,
                             statsFormatLabel(doc->path),doc->total(),current,nowStats);
    syncStatsTimer();
    if(hwnd)DragAcceptFiles(hwnd,TRUE);
    // A resize during I/O used the previous view. Apply the latest geometry now.
    if(flowDoc() && !currentFlowParams().sameLayout(doc->flowParams))scheduleRelayout(false,true);
    redraw();
}
void App::closeBook(){
    if(!doc && !busy)return;
    stopSpeech();
    cancelTranslation(true);
    tracker.onDocumentClosed(ReadingTracker::systemNow());
    syncStatsTimer();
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
        case Event::Reflowed:
            if(r.relayoutId!=relayoutToken)break;
            reflowing=false;
            if(r.code==EXR_OK && r.book){
                stopSpeech();
                bool wasSearch=(tab==Tab::Search && !query.empty());
                // A page jump may have left the selected hit behind. Preserve its
                // ordinal, but only follow it if the reader was still on that page.
                const bool followHit=activeMatch<0 ? followSearchHit :
                    activeMatch<int(matches.size()) && matches[activeMatch].page==current;
                const auto here=currentTextPos();
                doc=std::move(r.book);
                record.pages=doc->total();
                forgetImages();texts.clear();tileEdges.clear();selection={};
                if(r.colorOnly){
                    // Keep exact page index, bookmarks, search matches intact!
                }else{
                    // Navigation and bookmark edits can continue while the worker is busy.
                    if(here.valid() && here!=r.targetPos){
                        const auto [page,matched]=pageForTextPos(*doc,here);
                        if(matched){
                            r.targetPage=page;
                            r.targetPos=here;
                            r.targetFrac=0.f;
                        }
                    }
                    if(flowMarks.size()==r.bookmarks.size() &&
                       std::equal(flowMarks.begin(),flowMarks.end(),r.bookmarks.begin(),
                                  [](const FlowBookmark &a,const FlowBookmark &b){return a.pos==b.pos;}))
                        flowMarks=std::move(r.bookmarks);
                    syncFlowMarksPages();
                    syncNotesPages();
                    current=clamp(r.targetPage,0,doc->total()-1);
                    record.page=current;
                    record.fraction=clamp(r.targetFrac,0.f,1.f);
                    recompute();
                    jump(current,false);
                    pinnedTextPos=r.targetPos;
                    sideFocus();
                    if(wasSearch){
                        // Keep a pending ordinal across consecutive resizes before the scan finishes.
                        if(activeMatch>=0)matchToRestore=activeMatch;
                        followSearchHit=followHit;
                        ++findToken;matches.clear();activeMatch=-1;matchScan=0;matchSkipped=0;
                        findPending=false;matchCapped=false;
                        searching=true;worker->search(query,findToken);
                    }
                }
                buildWindowTitle();queueSave();
            }else if(r.code!=EXR_CANCELLED && r.code!=EXR_OK){
                notice(L"重新排版失败。"+messageFor(r.code),3200);
            }
            break;
        case Event::Failed:
            busy=false;failedCode=r.code;
            // The previous document survived. Its pending or in-flight layout
            // was superseded by open, even if the worker already computed it.
            if(flowDoc() && (reflowing || !currentFlowParams().sameVisual(doc->flowParams)))
                scheduleRelayout(false,true);
            if(r.code==EXR_PASSWORD){reveal=false;setPopup(Popup::Password);}
            else{
                wrongPass=false;
                lastError=messageFor(r.code);
                auto ext=folded(opening.extension().wstring());
                if(ext==L".7z" || ext==L".cb7"){
                    if(r.code==EXR_UNSUPPORTED)lastError=L"仅支持无加密的 Copy / LZMA / LZMA2 / Delta 漫画。";
                    if(r.code==EXR_LIMIT)lastError=L"漫画超出解码预算。请减小固实块或分卷保存为独立图册。";
                    if(r.code==EXR_FORMAT)lastError=L"请检查 7Z 是否完整，且只包含支持的图片。";
                }else if(ext==L".zip" && (r.code==EXR_FORMAT || r.code==EXR_UNSUPPORTED))
                    lastError=L"常规打开仅支持 FB2 包。纯图片 ZIP 请按 Ctrl + Shift + O，且不要加密。";
                notice(L"无法打开文件。"+lastError,4600);
            }
            break;
        case Event::Closed:break;
        case Event::Extracted:
            if(!r.text)r.text=make_shared<PageText>();
            texts[r.key.page]={std::move(r.text),frame,r.code};
            if(translateWantPage==r.key.page){
                translateWantPage=-1;
                translateError=r.code==EXR_OK?L"文字已加载，请重新获取选区或当前页。":L"无法提取此页文字。";
            }
            handleSpeechPageText(r.key.page);
            if(findPending && activeMatch>=0 && matches[activeMatch].page==r.key.page)focusMatch();
            if(noteJumpPending && !activeNoteId.empty())focusAnnotation();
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
            auto &image=images[r.key];
            image={std::move(bitmap),frame,u64(r.image.bytes.size()),code,nonwhite,{},{}};
            // Direct2D can keep released texture storage for the life of the process.
            // Keep the worker's pixels for backtracking beyond the current spread.
            if(code==EXR_OK && r.key.type==Work::Paint && flowDoc() && doc->total()>2)
                image.keepPixels(std::move(r.image));
            break;
        }
        case Event::Matches:
            if(r.search!=findToken)break;
            matchScan=r.scanned;matchSkipped=r.unreadable;matchCapped=r.capped;searching=!r.complete;
            for(auto &m:r.matches)matches.push_back(std::move(m));
            // Results arrive one page at a time. Wait for the old occurrence, or
            // the final batch if a change of page boundaries removed some hits.
            if(activeMatch<0 && !matches.empty() && (matchToRestore<int(matches.size()) || r.complete))
                goMatch(min(matchToRestore,int(matches.size())-1),followSearchHit);
            else if(r.complete)followSearchHit=false;
            if(r.code!=EXR_OK)notice(L"部分页面的文字无法读取。");
            break;
        case Event::Cropped:
            if(r.code==EXR_OK && r.crop.valid){
                storeCrop(r.key.page,r.crop);
                if(fixedDoc() && comic.effectiveCrop() && r.crop.trimmed && !r.crop.blank){
                    reflow();
                }
            }else{
                CropBox fallback;fallback.valid=true;
                storeCrop(r.key.page,fallback);
            }
            break;
        }
    }
    redraw();
}
void App::trim(){
    u64 full=0,small=0,words=0;
    for(auto &[k,v]:images){
        if(v.stamp!=frame && !v.backing.bytes.empty())v.bitmap.Reset();
        (k.type==Work::Thumb?small:full)+=v.cost;
    }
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
CropBox App::effectiveCrop(int page)const{
    if(!fixedDoc() || !comic.effectiveCrop())return {};
    auto it=crops.find(page);
    if(it==crops.end())return {};
    return effectiveCropBox(it->second,comic);
}
void App::storeCrop(int page,const CropBox &box){
    if(crops.size()>=maxCropCache && !crops.contains(page)){
        int victim=-1;u64 oldest=UINT64_MAX;
        for(const auto &[p,st]:cropStamps){
            if(inView.contains(Key{Work::Paint,p}))continue;
            if(p==current)continue;
            if(st<oldest){oldest=st;victim=p;}
        }
        if(victim<0 && !cropStamps.empty()){
            victim=cropStamps.begin()->first;
        }
        if(victim>=0){crops.erase(victim);cropStamps.erase(victim);}
    }
    crops[page]=box;
    cropStamps[page]=frame;
}
void App::queueCrop(int page,vector<Key> &list){
    if(!fixedDoc() || !comic.effectiveCrop() || page<0 || page>=doc->total())return;
    if(crops.contains(page)){cropStamps[page]=frame;return;}
    list.push_back(Key{Work::Crop,page,0,0,0,0,0});
}
int App::activeSpread()const{
    if(spreads.empty())return 0;
    return spreadIndexForPage(spreads,current);
}
float App::zoomFor(const Paper &p)const{
    if(flowDoc()){
        float availW=max(80.f,viewport.width()-28.f);
        float availH=max(80.f,viewport.height()-20.f);
        if(facingFlow())availW=max(40.f,(availW-flowGutter)*.5f);
        float fx=availW/max(float(p.width),.01f);
        float fy=availH/max(float(p.height),.01f);
        return clamp(flowPaged()?min(fx,fy):min(fx,1.f),.2f,4.f);
    }
    float w=p.w(record.rotation),h=p.h(record.rotation);
    if(isWebtoon()){
        float available=max(80.f,viewport.width()-16.f);
        float factor=record.zoom==Zoom::Free?record.ratio*96.f/72.f:available/max(w,.01f);
        return clamp(factor,.00001f,10000.f);
    }
    float available=max(80.f,viewport.width()-54.f);
    float factor=record.zoom==Zoom::Free?record.ratio*96.f/72.f:available/max(w,.01f);
    if(record.zoom==Zoom::Page)factor=min(factor,(viewport.height()-46)/max(h,.01f));
    return clamp(factor,.00001f,10000.f);
}
float App::actualRatio()const{return pages.empty()?1:pages[current].scale*.75f;}
void App::recompute(){
    visibleSidebar=doc && (sideWanted() || tab==Tab::Search) && W>=700;
    sidebarW=visibleSidebar ? (tab==Tab::Search ? clamp(W*.255f,246.f,342.f) :
                             clamp(W*.184f,206.f,270.f)) : 0;
    viewport={sidebarW,ui::toolbar,W,max(100.f,H-(focusView()?ui::xs:ui::footer))};
    if(!doc)return;
    const int n=doc->total();
    pages.assign(size_t(n),LayoutPage{});
    totalHeight=0;widest=0;
    if(fixedDoc()){
        spreads=buildSpreads(*doc,comic,record.rotation);
        float fitW=viewport.width();
        // Reading modes keep a scrolling page at a comfortable width on large windows.
        if(focusView() && record.zoom==Zoom::Width && !fixedPaged())
            fitW=min(fitW,max(520.f,viewport.height()*1.15f));
        const float availW=max(80.f,fitW-(isWebtoon()?16.f:54.f));
        const float availH=max(80.f,viewport.height()-46.f);
        auto croppedDims=[&](int i,float &cw,float &ch){
            const auto &p=doc->pages[i];
            const auto c=effectiveCrop(i);
            float rawW=float(p.width)*c.width(),rawH=float(p.height)*c.height();
            cw=(record.rotation&1)?rawH:rawW;
            ch=(record.rotation&1)?rawW:rawH;
            cw=max(1.f,cw);ch=max(1.f,ch);
        };
        const float gapY=isWebtoon()?0.f:25.f;
        const float spreadGap=4.f;
        totalHeight=isWebtoon()?0.0:22.0;
        for(size_t si=0;si<spreads.size();++si){
            const auto &sp=spreads[si];
            if(sp.pages.size()==1){
                int i=sp.pages[0];
                float cw=1,ch=1;croppedDims(i,cw,ch);
                float scale=1.f;
                if(isWebtoon()){
                    scale=record.zoom==Zoom::Free?record.ratio*96.f/72.f:availW/cw;
                }else{
                    scale=record.zoom==Zoom::Free?record.ratio*96.f/72.f:availW/cw;
                    if(record.zoom==Zoom::Page)scale=min(scale,availH/ch);
                }
                scale=clamp(scale,.00001f,10000.f);
                float w=cw*scale,h=ch*scale;
                if(isWebtoon()){
                    // Match paperRect()'s exact physical pixel height (floor hides the fractional half-white sliver).
                    const auto &rawP=doc->pages[i];
                    const auto crop=effectiveCrop(i);
                    double fullPx=ceil(min(10000000.,rawP.width*scale*dpi));
                    double fullPy=max(1.,floor(min(10000000.,rawP.height*(fullPx/rawP.width))));
                    double px=crop.trimmed?ceil(max(1.,fullPx*crop.width())):fullPx;
                    double py=crop.trimmed?max(1.,floor(fullPy*crop.height())):fullPy;
                    if(record.rotation&1)std::swap(px,py);
                    w=float(px)/dpi;
                    h=float(py)/dpi;
                }
                if(si==0 && !isWebtoon())totalHeight=max(22.f,(viewport.height()-h)*.5f);
                pages[i]={totalHeight,0.f,w,h,scale,int(si)};
                widest=max(widest,w);
                totalHeight+=h+gapY;
            }else{
                auto vis=visualSpreadOrder(sp,comic.dir);
                int L=vis[0],R=vis[1];
                float lw=1,lh=1,rw=1,rh=1;
                croppedDims(L,lw,lh);croppedDims(R,rw,rh);
                // Normalize both pages to a common logical height (using left page height).
                float normH=max(lh,rh);
                float lRel=normH/lh,rRel=normH/rh;
                float combinedW=lw*lRel+rw*rRel;
                float baseScale=1.f;
                if(record.zoom==Zoom::Free){
                    baseScale=record.ratio*96.f/72.f;
                }else if(record.zoom==Zoom::Width){
                    baseScale=max(8.f,availW-spreadGap)/combinedW;
                }else{
                    baseScale=min(max(8.f,availW-spreadGap)/combinedW,availH/normH);
                }
                baseScale=clamp(baseScale,.00001f,10000.f);
                float ls=baseScale*lRel,rs=baseScale*rRel;
                float wL=lw*ls,hL=lh*ls,wR=rw*rs,hR=rh*rs;
                float totalW=wL+spreadGap+wR;
                float rowH=max(hL,hR);
                if(si==0)totalHeight=max(22.f,(viewport.height()-rowH)*.5f);
                pages[L]={totalHeight+(rowH-hL)*.5f,-totalW*.5f,wL,hL,ls,int(si)};
                pages[R]={totalHeight+(rowH-hR)*.5f,-totalW*.5f+wL+spreadGap,wR,hR,rs,int(si)};
                widest=max(widest,totalW);
                totalHeight+=rowH+gapY;
            }
        }
        if(!spreads.empty() && !isWebtoon()){
            int lastP=spreads.back().pages.front();
            totalHeight+=max(0.f,(viewport.height()-pages[lastP].h)*.5f-gapY);
        }
        widest+=(isWebtoon()?16.f:54.f);
    }else{
        spreads.clear();
        const float gap=novelFlow() && !flowPaged()?0.f:25.f; // novel pages join into one column
        for(int i=0;i<n;++i){
            auto &p=doc->pages[i];
            auto scale=zoomFor(p);
            float w=p.w(record.rotation)*scale,h=p.h(record.rotation)*scale;
            if(i==0)totalHeight=max(22.f,(viewport.height()-h)/2);
            pages[i]={totalHeight,0.f,w,h,scale,i};
            widest=max(widest,w);
            totalHeight+=h+gap;
        }
        totalHeight+=max(0.f,(viewport.height()-pages.back().h)/2-gap);
        widest+=54;
    }
    sidebarHeight=tab==Tab::Pages?doc->total()*193.f+12:
        tab==Tab::Outline?doc->chapters.size()*40.f+14:
        tab==Tab::Marks?record.marks.size()*52.f+14:
        tab==Tab::Notes?noteResults.size()*94.f+14:matches.size()*65.f+8;
}
int App::pageAtPoint(Point pt)const{
    if(!doc || pages.empty())return 0;
    if(flowPaged()){
        if(flowFirst()!=flowLast()){
            const bool right=pt.x>=viewport.cx();
            return right!=doc->rtl ? flowLast() : flowFirst();
        }
        return current;
    }
    if(fixedPaged()){
        int si=activeSpread();
        if(si>=0 && si<int(spreads.size())){
            const auto &sp=spreads[si];
            for(int p:sp.pages)if(paperRect(p).has(pt))return p;
            if(sp.pages.size()==2){
                auto vis=visualSpreadOrder(sp,comic.dir);
                Rect rl=paperRect(vis[0]),rr=paperRect(vis[1]);
                return (pt.x<=(rl.r+rr.l)*.5f)?vis[0]:vis[1];
            }
            return sp.pages[0];
        }
        return current;
    }
    int first=visibleFirst();
    for(int i=first;i<doc->total();++i){
        Rect r=paperRect(i);
        if(r.t>viewport.b+30)break;
        if(r.has(pt))return i;
    }
    return pageAt(offsetY+pt.y-viewport.t);
}
ViewAnchor App::anchor(Point p)const{
    if(!doc || pages.empty())return {};
    int index=pageAtPoint(p);
    auto r=paperRect(index);
    return {index,clamp((p.x-r.l)/max(.001f,r.width()),0.f,1.f),clamp((p.y-r.t)/max(.001f,r.height()),0.f,1.f)};
}
void App::reflow(Point at,ViewAnchor a){
    recompute();
    if(!doc || a.page<0 || a.page>=doc->total())return;
    auto &p=pages[a.page];
    if(fixedPaged()){
        float centerX=viewport.l+max(viewport.width(),widest)/2;
        float pageCenterOffset=(spreads.size()>size_t(p.spread) && p.spread>=0 && spreads[p.spread].pages.size()==2)
            ? (p.left+p.w*.5f) : 0.f;
        setOffsets(p.top+a.y*p.h-(at.y-viewport.t),centerX+pageCenterOffset+(a.x-.5f)*p.w-at.x,true);
        return;
    }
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
    if(flowDoc()){
        if(mode==Zoom::Free){
            FlowStyle next=activeFlow;
            next.fontSize=clamp(std::round(ratio*18.f),12.f,34.f);
            applyFlowStyle(next,true,false);
        }
        return;
    }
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
    if(flowDoc()){stepFlowFontSize(dir>0?1:-1);return;}
    const float stops[]={.10f,.125f,.16f,.20f,.25f,.33f,.4f,.5f,.6f,.67f,.75f,.85f,.9f,1,
                         1.1f,1.25f,1.5f,1.75f,2,2.5f,3,4,5,6,8};
    float old=actualRatio();
    float value=dir>0?8.f:.1f;
    if(dir>0){for(float v:stops)if(v>old+.006f){value=v;break;}}
    else{for(float v:stops)if(v<old-.006f)value=v;}
    zoom(Zoom::Free,value,at);
}
void App::rotate(){
    if(!doc || flowDoc())return;
    auto a=anchor(center());
    record.rotation=(record.rotation+1)%4;
    reflow(center(),{a.page,1-a.y,a.x});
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
    auto &paper=doc->pages[page];
    auto c=effectiveCrop(page);
    double fullPx=ceil(min(10000000.,paper.width*p.scale*dpi));
    double fullPy=isWebtoon()?max(1.,floor(min(10000000.,paper.height*(fullPx/paper.width)))):ceil(min(10000000.,paper.height*(fullPx/paper.width)));
    double px=c.trimmed?ceil(max(1.,fullPx*c.width())):fullPx;
    double py=c.trimmed?(isWebtoon()?max(1.,floor(fullPy*c.height())):ceil(max(1.,fullPy*c.height()))):fullPy;
    if(record.rotation&1)std::swap(px,py);
    float dw=float(px)/dpi,dh=float(py)/dpi;
    if(flowPaged() && page>=flowFirst() && page<=flowLast()){
        float cx=viewport.l+(viewport.width()-dw)*.5f;
        if(flowFirst()!=flowLast()){
            const bool right=(page==flowLast())!=doc->rtl;
            cx=viewport.cx()+(right ? flowGutter*.5f : -flowGutter*.5f-dw);
        }
        float cy=viewport.t+(viewport.height()-dh)*.5f;
        return box(roundf(cx*dpi)/dpi,roundf(cy*dpi)/dpi,dw,dh);
    }
    if(fixedPaged() && p.spread>=0 && size_t(p.spread)<spreads.size()){
        const auto &sp=spreads[p.spread];
        if(sp.pages.size()==2){
            auto vis=visualSpreadOrder(sp,comic.dir);
            float spreadW=pages[vis[0]].w+4.f+pages[vis[1]].w;
            float spreadH=max(pages[vis[0]].h,pages[vis[1]].h);
            double rowTop=min(pages[vis[0]].top,pages[vis[1]].top);
            float baseX=viewport.l+(max(viewport.width(),widest)-spreadW)*.5f-offsetX;
            float x=(page==vis[0])?baseX:(baseX+pages[vis[0]].w+4.f);
            float baseY=(spreadH+46.f>viewport.height())?(viewport.t+float(rowTop-offsetY)):(viewport.t+(viewport.height()-spreadH)*.5f);
            float y=baseY+(spreadH-dh)*.5f;
            return box(roundf(x*dpi)/dpi,roundf(y*dpi)/dpi,dw,dh);
        }
        float x=(p.w+54.f>viewport.width())?(viewport.l+(max(viewport.width(),widest)-p.w)*.5f-offsetX):(viewport.l+(viewport.width()-dw)*.5f);
        float y=(p.h+46.f>viewport.height())?(viewport.t+float(p.top-offsetY)):(viewport.t+(viewport.height()-dh)*.5f);
        return box(roundf(x*dpi)/dpi,roundf(y*dpi)/dpi,dw,dh);
    }
    float x=viewport.l+(max(viewport.width(),widest)-p.w)/2-offsetX;
    // Snap the origin, viewport and raster to the same physical pixel grid.
    // The SDK rounds the scaled page up, so preserve that last partial row.
    float y=viewport.t+float(p.top-offsetY);
    return box(roundf(x*dpi)/dpi,roundf(y*dpi)/dpi,dw,dh);
}
Point App::paperPoint(int i,Point point)const{
    auto &p=pages[i];
    auto r=paperRect(i);
    auto &paper=doc->pages[i];
    auto c=effectiveCrop(i);
    float cw=float(paper.width)*c.width(),ch=float(paper.height)*c.height();
    float ox=c.l*float(paper.width),oy=c.t*float(paper.height);
    float rx=(point.x-r.l)/p.scale,ry=(point.y-r.t)/p.scale;
    Point unrot{};
    switch(record.rotation&3){
        case 1:unrot={ry,ch-rx};break;
        case 2:unrot={cw-rx,ch-ry};break;
        case 3:unrot={cw-ry,rx};break;
        default:unrot={rx,ry};break;
    }
    return {unrot.x+ox,unrot.y+oy};
}
Point App::screenPoint(int i,Point native)const{
    auto &p=pages[i];
    auto r=paperRect(i);
    auto &paper=doc->pages[i];
    auto c=effectiveCrop(i);
    float cw=float(paper.width)*c.width(),ch=float(paper.height)*c.height();
    float u=native.x-c.l*float(paper.width),v=native.y-c.t*float(paper.height);
    Point q{};
    switch(record.rotation&3){
        case 1:q={ch-v,u};break;
        case 2:q={cw-u,ch-v};break;
        case 3:q={v,cw-u};break;
        default:q={u,v};break;
    }
    return {r.l+p.scale*q.x,r.t+p.scale*q.y};
}
void App::setOffsets(double y,float x,bool focusSide){
    if(!doc || pages.empty())return;
    offsetY=clamp(y,0.,max(0.,totalHeight-viewport.height()));
    offsetX=clamp(x,0.f,max(0.f,widest-viewport.width()));
    int old=current;
    if(!fixedPaged() && !flowPaged()){
        current=pageAt(offsetY+viewport.height()*.5);
    }else if(!focusSide && !spreads.empty()){
        // Keep exact anchor page inside the active spread during pan/zoom.
        int si=activeSpread();
        if(si<0 || si>=int(spreads.size()) || !spreads[si].contains(current)){
            current=pageAt(offsetY+viewport.height()*.5);
        }
    }
    if(current!=old){
        pinnedTextPos={};
        followSearchHit=false;
        findPending=false;
    }
    if(current!=old || focusSide){sideFocus();buildWindowTitle();}
    if(current!=old && tracker.hasDocument()){
        tracker.onPageChanged(current,ReadingTracker::systemNow());
        if(stats.isDirty())queueStatsSave();
        syncStatsTimer();
    }
    queueSave();redraw();
}
void App::spreadExtent(double &top,float &height)const{
    top=0;height=0;
    int si=activeSpread();
    if(si<0 || si>=int(spreads.size()))return;
    top=pages[spreads[si].pages.front()].top;
    for(int p:spreads[si].pages){top=min(top,pages[p].top);height=max(height,pages[p].h);}
}
bool App::spreadOverflows()const{
    double top=0;float height=0;
    spreadExtent(top,height);
    return height+46.f>viewport.height();
}
// Page-at-a-time layouts scroll only inside an enlarged page and turn at its edges.
void App::scrollSpread(double dy){
    const int step=dy>0?1:-1;
    if(!spreadOverflows()){stepSpread(step);return;}
    double low=0,high=0;
    auto limits=[&]{
        double top=0;float height=0;
        spreadExtent(top,height);
        low=top-22;high=max(low,top+height+22-viewport.height());
    };
    limits();
    if(step>0?offsetY<high-1:offsetY>low+1){setOffsets(clamp(offsetY+dy,low,high),offsetX);return;}
    const int before=activeSpread();
    stepSpread(step);
    if(step<0 && activeSpread()!=before && spreadOverflows()){limits();setOffsets(high,offsetX);}
}
// Continuous scrolling eases towards its target once the reader picked a reading view.
void App::scrollBy(double dy){
    if(fixedPaged()){scrollSpread(dy);return;}
    if(!interactive() || flowPaged() || !(bookView.picked || focusView())){setOffsets(offsetY+dy,offsetX);return;}
    if(!gliding || fabs(offsetY-glideAt)>.5)glideTo=offsetY;
    glideTo=clamp(glideTo+dy,0.,max(0.,totalHeight-viewport.height()));
    glideAt=offsetY;gliding=true;
    SetTimer(hwnd,13,15,nullptr);
    glideStep();
}
void App::glideStep(){
    // Any other movement, such as a jump, drag or relayout, takes over.
    const double rest=glideTo-offsetY;
    if(gliding && doc && !horizontalView() && drag==Drag::None && popup==Popup::None && fabs(offsetY-glideAt)<=.5){
        const double before=offsetY;
        setOffsets(fabs(rest)<1.?glideTo:offsetY+rest*.32,offsetX);
        glideAt=offsetY;
        if(fabs(rest)>=1. && offsetY!=before)return;
    }
    gliding=false;
    if(hwnd)KillTimer(hwnd,13);
}
void App::jump(int page,bool keep){
    if(!doc || page<0 || page>=doc->total())return;
    int prevPage=current;
    if(keep && page!=current){
        jumps.push_back({offsetY,offsetX,current,currentTextPos()});
        if(jumps.size()>80)jumps.erase(jumps.begin());
    }
    if(page!=current){
        followSearchHit=false;
        findPending=false;
    }
    pinnedTextPos={};
    current=page;
    auto &p=pages[page];
    if(fixedPaged()){
        float spreadH=p.h;
        double top=p.top;
        if(p.spread>=0 && size_t(p.spread)<spreads.size() && spreads[p.spread].pages.size()==2){
            auto vis=visualSpreadOrder(spreads[p.spread],comic.dir);
            spreadH=max(pages[vis[0]].h,pages[vis[1]].h);
            top=min(pages[vis[0]].top,pages[vis[1]].top);
        }
        setOffsets(top-max(22.f,(viewport.height()-spreadH)*.5f),max(0.f,(widest-viewport.width())*.5f),true);
    }else{
        setOffsets(p.top-max(22.f,(viewport.height()-p.h)*.5f),max(0.f,(widest-viewport.width())*.5f),true);
    }
    if(current!=prevPage && tracker.hasDocument()){
        tracker.onPageChanged(current,ReadingTracker::systemNow());
        if(stats.isDirty())queueStatsSave();
        syncStatsTimer();
    }
}
void App::restoreJump(){
    if(!doc || jumps.empty())return;
    auto saved=jumps.back();jumps.pop_back();
    int target=saved.page;
    if(flowDoc() && saved.text.valid())target=pageForTextPos(*doc,saved.text).first;
    if(!flowPaged() && target==saved.page && pageAt(saved.y+viewport.height()*.5)==target)
        setOffsets(saved.y,saved.x,true);
    else jump(target,false);
    if(flowDoc() && doc->pages[current].contains(saved.text))pinnedTextPos=saved.text;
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
        case Tab::Notes:{
            if(activeNoteId.empty())return;
            int idx=-1;
            for(size_t i=0;i<noteResults.size();++i)
                if(notes.all()[noteResults[i]].id==activeNoteId){idx=int(i);break;}
            if(idx<0)return;
            top=idx*94.f+6;bottom=top+94;break;
        }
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
    bool was=visibleSidebar;
    if(focusView())focusSide=force||!focusSide; // temporary, the usual sidebar choice stays
    else settings.sidebar=force||!settings.sidebar;
    reflow();sideFocus();queueSave();redraw();
    if(flowDoc() && (reflowing || was!=visibleSidebar))scheduleRelayout(false,false);
}
void App::chooseTab(Tab next){
    if(!doc)return;
    if(tab==Tab::Search)endSearch();
    tab=next;sidebarY=0;toggleSide(true);
}
void App::bookmark(int n){
    if(!doc || n<0 || n>=doc->total())return;
    if(flowDoc()){
        auto it=std::find_if(flowMarks.begin(),flowMarks.end(),[&](const FlowBookmark &bm){return bm.page==n;});
        if(it!=flowMarks.end()){
            flowMarks.erase(it);
            syncFlowMarksPages();
            notice(L"已移除第 "+to_wstring(n+1)+L" 页的书签");
        }else if(flowMarks.size()<maxBookmarks){
            const auto &p=doc->pages[n];
            wstring snip;
            auto tx=texts.find(n);
            if(tx!=texts.end() && tx->second.text)snip=oneLine(tx->second.text->plain,24);
            auto pos=n==current && pinnedTextPos.image && p.contains(pinnedTextPos)?pinnedTextPos:p.startPos();
            flowMarks.push_back({pos,n,std::move(snip)});
            std::sort(flowMarks.begin(),flowMarks.end(),[](const FlowBookmark &a,const FlowBookmark &b){return a.pos<b.pos;});
            syncFlowMarksPages();
            notice((settings.remember?L"已添加书签":L"临时书签 · 已关闭阅读记录")+wstring(L" · 第 ")+to_wstring(n+1)+L" 页");
        }else notice(L"本书的书签数量已到上限");
        queueSave();redraw();return;
    }
    if(record.marks.erase(n))notice(L"已移除第 "+to_wstring(n+1)+L" 页的书签");
    else if(record.marks.size()<maxBookmarks){
        record.marks.insert(n);
        notice((settings.remember?L"已添加书签":L"临时书签 · 已关闭阅读记录")+wstring(L" · 第 ")+to_wstring(n+1)+L" 页");
    }else notice(L"本书的书签数量已到上限");
    queueSave();redraw();
}
void App::beginSearch(){
    if(!doc)return;
    bool was=visibleSidebar;
    if(tab!=Tab::Search){
        sidebarWasOpen=settings.sidebar;
        priorTab=tab;tab=Tab::Search;sidebarY=0;
        reflow();sideFocus();
        // The search panel is wider even when the sidebar was already open.
        if(flowDoc() && (reflowing || was!=visibleSidebar || !currentFlowParams().sameLayout(doc->flowParams)))
            scheduleRelayout(false,false);
    }
    requestEdit(Edit::Search);
    redraw();
}
void App::find(const wstring &needle){
    query=oneLine(needle,180);
    matchToRestore=0;
    ++findToken;
    matches.clear();activeMatch=-1;matchScan=0;matchSkipped=0;
    matchCapped=false;findPending=false;searching=!query.empty();sidebarY=0;
    followSearchHit=searching;
    worker->search(query,findToken);
    redraw();
}
void App::endSearch(){
    if(tab!=Tab::Search)return;
    bool was=visibleSidebar;
    if(hwnd)KillTimer(hwnd,4);
    clearFocus();setEntry(Edit::Search,L"");find({});
    tab=priorTab;sidebarY=0;settings.sidebar=sidebarWasOpen;reflow();sideFocus();redraw();
    if(flowDoc() && (reflowing || was!=visibleSidebar || !currentFlowParams().sameLayout(doc->flowParams)))
        scheduleRelayout(false,false);
}
void App::goMatch(int index,bool move){
    int n=int(matches.size());if(!n || !doc)return;
    matchToRestore=0;
    activeMatch=((index%n)+n)%n;
    auto &m=matches[activeMatch];
    if(move && m.page!=current)jump(m.page,false);
    followSearchHit=false;
    findPending=move;
    if(move)focusMatch();
    sideFocus();redraw();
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
    int i=pageAtPoint(p);
    if(precise && !paperRect(i).has(p))return {};
    auto t=texts.find(i);
    if(t==texts.end() || !t->second.text)return {};
    return {i,t->second.text->nearest(paperPoint(i,p),precise)};
}
const Link *App::hitLink(Point point)const{
    if(!doc || !viewport.has(point))return nullptr;
    int i=pageAtPoint(point);
    auto t=texts.find(i);if(t==texts.end() || !t->second.text)return nullptr;
    auto p=paperPoint(i,point);
    for(auto &link:t->second.text->links)if(link.area.has(p))return &link;
    return nullptr;
}
wstring App::copiedText()const{
    if(!doc || !doc->canCopy || !selection.active)return {};
    int first=min(selection.start.page,selection.end.page),last=max(selection.start.page,selection.end.page);
    if(first<0 || last>=doc->total())return {};
    wstring result;
    int previous=-1;
    for(int p=first;p<=last;++p){
        if(!texts.contains(p))return {};
        auto range=selected(p);if(!range || range->end<=range->start)continue;
        auto &s=texts.at(p).text->plain;
        // Join adjacent chapter slices using the original whitespace. The
        // gutter of a spread need not coincide with a paragraph boundary.
        if(previous>=0){
            const auto &left=doc->pages[previous], &right=doc->pages[p];
            const auto &gap=texts.at(previous).text->separatorAfter;
            if(flowDoc() && p==previous+1 && left.part>=0 && left.part==right.part &&
               (left.textEnd==right.textStart || !gap.empty()))
                result+=gap;
            else
                result+=L"\r\n";
        }
        result+=s.substr(range->start,range->end-range->start);
        previous=p;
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
