// SPDX-License-Identifier: MIT
#include "app.h"
#include <shobjidl.h>
#include <shellapi.h>

namespace desk {
namespace {
constexpr Color white=0xffffff;
constexpr u64 maxCoverCacheBytes = 40ull * 1024 * 1024;
constexpr size_t maxCoverCacheItems = 144;

wstring sortLabel(LibrarySort s){
    switch(s){
    case LibrarySort::RecentOpened:return L"最近阅读";
    case LibrarySort::RecentAdded:return L"最近添加";
    case LibrarySort::Title:return L"书名";
    case LibrarySort::Author:return L"作者";
    case LibrarySort::Series:return L"系列";
    case LibrarySort::Progress:return L"阅读进度";
    }
    return L"最近添加";
}

wstring formatBadgeText(const fs::path &path){
    auto ext=path.extension().wstring();
    if(!ext.empty() && ext.front()==L'.')ext.erase(ext.begin());
    for(auto &ch:ext)if(ch>=L'a' && ch<=L'z')ch=wchar_t(ch-32);
    if(ext.size()>5)ext.resize(5);
    return ext.empty()?L"DOC":ext;
}

wstring progressBadge(const LibraryItem &it){
    if(it.missing)return L"文件未找到";
    if(it.finished())return L"已读";
    if(it.reading() && it.pages>0){
        int pct=int(it.progress()*100.f+.5f);
        return to_wstring(pct)+L"%";
    }
    if(it.pages>0)return to_wstring(it.pages)+L" 页";
    return L"未读";
}
} // namespace

void App::homeHeader(){
    const auto &c=colors;
    d.fill(box(0,0,W,66),c.panel);
    d.fill(box(0,65,W,1),c.border);
    d.logo(box(27,16,34,34));
    d.text(L"EXReader",box(72,10,117,46),21,c.ink,700);
    // Compact view switch: 首页 | 书库
    float tabX=192;
    auto navTab=[&](const wstring &label,Icon icon,bool active,Action act,const wstring &tip){
        float tw=d.measure(label,13,active?650:500);
        float w=tw+48;
        Rect r=box(tabX,15,w,36);
        if(active)d.fill(r,c.focus,8);
        else if(highlight(r))d.fill(r,c.hover,8);
        auto fg=active?c.accent:c.muted;
        d.symbol(icon,r.l+19,r.cy(),16.5f,fg);
        d.text(label,box(r.l+34,r.t,tw+4,36),13,active?c.accent:c.ink,active?650:500);
        addHit(r,act,tip);
        tabX+=w+6;
    };
    wstring libLabel=library.items.empty()?L"书库":L"书库 "+to_wstring(library.items.size());
    navTab(L"首页",Icon::Home,homeView==HomeView::Overview,Action::HomeOverview,L"首页与最近阅读");
    navTab(libLabel,Icon::Library,homeView==HomeView::Library,Action::HomeLibrary,L"封面书库");
    navTab(L"统计",Icon::Stats,homeView==HomeView::Stats,Action::StatsOpen,L"阅读统计、日历与热力图  Ctrl + Shift + S");
    navTab(L"同步",Icon::Sync,popup==Popup::Sync || popup==Popup::SyncDisconnect,Action::SyncOpen,L"WebDAV / NAS 与跨设备同步  Ctrl + Shift + Y");

    navTab(L"书源",Icon::Globe,popup==Popup::Opds,Action::OpdsOpen,L"在线书源  Ctrl + Shift + B");
    bool showKeys=W>=tabX+226;
    if(showKeys){
        Rect keys=box(W-218,15,102,36);
        if(highlight(keys))d.fill(keys,c.hover,7);
        d.symbol(Icon::Keyboard,keys.l+18,keys.cy(),19,c.muted);
        d.text(L"快捷键",box(keys.l+36,keys.t,66,36),13,c.ink,500);
        addHit(keys,Action::Keys,L"键盘快捷键  F1");
        d.fill(box(W-115,23,1,20),c.border);
    }
    control(box(W-103,15,36,36),settings.dark?Icon::Sun:Icon::Moon,Action::SwitchTheme,settings.dark?L"浅色外观":L"深色外观");
    control(box(W-61,15,36,36),Icon::More,Action::More,L"更多选项",popup==Popup::More);
}

void App::refreshLibraryView(bool resetScroll){
    libResults=library.query(libQuery);
    if(resetScroll)homeY=0;
    if(focusedBookId && !libResults.empty()){
        bool found=false;
        for(int idx:libResults)if(library.items[idx].id==focusedBookId){found=true;break;}
        if(!found)focusedBookId=library.items[libResults.front()].id;
    }else if(libResults.empty())focusedBookId=0;
    else if(!focusedBookId)focusedBookId=library.items[libResults.front()].id;
}

void App::queueLibSave(){
    libSavePending=true;
    if(hwnd)SetTimer(hwnd,6,480,nullptr);
}

void App::saveLibrary(){
    if(hwnd)KillTimer(hwnd,6);
    if(libSavePending && !library.save())notice(L"书库数据未保存，请检查本地目录写入权限。",3600);
    libSavePending=false;
}

void App::collectLibrary(){
    if(!libWorker)return;
    auto batch=libWorker->take();
    if(batch.empty())return;
    bool metaChanged=false;
    for(auto &r:batch){
        if(r.kind==CoverResult::Kind::ImportDone){
            applyImport(r.importedFiles,r.skipped,r.capped);
            continue;
        }
        auto *it=library.find(r.id);
        if(!it)continue;
        if(!r.artwork.empty()){
            if(library.activeArtwork(*it)!=r.artwork || !d.ready())continue;
            auto bitmap=r.ok?d.create(r.pixels):Bitmap{};
            // Cache even a failed decode, so a damaged PNG cannot spin the worker.
            coverCache[r.id]={std::move(bitmap),frame,u64(r.pixels.bytes.size()),r.artwork};
            continue;
        }
        if(!library.activeArtwork(*it).empty() && it->coverAttempted)continue;
        it->missing=r.missing;
        it->locked=it->locked || r.locked;
        if(r.size)it->size=r.size;
        if(r.stamp)it->stamp=r.stamp;
        if(r.pages>0 && it->pages!=r.pages){it->pages=r.pages;metaChanged=true;}
        if(r.hasMeta && !it->metaEdited){
            if(!r.title.empty() && it->title==shortTitle(it->path) && it->title!=r.title){
                it->title=r.title;metaChanged=true;
            }
            if(!r.author.empty() && it->author.empty()){
                it->author=r.author;metaChanged=true;
            }
        }
        if(r.attempted){
            it->coverAttempted=true;
            it->coverFailed=!r.ok;
            it->coverSparse=r.sparse;
            if(r.ok && !r.coverHash.empty()){
                it->coverHash=r.coverHash;
                metaChanged=true;
            }
        }
        if(r.ok && !r.pixels.bytes.empty() && d.ready()){
            auto bm=d.create(r.pixels);
            if(bm){
                coverCache[r.id]={std::move(bm),frame,u64(r.pixels.bytes.size()),r.coverHash};
            }
        }else if(!r.ok && r.attempted){
            coverCache.erase(r.id);
        }
    }
    if(metaChanged){
        refreshLibraryView(false);
        queueLibSave();
    }
    redraw();
}

void App::trimCovers(){
    u64 bytes=0;
    for(const auto &[id,c]:coverCache)bytes+=c.cost;
    while(bytes>maxCoverCacheBytes || coverCache.size()>maxCoverCacheItems){
        auto victim=coverCache.end();
        for(auto it=coverCache.begin();it!=coverCache.end();++it){
            if(coversInView.contains(it->first))continue;
            if(victim==coverCache.end() || it->second.stamp<victim->second.stamp)victim=it;
        }
        if(victim==coverCache.end())break;
        bytes-=victim->second.cost;
        coverCache.erase(victim);
    }
}

void App::scheduleCovers(){
    if(!libWorker || doc || homeView!=HomeView::Library)return;
    // Deduplicate and bound the background request queue to visible cards (+ small prefetch).
    vector<CoverRequest> q;
    q.reserve(min<size_t>(coverQueue.size(),48));
    std::set<u64> seen;
    for(auto &req:coverQueue){
        if(q.size()>=48)break;
        if(seen.insert(req.id).second)q.push_back(std::move(req));
    }
    libWorker->request(std::move(q));
    trimCovers();
}

void App::openBookItem(u64 id){
    auto *it=library.find(id);
    if(!it)return;
    focusedBookId=id;
    open(it->path,{},it->comicZip);
}

void App::applyImport(const vector<fs::path> &files,int skipped,bool capped){
    int added=0,existing=0;
    u64 firstId=0;
    for(const auto &f:files){
        bool created=false;
        u64 id=library.addOrFind(f,&created);
        if(!id){++skipped;continue;}
        if(!firstId)firstId=id;
        if(created)++added;
        else ++existing;
    }
    if(added || existing){
        homeView=HomeView::Library;
        if(firstId)focusedBookId=firstId;
        refreshLibraryView(added>0);
        queueLibSave();
    }
    wstring msg;
    if(added)msg=L"已导入 "+to_wstring(added)+L" 本书";
    else if(existing)msg=L"所选 "+to_wstring(existing)+L" 本书已在书库中";
    else msg=L"未找到可导入的支持文档";
    if(existing && added)msg+=L"，"+to_wstring(existing)+L" 本已存在";
    if(skipped)msg+=L"，跳过 "+to_wstring(skipped)+L" 项";
    if(capped)msg+=L"（已达上限）";
    notice(msg,3400);
    redraw();
}

void App::importFilesDialog(){
    if(testing || busy)return;
    if(quietNative){
        vector<fs::path> chosen;chosen.swap(testImportPaths);
        if(!chosen.empty()){
            int skipped=0;bool capped=false;
            auto files=collectImportFiles(chosen,skipped,capped,maxLibraryItems);
            applyImport(files,skipped,capped);
        }
        return;
    }
    if(!hwnd)return;
    ComPtr<IFileOpenDialog> dialog;
    if(FAILED(CoCreateInstance(CLSID_FileOpenDialog,nullptr,CLSCTX_INPROC_SERVER,IID_PPV_ARGS(dialog.GetAddressOf())))){
        notice(L"无法打开文件选择器。");return;
    }
    wstring all=L"*.7z;*.cb7";
    for(const auto &type:formats){if(!all.empty())all+=L";";all+=L"*";all+=type.ext;}
    COMDLG_FILTERSPEC types[]={{L"所有支持的文档",all.c_str()},{L"PDF 文档",L"*.pdf"},
        {L"电子书",L"*.epub;*.fb2;*.fbz;*.mobi;*.azw;*.azw3;*.prc;*.kf8;*.zip"},
        {L"Office 文档",L"*.docx;*.ppt;*.pptx"},{L"文字与网页",L"*.txt;*.rtf;*.html;*.htm;*.xhtml"},
        {L"漫画",L"*.cbz;*.7z;*.cb7"}};
    dialog->SetTitle(L"导入文档到书库（可多选）");
    dialog->SetFileTypes(UINT(std::size(types)),types);
    FILEOPENDIALOGOPTIONS opts{};
    dialog->GetOptions(&opts);
    dialog->SetOptions(opts|FOS_ALLOWMULTISELECT|FOS_DONTADDTORECENT|FOS_FORCEFILESYSTEM|FOS_FILEMUSTEXIST|FOS_PATHMUSTEXIST);
    if(FAILED(dialog->Show(hwnd)))return;
    ComPtr<IShellItemArray> items;
    if(FAILED(dialog->GetResults(items.GetAddressOf())))return;
    DWORD count=0;items->GetCount(&count);
    vector<fs::path> chosen;
    for(DWORD i=0;i<min<DWORD>(count,maxLibraryItems);++i){
        ComPtr<IShellItem> item;
        if(SUCCEEDED(items->GetItemAt(i,item.GetAddressOf()))){
            PWSTR p=nullptr;
            if(SUCCEEDED(item->GetDisplayName(SIGDN_FILESYSPATH,&p))){
                chosen.emplace_back(p);CoTaskMemFree(p);
            }
        }
    }
    if(!chosen.empty())importDropPaths(chosen);
}

void App::importFolderDialog(){
    if(testing || busy)return;
    if(quietNative){
        vector<fs::path> chosen;chosen.swap(testImportPaths);
        if(!chosen.empty()){
            int skipped=0;bool capped=false;
            auto files=collectImportFiles(chosen,skipped,capped,maxLibraryItems);
            applyImport(files,skipped,capped);
        }
        return;
    }
    if(!hwnd)return;
    ComPtr<IFileOpenDialog> dialog;
    if(FAILED(CoCreateInstance(CLSID_FileOpenDialog,nullptr,CLSCTX_INPROC_SERVER,IID_PPV_ARGS(dialog.GetAddressOf())))){
        notice(L"无法打开文件夹选择器。");return;
    }
    dialog->SetTitle(L"选择要导入书库的文件夹");
    FILEOPENDIALOGOPTIONS opts{};
    dialog->GetOptions(&opts);
    dialog->SetOptions(opts|FOS_PICKFOLDERS|FOS_DONTADDTORECENT|FOS_FORCEFILESYSTEM|FOS_PATHMUSTEXIST);
    if(FAILED(dialog->Show(hwnd)))return;
    ComPtr<IShellItem> item;
    if(FAILED(dialog->GetResult(item.GetAddressOf())))return;
    PWSTR p=nullptr;
    if(SUCCEEDED(item->GetDisplayName(SIGDN_FILESYSPATH,&p))){
        fs::path folder(p);CoTaskMemFree(p);
        importDropPaths({folder});
    }
}

void App::importDropPaths(const vector<fs::path> &paths){
    if(paths.empty())return;
    // Close any open book so the user sees the imported items on the shelf immediately.
    if(doc)closeBook();
    homeView=HomeView::Library;
    if(libWorker && !testing && !quietNative){
        libWorker->queueImport(paths);
        notice(L"正在扫描所选项目…",2200);
    }else{
        int skipped=0;bool capped=false;
        auto files=collectImportFiles(paths,skipped,capped,maxLibraryItems);
        applyImport(files,skipped,capped);
    }
    redraw();
}

void App::startEditBook(u64 id){
    auto *it=library.find(id);
    if(!it)return;
    editBookId=id;
    editBookFav=it->favorite;
    setEntry(Edit::MetaTitle,it->title);
    setEntry(Edit::MetaAuthor,it->author);
    setEntry(Edit::MetaSeries,it->series);
    setEntry(Edit::MetaIndex,it->seriesIndex>0?to_wstring(it->seriesIndex):L"");
    setEntry(Edit::MetaTags,formatTags(it->tags));
    setPopup(Popup::EditBook);
    requestEdit(Edit::MetaTitle);
}

void App::commitEditBook(){
    if(!editBookId)return;
    wstring title=getEntry(Edit::MetaTitle);
    wstring author=getEntry(Edit::MetaAuthor);
    wstring series=getEntry(Edit::MetaSeries);
    wstring idxStr=getEntry(Edit::MetaIndex);
    wstring tags=getEntry(Edit::MetaTags);
    int idx=0;
    if(!idxStr.empty())idx=clamp(int(wcstol(idxStr.c_str(),nullptr,10)),0,9999);
    if(library.updateMetadata(editBookId,title,author,series,idx,tags,editBookFav)){
        queueLibSave();
        refreshLibraryView(false);
        notice(L"已更新图书信息",1800);
    }
    editBookId=0;
    setPopup(Popup::None);
}

void App::revealBookInExplorer(u64 id){
    auto *it=library.find(id);
    if(!it || it->missing || !interactive())return;
    wstring arg=L"/select,\""+it->path.wstring()+L"\"";
    ShellExecuteW(hwnd,L"open",L"explorer.exe",arg.c_str(),nullptr,SW_SHOWNORMAL);
}

void App::ensureFocusedVisible(){
    if(libResults.empty() || !focusedBookId || libBody.height()<=0)return;
    int pos=-1;
    for(size_t i=0;i<libResults.size();++i)
        if(library.items[libResults[i]].id==focusedBookId){pos=int(i);break;}
    if(pos<0)return;
    int row=pos/max(1,libCols);
    double rowTop=double(row)*(libCardH+libGapY);
    double rowBot=rowTop+libCardH;
    if(rowTop<homeY)homeY=rowTop;
    if(rowBot>homeY+libBody.height())homeY=rowBot-libBody.height();
    homeY=clamp(homeY,0.,max(0.,libContentH-libBody.height()));
}

void App::focusLibraryCard(int delta){
    if(libResults.empty())return;
    int pos=0;
    for(size_t i=0;i<libResults.size();++i)
        if(library.items[libResults[i]].id==focusedBookId){pos=int(i);break;}
    int next=clamp(pos+delta,0,int(libResults.size())-1);
    focusedBookId=library.items[libResults[next]].id;
    ensureFocusedVisible();
    redraw();
}

void App::paintBookCard(int idx,const LibraryItem &item,Rect card,bool focused){
    const auto &c=colors;
    Rect cover=box(card.l,card.t,card.width(),libCoverH);
    bool over=highlight(card);
    bool coverOver=highlight(cover);
    // Track visible card for background cover worker.
    coversInView.insert(item.id);
    Bitmap bm;
    auto art=library.activeArtwork(item);
    auto found=coverCache.find(item.id);
    if(found!=coverCache.end()){
        found->second.stamp=frame;
        if(found->second.hash==(art.empty()?item.coverHash:art))
            bm=found->second.bitmap;
    }
    if(!art.empty() && (item.coverAttempted || item.missing)){
        if(found==coverCache.end() || found->second.hash!=art)
            coverQueue.push_back({item.id,{}, {},0,0,false,false,art});
    }else if(!bm && !item.missing){
        if(!item.coverAttempted){
            coverQueue.push_back({item.id,item.path,item.coverHash,item.size,item.stamp,true,false,{},item.comicZip});
        }else if(!item.coverFailed && !item.coverHash.empty()){
            coverQueue.push_back({item.id,item.path,item.coverHash,item.size,item.stamp,false,false,{},item.comicZip});
        }
    }

    // Subtle lift shadow on hover/focus.
    d.shadow(cover,6,over||focused?(settings.dark?2.4f:1.6f):(settings.dark?1.6f:0.9f));
    if(bm && (!art.empty() || !item.preferDesigned()))d.bitmapCover(bm,cover,6,settings.dark?0x2b2f36:white);
    else d.typoCover(cover,item.title,item.author,formatBadgeText(item.path),settings.dark);

    // Subtle border & clear keyboard focus ring.
    if(focused)d.border(cover.pad(-1.5f,-1.5f),c.accent,7.5f,2.f);
    else if(over)d.border(cover,c.accent,6,1.2f,.65f);
    else d.border(cover,settings.dark?0x454a54:0xdcd8d1,6,.7f);

    // Thin bottom progress strip inside the cover frame.
    if(item.started() && item.pages>0 && !item.missing){
        float p=item.progress();
        Rect track=box(cover.l+1,cover.b-4,cover.width()-2,3);
        d.fill(track,0x000000,0,.22f);
        d.fill(box(track.l,track.t,max(4.f,track.width()*p),3),c.brand,0,.95f);
    }

    // Series volume pill at top-left.
    if(item.seriesIndex>0 && !item.series.empty()){
        wstring vol=L"#"+to_wstring(item.seriesIndex);
        float vw=max(26.f,d.measure(vol,10,700)+10);
        Rect vp=box(cover.l+7,cover.t+7,vw,19);
        d.fill(vp,0x1b222a,5,.82f);
        d.text(vol,vp,10,white,700,Align::Center);
    }

    // Missing file warning pill placed bottom-right so it stays clear of the author line.
    if(item.missing){
        Rect wp=box(cover.r-58,cover.b-32,51,20);
        d.fill(wp,0x993022,5,.94f);
        d.text(L"未找到",wp,10,white,600,Align::Center);
    }

    // Favorite toggle button at top-right (always visible when favorited, otherwise on hover/focus).
    bool showFav=item.favorite || coverOver || over || focused;
    Rect favRect=box(cover.r-31,cover.t+6,25,25);
    if(showFav){
        d.fill(favRect,item.favorite?0xfff3ef:0x1b222a,12.5f,item.favorite?.94f:.56f);
        d.symbol(item.favorite?Icon::StarFilled:Icon::Star,favRect.cx(),favRect.cy(),14,
                 item.favorite?c.brand:white);
    }

    // Primary card hit target (opens book).
    wstring tip=item.title;
    if(!item.author.empty())tip+=L"  —  "+item.author;
    if(!item.series.empty())tip+=L"\n"+item.series+(item.seriesIndex>0?L" #"+to_wstring(item.seriesIndex):L"");
    if(item.missing)tip+=L"（原文件未找到）";
    Rect clickCover{cover.l,max(cover.t,libBody.t),cover.r,min(cover.b,libBody.b)};
    if(clickCover.height()>2)addHit(clickCover,Action::LibBookOpen,tip,idx);
    if(showFav && favRect.t>=libBody.t && favRect.b<=libBody.b)
        addHit(favRect,Action::LibBookFav,item.favorite?L"取消收藏":L"加入收藏",idx);

    // Uncluttered typography below cover.
    float ty=cover.b+8;
    d.text(item.title,box(card.l+1,ty,card.width()-2,20),13,c.ink,650);
    wstring sub=!item.series.empty()
        ?(item.seriesIndex>0?item.series+L" · #"+to_wstring(item.seriesIndex):item.series)
        :!item.author.empty()?item.author
        :formatBadgeText(item.path)+L"  ·  "+sizeString(item.size);
    d.text(sub,box(card.l+1,ty+20,card.width()-2,17),11.3f,c.muted,400);
    wstring meta=progressBadge(item);
    if(!item.tags.empty() && card.width()>=138)meta+=L"  ·  "+item.tags.front();
    d.text(meta,box(card.l+1,ty+39,card.width()-28,16),10.8f,item.missing?c.accent:c.hint,500);

    // Per-item action button (`⋯`) shown cleanly at bottom-right.
    Rect moreBtn=box(card.r-26,ty+35,26,22);
    if(moreBtn.t>=libBody.t && moreBtn.b<=libBody.b){
        if(over || focused || highlight(moreBtn) || (popup==Popup::BookMenu && menuBookId==item.id)){
            if(highlight(moreBtn) || (popup==Popup::BookMenu && menuBookId==item.id))
                d.fill(moreBtn,c.hover,5);
            d.symbol(Icon::More,moreBtn.cx(),moreBtn.cy(),16,c.muted);
        }
        addHit(moreBtn,Action::LibBookMenu,L"更多操作  Shift + F10",idx);
    }
}

void App::libraryView(){
    const auto &c=colors;
    homeHeader();

    bool narrow=W<920;
    bool shortView=H<580;
    float padX=narrow?20.f:min(44.f,max(24.f,(W-1280.f)*.5f+28.f));
    float contentW=W-padX*2;
    float barY=shortView?72.f:78.f;

    // Toolbar Row: Search input + Sort + Import folder/files
    float importW=narrow?92.f:104.f;
    float folderW=narrow?0.f:98.f;
    float sortW=narrow?108.f:122.f;
    float rightControls=importW+(folderW?folderW+8:0)+sortW+12;
    float searchW=clamp(contentW-rightControls-12,160.f,420.f);
    Rect searchBox=box(padX,barY,searchW,36);
    d.fill(searchBox,c.panel,8);
    d.border(searchBox,editSelection==int(Edit::LibSearch)?c.accent:c.border,8);
    d.symbol(Icon::Search,searchBox.l+18,searchBox.cy(),16,c.muted);
    libSearchEdit={searchBox.l+34,searchBox.t+4,searchBox.r-(libQuery.search.empty()?10.f:32.f),searchBox.b-4};
    if(testing)d.text(libQuery.search.empty()?L"搜索书名、作者、系列或标签":libQuery.search,
                      libSearchEdit,12.5f,libQuery.search.empty()?c.hint:c.ink);
    addHit(searchBox,Action::LibSearchInput,L"搜索书库  Ctrl + F");
    if(!libQuery.search.empty())
        control(box(searchBox.r-28,searchBox.cy()-12,24,24),Icon::Close,Action::LibSearchClear,L"清除搜索",false,true,0,14);

    // Sort button + direction toggle
    float rx=W-padX-importW;
    Rect importBtn=box(rx,barY,importW,36);
    action(importBtn,narrow?L"导入":L"导入文件",Icon::Open,narrow?Action::ImportMenu:Action::ImportFiles,true);
    rx-=folderW?folderW+8:0;
    if(folderW>0){
        Rect folderBtn=box(rx,barY,folderW,36);
        action(folderBtn,L"文件夹",Icon::PlusFolder,Action::ImportFolder,false);
    }
    rx-=sortW+8;
    Rect sortBtn=box(rx,barY,sortW,36);
    bool sortOpen=popup==Popup::Sort;
    d.fill(sortBtn,sortOpen?c.focus:highlight(sortBtn)?c.hover:c.panel,8);
    d.border(sortBtn,sortOpen?c.accent:c.border,8);
    d.symbol(Icon::Sort,sortBtn.l+16,sortBtn.cy(),16,sortOpen?c.accent:c.muted);
    d.text(sortLabel(libQuery.sort)+wstring(libQuery.ascending?L" ↑":L" ↓"),
           box(sortBtn.l+29,sortBtn.t,sortBtn.width()-46,sortBtn.height()),12.2f,c.ink,500);
    d.symbol(Icon::Down,sortBtn.r-12,sortBtn.cy(),12,c.muted);
    addHit(sortBtn,Action::LibSortMenu,L"排序方式");

    // Filter Chip Row
    int total=0,favs=0,reading=0,unread=0,finished=0;
    library.countStates(total,favs,reading,unread,finished);
    float chipY=barY+(shortView?42.f:46.f),cx=padX;
    auto chip=[&](const wstring &label,bool active,Action act,int arg,Icon icon=Icon::None,bool drop=false){
        float extra=(icon!=Icon::None?18:0)+(drop?14:0);
        float cw=d.measure(label,12,active?650:500)+22+extra;
        if(cx+cw>W-padX+2)return false;
        Rect r=box(cx,chipY,cw,28);
        if(active)d.fill(r,c.focus,14);
        else if(highlight(r))d.fill(r,c.hover,14);
        else d.fill(r,c.panel,14);
        d.border(r,active?c.accent:c.border,14);
        float tx=r.l+11;
        if(icon!=Icon::None){d.symbol(icon,tx+6,r.cy(),13,active?c.accent:c.muted);tx+=18;}
        d.text(label,box(tx,r.t,cw-22-extra+4,r.height()),12,active?c.accent:c.ink,active?650:500);
        if(drop)d.symbol(Icon::Down,r.r-12,r.cy(),11,active?c.accent:c.muted);
        addHit(r,act,{},arg);
        cx+=cw+7;
        return true;
    };
    chip(L"全部 "+to_wstring(total),libQuery.filter==LibraryFilter::All,Action::LibFilterSet,int(LibraryFilter::All));
    chip(L"收藏"+(favs?L" "+to_wstring(favs):L""),libQuery.filter==LibraryFilter::Favorites,Action::LibFilterSet,int(LibraryFilter::Favorites),Icon::StarFilled);
    chip(L"在读"+(reading?L" "+to_wstring(reading):L""),libQuery.filter==LibraryFilter::Reading,Action::LibFilterSet,int(LibraryFilter::Reading));
    if(W>=660)chip(L"未读"+(unread?L" "+to_wstring(unread):L""),libQuery.filter==LibraryFilter::Unread,Action::LibFilterSet,int(LibraryFilter::Unread));
    if(W>=740)chip(L"已读"+(finished?L" "+to_wstring(finished):L""),libQuery.filter==LibraryFilter::Finished,Action::LibFilterSet,int(LibraryFilter::Finished));

    auto seriesList=library.allSeries();
    auto tagList=library.allTags();
    if(!seriesList.empty() || !tagList.empty()){
        if(cx+16<W-padX){d.fill(box(cx+2,chipY+6,1,16),c.border);cx+=12;}
    }
    if(!seriesList.empty()){
        wstring sl=libQuery.filter==LibraryFilter::Series && !libQuery.activeSeries.empty()
            ? libQuery.activeSeries : L"系列";
        chip(sl,libQuery.filter==LibraryFilter::Series,Action::LibSeriesMenu,0,Icon::Series,true);
    }
    if(!tagList.empty()){
        wstring tl=libQuery.filter==LibraryFilter::Tag && !libQuery.activeTag.empty()
            ? libQuery.activeTag : L"标签";
        chip(tl,libQuery.filter==LibraryFilter::Tag,Action::LibTagMenu,0,Icon::Tag,true);
    }
    if(libQuery.filter!=LibraryFilter::All || !libQuery.search.empty()){
        chip(L"重置筛选",false,Action::LibClearFilter,0,Icon::Close);
    }

    float shelfTop=chipY+(shortView?34.f:40.f);
    float shelfBottom=H-(shortView?32.f:36.f);
    libBody={padX-8,shelfTop,W-padX+8,shelfBottom};
    homeBody=libBody;

    coversInView.clear();
    coverQueue.clear();

    if(library.items.empty()){
        // Clean empty library onboarding state.
        Rect card=box(padX,shelfTop+clamp((shelfBottom-shelfTop-260)*.3f,14.f,56.f),contentW,252);
        d.fill(card,c.sheet,18);
        d.border(card,settings.dark?0x4d3931:0xeedfd4,18);
        d.dot(card.cx(),card.t+64,28,c.focus);
        d.symbol(Icon::Library,card.cx(),card.t+64,26,c.accent);
        d.text(L"建立你的本地封面书库",box(card.l+20,card.t+102,card.width()-40,34),20,c.ink,700,Align::Center);
        d.text(L"支持多选文件、导入文件夹或直接拖入文档。仅在本机保存索引与封面，不自动扫描个人目录。",
               box(card.l+24,card.t+138,card.width()-48,26),13,c.muted,400,Align::Center);
        float bw=132,gap=12,bx=card.cx()-(bw*2+gap)/2;
        action(box(bx,card.t+184,bw,40),L"导入文件",Icon::Open,Action::ImportFiles,true);
        action(box(bx+bw+gap,card.t+184,bw,40),L"导入文件夹",Icon::PlusFolder,Action::ImportFolder,false);
    }else if(libResults.empty()){
        float mid=shelfTop+min(120.f,(shelfBottom-shelfTop)*.35f);
        d.dot(W*.5f,mid,28,c.hover);
        d.symbol(Icon::Search,W*.5f,mid,24,c.muted);
        d.text(L"没有匹配的图书",box(padX,mid+38,contentW,28),17,c.ink,650,Align::Center);
        d.text(L"试试更换关键词、筛选条件或重置筛选。",box(padX,mid+68,contentW,22),13,c.muted,400,Align::Center);
        action(box(W*.5f-56,mid+102,112,34),L"重置筛选",Icon::None,Action::LibClearFilter,false);
    }else{
        // Responsive cover grid geometry.
        libGapX=narrow?14.f:22.f;
        libGapY=narrow?18.f:26.f;
        float targetW=narrow?148.f:168.f;
        libCols=max(2,int((contentW+libGapX)/(targetW+libGapX)));
        if(contentW<520)libCols=min(libCols,3);
        libCardW=(contentW-libGapX*(libCols-1))/libCols;
        libCardW=clamp(libCardW,110.f,220.f);
        libCoverH=std::round(libCardW*1.42f);
        // On short windows (e.g. 810x520), fit one complete row with all metadata
        // lines comfortably visible above the footer on initial scroll.
        float maxRowH=max(168.f,libBody.height()-16.f);
        if(H<600 && libCoverH+62.f>maxRowH){
            libCoverH=max(106.f,std::round(maxRowH-64.f));
            libCardW=min(libCardW,std::round(libCoverH/1.28f));
        }
        float usedW=libCols*libCardW+libGapX*(libCols-1);
        libLeft=padX+(contentW-usedW)*.5f;
        libCardH=libCoverH+62.f;

        int rows=(int(libResults.size())+libCols-1)/libCols;
        libContentH=rows*(libCardH+libGapY)-libGapY+18.f;
        homeHeight=libContentH;
        homeY=clamp(homeY,0.,max(0.,libContentH-libBody.height()));

        int firstRow=max(0,int(homeY/(libCardH+libGapY)));
        int lastRow=min(rows-1,int((homeY+libBody.height())/(libCardH+libGapY))+1);

        d.clip(libBody);
        for(int r=firstRow;r<=lastRow;++r){
            float y=libBody.t+(shortView?4.f:8.f)+float(r*(libCardH+libGapY)-homeY);
            if(y>libBody.b || y+libCardH<libBody.t)continue;
            for(int col=0;col<libCols;++col){
                int pos=r*libCols+col;
                if(pos>=int(libResults.size()))break;
                int idx=libResults[pos];
                const auto &item=library.items[idx];
                float x=libLeft+col*(libCardW+libGapX);
                paintBookCard(idx,item,box(x,y,libCardW,libCardH),item.id==focusedBookId);
            }
        }
        d.releaseClip();
        scrollBar(2,{W-14,libBody.t+2,W-3,libBody.b-2},homeY,libContentH,libBody.height());
    }

    // Footer status strip
    float infoY=H-30;
    d.fill(box(0,infoY-1,W,31),c.background);
    d.dot(padX+4,infoY+11,3.5f,0x53977e);
    wstring status=settings.remember?L"本地书库 · 进度同步":L"本地书库 · 已暂停记录阅读进度";
    d.text(status,box(padX+15,infoY+1,260,20),11.5f,c.muted);
    wstring rightStatus=library.items.empty()?L"EXReader  "+fromUTF8(exr_version())
        :L"显示 "+to_wstring(libResults.size())+L" / "+to_wstring(library.items.size())+L" 本  ·  EXReader "+fromUTF8(exr_version());
    d.text(rightStatus,box(W-padX-260,infoY+1,260,20),11.5f,c.muted,400,Align::Right);
    scheduleCovers();
}

void App::paintLibraryPopup(){
    const auto &c=colors;
    hits.clear();
    auto drawMenu=[&](const auto &rows,float width,float x,float y){
        float rowH=min(36.f,(H-64)/max(1.f,float(rows.size())));
        float height=float(rows.size())*rowH+12;
        Rect panel=box(clamp(x,8.f,W-width-8),clamp(y,8.f,H-height-8),width,height);
        popupRect=panel;
        d.shadow(panel,11,1.7f);d.fill(panel,c.popup,11);d.border(panel,c.border,11);
        float ry=panel.t+6;
        for(const auto &r:rows){
            menuRow(box(panel.l+6,ry,panel.width()-12,rowH),r.icon,r.label,r.hint,r.act,r.arg,r.enable);
            ry+=rowH;
        }
    };
    struct MRow { Icon icon; wstring label,hint; Action act; int arg=0; bool enable=true; };

    if(popup==Popup::Import){
        vector<MRow> rows={
            {Icon::Open,L"导入文件（可多选）",L"Ctrl + I",Action::ImportFiles},
            {Icon::PlusFolder,L"导入文件夹",L"",Action::ImportFolder},
        };
        drawMenu(rows,232,popupAt.x-116,popupAt.y);
        return;
    }
    if(popup==Popup::Sort){
        vector<MRow> rows={
            {libQuery.sort==LibrarySort::RecentOpened?Icon::Check:Icon::None,L"最近阅读",L"",Action::LibSortSet,int(LibrarySort::RecentOpened)},
            {libQuery.sort==LibrarySort::RecentAdded?Icon::Check:Icon::None,L"最近添加",L"",Action::LibSortSet,int(LibrarySort::RecentAdded)},
            {libQuery.sort==LibrarySort::Title?Icon::Check:Icon::None,L"书名",L"",Action::LibSortSet,int(LibrarySort::Title)},
            {libQuery.sort==LibrarySort::Author?Icon::Check:Icon::None,L"作者",L"",Action::LibSortSet,int(LibrarySort::Author)},
            {libQuery.sort==LibrarySort::Series?Icon::Check:Icon::None,L"系列与卷号",L"",Action::LibSortSet,int(LibrarySort::Series)},
            {libQuery.sort==LibrarySort::Progress?Icon::Check:Icon::None,L"阅读进度",L"",Action::LibSortSet,int(LibrarySort::Progress)},
            {libQuery.ascending?Icon::Up:Icon::Down,libQuery.ascending?L"当前：升序（点击切换）":L"当前：降序（点击切换）",L"",Action::LibSortDir,0},
        };
        drawMenu(rows,232,popupAt.x-116,popupAt.y);
        return;
    }
    if(popup==Popup::SeriesMenu || popup==Popup::TagMenu){
        bool isSeries=popup==Popup::SeriesMenu;
        auto facets=isSeries?library.allSeries():library.allTags();
        vector<MRow> rows;
        rows.push_back({Icon::None,isSeries?L"全部系列":L"全部标签",L"",
                        isSeries?Action::LibSeriesPick:Action::LibTagPick,-1});
        int limit=min<int>(int(facets.size()),14);
        for(int i=0;i<limit;++i){
            bool active=isSeries?(libQuery.filter==LibraryFilter::Series && folded(libQuery.activeSeries)==folded(facets[i].name))
                                :(libQuery.filter==LibraryFilter::Tag && folded(libQuery.activeTag)==folded(facets[i].name));
            rows.push_back({active?Icon::Check:(isSeries?Icon::Series:Icon::Tag),
                            facets[i].name,to_wstring(facets[i].count),
                            isSeries?Action::LibSeriesPick:Action::LibTagPick,i});
        }
        drawMenu(rows,236,popupAt.x,popupAt.y);
        return;
    }
    if(popup==Popup::CoverEditor){paintCoverEditor();return;}
    if(popup==Popup::BookMenu){
        int idx=library.indexById(menuBookId);
        if(idx<0){popup=Popup::None;return;}
        const auto &it=library.items[idx];
        bool own=!library.artworkFor(it,false).empty();
        bool inherits=!own && !library.activeArtwork(it).empty();
        vector<MRow> rows={
            {Icon::Book,L"打开阅读",L"Enter",Action::LibBookOpen,idx,!it.missing},
            {it.favorite?Icon::StarFilled:Icon::Star,it.favorite?L"取消收藏":L"加入收藏",L"",Action::LibBookFav,idx},
            {Icon::Edit,L"编辑信息…",L"F2",Action::LibBookEdit,idx},
            {own?Icon::Check:Icon::Crop,L"自定义封面…",L"F3",Action::CoverOpen},
            {!own && it.coverMode==CoverMode::Auto?Icon::Check:Icon::None,L"封面：自动",inherits?L"系列":it.coverSparse?L"排版":L"原图",Action::LibCoverMode,int(CoverMode::Auto)},
            {!own && it.coverMode==CoverMode::Original?Icon::Check:Icon::None,L"封面：原图",L"",Action::LibCoverMode,int(CoverMode::Original),!it.missing && !it.coverFailed},
            {!own && it.coverMode==CoverMode::Designed?Icon::Check:Icon::None,L"封面：排版",L"",Action::LibCoverMode,int(CoverMode::Designed)},
            {Icon::Refresh,L"刷新封面",L"",Action::LibBookRefresh,idx,!it.missing},
            {Icon::External,L"在资源管理器中显示",L"",Action::LibBookReveal,idx,!it.missing},
            {Icon::Trash,L"从书库移除…",L"Delete",Action::LibBookRemove,idx},
        };
        if(folded(it.path.extension().wstring())==L".zip")
            rows.insert(rows.begin()+1,{Icon::DualPage,L"按图片 ZIP 打开",L"",Action::LibBookOpen,-1,!it.missing});
        drawMenu(rows,256,popupAt.x,popupAt.y);
        return;
    }

    // Modal dialogs: EditBook / RemoveBook
    d.fill(box(0,0,W,H),0x172329,0,settings.dark?.6f:.32f);
    if(popup==Popup::RemoveBook){
        int idx=library.indexById(menuBookId);
        if(idx<0){popup=Popup::None;return;}
        const auto &it=library.items[idx];
        float width=min(430.f,W-32),height=210;
        Rect r=popupRect=box((W-width)/2,(H-height)/2,width,height);
        d.shadow(r,16,2);d.fill(r,c.panel,16);d.border(r,c.border,16);
        float x=r.l+26,y=r.t+22;
        d.text(L"从书库移除这本书？",box(x,y-2,width-76,32),18,c.ink,650);
        d.text(it.title,box(x,y+38,width-52,24),13.5f,c.ink,600);
        d.text(L"仅移除书库记录与本地缓存封面，原文件不会被删除。",box(x,y+70,width-52,24),12.5f,c.muted);
        action(box(r.r-221,r.b-60,86,36),L"取消",Icon::None,Action::Cancel);
        action(box(r.r-123,r.b-60,97,36),L"移除",Icon::None,Action::Confirm,true);
        control(box(r.r-48,r.t+14,33,33),Icon::Close,Action::Cancel,L"关闭  Esc",false,true,0,19);
        return;
    }
    if(popup==Popup::EditBook){
        auto *it=library.find(editBookId);
        if(!it){popup=Popup::None;return;}
        float width=min(490.f,W-32),height=406;
        Rect r=popupRect=box((W-width)/2,(H-height)/2,width,height);
        d.shadow(r,16,2);d.fill(r,c.panel,16);d.border(r,c.border,16);
        float x=r.l+26,y=r.t+22;
        d.text(L"编辑图书信息",box(x,y-3,width-76,32),18,c.ink,650);
        d.text(it->path.filename().wstring(),box(x,y+30,width-52,20),11.5f,c.muted);

        auto field=[&](int slot,const wstring &label,Rect boxRect,const wstring &placeholder){
            d.text(label,box(boxRect.l,boxRect.t-20,boxRect.width(),18),12,c.muted,600);
            d.fill(boxRect,c.side,7);
            d.border(boxRect,editSelection==int(Edit::MetaTitle)+slot?c.accent:c.border,7,1.2f);
            metaEdits[slot]=boxRect.pad(10,5);
            if(testing)d.text(placeholder,metaEdits[slot],12.5f,c.ink);
        };
        float fy=y+74,fw=width-52;
        field(0,L"书名",box(x,fy,fw,36),it->title);fy+=64;
        field(1,L"作者",box(x,fy,fw,36),it->author);fy+=64;
        float sw=fw-108;
        field(2,L"系列",box(x,fy,sw,36),it->series);
        field(3,L"卷号",box(x+sw+12,fy,96,36),it->seriesIndex>0?to_wstring(it->seriesIndex):L"");
        fy+=64;
        field(4,L"标签（用逗号分隔）",box(x,fy,fw,36),formatTags(it->tags));
        d.fill(box(x,r.b-74,fw,1),c.border);

        // Favorite toggle row
        Rect favBtn=box(x,r.b-60,116,36);
        d.fill(favBtn,editBookFav?c.focus:highlight(favBtn)?c.hover:c.side,8);
        d.border(favBtn,editBookFav?c.accent:c.border,8);
        d.symbol(editBookFav?Icon::StarFilled:Icon::Star,favBtn.l+19,favBtn.cy(),16,editBookFav?c.brand:c.muted);
        d.text(editBookFav?L"已收藏":L"收藏本书",box(favBtn.l+34,favBtn.t,76,36),12.5f,editBookFav?c.accent:c.ink,550);
        addHit(favBtn,Action::LibEditFav);

        action(box(r.r-218,r.b-60,86,36),L"取消",Icon::None,Action::Cancel);
        action(box(r.r-120,r.b-60,94,36),L"保存",Icon::None,Action::LibEditSave,true);
        control(box(r.r-48,r.t+14,33,33),Icon::Close,Action::Cancel,L"关闭  Esc",false,true,0,19);
    }
}

bool App::handleLibraryAction(Action a,int arg,Popup prev){
    auto validIdx=[&](int i){return i>=0 && size_t(i)<library.items.size();};
    switch(a){
    case Action::HomeOverview:homeView=HomeView::Overview;clearFocus();homeY=0;redraw();return true;
    case Action::HomeLibrary:
        homeView=HomeView::Library;clearFocus();library.refreshMissing();refreshLibraryView(true);redraw();return true;
    case Action::ImportMenu:
        popupAt={W-68,118};setPopup(Popup::Import);return true;
    case Action::ImportFiles:importFilesDialog();return true;
    case Action::ImportFolder:importFolderDialog();return true;
    case Action::LibSearchInput:requestEdit(Edit::LibSearch);return true;
    case Action::LibSearchClear:
        setEntry(Edit::LibSearch,L"");libQuery.search.clear();refreshLibraryView(true);redraw();return true;
    case Action::LibFilterSet:
        libQuery.filter=LibraryFilter(arg);
        if(libQuery.filter!=LibraryFilter::Series)libQuery.activeSeries.clear();
        if(libQuery.filter!=LibraryFilter::Tag)libQuery.activeTag.clear();
        refreshLibraryView(true);redraw();return true;
    case Action::LibSortMenu:
        popupAt={W-(W<920?180.f:280.f),118};setPopup(Popup::Sort);return true;
    case Action::LibSortSet:{
        auto next=LibrarySort(arg);
        if(libQuery.sort==next)libQuery.ascending=!libQuery.ascending;
        else{
            libQuery.sort=next;
            libQuery.ascending=(next==LibrarySort::Title || next==LibrarySort::Author || next==LibrarySort::Series);
        }
        refreshLibraryView(true);redraw();return true;
    }
    case Action::LibSortDir:
        libQuery.ascending=!libQuery.ascending;refreshLibraryView(true);redraw();return true;
    case Action::LibSeriesMenu:
        popupAt={clamp(mouse.x-80,16.f,W-252),160};setPopup(Popup::SeriesMenu);return true;
    case Action::LibSeriesPick:{
        if(arg<0){libQuery.filter=LibraryFilter::All;libQuery.activeSeries.clear();}
        else{
            auto s=library.allSeries();
            if(arg<int(s.size())){libQuery.filter=LibraryFilter::Series;libQuery.activeSeries=s[arg].name;}
        }
        refreshLibraryView(true);redraw();return true;
    }
    case Action::LibTagMenu:
        popupAt={clamp(mouse.x-80,16.f,W-252),160};setPopup(Popup::TagMenu);return true;
    case Action::LibTagPick:{
        if(arg<0){libQuery.filter=LibraryFilter::All;libQuery.activeTag.clear();}
        else{
            auto t=library.allTags();
            if(arg<int(t.size())){libQuery.filter=LibraryFilter::Tag;libQuery.activeTag=t[arg].name;}
        }
        refreshLibraryView(true);redraw();return true;
    }
    case Action::LibClearFilter:
        libQuery.filter=LibraryFilter::All;libQuery.activeSeries.clear();libQuery.activeTag.clear();
        libQuery.search.clear();setEntry(Edit::LibSearch,L"");refreshLibraryView(true);redraw();return true;
    case Action::LibBookOpen:
        if(validIdx(arg))openBookItem(library.items[arg].id);
        else if(arg==-1)if(auto it=library.find(menuBookId))open(it->path,{},true);
        return true;
    case Action::LibBookMenu:
        if(validIdx(arg)){
            menuBookId=library.items[arg].id;focusedBookId=menuBookId;
            popupAt={clamp(mouse.x-100,12.f,W-250),clamp(mouse.y+8,12.f,H-240)};
            setPopup(Popup::BookMenu);
        }return true;
    case Action::LibBookFav:
        if(validIdx(arg)){
            auto id=library.items[arg].id;
            if(library.toggleFavorite(id)){
                queueLibSave();refreshLibraryView(false);
                notice(library.items[library.indexById(id)].favorite?L"已加入收藏":L"已取消收藏",1400);
            }
        }return true;
    case Action::LibBookEdit:
        if(validIdx(arg))startEditBook(library.items[arg].id);
        return true;
    case Action::CoverOpen:
        if(library.find(menuBookId)){coverDraft={};setPopup(Popup::CoverEditor);}
        return true;
    case Action::CoverPick:chooseCover();return true;
    case Action::CoverReset:coverDraft.x=coverDraft.y=.5f;coverDraft.zoom=1;return true;
    case Action::CoverScope:coverDraft.series=arg!=0;coverDraft.error.clear();return true;
    case Action::CoverApply:applyCover(false);return true;
    case Action::CoverClear:applyCover(true);return true;
    case Action::CoverZoom:
        coverDraft.zoom=clamp(coverDraft.zoom+arg*.01f,1.f,4.f);
        coverDraft.pan(0,0);return true;
    case Action::LibCoverMode:{
        if(arg>=0 && arg<=2 && library.setCoverMode(menuBookId,CoverMode(arg))){
            coverCache.erase(menuBookId);queueLibSave();
            auto mode=CoverMode(arg);
            notice(mode==CoverMode::Auto?L"封面已设为自动":mode==CoverMode::Original?L"封面已设为原图":L"封面已设为排版",1500);
            redraw();
        }
        return true;
    }
    case Action::LibBookRefresh:
        if(validIdx(arg)){
            auto id=library.items[arg].id;
            library.invalidateCover(id);coverCache.erase(id);queueLibSave();
            notice(L"正在重新生成封面…",1600);redraw();
        }return true;
    case Action::LibBookReveal:
        if(validIdx(arg))revealBookInExplorer(library.items[arg].id);
        return true;
    case Action::LibBookRemove:
        if(validIdx(arg)){
            menuBookId=library.items[arg].id;
            setPopup(Popup::RemoveBook);
        }return true;
    case Action::LibEditFav:
        editBookFav=!editBookFav;redraw();return true;
    case Action::LibEditSave:
        commitEditBook();return true;
    case Action::Confirm:
        if(prev==Popup::RemoveBook){
            if(library.remove(menuBookId)){
                coverCache.erase(menuBookId);
                if(focusedBookId==menuBookId)focusedBookId=0;
                refreshLibraryView(false);
                libSavePending=true;saveLibrary();
                notice(L"已从书库移除，原文件已保留。",2600);
            }
            setPopup(Popup::None);
            return true;
        }
        return false;
    default:return false;
    }
}

bool App::libraryKey(UINT vk,bool ctrl,bool shift,bool alt,int edit){
    (void)alt;
    if(popup==Popup::EditBook){
        if(vk==VK_RETURN){commitEditBook();return true;}
        if(vk==VK_TAB && edit>=int(Edit::MetaTitle) && edit<=int(Edit::MetaTags)){
            int slot=edit-int(Edit::MetaTitle);
            int next=(slot+(shift?4:1))%5;
            requestEdit(Edit(int(Edit::MetaTitle)+next));
            return true;
        }
        return false;
    }
    if(popup==Popup::RemoveBook){
        if(vk==VK_RETURN){doAction(Action::Confirm);return true;}
        return true;
    }
    if(edit==int(Edit::LibSearch)){
        if(vk==VK_ESCAPE){
            if(!libQuery.search.empty()){doAction(Action::LibSearchClear);return true;}
            clearFocus();redraw();return true;
        }
        if(vk==VK_RETURN){
            libQuery.search=getEntry(Edit::LibSearch);
            refreshLibraryView(true);clearFocus();redraw();return true;
        }
        return false;
    }
    if(ctrl && vk=='F'){requestEdit(Edit::LibSearch);return true;}
    if(ctrl && vk=='I'){importFilesDialog();return true;}
    if(homeView!=HomeView::Library)return false;
    switch(vk){
    case VK_F3:
        if(focusedBookId){menuBookId=focusedBookId;doAction(Action::CoverOpen);}
        return true;
    case VK_LEFT:focusLibraryCard(-1);return true;
    case VK_RIGHT:focusLibraryCard(1);return true;
    case VK_UP:focusLibraryCard(-max(1,libCols));return true;
    case VK_DOWN:focusLibraryCard(max(1,libCols));return true;
    case VK_HOME:focusLibraryCard(-int(libResults.size()));return true;
    case VK_END:focusLibraryCard(int(libResults.size()));return true;
    case VK_PRIOR:
        homeY=clamp(homeY-max(120.f,libBody.height()*.85f),0.,max(0.,libContentH-libBody.height()));
        redraw();return true;
    case VK_NEXT:
        homeY=clamp(homeY+max(120.f,libBody.height()*.85f),0.,max(0.,libContentH-libBody.height()));
        redraw();return true;
    case VK_RETURN:
        if(focusedBookId)openBookItem(focusedBookId);
        return true;
    case VK_F2:
        if(focusedBookId)startEditBook(focusedBookId);
        return true;
    case VK_DELETE:
        if(focusedBookId){menuBookId=focusedBookId;setPopup(Popup::RemoveBook);}
        return true;
    case VK_APPS:
    case VK_F10:
        if((vk==VK_APPS || shift) && focusedBookId){
            menuBookId=focusedBookId;popupAt={W*.5f-110,H*.5f-100};setPopup(Popup::BookMenu);return true;
        }
        return false;
    case VK_ESCAPE:
        if(libQuery.filter!=LibraryFilter::All || !libQuery.search.empty()){
            doAction(Action::LibClearFilter);return true;
        }
        return false;
    default:return false;
    }
}
} // namespace desk
