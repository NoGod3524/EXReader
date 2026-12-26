// SPDX-License-Identifier: MIT
#pragma once
#include "reader.h"

namespace desk {
constexpr UINT LibraryMessage = WM_APP + 5;
constexpr size_t maxLibraryItems = 5000;
constexpr size_t maxTagsPerItem = 32;
constexpr size_t maxLibraryText = 256;

enum class LibraryFilter : int { All=0, Favorites, Reading, Unread, Finished, Series, Tag };
enum class LibrarySort : int { RecentOpened=0, RecentAdded, Title, Author, Series, Progress };
enum class CoverMode : int { Auto=0, Original=1, Designed=2 };

struct LibraryItem {
    u64 id=0;
    fs::path path;
    wstring title;
    wstring author;
    wstring series;
    int seriesIndex=0;
    vector<wstring> tags;
    bool favorite=false;
    int page=0,pages=0;
    u64 size=0,stamp=0;
    u64 addedAt=0,lastOpened=0;
    wstring coverHash;
    bool comicZip=false;
    bool coverAttempted=false;
    bool coverFailed=false;
    bool coverSparse=false;
    CoverMode coverMode=CoverMode::Auto;
    bool metaEdited=false;
    bool locked=false;
    bool missing=false;
    bool preferDesigned() const {
        if(missing || coverFailed)return true;
        if(coverMode==CoverMode::Designed)return true;
        if(coverMode==CoverMode::Original)return false;
        return coverSparse;
    }
    float progress() const {
        if(pages<=0)return 0.f;
        if(pages==1)return lastOpened>0?1.f:0.f;
        return clamp(float(page+1)/float(pages),0.f,1.f);
    }
    bool started() const { return lastOpened>0 || page>0; }
    bool finished() const { return pages>0 && page>=pages-1 && started(); }
    bool reading() const { return started() && !finished(); }
};

struct LibraryQuery {
    LibraryFilter filter=LibraryFilter::All;
    LibrarySort sort=LibrarySort::RecentAdded;
    bool ascending=false;
    wstring search;
    wstring activeSeries;
    wstring activeTag;
};

struct FacetCount {
    wstring name;
    int count=0;
};

struct ImportSummary {
    int added=0;
    int existing=0;
    int skipped=0;
    bool capped=false;
    vector<u64> ids;
};

u64 fnv1a64(const void *data,size_t n);
u64 nowStamp();
wstring trimSpace(wstring s);
vector<wstring> parseTags(const wstring &raw);
wstring formatTags(const vector<wstring> &tags);
int naturalCompare(const wstring &a,const wstring &b);
wstring coverKeyFor(const fs::path &path,u64 size,u64 stamp);
bool isSparseCover(const Pixels &p);
vector<fs::path> collectImportFiles(const vector<fs::path> &inputs,int &skipped,bool &capped,
                                    size_t limit=maxLibraryItems,int maxDepth=8);

// Independent of reading history (reading.dat). Persists explicit library
// entries, organization metadata, and disk cover cache references atomically.
bool readCoverImage(const fs::path &path,Pixels &image);
class Library {
    // Local-only artwork references. Keys are stable library IDs or folded series names.
    std::map<wstring,wstring> artwork;
    static wstring artKey(const LibraryItem &it,bool series);
    fs::path base;
    u64 nextId=1;
public:
    vector<LibraryItem> items;
    explicit Library(fs::path folder):base(std::move(folder)){}
    const fs::path &directory()const{return base;}
    fs::path coversDir()const{return base/L"covers";}
    fs::path coverFile(const LibraryItem &item)const;
    void load();
    bool save()const;
    int indexById(u64 id)const;
    int indexByPath(const fs::path &path)const;
    LibraryItem *find(u64 id);
    const LibraryItem *find(u64 id)const;
    u64 addOrFind(const fs::path &path,bool *created=nullptr);
    ImportSummary importPaths(const vector<fs::path> &paths);
    bool remove(u64 id);
    bool updateMetadata(u64 id,const wstring &title,const wstring &author,
                        const wstring &series,int seriesIndex,const wstring &tagsText,bool favorite);
    bool toggleFavorite(u64 id);
    bool setCoverMode(u64 id,CoverMode mode);
    wstring artworkFor(const LibraryItem &it,bool series)const;
    wstring activeArtwork(const LibraryItem &it)const;
    bool changeArtwork(u64 id,bool series,const Pixels *replacement);
    bool invalidateCover(u64 id);
    // Updates total page count when known. Reading position and lastOpened are
    // updated only when allowHistory is true, respecting disabled history.
    bool recordProgress(const fs::path &path,int page,int pages,bool allowHistory);
    void refreshMissing();
    vector<FacetCount> allSeries()const;
    vector<FacetCount> allTags()const;
    vector<int> query(const LibraryQuery &q)const;
    void countStates(int &total,int &favs,int &reading,int &unread,int &finished)const;
};

struct CoverRequest {
    u64 id=0;
    fs::path path;
    wstring expectedHash;
    u64 size=0,stamp=0;
    bool extract=true; // false means only decode existing disk PNG
    bool force=false;
    wstring artwork{};
    bool comicZip=false;
    auto operator<=>(const CoverRequest &)const=default;
};

struct CoverResult {
    enum class Kind { Cover, ImportDone };
    Kind kind=Kind::Cover;
    u64 id=0;
    u64 generation=0;
    bool ok=false;
    bool sparse=false;
    bool attempted=true;
    bool missing=false;
    bool locked=false;
    bool hasMeta=false;
    wstring artwork;
    wstring title,author,coverHash;
    int pages=0;
    u64 size=0,stamp=0;
    Pixels pixels;
    // Used when kind == ImportDone
    vector<fs::path> importedFiles;
    int skipped=0;
    bool capped=false;
};

// Dedicated background worker for shelf cover extraction, PNG cache decode,
// and recursive folder scanning. Never touches the active reader Worker.
class LibraryWorker {
    std::mutex gate;
    std::condition_variable cv;
    HWND window=nullptr;
    fs::path coversDir;
    vector<CoverRequest> desired;
    std::deque<vector<fs::path>> pendingImports;
    std::deque<CoverResult> results;
    u64 generation=0;
    bool stopping=false;
    std::atomic<bool> interrupt{false};
    std::thread thread;
    void run();
    void wake();
public:
    LibraryWorker(HWND notify,fs::path covers);
    LibraryWorker(const LibraryWorker &)=delete;
    LibraryWorker &operator=(const LibraryWorker &)=delete;
    ~LibraryWorker();
    void setCoversDir(fs::path dir);
    void request(vector<CoverRequest> jobs);
    void queueImport(vector<fs::path> rawPaths);
    void clear();
    std::deque<CoverResult> take();
    bool wait(unsigned ms);
};
} // namespace desk
