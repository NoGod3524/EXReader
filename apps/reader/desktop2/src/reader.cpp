// SPDX-License-Identifier: MIT
#include "reader.h"
#include "epub.h"
#include "tiles.h"
#include <bit>
#include <chrono>
#include <cwctype>
#include <cstring>

namespace desk {
fs::path applicationRoot(){
    vector<wchar_t> name(32768);
    DWORD size=GetModuleFileNameW(nullptr,name.data(),DWORD(name.size()));
    if(!size || size>=name.size()) throw std::runtime_error("application directory unavailable");
    return fs::path(wstring(name.data(),size)).parent_path();
}
wstring fromUTF8(const char *s,size_t n){
    if(!s || !n || n>INT_MAX)return {};
    int len=MultiByteToWideChar(CP_UTF8,0,s,int(n),nullptr,0);
    wstring w(len,L'\0');
    if(len)MultiByteToWideChar(CP_UTF8,0,s,int(n),w.data(),len);
    return w;
}
wstring fromUTF8(const char *s){return s ? fromUTF8(s,std::strlen(s)) : wstring();}
string utf8(const wstring &w){
    if(w.empty() || w.size()>INT_MAX)return {};
    int len=WideCharToMultiByte(CP_UTF8,0,w.data(),int(w.size()),nullptr,0,nullptr,nullptr);
    string s(len,'\0');
    if(len)WideCharToMultiByte(CP_UTF8,0,w.data(),int(w.size()),s.data(),len,nullptr,nullptr);
    return s;
}
static bool blank(wchar_t c){
    return iswspace(c) || c==0 || c==0xa0 || c==0x3000 || (c>=0x2000 && c<=0x200b);
}
wstring oneLine(wstring s,size_t limit){
    wstring out;
    bool pending=false;
    for(wchar_t ch:s){
        if(ch<32 || blank(ch)){pending=true;continue;}
        if((ch>=0x202a&&ch<=0x202e) || (ch>=0x2066&&ch<=0x2069))continue;
        if(out.size()>=limit && !IS_LOW_SURROGATE(ch)){out+=L"…";break;}
        if(!out.empty() && pending)out+=L' ';
        pending=false;
        out+=ch;
    }
    return out;
}
wstring folded(wstring s){
    for(auto &ch:s)if(ch>=0xff01 && ch<=0xff5e)ch-=0xfee0;
    return pathKey(std::move(s));
}
wstring pathKey(wstring s){
    CharLowerBuffW(s.data(),DWORD(s.size()));
    return s;
}
wstring restorePathKey(const wstring &key,const wstring &fileName){
    // Compare as strings: a folded "／" or "：" in the name would split fs::path.
    const wstring tail=folded(fileName);
    if(tail.empty() || key.size()<=tail.size())return key;
    const size_t at=key.size()-tail.size();
    if((key[at-1]!=L'\\' && key[at-1]!=L'/') || folded(key.substr(at))!=tail)return key;
    return key.substr(0,at)+pathKey(fileName);
}
static bool slashAt(const wstring &s,size_t i){return i<s.size() && (s[i]==L'\\' || s[i]==L'/');}
fs::path absolutePath(const fs::path &path,std::error_code &ec){
    ec.clear();
    const wstring s=path.wstring();
    if(slashAt(s,0) && slashAt(s,1)){
        // MinGW's fs::absolute drops one slash and turns "\\server\share" into "C:\server\share".
        vector<wchar_t> full(32768);
        const DWORD size=GetFullPathNameW(s.c_str(),DWORD(full.size()),full.data(),nullptr);
        if(size && size<full.size())return wstring(full.data(),size);
        ec=std::make_error_code(std::errc::invalid_argument);
        return {};
    }
    auto full=fs::absolute(path,ec).lexically_normal();
    return ec?fs::path{}:full;
}
fs::path absolutePath(const fs::path &path){
    std::error_code ec;
    auto full=absolutePath(path,ec);
    return ec?path:full;
}
bool isFullFilePath(const fs::path &path){
    const wstring s=path.wstring();
    const bool extended=s.starts_with(L"\\\\?\\");
    // Windows takes the rest of a "\\?\" path literally: no "/" and no empty names.
    if(extended && (s.find(L'/')!=wstring::npos || s.find(L"\\\\",4)!=wstring::npos))return false;
    auto fileAfter=[&](size_t i){return slashAt(s,i) && s.find_first_not_of(L"\\/",i)!=wstring::npos;};
    size_t at=extended?4:0;
    if(s.size()>at+1 && s[at+1]==L':'){
        const wchar_t drive=s[at];
        return ((drive>=L'A' && drive<=L'Z') || (drive>=L'a' && drive<=L'z')) && fileAfter(at+2);
    }
    if(extended){
        // Of the device names, only "Volume{GUID}" and "UNC" lead to ordinary files.
        const wstring volume=L"volume{xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx}",hex=L"0123456789abcdef";
        const wstring name=pathKey(s.substr(4,volume.size()));
        if(std::equal(name.begin(),name.end(),volume.begin(),volume.end(),[&](wchar_t c,wchar_t v){
            return v==L'x'?hex.find(c)!=wstring::npos:c==v;
        }))return fileAfter(4+volume.size());
        if(!name.starts_with(L"unc\\"))return false;
        at=8;
    }else if(slashAt(s,0) && slashAt(s,1))at=2;
    else return false;
    for(int part=0;part<2;++part){ // server, share
        const size_t end=s.find_first_of(L"\\/",at);
        if(end==wstring::npos)return false;
        const wstring name=s.substr(at,end-at);
        if(name.empty() || name==L"." || name==L".." || name.find_first_of(L"<>:\"|?*")!=wstring::npos)return false;
        at=end+1;
    }
    return fileAfter(at-1);
}
bool confirmedAbsent(const fs::path &path){
    // An offline share or unmapped drive can answer "path not found", so check the drive first.
    const wstring s=path.wstring();
    size_t at=0;
    if(slashAt(s,0) && slashAt(s,1)){
        if(s.size()<4 || (s[2]!=L'?' && s[2]!=L'.') || !slashAt(s,3))return false;
        at=4; // "\\?\C:\" or "\\.\C:\"
    }
    if(s.size()<at+3 || s[at+1]!=L':' || !slashAt(s,at+2))return false;
    const wchar_t root[]={s[at],L':',L'\\',0};
    const UINT drive=GetDriveTypeW(root);
    if(drive==DRIVE_UNKNOWN || drive==DRIVE_NO_ROOT_DIR || drive==DRIVE_REMOTE)return false;
    if(GetFileAttributesW(path.c_str())!=INVALID_FILE_ATTRIBUTES)return false;
    const DWORD code=GetLastError();
    // Folding "？" gives a name with "?", which Windows rejects because no file can have it.
    return code==ERROR_FILE_NOT_FOUND || code==ERROR_PATH_NOT_FOUND || code==ERROR_INVALID_NAME;
}
wstring shortTitle(const fs::path &path){return oneLine(path.stem().wstring());}
wstring sizeString(u64 n){
    wchar_t s[64];
    if(n>=1024*1024)swprintf(s,64,L"%.1f MB",double(n)/(1024*1024));
    else swprintf(s,64,L"%llu KB",(unsigned long long)((n+1023)/1024));
    return s;
}
wstring messageFor(exr_status code){
    switch(code){
    case EXR_PASSWORD:return L"需要正确的打开密码。";
    case EXR_IO:return L"无法读取这份文件，请检查文件位置和访问权限。";
    case EXR_LIMIT:return L"文档大小或页面复杂度超出了引擎的处理范围。";
    case EXR_MEMORY:return L"可用内存不足，请关闭其他文档后重试。";
    case EXR_UNSUPPORTED:return L"当前引擎不支持这份文档的格式或保护方式。";
    case EXR_FONT:return L"无法读取页面所需的字体。";
    case EXR_ARGUMENT:return L"请选择支持的文档、电子书或漫画。";
    default:return L"请确认文件完整且扩展名与内容相符。";
    }
}
Point Paper::rotate(Point p,int a) const{
    switch(a&3){
    case 1:return {float(height)-p.y,p.x};
    case 2:return {float(width)-p.x,float(height)-p.y};
    case 3:return {p.y,float(width)-p.x};
    default:return p;
    }
}
Point Paper::inverse(Point p,int a) const{
    switch(a&3){
    case 1:return {p.y,float(height)-p.x};
    case 2:return {float(width)-p.x,float(height)-p.y};
    case 3:return {float(width)-p.y,p.x};
    default:return p;
    }
}
size_t PageText::memory() const{
    size_t bytes=(plain.capacity()+separatorAfter.capacity())*sizeof(wchar_t)+
                 glyphs.capacity()*sizeof(Glyph)+links.capacity()*sizeof(Link);
    for(auto &link:links)bytes+=link.uri.capacity()*2;
    return bytes;
}
int PageText::nearest(Point p,bool exact) const{
    int index=-1;
    float minDist=std::numeric_limits<float>::max();
    for(size_t i=0;i<glyphs.size();++i){
        const auto &r=glyphs[i].area;
        if(exact && !r.pad(-.8f,-.8f).has(p))continue;
        float x=p.x-clamp(p.x,r.l,r.r),y=p.y-clamp(p.y,r.t,r.b);
        float cx=r.cx()-p.x,cy=r.cy()-p.y;
        float distance=((glyphs[i].flowFlags & EXR_GLYPH_VERTICAL) ? 4*x*x+y*y : x*x+4*y*y)
                         +.0005f*(cx*cx+cy*cy);
        if(distance<minDist){minDist=distance;index=int(i);}
    }
    return index;
}
Range PageText::word(int glyph) const{
    if(glyph<0 || size_t(glyph)>=glyphs.size())return {};
    auto &g=glyphs[glyph];
    Range r{g.start,g.end};
    auto kind=[](wchar_t c){return (c>=0x3400 && c<=0x9fff) ? 2 :
        (iswalnum(c) || c==L'_' || c==L'-') ? 1 : 0;};
    int match=kind(plain[r.start]);
    if(match){
        while(r.start && kind(plain[r.start-1])==match)--r.start;
        while(size_t(r.end)<plain.size() && kind(plain[r.end])==match)++r.end;
    }
    return r;
}
vector<Match> PageText::find(int page,const wstring &needle,size_t limit) const{
    // Fold full-width Latin and ignore artificial line breaks and soft hyphens
    // on both sides, preserving a lookup back to the original UTF-16 offsets
    // used by the selection UI.
    auto ignored=[](wchar_t c){return blank(c) || c==0xad;};
    wstring target=folded(needle);
    target.erase(std::remove_if(target.begin(),target.end(),ignored),target.end());
    vector<Match> hits;
    if(target.empty() || plain.empty() || !limit)return hits;
    wstring haystack=folded(plain);
    vector<int> offsets;offsets.reserve(haystack.size());
    for(size_t i=0;i<haystack.size();++i){
        if(ignored(haystack[i]))continue;
        haystack[offsets.size()]=haystack[i];
        offsets.push_back(int(i));
    }
    haystack.resize(offsets.size());
    size_t pos=0;
    while(hits.size()<limit && (pos=haystack.find(target,pos))!=wstring::npos){
        Match m;
        m.page=page;m.start=offsets[pos];m.end=offsets[pos+target.size()-1]+1;
        int begin=max(0,m.start-13),end=min(int(plain.size()),m.end+37);
        if(begin>0 && IS_LOW_SURROGATE(plain[begin]))--begin;
        if(size_t(end)<plain.size() && IS_LOW_SURROGATE(plain[end]))++end;
        m.snippet=(begin ? L"…" : L"")+oneLine(plain.substr(begin,end-begin),75);
        hits.push_back(std::move(m));
        pos+=target.size();
    }
    return hits;
}

class FontCatalog {
    fs::path assetsDir,sysDir;
    // Reuse the live document's font without keeping old typefaces alive.
    std::pair<int,int> lastKey{};
    std::weak_ptr<exr_font> last;
    friend exr_font *createFallbackFont();
    exr_font *build(int cjkId,int latinId){
        // Keep each read handle with the mapping so the backing file cannot
        // be rewritten while a layout, pager or fixed document still uses it.
        using File=std::unique_ptr<void,decltype(&CloseHandle)>;
        using View=std::unique_ptr<void,decltype(&UnmapViewOfFile)>;
        struct Mapping {File file;View view;};
        auto data=std::make_unique<vector<Mapping>>();
        vector<exr_font_input> inputs;
        std::set<std::pair<wstring,unsigned>> seen;
        size_t totalBytes=0;
        constexpr size_t maxBytes=114u*1024u*1024u;
        constexpr size_t maxFaces=32u;
        auto add=[&](const fs::path &file,unsigned index=0){
            if(inputs.size()>=maxFaces)return false;
            std::pair<wstring,unsigned> id{pathKey(file.wstring()),index};
            if(seen.contains(id))return false;
            HANDLE in=CreateFileW(file.c_str(),GENERIC_READ,FILE_SHARE_READ|FILE_SHARE_DELETE,
                                  nullptr,OPEN_EXISTING,FILE_ATTRIBUTE_NORMAL,nullptr);
            if(in==INVALID_HANDLE_VALUE)return false;
            File handle(in,CloseHandle);
            LARGE_INTEGER n{};
            const bool valid=GetFileSizeEx(in,&n) && n.QuadPart>0 && n.QuadPart<=36*1024*1024 &&
                             size_t(n.QuadPart)<=maxBytes-totalBytes;
            HANDLE map=valid?CreateFileMappingW(in,nullptr,PAGE_READONLY,0,0,nullptr):nullptr;
            if(!map)return false;
            const size_t sz=size_t(n.QuadPart);
            View bytes(MapViewOfFile(map,FILE_MAP_READ,0,0,sz),UnmapViewOfFile);
            CloseHandle(map);
            if(!bytes)return false;
            seen.insert(std::move(id));
            totalBytes+=sz;
            data->push_back({std::move(handle),std::move(bytes)});
            inputs.push_back({data->back().view.get(),sz,index});
            return true;
        };
        auto addOption=[&](const FontOption &opt){
            if(opt.id==0)return;
            const auto &dir=opt.bundled?assetsDir:sysDir;
            if(dir.empty())return;
            for(int i=0;i<4;++i)if(opt.files[i])add(dir/opt.files[i],opt.faceIndex);
        };
        // Prioritize explicitly selected Latin & CJK fonts first so both
        // exr_font_order CSS family matching and default fallback pick them.
        if(latinId!=0)addOption(findLatinFont(latinId));
        if(cjkId!=0)addOption(findCjkFont(cjkId));
        if(!sysDir.empty())add(sysDir/L"msyh.ttc");
        // Reserve pan-CJK coverage before secondary faces use the font budget.
        // Explicit choices and the default Windows text face stay first.
        bool bundledCjk = cjkId == 7 || add(assetsDir/L"NotoSansCJKsc-Regular.otf");
        if(!sysDir.empty()){
            add(sysDir/L"msyhbd.ttc");
            add(sysDir/L"simhei.ttf");
            add(sysDir/L"simsun.ttc");
            if(!bundledCjk){
                if(!add(sysDir/L"YuGothR.ttc"))add(sysDir/L"msgothic.ttc");
                add(sysDir/L"malgun.ttf");
            }
            // Arabic / Hebrew RTL coverage.
            add(sysDir/L"arial.ttf");
            add(sysDir/L"arialbd.ttf");
        }
        for(auto style:{"Regular","Bold","Italic","BoldItalic"})
            add(assetsDir/(string("LiberationSans-")+style+".ttf"));
        for(auto family:{"Serif","Fixed"})for(auto style:{"","Bold","Italic","BoldItalic"})
            add(assetsDir/(string("Foxit")+family+style+".pfb"));
        add(assetsDir/"FoxitSymbol.pfb");
        add(assetsDir/"FoxitDingbats.pfb");
        if(!sysDir.empty()){
            add(sysDir/L"cambria.ttc",1);
            add(sysDir/L"calibri.ttf");
            add(sysDir/L"seguiemj.ttf");
        }
        add(assetsDir/L"Roboto-Regular.ttf");
        add(assetsDir/L"NotoSans-Regular.ttf");
        add(assetsDir/L"FontAwesome5Free-Solid.otf");
        if(!sysDir.empty()){
            add(sysDir/L"calibril.ttf");
            add(sysDir/L"mangal.ttf");
        }
        exr_font *font=nullptr;
        exr_error err{};
        // Older 3.42 DLLs still support the original copying constructor.
        const auto borrow=std::bit_cast<decltype(&exr_font_create_borrowed)>(
            GetProcAddress(GetModuleHandleW(L"libexreader.dll"),"exr_font_create_borrowed"));
        auto release=[](void *p){delete static_cast<vector<Mapping>*>(p);};
        while(!inputs.empty()){
            auto status=borrow?borrow(inputs.data(),inputs.size(),data.get(),release,&font,&err)
                              :exr_font_create(inputs.data(),inputs.size(),&font,&err);
            if(status==EXR_OK){
                if(borrow)data.release();
                return font;
            }
            inputs.pop_back();
            data->pop_back();
        }
        return nullptr;
    }
public:
    FontCatalog():assetsDir(applicationRoot()/L"assets"/L"fonts"){
        wchar_t windows[MAX_PATH+1]{};
        if(GetWindowsDirectoryW(windows,MAX_PATH))sysDir=fs::path(windows)/L"Fonts";
    }
    shared_ptr<exr_font> get(int cjkId,int latinId){
        if(!fontOptionAvailable(findCjkFont(cjkId),assetsDir,sysDir))cjkId=0;
        if(!fontOptionAvailable(findLatinFont(latinId),assetsDir,sysDir))latinId=0;
        std::pair<int,int> key{cjkId,latinId};
        if(key==lastKey)if(auto cached=last.lock())return cached;
        shared_ptr<exr_font> f(build(cjkId,latinId),exr_font_free);
        if(!f && (cjkId!=0 || latinId!=0))return get(0,0);
        lastKey=key;
        last=f;
        return f;
    }
};
exr_font *createFallbackFont(){
    return FontCatalog().build(0,0);
}
static exr_control cancellable(std::atomic<bool> &stop){
    exr_control ctrl{};
    ctrl.context=&stop;
    ctrl.cancelled=[](void *ctx)->int{return static_cast<std::atomic<bool>*>(ctx)->load(std::memory_order_relaxed);};
    return ctrl;
}

class Document {
    HANDLE file=INVALID_HANDLE_VALUE;
    shared_ptr<exr_font> fixedFallback;
    exr_fixed_document *pdf=nullptr;
    std::unique_ptr<FlowDocument> flow;
    AdaptiveTiles tiles;
    BY_HANDLE_FILE_INFORMATION info{};
    static exr_status readBytes(void *ctx,uint64_t at,void *out,size_t n,size_t *got){
        auto self=static_cast<Document*>(ctx);
        *got=0;
        BY_HANDLE_FILE_INFORMATION now{};
        if(!GetFileInformationByHandle(self->file,&now) ||
           CompareFileTime(&self->info.ftLastWriteTime,&now.ftLastWriteTime) ||
           self->info.nFileSizeHigh!=now.nFileSizeHigh || self->info.nFileSizeLow!=now.nFileSizeLow)return EXR_IO;
        LARGE_INTEGER start;start.QuadPart=at;
        DWORD copied=0;
        if(!SetFilePointerEx(self->file,start,nullptr,FILE_BEGIN) ||
           !ReadFile(self->file,out,DWORD(min<size_t>(n,0x7fffffffu)),&copied,nullptr))return EXR_IO;
        *got=copied;return EXR_OK;
    }
    void outline(exr_control ctrl){
        exr_pdf_navigation_item *data=nullptr;
        exr_pdf_mcid_ref *refs=nullptr;
        size_t count=0,nrefs=0;
        exr_error err{};
        if(exr_pdf_document_navigation(pdf,&ctrl,&data,&count,&refs,&nrefs,&err)!=EXR_OK)return;
        auto freeNav=[&](exr_pdf_navigation_item *p){exr_pdf_navigation_free(p,count);};
        std::unique_ptr<exr_pdf_navigation_item,decltype(freeNav)> owner(data,freeNav);
        exr_free(refs);
        vector<int> depths(min<size_t>(count,20000));
        for(size_t i=0;i<depths.size();++i){
            auto &item=data[i];
            if(item.tagged)continue;
            depths[i]=item.parent<i ? min(6,depths[item.parent]+1):0;
            wstring title=oneLine(fromUTF8(item.title));
            if(!title.empty())book->chapters.push_back({std::move(title),item.page<book->pages.size()?int(item.page):-1,depths[i]});
        }
    }
public:
    shared_ptr<Book> book=make_shared<Book>();
    ~Document(){
        flow.reset();
        if(pdf)exr_fixed_free(pdf);
        if(file!=INVALID_HANDLE_VALUE)CloseHandle(file);
    }
    exr_status load(const fs::path &path,const string &password,FontCatalog &catalog,const FlowParams &flowParams,exr_control ctrl,bool comicZip){
        const auto *format=formatOf(path,comicZip);
        if(!format)return EXR_ARGUMENT;
        book->kind=format->kind;
        file=CreateFileW(path.c_str(),GENERIC_READ,FILE_SHARE_READ|FILE_SHARE_WRITE|FILE_SHARE_DELETE,
                         nullptr,OPEN_EXISTING,FILE_FLAG_RANDOM_ACCESS,nullptr);
        if(file==INVALID_HANDLE_VALUE || !GetFileInformationByHandle(file,&info))return EXR_IO;
        auto &b=*book;
        b.path=path;
        b.bytes=(u64(info.nFileSizeHigh)<<32)|info.nFileSizeLow;
        b.stamp=(u64(info.ftLastWriteTime.dwHighDateTime)<<32)|info.ftLastWriteTime.dwLowDateTime;
        if(!b.bytes)return EXR_FORMAT;
        vector<uchar> inputBytes;
        if(b.kind!=EXR_PDF && b.kind!=EXR_EPUB){
            // The non-streaming SDK entry points take at most EXR_MAX_INPUT.
            if(b.bytes>128ull*1024*1024)return EXR_LIMIT;
            inputBytes.resize(size_t(b.bytes));
            for(size_t at=0;at<inputBytes.size();){
                if(ctrl.cancelled && ctrl.cancelled(ctrl.context))return EXR_CANCELLED;
                size_t got=0;
                auto size=min<size_t>(1024*1024,inputBytes.size()-at);
                auto st=readBytes(this,at,inputBytes.data()+at,size,&got);
                if(st!=EXR_OK || !got)return EXR_IO;
                at+=got;
            }
        }
        if(b.kind==EXR_CBZ){
            auto status=prepareComic(path,inputBytes,ctrl);
            if(status!=EXR_OK)return status;
        }
        shared_ptr<exr_font> fallback;
        if(b.kind!=EXR_CBZ)fallback=catalog.get(flowParams.style.cjkFont,flowParams.style.latinFont);
        b.fontCount=int(exr_font_count(fallback.get()));
        if(!isFixed(b.kind)){
            flow=std::make_unique<FlowDocument>();
            exr_source input{};
            input.size=b.bytes;input.context=this;input.control=ctrl;
            input.read_at=[](void *self,uint64_t offset,void *buf,size_t n)->size_t{
                size_t got=0;
                return readBytes(self,offset,buf,n,&got)==EXR_OK ? got : 0;
            };
            return flow->open(b,fallback,input,inputBytes,flowParams);
        }
        exr_pdf_security_info security{};
        security.struct_size=sizeof(security);
        exr_fixed_open_options open{};
        open.struct_size=sizeof(open);
        fixedFallback=std::move(fallback);
        open.fallback_font=fixedFallback.get();
        open.pdf_password=password.empty()?nullptr:password.data();
        open.pdf_password_size=password.size();
        open.pdf_security=&security;
        open.control=ctrl;
        exr_byte_source source{readBytes,this,b.bytes,128*1024,4*1024*1024};
        exr_error err{};
        auto st=b.kind==EXR_PDF ? exr_fixed_open_source(EXR_PDF,&source,&open,&pdf,&err)
            : exr_fixed_open_memory(b.kind,inputBytes.data(),inputBytes.size(),&open,&pdf,&err);
        if(st!=EXR_OK)return st;
        b.locked=security.encrypted;
        b.canCopy=!b.locked || security.owner_authenticated || (security.permissions&EXR_PDF_PERMIT_COPY);
        b.canAnnotate=!b.locked || security.owner_authenticated || (security.permissions&EXR_PDF_PERMIT_ANNOTATE);
        b.canSpeak=!b.locked || security.owner_authenticated ||
                   (security.permissions&(EXR_PDF_PERMIT_COPY|EXR_PDF_PERMIT_ACCESSIBILITY))!=0;
        const auto count=exr_fixed_page_count(pdf);
        if(!count)return EXR_FORMAT;
        if(count>200000)return EXR_LIMIT;
        b.title=oneLine(fromUTF8(exr_fixed_title(pdf)));
        if(b.title.empty())b.title=shortTitle(path);
        b.pages.reserve(count);
        size_t valid=0;
        for(size_t i=0;i<count;++i){
            if(ctrl.cancelled(ctrl.context))return EXR_CANCELLED;
            const exr_fixed_page *p=nullptr;
            exr_viewport v{};
            Paper sheet;
            if(exr_fixed_page_at(pdf,i,&ctrl,&p,&err)==EXR_OK && p &&
               exr_viewport_create(&p->geometry,1,&v,&err)==EXR_OK &&
               v.width>0 && v.width<1e7 && v.height>0 && v.height<1e7){
                sheet.width=v.width;sheet.height=v.height;
                std::copy_n(v.matrix,6,sheet.matrix.begin());
                sheet.label=oneLine(fromUTF8(p->label),48);
                ++valid;
            }else sheet.usable=false;
            b.pages.push_back(std::move(sheet));
        }
        if(!valid)return EXR_FORMAT;
        if(b.kind==EXR_PDF)outline(ctrl);
        return EXR_OK;
    }
    bool isFlow()const{return bool(flow);}
    bool supportsEnhance()const{return !flow;}
    exr_status relayout(const FlowParams &nextFlow,const shared_ptr<exr_font> &font,TextPos anchor,exr_control ctrl,
                        int &outPage,float &outFrac,vector<FlowBookmark> &bookmarks,shared_ptr<Book> &outBook){
        if(!flow)return EXR_UNSUPPORTED;
        auto copy=make_shared<Book>(*book);
        auto st=flow->relayout(*copy,font,nextFlow,anchor,ctrl,outPage,outFrac,bookmarks);
        if(st==EXR_OK){book=copy;outBook=copy;}
        return st;
    }
    bool recolor(const FlowParams &nextFlow,shared_ptr<Book> &outBook){
        if(!flow || !flow->recolor(nextFlow))return false;
        auto copy=make_shared<Book>(*book);
        copy->flowParams=nextFlow;
        book=copy;outBook=copy;
        return true;
    }
    exr_status render(const Key &key,Pixels &out,exr_control control,int &smallerEdge){
        if(key.page<0 || key.page>=book->total())return EXR_ARGUMENT;
        if(flow)return flow->render(key,out,control);
        auto &p=book->pages[key.page];
        if(!p.usable)return EXR_FORMAT;
        exr_fixed_render_options opts{};
        opts.channels=4;opts.background=0xffffffffu;opts.control=control;
        return tiles.render(pdf,key,key.width/p.width,opts,out,nullptr,
                            key.type==Work::Paint ? &smallerEdge : nullptr);
    }
    exr_status analyzeCrop(int page,CropBox &out,exr_control control){
        out={};
        if(page<0 || page>=book->total())return EXR_ARGUMENT;
        if(flow)return EXR_UNSUPPORTED;
        auto &p=book->pages[page];
        if(!p.usable || p.width<=0 || p.height<=0)return EXR_FORMAT;
        const double maxDim=max(p.width,p.height);
        const double aspect=max(p.width/p.height,p.height/p.width);
        int w=0,h=0;
        if(aspect>3.0 && p.height>p.width){
            // Tall vertical webtoon strip: preserve enough horizontal precision for side margins.
            w=clamp(int(min(p.width,160.0)),32,200);
            h=clamp(int(floor(p.height*(double(w)/p.width))),32,2048);
        }else{
            double sc=min(2.0,420.0/maxDim);
            // Floor prevents a 1px white EXReader background sliver from ceil() rounding on dark-bordered PDFs.
            w=clamp(int(floor(p.width*sc)),16,420);
            h=clamp(int(floor(p.height*(double(w)/p.width))),16,800);
        }
        Pixels px;
        exr_fixed_render_options opts{};
        opts.channels=4;opts.background=0xffffffffu;opts.control=control;
        Key key{Work::Crop,page,w,0,0,w,h};
        auto st=tiles.render(pdf,key,double(w)/p.width,opts,px,nullptr,nullptr);
        if(st!=EXR_OK)return st;
        out=analyzeCropBox(px);
        return EXR_OK;
    }
    exr_status extract(int page,PageText &out,exr_control control,bool geometry){
        if(page<0 || page>=book->total())return EXR_ARGUMENT;
        if(flow)return flow->extract(page,out,control,geometry);
        exr_error err{};
        exr_fixed_text *raw=nullptr;
        auto status=exr_fixed_load_text(pdf,page,&control,&raw,&err);
        if(status!=EXR_OK && status!=EXR_NO_TEXT_LAYER)return status;
        std::unique_ptr<exr_fixed_text,decltype(&exr_fixed_text_free)> text(raw,&exr_fixed_text_free);
        const auto &paper=book->pages[page];
        if(raw){
            size_t bytes=0;
            auto data=exr_fixed_text_string(raw,&bytes);
            if(bytes>16*1024*1024)return EXR_LIMIT;
            out.plain=fromUTF8(data,bytes);
            if(!geometry)return EXR_OK;
            size_t count=0;
            auto regions=exr_fixed_text_regions(raw,&count);
            if(count>350000)return EXR_LIMIT;
            vector<int> index(bytes+1);
            int units=0;
            for(size_t i=0;i<bytes;++i){
                index[i]=units;
                auto c=static_cast<unsigned char>(data[i]);
                if(c>=240)units+=2;
                else if((c&192)!=128)++units;
            }
            index[bytes]=units;
            if(units!=int(out.plain.size()))return EXR_ENCODING;
            out.glyphs.reserve(count);
            for(size_t i=0;i<count;++i){
                auto &r=regions[i];
                if((r.flags&EXR_REGION_INVISIBLE) || r.end>bytes || r.end<=r.start)continue;
                Glyph g;
                g.start=index[r.start];g.end=index[r.end];
                Rect b{1e12f,1e12f,-1e12f,-1e12f};
                for(int j=0;j<4;++j){
                    auto pt=paper.toPage(r.quad[j*2],r.quad[j*2+1]);
                    g.points[j]=pt;
                    b.l=min(b.l,pt.x);b.t=min(b.t,pt.y);b.r=max(b.r,pt.x);b.b=max(b.b,pt.y);
                }
                if(b.width()>0 && b.height()>0 && g.end>g.start){g.area=b;out.glyphs.push_back(g);}
            }
        }
        if(!geometry || book->kind!=EXR_PDF)return EXR_OK;
        exr_page_annotation *items=nullptr;
        size_t count=0;
        if(exr_fixed_load_annotations(pdf,page,&control,&items,&count,&err)==EXR_OK){
            auto release=[&](exr_page_annotation *a){exr_page_annotations_free(a,count);};
            std::unique_ptr<exr_page_annotation,decltype(release)> owner(items,release);
            for(size_t i=0;i<min<size_t>(count,8192);++i){
                auto &a=items[i];
                if(!a.kind || std::strcmp(a.kind,"Link"))continue;
                Link l;
                for(size_t j=0;j<a.property_count;++j){
                    auto &prop=a.properties[j];
                    if(!prop.key || !prop.value)continue;
                    if(!std::strcmp(prop.key,EXR_PDF_LINK_PAGE)){
                        auto n=std::strtoull(prop.value,nullptr,10);
                        if(n<book->pages.size())l.page=int(n);
                    }else if(!std::strcmp(prop.key,EXR_PDF_LINK_URI) && strlen(prop.value)<4096)
                        l.uri=fromUTF8(prop.value);
                }
                if(l.page<0 && l.uri.empty())continue;
                auto p=paper.toPage(a.bounds[0],a.bounds[1]);
                auto q=paper.toPage(a.bounds[2],a.bounds[3]);
                l.area={min(p.x,q.x),min(p.y,q.y),max(p.x,q.x),max(p.y,q.y)};
                out.links.push_back(std::move(l));
            }
        }
        return EXR_OK;
    }
};

Worker::Worker(HWND w):window(w),thread([this]{run();}){}
Worker::~Worker(){
    {
        std::lock_guard hold(gate);
        stopping=true;
        if(next && !next->password.empty())SecureZeroMemory(next->password.data(),next->password.size());
        interrupt=true;
        cv.notify_all();
    }
    if(thread.joinable())thread.join();
}
void Worker::wake(){
    cv.notify_all();
    if(window)PostMessageW(window,ReadyMessage,0,0);
}
u64 Worker::open(const fs::path &path,const wstring &pass,const FlowParams &flow,bool comicZip){
    std::lock_guard hold(gate);
    if(next && !next->password.empty())SecureZeroMemory(next->password.data(),next->password.size());
    next=OpenRequest{path,utf8(pass),++generation,flow,comicZip};
    nextRelayout.reset();
    query={};desired.clear();results.clear();
    interrupt=true;
    cv.notify_all();
    return generation;
}
u64 Worker::relayout(const FlowParams &flow,TextPos anchor,vector<FlowBookmark> bookmarks,bool colorOnly){
    std::lock_guard hold(gate);
    if(stopping)return 0;
    nextRelayout=RelayoutRequest{flow,anchor,std::move(bookmarks),generation,++relayoutSeq,colorOnly};
    desired.clear();
    interrupt=true;
    cv.notify_all();
    return relayoutSeq;
}
void Worker::request(vector<Key> jobs){
    std::lock_guard hold(gate);
    if(stopping || next || nextRelayout)return;
    if(current){
        auto found=std::find(jobs.begin(),jobs.end(),*current);
        if(found==jobs.end())interrupt=true;
        else if(!interrupt)jobs.erase(found);
    }
    for(const auto &result:results){
        if(result.event==Event::Rendered || result.event==Event::Extracted)
            jobs.erase(std::remove(jobs.begin(),jobs.end(),result.key),jobs.end());
    }
    desired=std::move(jobs);
    cv.notify_all();
}
void Worker::search(const wstring &text,u64 token){
    std::lock_guard hold(gate);
    query=Query{text,0,0,0,token};
    cv.notify_all();
}
void Worker::setEnhance(const EnhanceSettings &settings){
    auto clean=enhanceSanitize(settings);
    u64 fx=enhanceFingerprint(clean);
    std::lock_guard hold(gate);
    if(fx!=enhanceFx || !(clean==enhance)){
        enhance=clean;enhanceFx=fx;
        interrupt=true;
        cv.notify_all();
    }
}
std::deque<Result> Worker::take(){
    std::lock_guard hold(gate);
    std::deque<Result> out;
    out.swap(results);
    cv.notify_all();
    return out;
}
bool Worker::wait(unsigned ms){
    std::unique_lock hold(gate);
    return cv.wait_for(hold,std::chrono::milliseconds(ms),[this]{return stopping || !results.empty();});
}
void Worker::run(){
    std::unique_ptr<FontCatalog> fonts;
    std::unique_ptr<Document> doc;
    std::unique_lock lock(gate);
    while(true){
        cv.wait(lock,[&]{
            return stopping || next || (nextRelayout && doc) ||
                   (results.size()<5 && doc && (!desired.empty() || !query.text.empty()));
        });
        if(stopping)return;
        auto opening=std::move(next);next.reset();
        std::optional<RelayoutRequest> relayoutReq;
        if(!opening && nextRelayout){
            relayoutReq=std::move(nextRelayout);nextRelayout.reset();
        }
        bool scanning=!opening && !relayoutReq && desired.empty();
        Query q=scanning ? query : Query{};
        Result r;
        r.generation=generation;
        interrupt=false;
        EnhanceSettings jobEnh{};
        u64 jobFx=enhanceFx;
        if(!opening && !relayoutReq && !scanning){
            current=desired.front();
            desired.erase(desired.begin());
            r.key=*current;
            jobEnh=enhance;
        }
        lock.unlock();
        auto ctrl=cancellable(interrupt);
        std::unique_ptr<Document> candidate;
        try{
            if(opening){
                if(opening->path.empty()){
                    r.event=Event::Closed;
                }else{
                    if(!fonts)fonts=std::make_unique<FontCatalog>();
                    candidate=std::make_unique<Document>();
                    r.code=candidate->load(opening->path,opening->password,*fonts,opening->flow,ctrl,opening->comicZip);
                    if(r.code==EXR_OK){r.event=Event::Opened;r.book=candidate->book;}
                }
            }else if(relayoutReq){
                r.event=Event::Reflowed;
                r.relayoutId=relayoutReq->id;
                r.colorOnly=relayoutReq->colorOnly;
                r.bookmarks=std::move(relayoutReq->bookmarks);
                if(relayoutReq->colorOnly && doc->recolor(relayoutReq->flow,r.book)){
                    r.code=EXR_OK;
                }else{
                    r.colorOnly=false;
                    if(!fonts)fonts=std::make_unique<FontCatalog>();
                    auto f=fonts->get(relayoutReq->flow.style.cjkFont,relayoutReq->flow.style.latinFont);
                    r.targetPos=relayoutReq->anchor;
                    r.code=doc->relayout(relayoutReq->flow,f,relayoutReq->anchor,ctrl,
                                         r.targetPage,r.targetFrac,r.bookmarks,r.book);
                }
            }else if(scanning){
                r.event=Event::Matches;
                r.search=q.token;
                PageText text;
                auto status=doc->extract(q.page,text,ctrl,false);
                if(status==EXR_OK)r.matches=text.find(q.page,q.text,5000-q.hits);
                else ++q.skipped;
                r.scanned=++q.page;
                r.unreadable=q.skipped;
                q.hits+=int(r.matches.size());
                r.capped=q.hits>=5000;
                r.complete=q.page>=doc->book->total() || r.capped;
            }else if(r.key.type==Work::Text){
                r.event=Event::Extracted;
                r.text=make_shared<PageText>();
                r.code=doc->extract(r.key.page,*r.text,ctrl,true);
            }else if(r.key.type==Work::Crop){
                r.event=Event::Cropped;
                r.code=doc->analyzeCrop(r.key.page,r.crop,ctrl);
            }else{
                r.event=Event::Rendered;
                r.code=doc->render(r.key,r.image,ctrl,r.smallerEdge);
                if(r.code==EXR_OK && jobEnh.enabled && jobFx!=0 && r.key.fx==jobFx &&
                   doc->supportsEnhance() &&
                   (r.key.type==Work::Paint || r.key.type==Work::Thumb)){
                    applyEnhancement(r.image,jobEnh,&interrupt);
                }
            }
        }catch(...){
            r.code=EXR_MEMORY;
            if(scanning)r.complete=true;
        }
        if(opening && !opening->password.empty())SecureZeroMemory(opening->password.data(),opening->password.size());
        lock.lock();
        current.reset();
        if(stopping)return;
        if(interrupt || generation!=r.generation)continue;
        if(r.event==Event::Rendered &&
           (r.key.type==Work::Paint || r.key.type==Work::Thumb) &&
           r.key.fx!=enhanceFx)continue;
        if(scanning){
            if(query.token!=r.search)continue;
            query=r.complete ? Query{} : std::move(q);
        }
        if(r.event==Event::Opened)doc.swap(candidate);
        if(r.event==Event::Closed)doc.reset();
        if(r.event==Event::Rendered)renderedJobs.fetch_add(1,std::memory_order_relaxed);
        results.push_back(std::move(r));
        wake();
    }
}
} // namespace desk
