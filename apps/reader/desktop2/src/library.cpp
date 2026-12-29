// SPDX-License-Identifier: MIT
#include "library.h"
#include <exr/formats.h>
#include <exr/render.h>
#include <wincodec.h>
#include <wrl/client.h>
#include <chrono>
#include <cstring>
#include <cwctype>

namespace desk {
using Microsoft::WRL::ComPtr;
namespace {
constexpr unsigned libraryVersion = 0x45584C01;
constexpr size_t maxCoverBytes = 8ull * 1024 * 1024;
constexpr int maxCoverW = 300, maxCoverH = 440;
constexpr size_t maxQueueResults = 16;

template<class T> void put(std::ostream &s,const T &v){s.write(reinterpret_cast<const char*>(&v),sizeof(v));}
template<class T> T readValue(std::istream &in){
    T v{};
    if(!in.read(reinterpret_cast<char*>(&v),sizeof(v)))throw std::runtime_error("truncated library");
    return v;
}
void putStr(std::ostream &s,const wstring &w){
    auto u=utf8(w);
    unsigned n=unsigned(min<size_t>(u.size(),131072));
    put(s,n);
    if(n)s.write(u.data(),n);
}
wstring readStr(std::istream &in,unsigned limit=131072){
    unsigned n=readValue<unsigned>(in);
    if(n>limit)throw std::runtime_error("invalid library string");
    if(!n)return {};
    string s(n,'\0');
    if(!in.read(s.data(),n) || s.find('\0')!=string::npos)throw std::runtime_error("bad library string");
    return fromUTF8(s.data(),n);
}

bool isBlankPixelBuffer(const Pixels &p){
    if(p.bytes.empty() || !p.width || !p.height)return true;
    size_t step=max<size_t>(4,((p.bytes.size()/4)/4096)*4);
    for(size_t i=0;i+3<p.bytes.size();i+=step){
        if(p.bytes[i]<250 || p.bytes[i+1]<250 || p.bytes[i+2]<250)return false;
    }
    return true;
}

bool containsFolded(const wstring &haystack,const wstring &needle){
    return needle.empty() || folded(haystack).find(needle)!=wstring::npos;
}

bool hasAsciiCI(const char *haystack,const char *needle){
    if(!haystack || !needle)return false;
    string h=haystack,n=needle;
    for(auto &c:h)if(c>='A'&&c<='Z')c=char(c+32);
    for(auto &c:n)if(c>='A'&&c<='Z')c=char(c+32);
    return h.find(n)!=string::npos;
}

bool isImageType(const char *media,const char *path){
    if(media && hasAsciiCI(media,"image/"))return true;
    if(!path)return false;
    return hasAsciiCI(path,".jpg") || hasAsciiCI(path,".jpeg") ||
           hasAsciiCI(path,".png") || hasAsciiCI(path,".webp") ||
           hasAsciiCI(path,".bmp") || hasAsciiCI(path,".gif");
}

bool readFileChunked(const fs::path &path,u64 &size,u64 &stamp,vector<uchar> &out,size_t maxBytes,
                     std::atomic<bool> &stop){
    out.clear();
    HANDLE file=CreateFileW(path.c_str(),GENERIC_READ,FILE_SHARE_READ|FILE_SHARE_WRITE|FILE_SHARE_DELETE,
                            nullptr,OPEN_EXISTING,FILE_FLAG_SEQUENTIAL_SCAN,nullptr);
    if(file==INVALID_HANDLE_VALUE)return false;
    BY_HANDLE_FILE_INFORMATION info{};
    bool ok=GetFileInformationByHandle(file,&info)!=0;
    if(ok){
        size=(u64(info.nFileSizeHigh)<<32)|info.nFileSizeLow;
        stamp=(u64(info.ftLastWriteTime.dwHighDateTime)<<32)|info.ftLastWriteTime.dwLowDateTime;
        if(size==0 || size>maxBytes){CloseHandle(file);return false;}
        out.resize(size_t(size));
        size_t at=0;
        while(at<out.size()){
            if(stop.load(std::memory_order_relaxed)){ok=false;break;}
            DWORD got=0;
            DWORD want=DWORD(min<size_t>(1024*1024,out.size()-at));
            if(!ReadFile(file,out.data()+at,want,&got,nullptr) || !got){ok=false;break;}
            at+=got;
        }
    }
    CloseHandle(file);
    if(!ok)out.clear();
    return ok;
}

bool statFile(const fs::path &path,u64 &size,u64 &stamp){
    WIN32_FILE_ATTRIBUTE_DATA data{};
    if(!GetFileAttributesExW(path.c_str(),GetFileExInfoStandard,&data))return false;
    if(data.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY)return false;
    size=(u64(data.nFileSizeHigh)<<32)|data.nFileSizeLow;
    stamp=(u64(data.ftLastWriteTime.dwHighDateTime)<<32)|data.ftLastWriteTime.dwLowDateTime;
    return true;
}

bool decodeScaledWIC(IWICImagingFactory *wic,IWICBitmapSource *raw,Pixels &out,int maxW,int maxH){
    if(!wic || !raw)return false;
    UINT sw=0,sh=0;
    if(FAILED(raw->GetSize(&sw,&sh)) || sw<16 || sh<16)return false;
    double scale=min(1.0,min(double(maxW)/sw,double(maxH)/sh));
    UINT tw=max(1u,UINT(std::lround(sw*scale)));
    UINT th=max(1u,UINT(std::lround(sh*scale)));
    ComPtr<IWICBitmapSource> src=raw;
    if(tw!=sw || th!=sh){
        ComPtr<IWICBitmapScaler> scaler;
        if(SUCCEEDED(wic->CreateBitmapScaler(scaler.GetAddressOf())) &&
           SUCCEEDED(scaler->Initialize(raw,tw,th,WICBitmapInterpolationModeCubic)))
            src=scaler;
        else{tw=sw;th=sh;}
    }
    if(tw>1024 || th>1024)return false;
    ComPtr<IWICFormatConverter> conv;
    if(FAILED(wic->CreateFormatConverter(conv.GetAddressOf())))return false;
    if(FAILED(conv->Initialize(src.Get(),GUID_WICPixelFormat32bppBGRA,
                               WICBitmapDitherTypeNone,nullptr,0,WICBitmapPaletteTypeCustom)))return false;
    out.width=tw;out.height=th;
    out.bytes.resize(size_t(tw)*th*4);
    if(FAILED(conv->CopyPixels(nullptr,tw*4,UINT(out.bytes.size()),out.bytes.data()))){
        out={};return false;
    }
    // Ensure opaque alpha on white for consistent cover cards.
    for(size_t i=0;i+3<out.bytes.size();i+=4){
        unsigned a=out.bytes[i+3];
        if(a<255){
            out.bytes[i]=uchar((out.bytes[i]*a+255*(255-a))/255);
            out.bytes[i+1]=uchar((out.bytes[i+1]*a+255*(255-a))/255);
            out.bytes[i+2]=uchar((out.bytes[i+2]*a+255*(255-a))/255);
            out.bytes[i+3]=255;
        }
    }
    return true;
}

bool decodeMemoryImage(IWICImagingFactory *wic,const void *data,size_t size,Pixels &out){
    if(!wic || !data || !size || size>maxCoverBytes)return false;
    ComPtr<IWICStream> stream;
    if(FAILED(wic->CreateStream(stream.GetAddressOf())))return false;
    if(FAILED(stream->InitializeFromMemory(static_cast<BYTE*>(const_cast<void*>(data)),DWORD(size))))
        return false;
    ComPtr<IWICBitmapDecoder> decoder;
    if(FAILED(wic->CreateDecoderFromStream(stream.Get(),nullptr,WICDecodeMetadataCacheOnDemand,decoder.GetAddressOf())))
        return false;
    ComPtr<IWICBitmapFrameDecode> frame;
    if(FAILED(decoder->GetFrame(0,frame.GetAddressOf())))return false;
    return decodeScaledWIC(wic,frame.Get(),out,maxCoverW,maxCoverH);
}

bool loadPngFile(IWICImagingFactory *wic,const fs::path &path,Pixels &out){
    if(!wic || path.empty())return false;
    ComPtr<IWICBitmapDecoder> decoder;
    if(FAILED(wic->CreateDecoderFromFilename(path.c_str(),nullptr,GENERIC_READ,
                                             WICDecodeMetadataCacheOnDemand,decoder.GetAddressOf())))
        return false;
    ComPtr<IWICBitmapFrameDecode> frame;
    if(FAILED(decoder->GetFrame(0,frame.GetAddressOf())))return false;
    return decodeScaledWIC(wic,frame.Get(),out,maxCoverW,maxCoverH);
}

bool savePngFile(IWICImagingFactory *wic,const fs::path &dir,const wstring &hash,const Pixels &p){
    if(!wic || p.bytes.empty() || !p.width || !p.height || hash.empty())return false;
    try{
        fs::create_directories(dir);
        auto temp=dir/(hash+L"-"+to_wstring(GetCurrentProcessId())+L".tmp");
        {
            ComPtr<IWICStream> stream;
            if(FAILED(wic->CreateStream(stream.GetAddressOf())))return false;
            if(FAILED(stream->InitializeFromFilename(temp.c_str(),GENERIC_WRITE)))return false;
            ComPtr<IWICBitmapEncoder> enc;
            if(FAILED(wic->CreateEncoder(GUID_ContainerFormatPng,nullptr,enc.GetAddressOf())))return false;
            if(FAILED(enc->Initialize(stream.Get(),WICBitmapEncoderNoCache)))return false;
            ComPtr<IWICBitmapFrameEncode> frame;
            ComPtr<IPropertyBag2> bag;
            if(FAILED(enc->CreateNewFrame(frame.GetAddressOf(),bag.GetAddressOf())))return false;
            if(FAILED(frame->Initialize(bag.Get())))return false;
            if(FAILED(frame->SetSize(p.width,p.height)))return false;
            WICPixelFormatGUID guid=GUID_WICPixelFormat32bppBGRA;
            if(FAILED(frame->SetPixelFormat(&guid)))return false;
            if(FAILED(frame->WritePixels(p.height,p.width*4,UINT(p.bytes.size()),
                                         const_cast<BYTE*>(p.bytes.data()))))return false;
            if(FAILED(frame->Commit()) || FAILED(enc->Commit()))return false;
        }
        auto dest=dir/(hash+L".png");
        if(!MoveFileExW(temp.c_str(),dest.c_str(),MOVEFILE_REPLACE_EXISTING|MOVEFILE_WRITE_THROUGH)){
            DeleteFileW(temp.c_str());return false;
        }
        return true;
    }catch(...){return false;}
}

void scaleRgbaToBgra(const exr_bitmap &bmp,Pixels &out,int maxW,int maxH){
    if(!bmp.pixels || !bmp.width || !bmp.height || bmp.channels!=4 || bmp.stride<bmp.width*4)return;
    double s=min(1.0,min(double(maxW)/bmp.width,double(maxH)/bmp.height));
    unsigned tw=max(1u,unsigned(std::lround(bmp.width*s)));
    unsigned th=max(1u,unsigned(std::lround(bmp.height*s)));
    out.width=tw;out.height=th;
    out.bytes.resize(size_t(tw)*th*4);
    double sx=double(bmp.width)/tw,sy=double(bmp.height)/th;
    for(unsigned y=0;y<th;++y){
        double v=clamp((y+.5)*sy-.5,0.,double(bmp.height-1));
        unsigned iy=unsigned(v);double fy=v-iy;
        auto r0=bmp.pixels+size_t(iy)*bmp.stride;
        auto r1=iy+1<bmp.height?r0+bmp.stride:r0;
        auto dst=out.bytes.data()+size_t(y)*tw*4;
        for(unsigned x=0;x<tw;++x){
            double u=clamp((x+.5)*sx-.5,0.,double(bmp.width-1));
            unsigned ix=unsigned(u),a=ix*4,b=ix+1<bmp.width?a+4:a;
            double fx=u-ix;
            for(unsigned c=0;c<3;++c){
                double top=r0[a+c]*(1-fx)+r0[b+c]*fx;
                double bot=r1[a+c]*(1-fx)+r1[b+c]*fx;
                dst[2-c]=uchar(clamp(top*(1-fy)+bot*fy+.5,0.,255.));
            }
            dst[3]=255;dst+=4;
        }
    }
}

struct FileReader {
    HANDLE file=INVALID_HANDLE_VALUE;
    BY_HANDLE_FILE_INFORMATION info{};
    u64 size=0,stamp=0;
    bool open(const fs::path &path){
        file=CreateFileW(path.c_str(),GENERIC_READ,FILE_SHARE_READ|FILE_SHARE_WRITE|FILE_SHARE_DELETE,
                         nullptr,OPEN_EXISTING,FILE_FLAG_RANDOM_ACCESS,nullptr);
        if(file==INVALID_HANDLE_VALUE || !GetFileInformationByHandle(file,&info))return false;
        size=(u64(info.nFileSizeHigh)<<32)|info.nFileSizeLow;
        stamp=(u64(info.ftLastWriteTime.dwHighDateTime)<<32)|info.ftLastWriteTime.dwLowDateTime;
        return size>0;
    }
    static exr_status readBytes(void *ctx,uint64_t at,void *out,size_t n,size_t *got){
        auto self=static_cast<FileReader*>(ctx);
        *got=0;
        LARGE_INTEGER start;start.QuadPart=at;
        DWORD copied=0;
        if(!SetFilePointerEx(self->file,start,nullptr,FILE_BEGIN) ||
           !ReadFile(self->file,out,DWORD(min<size_t>(n,0x7fffffffu)),&copied,nullptr))return EXR_IO;
        *got=copied;return EXR_OK;
    }
    ~FileReader(){if(file!=INVALID_HANDLE_VALUE)CloseHandle(file);}
};

exr_control makeControl(std::atomic<bool> &stop){
    exr_control c{};
    c.context=&stop;
    c.cancelled=[](void *p)->int{return static_cast<std::atomic<bool>*>(p)->load(std::memory_order_relaxed);};
    return c;
}

bool tryEmbeddedCover(exr_document *doc,IWICImagingFactory *wic,Pixels &out){
    size_t resCount=0;
    const exr_resource *res=exr_document_resources(doc,&resCount);
    if(!res || !resCount)return false;
    auto pick=[&](int priority)->size_t{
        for(size_t i=0;i<resCount;++i){
            if(!isImageType(res[i].media_type,res[i].path))continue;
            if(priority==0 && res[i].properties && hasAsciiCI(res[i].properties,"cover-image"))return i;
            if(priority==1 && ((res[i].id && hasAsciiCI(res[i].id,"cover")) ||
                               (res[i].path && hasAsciiCI(res[i].path,"cover"))))return i;
            if(priority==2 && resCount<=4)return i;
        }
        return SIZE_MAX;
    };
    for(int pri=0;pri<=2;++pri){
        size_t idx=pick(pri);
        if(idx==SIZE_MAX)continue;
        void *buf=nullptr;size_t len=0;exr_error err{};
        if(exr_document_resource(doc,idx,&buf,&len,&err)==EXR_OK && buf && len>0 && len<=maxCoverBytes){
            bool decoded=decodeMemoryImage(wic,buf,len,out);
            exr_free(buf);
            if(decoded && !isBlankPixelBuffer(out))return true;
            out={};
        }else if(buf)exr_free(buf);
    }
    return false;
}

CoverResult extractCover(const CoverRequest &req,const fs::path &coversDir,
                         IWICImagingFactory *wic,exr_font *&fonts,std::atomic<bool> &stop){
    CoverResult res;
    res.kind=CoverResult::Kind::Cover;
    res.id=req.id;
    res.attempted=true;
    u64 size=0,stamp=0;
    if(!statFile(req.path,size,stamp)){
        res.missing=true;res.ok=false;return res;
    }
    res.size=size;res.stamp=stamp;
    wstring hash=coverKeyFor(req.path,size,stamp);
    res.coverHash=hash;
    // Fast path: reuse valid disk PNG cache without re-opening the document.
    if(!req.force && !req.expectedHash.empty() && req.expectedHash==hash){
        if(loadPngFile(wic,coversDir/(hash+L".png"),res.pixels)){
            res.ok=true;res.sparse=isSparseCover(res.pixels);return res;
        }
    }
    if(!req.force && loadPngFile(wic,coversDir/(hash+L".png"),res.pixels)){
        res.ok=true;res.sparse=isSparseCover(res.pixels);return res;
    }
    if(!req.extract){
        res.ok=false;res.attempted=false;return res;
    }
    const auto *fmt=formatOf(req.path,req.comicZip);
    if(!fmt){res.ok=false;return res;}
    auto ctrl=makeControl(stop);
    if(isFixed(fmt->kind)){
        FileReader reader;
        vector<uchar> mem;
        if(fmt->kind==EXR_PDF){
            if(!reader.open(req.path)){res.missing=true;return res;}
        }else{
            if(!readFileChunked(req.path,size,stamp,mem,128ull*1024*1024,stop))return res;
            if(fmt->kind==EXR_CBZ && prepareComic(req.path,mem,ctrl)!=EXR_OK){
                res.attempted=!stop.load();return res;
            }
        }
        if(stop.load(std::memory_order_relaxed)){res.attempted=false;return res;}
        if(fmt->kind!=EXR_CBZ && !fonts)fonts=createFallbackFont();
        exr_pdf_security_info sec{};sec.struct_size=sizeof(sec);
        exr_fixed_open_options opts{};opts.struct_size=sizeof(opts);
        opts.fallback_font=fmt->kind==EXR_CBZ?nullptr:fonts;opts.pdf_security=&sec;opts.control=ctrl;
        exr_fixed_document *raw=nullptr;exr_error err{};
        exr_byte_source src{FileReader::readBytes,&reader,reader.size,128*1024,2*1024*1024};
        auto st=fmt->kind==EXR_PDF
            ? exr_fixed_open_source(EXR_PDF,&src,&opts,&raw,&err)
            : exr_fixed_open_memory(fmt->kind,mem.data(),mem.size(),&opts,&raw,&err);
        if(st==EXR_CANCELLED){res.attempted=false;return res;}
        if(st==EXR_PASSWORD){res.locked=true;return res;}
        if(st!=EXR_OK || !raw)return res;
        std::unique_ptr<exr_fixed_document,decltype(&exr_fixed_free)> owner(raw,exr_fixed_free);
        res.pages=int(min<size_t>(exr_fixed_page_count(raw),200000));
        res.title=oneLine(fromUTF8(exr_fixed_title(raw)),maxLibraryText);
        if(!res.title.empty())res.hasMeta=true;
        if(fmt->kind==EXR_PDF){
            exr_metadata_entry *entries=nullptr;size_t mc=0;
            if(exr_fixed_load_metadata(raw,&ctrl,&entries,&mc,&err)==EXR_OK && entries){
                for(size_t i=0;i<mc;++i){
                    auto k=entries[i].key,v=entries[i].value;
                    if(!k || !v || !*v)continue;
                    if(res.author.empty() && (hasAsciiCI(k,"author") || hasAsciiCI(k,"creator"))){
                        res.author=oneLine(fromUTF8(v),maxLibraryText);res.hasMeta=true;
                    }else if(res.title.empty() && hasAsciiCI(k,"title")){
                        res.title=oneLine(fromUTF8(v),maxLibraryText);res.hasMeta=true;
                    }
                }
                exr_metadata_free(entries,mc);
            }
        }
        if(res.pages>0){
            const exr_fixed_page *p=nullptr;exr_viewport vp{};
            if(exr_fixed_page_at(raw,0,&ctrl,&p,&err)==EXR_OK && p &&
               exr_viewport_create(&p->geometry,1,&vp,&err)==EXR_OK && vp.width>0 && vp.height>0){
                double scale=min(double(maxCoverW)/vp.width,double(maxCoverH)/vp.height);
                int w=clamp(int(std::ceil(vp.width*scale)),1,maxCoverW);
                scale=w/vp.width;
                int h=clamp(int(std::ceil(vp.height*scale)),1,8192);
                exr_fixed_render_options ro{};ro.channels=4;ro.background=0xffffffffu;ro.control=ctrl;
                exr_bitmap bmp{};
                if(exr_fixed_render_tile(raw,0,scale,0,0,w,h,&ro,&bmp,&err)==EXR_OK){
                    scaleRgbaToBgra(bmp,res.pixels,maxCoverW,maxCoverH);
                    exr_bitmap_free(&bmp);
                }
            }
        }
    }else{
        FileReader reader;
        vector<uchar> mem;
        if(fmt->kind==EXR_EPUB){
            if(!reader.open(req.path)){res.missing=true;return res;}
        }else{
            if(!readFileChunked(req.path,size,stamp,mem,128ull*1024*1024,stop))return res;
        }
        if(stop.load(std::memory_order_relaxed)){res.attempted=false;return res;}
        exr_error err{};
        exr_publication *pub=nullptr;
        exr_document *doc=nullptr;
        auto freePub=[&](exr_publication *p){exr_publication_free(p);};
        auto freeDoc=[&](exr_document *d){exr_document_free(d);};
        std::unique_ptr<exr_publication,decltype(freePub)> pubOwn(nullptr,freePub);
        std::unique_ptr<exr_document,decltype(freeDoc)> docOwn(nullptr,freeDoc);
        if(fmt->kind==EXR_EPUB || fmt->kind==EXR_MOBI || fmt->kind==EXR_FB2){
            exr_source src{};src.size=reader.size;src.context=&reader;src.control=ctrl;
            src.read_at=[](void *self,uint64_t off,void *buf,size_t n)->size_t{
                size_t got=0;
                return FileReader::readBytes(self,off,buf,n,&got)==EXR_OK?got:0;
            };
            auto st=fmt->kind==EXR_EPUB
                ? exr_publication_open_source(&src,&pub,&err)
                : exr_publication_open_memory(fmt->kind,mem.data(),mem.size(),&pub,&err);
            if(st==EXR_CANCELLED){res.attempted=false;return res;}
            if(st==EXR_PASSWORD){res.locked=true;return res;}
            if(st!=EXR_OK || !pub)return res;
            pubOwn.reset(pub);
            res.title=oneLine(fromUTF8(exr_publication_title(pub)),maxLibraryText);
            if(!res.title.empty())res.hasMeta=true;
            size_t partCount=0;
            auto parts=exr_publication_parts(pub,&partCount);
            if(!parts || !partCount)return res;
            // First try any part tagged/named "cover" for embedded cover image.
            size_t firstReading=SIZE_MAX;
            for(size_t i=0;i<partCount;++i){
                if(firstReading==SIZE_MAX && parts[i].in_reading_order)firstReading=i;
                if((parts[i].id && hasAsciiCI(parts[i].id,"cover")) ||
                   (parts[i].path && hasAsciiCI(parts[i].path,"cover"))){
                    exr_document *cd=nullptr;
                    if(exr_publication_load(pub,i,&cd,&err)==EXR_OK && cd){
                        bool found=tryEmbeddedCover(cd,wic,res.pixels);
                        exr_document_free(cd);
                        if(found)break;
                    }
                }
            }
            if(firstReading!=SIZE_MAX && exr_publication_load(pub,firstReading,&doc,&err)==EXR_OK && doc){
                docOwn.reset(doc);
                if(res.pixels.bytes.empty())tryEmbeddedCover(doc,wic,res.pixels);
            }
        }else{
            auto st=exr_document_open_memory(fmt->kind,mem.data(),mem.size(),&doc,&err);
            if(st==EXR_CANCELLED){res.attempted=false;return res;}
            if(st!=EXR_OK || !doc)return res;
            docOwn.reset(doc);
            res.title=oneLine(fromUTF8(exr_document_title(doc)),maxLibraryText);
            if(!res.title.empty())res.hasMeta=true;
            tryEmbeddedCover(doc,wic,res.pixels);
        }
        // Fallback: render page 0 of the loaded document as a crisp cover.
        if(res.pixels.bytes.empty() && docOwn){
            if(stop.load(std::memory_order_relaxed)){res.attempted=false;return res;}
            if(!fonts)fonts=createFallbackFont();
            auto cfg=exr_layout_config_defaults();
            cfg.page={720,1020,54,24,1.45f,12};
            cfg.control=ctrl;
            exr_layout *lay=nullptr;
            if(exr_layout_create_ex(docOwn.get(),fonts,&cfg,&lay,&err)==EXR_OK && lay){
                exr_bitmap bmp{};
                if(exr_render_page_ex(lay,exr_layout_font(lay),0,4,&ctrl,&bmp,&err)==EXR_OK){
                    scaleRgbaToBgra(bmp,res.pixels,maxCoverW,maxCoverH);
                    exr_bitmap_free(&bmp);
                }
                exr_layout_free(lay);
            }
        }
    }
    if(stop.load(std::memory_order_relaxed)){res.pixels={};res.attempted=false;return res;}
    if(!res.pixels.bytes.empty() && !isBlankPixelBuffer(res.pixels)){
        res.ok=true;
        res.sparse=isSparseCover(res.pixels);
        savePngFile(wic,coversDir,hash,res.pixels);
    }else{
        res.pixels={};
        res.ok=false;
        res.sparse=true;
    }
    return res;
}
} // namespace

bool readCoverImage(const fs::path &path,Pixels &image){
    // Decode a bounded in-memory snapshot. Never carry metadata or the source path into storage.
    try{
        vector<uchar> bytes;
        std::atomic<bool> stop{false};
        u64 size=0,stamp=0;
        if(!readFileChunked(path,size,stamp,bytes,16u*1024*1024,stop) || size<8)return false;
        const bool png=memcmp(bytes.data(),"\x89PNG\r\n\x1a\n",8)==0;
        if(!png && (bytes[0]!=0xff || bytes[1]!=0xd8))return false;
        ComPtr<IWICImagingFactory> wic;
        ComPtr<IWICStream> stream;
        ComPtr<IWICBitmapDecoder> decoder;
        ComPtr<IWICBitmapFrameDecode> frame;
        UINT w=0,h=0;
        if(FAILED(CoCreateInstance(CLSID_WICImagingFactory,nullptr,CLSCTX_INPROC_SERVER,IID_PPV_ARGS(&wic))) ||
           FAILED(wic->CreateStream(&stream)) ||
           FAILED(stream->InitializeFromMemory(bytes.data(),DWORD(size))) ||
           FAILED(CoCreateInstance(png?CLSID_WICPngDecoder:CLSID_WICJpegDecoder,nullptr,
                                   CLSCTX_INPROC_SERVER,IID_PPV_ARGS(&decoder))) ||
           FAILED(decoder->Initialize(stream.Get(),WICDecodeMetadataCacheOnDemand)) ||
           FAILED(decoder->GetFrame(0,&frame)) || FAILED(frame->GetSize(&w,&h)) ||
           w<32 || h<32 || w>8192 || h>8192 || u64(w)*h>24000000 || max(w,h)>min(w,h)*16)
            return false;
        Pixels loaded;
        if(!decodeScaledWIC(wic.Get(),frame.Get(),loaded,1024,1024))return false;
        image=std::move(loaded);
        return true;
    }catch(...){return false;}
}

wstring Library::artKey(const LibraryItem &it,bool series){
    return series?L"s:"+folded(it.series):L"b:"+to_wstring(it.id);
}
wstring Library::artworkFor(const LibraryItem &it,bool series)const{
    if(series && it.series.empty())return {};
    auto entry=artwork.find(artKey(it,series));
    return entry==artwork.end()?wstring{}:entry->second;
}
wstring Library::activeArtwork(const LibraryItem &it)const{
    auto own=artworkFor(it,false);
    if(!own.empty() || it.coverMode!=CoverMode::Auto)return own;
    return artworkFor(it,true);
}
bool Library::changeArtwork(u64 id,bool series,const Pixels *replacement){
    auto *it=find(id);
    if(!it || (series && it->series.empty()))return false;
    auto key=artKey(*it,series),old=artworkFor(*it,series);
    auto dir=coversDir()/L"art";
    std::error_code ec;
    fs::create_directories(dir,ec);
    if(ec || (GetFileAttributesW(coversDir().c_str())&FILE_ATTRIBUTE_REPARSE_POINT) ||
             (GetFileAttributesW(dir.c_str())&FILE_ATTRIBUTE_REPARSE_POINT))return false;
    wstring name;
    if(replacement){
        if(replacement->width!=300 || replacement->height!=426 || replacement->bytes.size()!=300*426*4 ||
           (old.empty() && artwork.size()>=maxLibraryItems*2))return false;
        GUID guid{};
        wchar_t buffer[40]{};
        ComPtr<IWICImagingFactory> wic;
        if(FAILED(CoCreateGuid(&guid)) || !StringFromGUID2(guid,buffer,40) ||
           FAILED(CoCreateInstance(CLSID_WICImagingFactory,nullptr,CLSCTX_INPROC_SERVER,IID_PPV_ARGS(&wic))))return false;
        name=wstring(buffer+1,36);
        if(!savePngFile(wic.Get(),dir,name,*replacement))return false;
        artwork[key]=name;
    }else artwork.erase(key);
    // Commit the index before retiring an earlier image, so failed saves keep the old cover.
    if(!save()){
        if(old.empty())artwork.erase(key);else artwork[key]=old;
        if(!name.empty())fs::remove(dir/(name+L".png"),ec);
        return false;
    }
    if(!old.empty())fs::remove(dir/(old+L".png"),ec);
    return true;
}

bool isSparseCover(const Pixels &p){
    if(p.bytes.empty() || !p.width || !p.height)return true;
    const unsigned stepX=max(1u,p.width/96u);
    const unsigned stepY=max(1u,p.height/128u);
    size_t total=0,nonWhite=0,colorful=0;
    unsigned cellTotal[16]{},cellNonWhite[16]{};
    for(unsigned y=0;y<p.height;y+=stepY){
        const unsigned cy=min(3u,(y*4u)/p.height);
        const uchar *row=p.bytes.data()+size_t(y)*p.width*4;
        for(unsigned x=0;x<p.width;x+=stepX){
            const unsigned cx=min(3u,(x*4u)/p.width);
            const unsigned cell=cy*4u+cx;
            const uchar *px=row+size_t(x)*4;
            int b=px[0],g=px[1],r=px[2];
            int hi=max({r,g,b}),lo=min({r,g,b});
            int lum=(r*54+g*183+b*19)>>8;
            ++total;++cellTotal[cell];
            if(lum<242 || (hi-lo)>=18){
                ++nonWhite;++cellNonWhite[cell];
                if((hi-lo)>=24)++colorful;
            }
        }
    }
    if(!total || !nonWhite)return true;
    float nonWhiteRatio=float(nonWhite)/float(total);
    float colorfulRatio=float(colorful)/float(total);
    int occupiedCells=0;
    for(int i=0;i<16;++i)
        if(cellTotal[i] && float(cellNonWhite[i])/float(cellTotal[i])>=0.05f)++occupiedCells;
    // Rich covers either carry meaningful color imagery or dense visual coverage
    // across most of the page. Sparse/monochrome text pages stay typographic by default.
    if(colorfulRatio>=0.035f)return false;
    if(nonWhiteRatio>=0.24f && occupiedCells>=10)return false;
    return true;
}

u64 fnv1a64(const void *data,size_t n){
    u64 h=14695981039346656037ull;
    auto p=static_cast<const uchar*>(data);
    for(size_t i=0;i<n;++i){h^=p[i];h*=1099511628211ull;}
    return h;
}
u64 nowStamp(){
    using namespace std::chrono;
    return u64(duration_cast<seconds>(system_clock::now().time_since_epoch()).count());
}
wstring trimSpace(wstring s){
    auto sp=[](wchar_t c){return iswspace(c) || c==0xa0 || c==0x3000;};
    while(!s.empty() && sp(s.front()))s.erase(s.begin());
    while(!s.empty() && sp(s.back()))s.pop_back();
    return s;
}
vector<wstring> parseTags(const wstring &raw){
    vector<wstring> out;
    std::set<wstring> seen;
    wstring cur;
    auto flush=[&](){
        auto t=oneLine(trimSpace(cur),48);
        cur.clear();
        if(t.empty() || out.size()>=maxTagsPerItem)return;
        auto key=folded(t);
        if(seen.insert(key).second)out.push_back(std::move(t));
    };
    for(wchar_t c:raw){
        if(c==L',' || c==L'\uff0c' || c==L';' || c==L'\uff1b' || c==L'\n' || c==L'\r')flush();
        else cur+=c;
    }
    flush();
    return out;
}
wstring formatTags(const vector<wstring> &tags){
    wstring out;
    for(size_t i=0;i<tags.size();++i){
        if(i)out+=L", ";
        out+=tags[i];
    }
    return out;
}
int naturalCompare(const wstring &a,const wstring &b){
    int r=CompareStringEx(LOCALE_NAME_USER_DEFAULT,LINGUISTIC_IGNORECASE|SORT_DIGITSASNUMBERS,
                          a.c_str(),int(a.size()),b.c_str(),int(b.size()),nullptr,nullptr,0);
    if(r)return r-CSTR_EQUAL;
    auto fa=folded(a),fb=folded(b);
    return fa<fb?-1:fa>fb?1:0;
}
wstring coverKeyFor(const fs::path &path,u64 size,u64 stamp){
    auto norm=utf8(pathKey(path.wstring()));
    u64 h=fnv1a64(norm.data(),norm.size());
    h^=size*0x9e3779b97f4a7c15ull;
    h^=stamp*0xbf58476d1ce4e5b9ull;
    wchar_t buf[32];
    swprintf(buf,32,L"%016llx",(unsigned long long)h);
    return buf;
}

vector<fs::path> collectImportFiles(const vector<fs::path> &inputs,int &skipped,bool &capped,
                                    size_t limit,int maxDepth){
    skipped=0;capped=false;
    vector<fs::path> out;
    std::set<wstring> seen;
    auto addFile=[&](const fs::path &p){
        if(out.size()>=limit){capped=true;return;}
        std::error_code ec;
        auto norm=absolutePath(p,ec);
        if(ec || !supported(norm)){++skipped;return;}
        auto key=pathKey(norm.wstring());
        if(seen.insert(key).second)out.push_back(std::move(norm));
    };
    auto scanDir=[&](auto &&self,const fs::path &dir,int depth)->void{
        if(depth>maxDepth || out.size()>=limit){if(out.size()>=limit)capped=true;return;}
        std::error_code ec;
        fs::directory_iterator it(dir,fs::directory_options::skip_permission_denied,ec),end;
        if(ec){++skipped;return;}
        for(;it!=end && !ec;it.increment(ec)){
            if(out.size()>=limit){capped=true;return;}
            auto attrs=GetFileAttributesW(it->path().c_str());
            if(attrs==INVALID_FILE_ATTRIBUTES)continue;
            // Skip reparse points/symlinks to prevent infinite cycles and surprise traversal.
            if(attrs & FILE_ATTRIBUTE_REPARSE_POINT){++skipped;continue;}
            if(attrs & FILE_ATTRIBUTE_DIRECTORY){
                if(depth<maxDepth)self(self,it->path(),depth+1);
                else ++skipped;
            }else if(supported(it->path()))addFile(it->path());
            else ++skipped;
        }
    };
    for(const auto &p:inputs){
        if(out.size()>=limit){capped=true;break;}
        auto attrs=GetFileAttributesW(p.c_str());
        if(attrs==INVALID_FILE_ATTRIBUTES){++skipped;continue;}
        if(attrs & FILE_ATTRIBUTE_REPARSE_POINT){++skipped;continue;}
        if(attrs & FILE_ATTRIBUTE_DIRECTORY)scanDir(scanDir,p,0);
        else addFile(p);
    }
    return out;
}

fs::path Library::coverFile(const LibraryItem &item)const{
    if(item.coverHash.empty())return {};
    return coversDir()/(item.coverHash+L".png");
}
int Library::indexById(u64 id)const{
    for(size_t i=0;i<items.size();++i)if(items[i].id==id)return int(i);
    return -1;
}
int Library::indexByPath(const fs::path &path)const{
    for(size_t i=0;i<items.size();++i)
        if(CompareStringOrdinal(items[i].path.c_str(),-1,path.c_str(),-1,TRUE)==CSTR_EQUAL)return int(i);
    return -1;
}
LibraryItem *Library::find(u64 id){
    int idx=indexById(id);return idx>=0?&items[idx]:nullptr;
}
const LibraryItem *Library::find(u64 id)const{
    int idx=indexById(id);return idx>=0?&items[idx]:nullptr;
}
u64 Library::addOrFind(const fs::path &rawPath,bool *created){
    if(created)*created=false;
    if(rawPath.empty())return 0;
    std::error_code ec;
    auto full=absolutePath(rawPath,ec);
    if(ec || !supported(full))return 0;
    int existing=indexByPath(full);
    if(existing>=0){
        auto &it=items[existing];
        u64 sz=0,st=0;
        if(statFile(full,sz,st)){
            it.missing=false;
            if(sz!=it.size || st!=it.stamp){
                it.size=sz;it.stamp=st;it.coverAttempted=false;it.coverFailed=false;
            }
        }else it.missing=true;
        return it.id;
    }
    if(items.size()>=maxLibraryItems)return 0;
    LibraryItem item;
    item.id=nextId++;
    item.path=full;
    item.title=shortTitle(full);
    item.addedAt=nowStamp();
    if(!statFile(full,item.size,item.stamp))item.missing=true;
    items.push_back(std::move(item));
    if(created)*created=true;
    return items.back().id;
}
ImportSummary Library::importPaths(const vector<fs::path> &paths){
    ImportSummary s;
    auto files=collectImportFiles(paths,s.skipped,s.capped,maxLibraryItems);
    for(const auto &f:files){
        bool created=false;
        u64 id=addOrFind(f,&created);
        if(!id){++s.skipped;continue;}
        if(created)++s.added;
        else ++s.existing;
        s.ids.push_back(id);
    }
    return s;
}
bool Library::remove(u64 id){
    int idx=indexById(id);
    if(idx<0)return false;
    auto hash=items[idx].coverHash;
    if(!artworkFor(items[idx],false).empty() && !changeArtwork(id,false,nullptr))return false;
    items.erase(items.begin()+idx);
    // Delete only our cached thumbnail inside data/covers, NEVER the original document.
    if(!hash.empty()){
        bool shared=false;
        for(const auto &other:items)if(other.coverHash==hash){shared=true;break;}
        if(!shared){
            std::error_code ec;
            fs::remove(coversDir()/(hash+L".png"),ec);
        }
    }
    return true;
}
bool Library::updateMetadata(u64 id,const wstring &title,const wstring &author,
                             const wstring &series,int seriesIndex,const wstring &tagsText,bool favorite){
    auto *it=find(id);
    if(!it)return false;
    auto cleanTitle=oneLine(trimSpace(title),maxLibraryText);
    it->title=cleanTitle.empty()?shortTitle(it->path):cleanTitle;
    it->author=oneLine(trimSpace(author),maxLibraryText);
    it->series=oneLine(trimSpace(series),maxLibraryText);
    it->seriesIndex=it->series.empty()?0:clamp(seriesIndex,0,9999);
    it->tags=parseTags(tagsText);
    it->favorite=favorite;
    it->metaEdited=true;
    return true;
}
bool Library::toggleFavorite(u64 id){
    auto *it=find(id);
    if(!it)return false;
    it->favorite=!it->favorite;
    return true;
}
bool Library::setCoverMode(u64 id,CoverMode mode){
    auto *it=find(id);
    if(!it)return false;
    if(!artworkFor(*it,false).empty() && !changeArtwork(id,false,nullptr))return false;
    it->coverMode=mode;
    return true;
}
bool Library::invalidateCover(u64 id){
    auto *it=find(id);
    if(!it)return false;
    if(!it->coverHash.empty()){
        std::error_code ec;
        fs::remove(coversDir()/(it->coverHash+L".png"),ec);
        it->coverHash.clear();
    }
    it->coverAttempted=false;
    it->coverFailed=false;
    it->coverSparse=false;
    return true;
}
bool Library::recordProgress(const fs::path &path,int page,int pages,bool allowHistory){
    int idx=indexByPath(path);
    if(idx<0)return false;
    auto &it=items[idx];
    bool changed=false;
    if(pages>0 && it.pages!=pages){it.pages=pages;changed=true;}
    if(allowHistory && pages>0){
        int clamped=clamp(page,0,pages-1);
        if(it.page!=clamped){it.page=clamped;changed=true;}
        u64 now=nowStamp();
        if(it.lastOpened!=now){it.lastOpened=now;changed=true;}
    }
    return changed;
}
void Library::refreshMissing(){
    for(auto &it:items){
        u64 sz=0,st=0;
        it.missing=!statFile(it.path,sz,st);
    }
}
vector<FacetCount> Library::allSeries()const{
    std::map<wstring,std::pair<wstring,int>> counts;
    for(const auto &it:items){
        if(it.series.empty())continue;
        auto k=folded(it.series);
        auto &entry=counts[k];
        if(entry.first.empty())entry.first=it.series;
        ++entry.second;
    }
    vector<FacetCount> out;
    out.reserve(counts.size());
    for(auto &[k,v]:counts)out.push_back({v.first,v.second});
    std::sort(out.begin(),out.end(),[](const FacetCount &a,const FacetCount &b){
        return naturalCompare(a.name,b.name)<0;
    });
    return out;
}
vector<FacetCount> Library::allTags()const{
    std::map<wstring,std::pair<wstring,int>> counts;
    for(const auto &it:items){
        for(const auto &t:it.tags){
            auto k=folded(t);
            auto &entry=counts[k];
            if(entry.first.empty())entry.first=t;
            ++entry.second;
        }
    }
    vector<FacetCount> out;
    out.reserve(counts.size());
    for(auto &[k,v]:counts)out.push_back({v.first,v.second});
    std::sort(out.begin(),out.end(),[](const FacetCount &a,const FacetCount &b){
        if(a.count!=b.count)return a.count>b.count;
        return naturalCompare(a.name,b.name)<0;
    });
    return out;
}
void Library::countStates(int &total,int &favs,int &reading,int &unread,int &finished)const{
    total=int(items.size());favs=reading=unread=finished=0;
    for(const auto &it:items){
        if(it.favorite)++favs;
        if(it.finished())++finished;
        else if(it.reading())++reading;
        else ++unread;
    }
}
vector<int> Library::query(const LibraryQuery &q)const{
    auto needle=folded(trimSpace(q.search));
    auto seriesKey=folded(trimSpace(q.activeSeries));
    auto tagKey=folded(trimSpace(q.activeTag));
    vector<int> out;
    out.reserve(items.size());
    for(size_t i=0;i<items.size();++i){
        const auto &it=items[i];
        switch(q.filter){
        case LibraryFilter::Favorites:if(!it.favorite)continue;break;
        case LibraryFilter::Reading:if(!it.reading())continue;break;
        case LibraryFilter::Unread:if(it.started())continue;break;
        case LibraryFilter::Finished:if(!it.finished())continue;break;
        case LibraryFilter::Series:
            if(seriesKey.empty()?it.series.empty():folded(it.series)!=seriesKey)continue;
            break;
        case LibraryFilter::Tag:{
            if(tagKey.empty()){if(it.tags.empty())continue;break;}
            bool match=false;
            for(const auto &t:it.tags)if(folded(t)==tagKey){match=true;break;}
            if(!match)continue;
            break;
        }
        default:break;
        }
        if(!needle.empty()){
            bool match=containsFolded(it.title,needle) ||
                       containsFolded(it.author,needle) ||
                       containsFolded(it.series,needle) ||
                       containsFolded(it.path.filename().wstring(),needle);
            if(!match)for(const auto &t:it.tags)if(containsFolded(t,needle)){match=true;break;}
            if(!match)continue;
        }
        out.push_back(int(i));
    }
    auto cmp=[&](int ai,int bi)->int{
        const auto &a=items[ai],&b=items[bi];
        int r=0;
        switch(q.sort){
        case LibrarySort::RecentOpened:
            if(a.lastOpened!=b.lastOpened)r=a.lastOpened<b.lastOpened?-1:1;
            else if(a.addedAt!=b.addedAt)r=a.addedAt<b.addedAt?-1:1;
            break;
        case LibrarySort::RecentAdded:
            if(a.addedAt!=b.addedAt)r=a.addedAt<b.addedAt?-1:1;
            break;
        case LibrarySort::Title:
            r=naturalCompare(a.title,b.title);
            break;
        case LibrarySort::Author:
            if(a.author.empty()!=b.author.empty())return a.author.empty()?1:-1;
            r=naturalCompare(a.author,b.author);
            break;
        case LibrarySort::Series:
            if(a.series.empty()!=b.series.empty())return a.series.empty()?1:-1;
            r=naturalCompare(a.series,b.series);
            if(!r && a.seriesIndex!=b.seriesIndex)r=a.seriesIndex<b.seriesIndex?-1:1;
            break;
        case LibrarySort::Progress:{
            float pa=a.progress(),pb=b.progress();
            if(fabsf(pa-pb)>.0001f)r=pa<pb?-1:1;
            break;
        }
        }
        if(r)return q.ascending?r:-r;
        int t=naturalCompare(a.title,b.title);
        if(t)return t;
        return a.id<b.id?-1:a.id>b.id?1:0;
    };
    std::stable_sort(out.begin(),out.end(),[&](int a,int b){return cmp(a,b)<0;});
    return out;
}

void Library::load(){
    artwork.clear();items.clear();nextId=1;
    std::ifstream s(base/L"library.dat",std::ios::binary);
    if(!s)return;
    try{
        if(readValue<unsigned>(s)!=libraryVersion)return;
        nextId=max<u64>(1,readValue<u64>(s));
        unsigned count=readValue<unsigned>(s);
        if(count>maxLibraryItems)return;
        vector<LibraryItem> loaded;
        loaded.reserve(count);
        for(unsigned i=0;i<count;++i){
            LibraryItem it;
            it.id=readValue<u64>(s);
            auto p=readStr(s);
            if(p.empty())return;
            it.path=p;
            it.title=readStr(s,4096);
            it.author=readStr(s,4096);
            it.series=readStr(s,4096);
            it.seriesIndex=clamp(readValue<int>(s),0,9999);
            unsigned tagCount=readValue<unsigned>(s);
            if(tagCount>maxTagsPerItem)return;
            it.tags.reserve(tagCount);
            for(unsigned t=0;t<tagCount;++t){
                auto tag=readStr(s,1024);
                if(!tag.empty())it.tags.push_back(std::move(tag));
            }
            unsigned flags=readValue<unsigned>(s);
            it.favorite=(flags&1)!=0;
            it.coverAttempted=(flags&2)!=0;
            it.coverFailed=(flags&4)!=0;
            it.metaEdited=(flags&8)!=0;
            it.locked=(flags&16)!=0;
            it.coverSparse=(flags&32)!=0;
            it.comicZip=(flags&256)!=0 && folded(it.path.extension().wstring())==L".zip";
            unsigned mode=(flags>>6)&3u;
            it.coverMode=mode<=2?CoverMode(mode):CoverMode::Auto;
            it.page=max(0,readValue<int>(s));
            it.pages=clamp(readValue<int>(s),0,200000);
            if(it.pages>0)it.page=min(it.page,it.pages-1);
            it.size=readValue<u64>(s);
            it.stamp=readValue<u64>(s);
            it.addedAt=readValue<u64>(s);
            it.lastOpened=readValue<u64>(s);
            it.coverHash=readStr(s,128);
            // Earlier builds hashed width-folded paths. Render those covers once more.
            if(!it.coverHash.empty() && folded(it.path.wstring())!=pathKey(it.path.wstring()) &&
               it.coverHash!=coverKeyFor(it.path,it.size,it.stamp)){
                it.coverHash.clear();it.coverAttempted=false;
            }
            if(isFullFilePath(it.path) && supported(it.path)){
                if(!it.id)it.id=nextId++;
                else nextId=max(nextId,it.id+1);
                if(it.title.empty())it.title=shortTitle(it.path);
                loaded.push_back(std::move(it));
            }
        }
        // Optional trailer keeps pre-artwork library.dat records byte-compatible.
        // A damaged trailer must never hide the book list.
        if(s.peek()!=std::char_traits<char>::eof()){
            try{
                if(readValue<unsigned>(s)==0x41525401){
                    unsigned n=readValue<unsigned>(s);
                    if(n<=maxLibraryItems*2)for(unsigned i=0;i<n;++i){
                        auto key=readStr(s,4096),name=readStr(s,64);
                        if((key.starts_with(L"b:") || key.starts_with(L"s:")) &&
                           name.size()==36 && name.find_first_not_of(L"0123456789abcdefABCDEF-")==wstring::npos)
                            artwork.emplace(key,name);
                    }
                }
            }catch(...){artwork.clear();}
        }
        items=std::move(loaded);
        // Check plain drive paths only. An offline share would delay startup.
        for(auto &it:items){
            u64 sz=0,st=0;
            if(it.path.native()[1]==L':')it.missing=!statFile(it.path,sz,st);
        }
    }catch(...){items.clear();nextId=1;}
}

bool Library::save()const{
    try{
        fs::create_directories(base);
        auto temp=base/(L"library-"+to_wstring(GetCurrentProcessId())+L".tmp");
        {
            std::ofstream s(temp,std::ios::binary|std::ios::trunc);
            if(!s)return false;
            put(s,libraryVersion);
            put(s,nextId);
            put(s,unsigned(items.size()));
            for(const auto &it:items){
                put(s,it.id);
                putStr(s,it.path.wstring());
                putStr(s,it.title);
                putStr(s,it.author);
                putStr(s,it.series);
                put(s,it.seriesIndex);
                put(s,unsigned(min(it.tags.size(),maxTagsPerItem)));
                for(size_t t=0;t<min(it.tags.size(),maxTagsPerItem);++t)putStr(s,it.tags[t]);
                unsigned flags=(it.favorite?1u:0u)|(it.coverAttempted?2u:0u)|(it.coverFailed?4u:0u)|
                               (it.metaEdited?8u:0u)|(it.locked?16u:0u)|(it.coverSparse?32u:0u)|
                               ((unsigned(it.coverMode)&3u)<<6)|(it.comicZip?256u:0u);
                put(s,flags);
                put(s,it.page);put(s,it.pages);
                put(s,it.size);put(s,it.stamp);
                put(s,it.addedAt);put(s,it.lastOpened);
                putStr(s,it.coverHash);
            }
            if(!artwork.empty()){
                put(s,0x41525401u);put(s,unsigned(artwork.size()));
                for(const auto &[key,name]:artwork){putStr(s,key);putStr(s,name);}
            }
            s.close();
            if(!s){DeleteFileW(temp.c_str());return false;}
        }
        auto dest=base/L"library.dat";
        if(!MoveFileExW(temp.c_str(),dest.c_str(),MOVEFILE_REPLACE_EXISTING|MOVEFILE_WRITE_THROUGH)){
            DeleteFileW(temp.c_str());return false;
        }
        return true;
    }catch(...){return false;}
}

LibraryWorker::LibraryWorker(HWND notify,fs::path covers)
    :window(notify),coversDir(std::move(covers)),thread([this]{run();}){}
LibraryWorker::~LibraryWorker(){
    {
        std::lock_guard hold(gate);
        stopping=true;
        interrupt=true;
        cv.notify_all();
    }
    if(thread.joinable())thread.join();
}
void LibraryWorker::setCoversDir(fs::path dir){
    std::lock_guard hold(gate);
    coversDir=std::move(dir);
}
void LibraryWorker::wake(){
    cv.notify_all();
    if(window)PostMessageW(window,LibraryMessage,0,0);
}
void LibraryWorker::request(vector<CoverRequest> jobs){
    std::lock_guard hold(gate);
    if(stopping)return;
    if(jobs.size()>64)jobs.resize(64);
    desired=std::move(jobs);
    cv.notify_all();
}
void LibraryWorker::queueImport(vector<fs::path> rawPaths){
    if(rawPaths.empty())return;
    std::lock_guard hold(gate);
    if(stopping)return;
    if(pendingImports.size()<8)pendingImports.push_back(std::move(rawPaths));
    cv.notify_all();
}
void LibraryWorker::clear(){
    std::lock_guard hold(gate);
    ++generation;
    desired.clear();
    results.clear();
    interrupt=true;
    cv.notify_all();
}
std::deque<CoverResult> LibraryWorker::take(){
    std::lock_guard hold(gate);
    std::deque<CoverResult> out;
    out.swap(results);
    cv.notify_all();
    return out;
}
bool LibraryWorker::wait(unsigned ms){
    std::unique_lock hold(gate);
    return cv.wait_for(hold,std::chrono::milliseconds(ms),[this]{return stopping || !results.empty();});
}
void LibraryWorker::run(){
    HRESULT com=CoInitializeEx(nullptr,COINIT_MULTITHREADED);
    ComPtr<IWICImagingFactory> wic;
    CoCreateInstance(CLSID_WICImagingFactory,nullptr,CLSCTX_INPROC_SERVER,IID_PPV_ARGS(wic.GetAddressOf()));
    exr_font *fonts=nullptr;
    std::unique_lock lock(gate);
    while(true){
        auto ready=[&]{
            return stopping || !pendingImports.empty() || (results.size()<maxQueueResults && !desired.empty());
        };
        // Reuse fonts within a batch, then release them while the shelf is idle.
        if(!fonts)cv.wait(lock,ready);
        else if(!cv.wait_for(lock,std::chrono::seconds(2),ready)){
            lock.unlock();
            exr_font_free(fonts);fonts=nullptr;
            lock.lock();
            continue;
        }
        if(stopping)break;
        interrupt=false;
        u64 gen=generation;
        fs::path dir=coversDir;
        if(!pendingImports.empty()){
            auto batch=std::move(pendingImports.front());
            pendingImports.pop_front();
            lock.unlock();
            CoverResult r;
            r.kind=CoverResult::Kind::ImportDone;
            r.generation=gen;
            r.importedFiles=collectImportFiles(batch,r.skipped,r.capped,maxLibraryItems);
            r.ok=true;
            lock.lock();
            if(stopping)break;
            results.push_back(std::move(r));
            wake();
            continue;
        }
        auto req=desired.front();
        desired.erase(desired.begin());
        lock.unlock();
        CoverResult r;
        try{
            if(!req.artwork.empty()){
                r.id=req.id;r.artwork=req.artwork;
                r.ok=readCoverImage(dir/L"art"/(req.artwork+L".png"),r.pixels);
            }else r=extractCover(req,dir,wic.Get(),fonts,interrupt);
            r.generation=gen;
        }catch(...){
            r={};r.kind=CoverResult::Kind::Cover;r.id=req.id;r.generation=gen;r.attempted=true;
        }
        lock.lock();
        if(stopping)break;
        if(gen!=generation || (!r.attempted && !r.missing))continue;
        results.push_back(std::move(r));
        wake();
    }
    if(fonts)exr_font_free(fonts);
    wic.Reset();
    if(SUCCEEDED(com))CoUninitialize();
}
} // namespace desk
