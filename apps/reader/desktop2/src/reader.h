// SPDX-License-Identifier: MIT
#pragma once
#ifndef NOMINMAX
#define NOMINMAX
#endif
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#include <windows.h>
#include <exr/pdf.h>
#include "flow_style.h"
#include "comic.h"
#include "enhance.h"
#include <algorithm>
#include <array>
#include <atomic>
#include <cmath>
#include <condition_variable>
#include <cstdint>
#include <deque>
#include <filesystem>
#include <fstream>
#include <functional>
#include <limits>
#include <map>
#include <memory>
#include <mutex>
#include <optional>
#include <set>
#include <stdexcept>
#include <string>
#include <thread>
#include <tuple>
#include <vector>

namespace desk {
namespace fs = std::filesystem;
using std::vector;
using std::wstring;
using std::string;
using std::size_t;
using std::min;
using std::max;
using std::clamp;
using std::to_wstring;
using std::make_shared;
using std::shared_ptr;
using u64 = std::uint64_t;
using uchar = unsigned char;
inline constexpr wchar_t desktopVersion[] = L"2.0.0";
constexpr UINT ReadyMessage = WM_APP+4;

fs::path applicationRoot();
wstring fromUTF8(const char *s);
wstring fromUTF8(const char *s,size_t count);
string utf8(const wstring &s);
wstring oneLine(wstring s, size_t limit=180);
// Fuzzy text matching only: also folds full-width Latin, so "Ａ.pdf" equals "A.pdf".
wstring folded(wstring s);
// Identity of a real file path: ignores case like Windows but keeps full-width characters.
wstring pathKey(wstring s);
// Keys saved by earlier builds went through folded(). Puts back the file name recorded
// next to such a key, and returns the key unchanged when the two do not belong together.
wstring restorePathKey(const wstring &key,const wstring &fileName);
// Absolute, normalized form of a path that keeps a leading "\\" (UNC shares and "\\?\").
// Works on the text only. Returns the path unchanged when it cannot be resolved.
fs::path absolutePath(const fs::path &path);
// Same, but reports a failure in ec and returns an empty path, like fs::absolute.
fs::path absolutePath(const fs::path &path,std::error_code &ec);
// True for a full path to a file on a drive, volume or share, with or without "\\?\".
// Works on the text only. MinGW's is_absolute rejects every path with a leading "\\".
bool isFullFilePath(const fs::path &path);
// True only when Windows confirms that nothing exists at the path. A denied, busy or
// offline location proves nothing and returns false. Only full paths on a present local
// drive are probed, never UNC paths or mapped network drives.
bool confirmedAbsent(const fs::path &path);
struct Format { const wchar_t *ext; exr_format kind; int icon; };
inline constexpr Format formats[]={
    {L".pdf",EXR_PDF,102},
    {L".epub",EXR_EPUB,103},
    {L".docx",EXR_DOCX,104},
    {L".ppt",EXR_PPT,105},
    {L".pptx",EXR_PPTX,106},
    {L".cbz",EXR_CBZ,107},
    {L".txt",EXR_TXT,108},
    {L".rtf",EXR_RTF,109},
    {L".htm",EXR_HTML,110},
    {L".html",EXR_HTML,111},
    {L".xhtml",EXR_HTML,112},
    {L".fb2",EXR_FB2,113},
    {L".fbz",EXR_FB2,114},
    {L".zip",EXR_FB2,115},
    {L".mobi",EXR_MOBI,116},
    {L".prc",EXR_MOBI,117},
    {L".azw",EXR_MOBI,118},
    {L".azw3",EXR_MOBI,119},
    {L".kf8",EXR_MOBI,120},
};
// Archive adapters use the fixed CBZ renderer. The original SDK format table stays independent.
inline constexpr Format comicArchives[]={{L".7z",EXR_CBZ,121},{L".cb7",EXR_CBZ,107}};
inline constexpr Format comicZipFormat{L".zip",EXR_CBZ,115};
inline const Format* formatOf(const fs::path &path,bool comicZip=false){
    const auto ext=folded(path.extension().wstring());
    if(comicZip && ext==L".zip")return &comicZipFormat;
    for(const auto &item:comicArchives)if(ext==item.ext)return &item;
    for(const auto &item:formats)if(ext==item.ext)return &item;
    return nullptr;
}
exr_status prepareComic(const fs::path &path,vector<uchar> &bytes,exr_control control);
inline bool supported(const fs::path &path){return formatOf(path)!=nullptr;}
inline bool isFixed(exr_format f){
    return f==EXR_PDF || f==EXR_CBZ || f==EXR_PPT || f==EXR_PPTX;
}
wstring sizeString(u64 n);
wstring messageFor(exr_status error);
wstring shortTitle(const fs::path &path);

struct Point { float x=0,y=0; };
struct Rect {
    float l=0,t=0,r=0,b=0;
    float width() const {return r-l;}
    float height() const {return b-t;}
    float cx() const {return (l+r)/2;}
    float cy() const {return (t+b)/2;}
    bool has(Point p) const {return p.x>=l && p.x<r && p.y>=t && p.y<b;}
    bool intersects(Rect a) const {return a.r>l && a.l<r && a.b>t && a.t<b;}
    Rect pad(float x,float y) const {return {l+x,t+y,r-x,b-y};}
    Rect offset(float x,float y) const {return {l+x,t+y,r+x,b+y};}
};
inline Rect box(float x,float y,float w,float h){return {x,y,x+w,y+h};}
struct Paper {
    double width=595,height=842;
    std::array<double,6> matrix{1,0,0,1,0,0};
    wstring label;
    bool usable=true;
    // Reflowable page source range (normalized UTF-8 bytes in part); unused for fixed docs.
    int part=-1;
    size_t textStart=0,textEnd=0;
    unsigned image=0;
    // Images sharing a page can have nonconsecutive source ordinals.
    vector<unsigned> otherImages{};
    TextPos startPos() const {return {part,textStart,image};}
    bool contains(TextPos pos) const {return pos.matches(part,textStart,textEnd,image,otherImages);}
    float w(int rotation) const { return float(rotation%2 ? height : width); }
    float h(int rotation) const { return float(rotation%2 ? width : height); }
    // Render and hit-test in the same already-cropped, unit-scale viewport.
    Point toPage(double x,double y) const {
        auto &m=matrix;
        return {float(m[0]*x+m[2]*y+m[4]),float(m[1]*x+m[3]*y+m[5])};
    }
    Point rotate(Point p,int angle) const;
    Point inverse(Point p,int angle) const;
};
struct Chapter { wstring title; int page=-1,depth=0; };
struct Book {
    fs::path path;
    exr_format kind=EXR_PDF;
    wstring title;
    u64 bytes=0,stamp=0;
    bool locked=false,canCopy=true,canAnnotate=true,canSpeak=true,rtl=false;
    int fontCount=0;
    vector<Paper> pages;
    vector<Chapter> chapters;
    FlowParams flowParams{};
    std::map<int,size_t> partBytes;
    size_t sourceTextBytes=0,coveredTextBytes=0;
    int total() const {return int(pages.size());}
};
struct Glyph {
    Rect area;
    int start=0,end=0;
    std::array<Point,4> points;
    unsigned flowFlags=0;
};
struct Link {Rect area; int page=-1; wstring uri;};
struct Range {
    int start=0,end=0;
    bool overlaps(const Glyph &g) const {return g.end>start && g.start<end;}
};
struct Match : Range {int page=0; wstring snippet;};
struct PageText {
    wstring plain;
    vector<Glyph> glyphs;
    vector<Link> links;
    // Projected whitespace skipped by the line breaker before the next page.
    wstring separatorAfter;
    size_t memory() const;
    int nearest(Point p,bool exact) const;
    Range word(int glyph) const;
    vector<Match> find(int page,const wstring &needle,size_t limit) const;
};

enum class Work { Paint, Thumb, Text, Crop };
struct Key {
    Work type=Work::Paint;
    int page=0,width=0,x=0,y=0,w=0,h=0;
    u64 fx=0; // enhancement fingerprint (0 = original / unenhanced)
    auto operator<=>(const Key &) const=default;
};
struct Pixels {
    unsigned width=0,height=0;
    vector<uchar> bytes; // premultiplied BGRA
};
enum class Event { Opened, Failed, Rendered, Extracted, Matches, Closed, Reflowed, Cropped };
struct Result {
    Event event=Event::Failed;
    u64 generation=0,search=0,relayoutId=0;
    exr_status code=EXR_OK;
    Key key;
    shared_ptr<Book> book;
    shared_ptr<PageText> text;
    Pixels image;
    CropBox crop;
    vector<Match> matches;
    vector<FlowBookmark> bookmarks;
    int targetPage=0;
    float targetFrac=0.f;
    TextPos targetPos;
    int scanned=0,unreadable=0,smallerEdge=0;
    bool complete=false,capped=false,colorOnly=false;
};
class Document;
class FontCatalog;
exr_font *createFallbackFont();

// One worker owns every EXReader object. Replacing the desired render list
// cancels work for offscreen pages. Only bounded results can await the UI.
class Worker {
    struct OpenRequest {
        fs::path path;
        string password;
        u64 generation;
        FlowParams flow;
        bool comicZip=false;
    };
    struct RelayoutRequest {
        FlowParams flow;
        TextPos anchor;
        vector<FlowBookmark> bookmarks;
        u64 generation=0,id=0;
        bool colorOnly=false;
    };
    struct Query {wstring text;int page=0,hits=0,skipped=0;u64 token=0;};
    std::mutex gate;
    std::condition_variable cv;
    HWND window;
    std::optional<OpenRequest> next;
    std::optional<RelayoutRequest> nextRelayout;
    vector<Key> desired;
    std::optional<Key> current;
    std::deque<Result> results;
    Query query;
    bool stopping=false;
    std::atomic<bool> interrupt{false};
    std::atomic<u64> renderedJobs{0};
    u64 generation=0,relayoutSeq=0;
    EnhanceSettings enhance{};
    u64 enhanceFx=0;
    std::thread thread;
    void run();
    void wake();
public:
    explicit Worker(HWND notify);
    Worker(const Worker&)=delete;
    Worker &operator=(const Worker&)=delete;
    ~Worker();
    u64 open(const fs::path &path,const wstring &password=L"",const FlowParams &flow={},bool comicZip=false);
    u64 relayout(const FlowParams &flow,TextPos anchor,vector<FlowBookmark> bookmarks,bool colorOnly=false);
    void request(vector<Key> jobs);
    void search(const wstring &text,u64 token);
    void setEnhance(const EnhanceSettings &settings);
    std::deque<Result> take();
    bool wait(unsigned ms);
    u64 renderCount()const{return renderedJobs.load();}
};
} // namespace desk
