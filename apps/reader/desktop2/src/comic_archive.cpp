// SPDX-License-Identifier: MIT
#include "reader.h"
#include <exr/formats.h>
#include <cstring>
#include <string_view>

namespace desk {
namespace {
constexpr size_t MiB=1024*1024;
constexpr size_t archiveLimit=128*MiB, pageLimit=32*MiB, pageCountLimit=4096;
using Bytes=vector<uchar>;

bool imageName(std::string_view name,bool directory=false){
    if(name.empty() || name.size()>2048 || name.front()=='/' || name.starts_with("__MACOSX/") ||
       name.find_first_of("\\:")!=name.npos || !MultiByteToWideChar(CP_UTF8,MB_ERR_INVALID_CHARS,
            name.data(),int(name.size()),nullptr,0))return false;
    bool start=true;
    for(unsigned char c:name){
        if(c<32 || c==127 || (start && (c=='.' || c=='/')))return false;
        start=c=='/';
    }
    if(directory)return start;
    auto dot=name.rfind('.');
    if(dot==name.npos || name.size()-dot>5)return false;
    string ext(name.substr(dot));
    for(auto &c:ext)if(c>='A' && c<='Z')c+=32;
    for(auto type:{".jpg",".jpeg",".png",".gif",".bmp",".webp",".avif",".tif",".tiff"})
        if(ext==type)return true;
    return false;
}

// Only a strict subset of ZIP is accepted by the explicit image-ZIP picker.
// The SDK still validates local headers, decodes the streams and probes every image.
exr_status checkImageZip(const Bytes &data){
    auto u16=[&](size_t i){return unsigned(data[i])|(unsigned(data[i+1])<<8);};
    auto u32=[&](size_t i){return u16(i)|(u16(i+2)<<16);};
    if(data.size()<22)return EXR_FORMAT;
    size_t end=data.size()-22;
    while(u32(end)!=0x06054b50 || end+22+u16(end+20)!=data.size()){
        if(!end || data.size()-end>=65557)return EXR_FORMAT;
        --end;
    }
    size_t count=u16(end+10),offset=u32(end+16),total=0,pages=0;
    if(!count || count>pageCountLimit)return EXR_LIMIT;
    if(u32(end+4)!=0 || u16(end+8)!=count || offset+u32(end+12)!=end)return EXR_FORMAT;
    for(size_t i=0;i<count;++i){
        if(offset+46>end || u32(offset)!=0x02014b50)return EXR_FORMAT;
        auto method=u16(offset+10);
        if((u16(offset+8)&1) || (method!=0 && method!=8) || u16(offset+34))return EXR_UNSUPPORTED;
        size_t n=u16(offset+28),size=u32(offset+24);
        size_t at=offset+46;
        offset+=46+n+u16(offset+30)+u16(offset+32);
        if(!n || n>2048 || offset>end)return EXR_FORMAT;
        // Locate the name using the start of this record, independent of extra/comment lengths.
        std::string_view name(reinterpret_cast<const char*>(data.data()+at),n);
        if(name.back()=='/'){
            if(size || !imageName(name,true))return EXR_FORMAT;
            continue;
        }
        if(!size || !imageName(name))return EXR_FORMAT;
        ++pages;
        if(size>pageLimit || size>archiveLimit-total)return EXR_LIMIT;
        total+=size;
    }
    return offset==end && pages?EXR_OK:EXR_FORMAT;
}

void le16(Bytes &b,unsigned v){b.push_back(uchar(v));b.push_back(uchar(v>>8));}
void le32(Bytes &b,unsigned v){le16(b,v);le16(b,v>>16);}
uint32_t checksum(const uchar *data,size_t n){
    static constexpr auto table=[]{
        std::array<unsigned,256> t{};
        for(unsigned i=0;i<256;++i){
            unsigned v=i;
            for(int bit=0;bit<8;++bit)v=(v>>1)^((v&1)?0xedb88320u:0u);
            t[i]=v;
        }
        return t;
    }();
    unsigned crc=~0u;
    for(size_t i=0;i<n;++i)crc=table[(crc^data[i])&255]^(crc>>8);
    return ~crc;
}

// Feed stored UTF-8 ZIP members to the existing CBZ reader. Names remain data,
// never filesystem paths. SDK page sorting is identical for all archive types.
struct StoredComic {
    Bytes body,central;
    unsigned count=0;
    void append(const string &name,const uchar *data,unsigned size){
        unsigned offset=unsigned(body.size()),crc=checksum(data,size);
        le32(body,0x04034b50);le32(central,0x02014b50);le16(central,20);
        for(auto *out:{&body,&central}){
            le16(*out,20);le16(*out,0x800);le16(*out,0);le32(*out,0);
            le32(*out,crc);le32(*out,size);le32(*out,size);
            le16(*out,unsigned(name.size()));le16(*out,0);
        }
        le16(central,0);le16(central,0);le16(central,0);le32(central,0);le32(central,offset);
        central.insert(central.end(),name.begin(),name.end());
        body.insert(body.end(),name.begin(),name.end());
        body.insert(body.end(),data,data+size);
        ++count;
    }
    void finish(){
        unsigned offset=unsigned(body.size());
        body.insert(body.end(),central.begin(),central.end());
        le32(body,0x06054b50);le32(body,0);le16(body,count);le16(body,count);
        le32(body,unsigned(central.size()));le32(body,offset);le16(body,0);
    }
};

struct ArchiveSource {
    const Bytes &bytes;
    exr_control parent;
    // SDK caches only small solid blocks. Bound repeated decodes of large solid archives.
    size_t remaining=384*MiB;
    u64 deadline=GetTickCount64()+30000;
    bool exceeded=false;
    static int cancel(void *ctx){
        auto &self=*static_cast<ArchiveSource*>(ctx);
        if(GetTickCount64()>=self.deadline)self.exceeded=true;
        return self.exceeded || (self.parent.cancelled && self.parent.cancelled(self.parent.context));
    }
    static size_t read(void *ctx,uint64_t off,void *dst,size_t n){
        auto &self=*static_cast<ArchiveSource*>(ctx);
        if(off>self.bytes.size() || n>self.bytes.size()-off)return 0;
        if(n>self.remaining){self.exceeded=true;return 0;}
        self.remaining-=n;
        memcpy(dst,self.bytes.data()+off,n);return n;
    }
};
} // namespace

exr_status prepareComic(const fs::path &path,vector<uchar> &bytes,exr_control control){
    auto ext=folded(path.extension().wstring());
    if(ext==L".cbz")return EXR_OK;
    if(bytes.size()>archiveLimit)return EXR_LIMIT;
    if(ext==L".zip")return checkImageZip(bytes);
    if(ext!=L".7z" && ext!=L".cb7")return EXR_UNSUPPORTED;
    ArchiveSource buffer{bytes,control};
    exr_source source{};
    source.context=&buffer;source.read_at=ArchiveSource::read;source.size=bytes.size();
    source.control.context=&buffer;source.control.cancelled=ArchiveSource::cancel;
    auto opts=exr_sevenz_options_defaults();
    opts.max_header_size=4*MiB;opts.max_unpack_size=64*MiB;
    exr_sevenz *raw=nullptr;exr_error err{};
    auto status=exr_sevenz_open_source(&source,&opts,&raw,&err);
    if(status!=EXR_OK)return buffer.exceeded?EXR_LIMIT:status;
    std::unique_ptr<exr_sevenz,decltype(&exr_sevenz_free)> archive(raw,exr_sevenz_free);
    size_t count=0,total=22;
    auto files=exr_sevenz_entries(raw,&count);
    if(count>pageCountLimit)return EXR_LIMIT;
    std::set<string> names;
    for(size_t i=0;i<count;++i){
        const auto &item=files[i];
        if(item.is_directory)continue;
        if(!item.path || !imageName(item.path) || !names.insert(item.path).second)return EXR_FORMAT;
        if(!item.size || item.size>pageLimit)return EXR_LIMIT;
        total+=76+2*strlen(item.path)+item.size;
        if(total>archiveLimit)return EXR_LIMIT;
    }
    if(names.empty())return EXR_FORMAT;
    StoredComic comic;comic.body.reserve(total);
    for(size_t i=0;i<count;++i){
        if(files[i].is_directory)continue;
        void *data=nullptr;size_t n=0;
        status=exr_sevenz_extract(raw,i,&data,&n,&err);
        std::unique_ptr<void,decltype(&exr_free)> member(data,exr_free);
        if(status!=EXR_OK)return buffer.exceeded?EXR_LIMIT:status;
        if(!data || files[i].size!=n)return EXR_FORMAT;
        comic.append(files[i].path,static_cast<uchar*>(data),unsigned(n));
    }
    archive.reset();
    comic.finish();bytes.swap(comic.body);
    return EXR_OK;
}
} // namespace desk
