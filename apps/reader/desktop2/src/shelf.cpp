// SPDX-License-Identifier: MIT
#include "app.h"
#include <shobjidl.h>
#include <shellapi.h>

namespace desk {
namespace {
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
    d.fill(box(0,0,W,ui::header),c.panel);
    d.fill(box(0,ui::header-1,W,1),c.border);
    d.logo(box(24,16,34,34));
    d.text(L"EXReader",box(70,10,116,46),ui::subtitle,c.ink,700);
    float tabX=188;
    Rect selected{};
    auto navTab=[&](const wstring &label,Icon icon,bool active,Action act,const wstring &tip){
        const float tw=d.measure(label,ui::body,ui::strong);
        Rect r=box(tabX,15,tw+48,ui::controlHeight);
        if(active || highlight(r))d.fill(r,primaryDown(r)?c.pressed:active?c.focus:c.hover,ui::controlRadius);
        auto fg=active?c.accent:c.muted;
        d.symbol(icon,r.l+20,r.cy(),17,fg);
        d.text(label,box(r.l+36,r.t,tw+4,r.height()),ui::body,active?c.accent:c.ink,active?ui::strong:ui::regular);
        if(active){
            if(act==Action::SyncOpen || act==Action::OpdsOpen)d.fill(box(r.cx()-12,r.b-2,24,2),c.accent,1);
            else selected=r;
        }
        addHit(r,act,tip);
        tabX=r.r+ui::xs;
    };
    wstring libLabel=library.items.empty()?L"书库":L"书库 "+to_wstring(library.items.size());
    navTab(L"首页",Icon::Home,homeView==HomeView::Overview,Action::HomeOverview,L"首页与最近阅读");
    navTab(libLabel,Icon::Library,homeView==HomeView::Library,Action::HomeLibrary,L"封面书库");
    navTab(L"统计",Icon::Stats,homeView==HomeView::Stats,Action::StatsOpen,L"阅读统计、日历与热力图  Ctrl + Shift + S");
    const float centerX=motion.step(motion.marker,selected.cx(),motion.marker.value?ui::tabMs:0);
    d.fill(box(centerX-12,selected.b-2,24,2),c.accent,1);
    navTab(L"同步",Icon::Sync,popup==Popup::Sync || popup==Popup::SyncDisconnect,Action::SyncOpen,L"WebDAV / NAS 与跨设备同步  Ctrl + Shift + Y");

    navTab(L"书源",Icon::Globe,popup==Popup::Opds,Action::OpdsOpen,L"在线书源  Ctrl + Shift + B");
    bool showKeys=W>=tabX+226;
    if(showKeys){
        Rect keys=box(W-218,15,102,36);
        if(highlight(keys))d.fill(keys,c.hover,ui::controlRadius);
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
    double rowBot=rowTop+ui::shelf::gridInset+libCardH;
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
    Rect cover=box(card.l,card.t,card.width(),libCoverH);
    bool over=highlight(card);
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

    // Keep metadata outside the original art. Focus must remain visible on any cover.
    const auto &t=ui::theme(settings.dark);
    const float rad=ui::coverRadius;
    d.shadow(cover,rad,over?1.35f:.70f);
    if(bm && (!art.empty() || !item.preferDesigned()))d.bitmapCover(bm,cover,rad,t.surface);
    else d.typoCover(cover,item.title,item.author,formatBadgeText(item.path),settings.dark);
    d.border(cover,t.ink,rad,1,.14f);
    if(primaryDown(cover) && down.act==Action::LibBookOpen)d.fill(cover,0x000000,rad,.12f);
    if(focused){
        d.border(cover.pad(-2,-2),t.surface,rad+2,3);
        d.border(cover.pad(-3,-3),t.accent,rad+3,ui::focusStroke);
    }else if(over)d.border(cover,t.accent,rad,1.5f);

    // Series number is already in the caption. Don't obscure page titles with a second badge.
    const bool showFav=item.favorite || over || focused;
    Rect favRect=box(cover.r-36,cover.t+4,ui::target,ui::target);
    if(showFav){
        d.dot(favRect.cx(),favRect.cy(),14,primaryDown(favRect)?t.pressed:t.surface,.97f);
        d.symbol(item.favorite?Icon::StarFilled:Icon::Star,favRect.cx(),favRect.cy(),16,
                 item.favorite || highlight(favRect)?t.accent:t.secondary);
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

    const float ty=cover.b+ui::sm;
    const auto sub=!item.series.empty()
        ?(item.seriesIndex>0?item.series+L" · #"+to_wstring(item.seriesIndex):item.series)
        :!item.author.empty()?item.author
        :formatBadgeText(item.path)+L"  ·  "+sizeString(item.size);
    d.text(item.title,box(card.l,ty,card.width(),20),ui::body,t.ink,ui::strong);
    d.text(sub,box(card.l,ty+22,card.width(),18),ui::caption,t.secondary);
    Rect moreBtn=box(card.r-ui::target,ty+32,ui::target,ui::target);
    const bool progress=item.started() && item.pages>0 && !item.missing;
    const auto meta=progressBadge(item);
    float tx=card.l;
    if(item.missing || item.finished()){
        d.symbol(item.missing?Icon::Warning:Icon::Check,tx+7,ty+50,14,item.missing?t.danger:t.success);
        tx+=18;
    }else if(progress){
        d.fill(box(tx,ty+48,40,4),t.edge,2);
        d.fill(box(tx,ty+48,max(4.f,40*item.progress()),4),t.accent,2);
        tx+=48;
    }
    const auto label=item.tags.empty()?meta:meta+L"  ·  "+item.tags.front();
    d.text(label,{tx,ty+40,moreBtn.l-2,ty+60},ui::caption,
           item.missing?t.danger:item.finished()?t.success:progress?t.accent:t.secondary);
    if(moreBtn.t>=libBody.t && moreBtn.b<=libBody.b){
        bool active=popup==Popup::BookMenu && menuBookId==item.id;
        if(highlight(moreBtn) || active)d.fill(moreBtn,primaryDown(moreBtn)?t.pressed:t.hover,ui::controlRadius);
        d.symbol(Icon::More,moreBtn.cx(),moreBtn.cy(),16,t.secondary);
        addHit(moreBtn,Action::LibBookMenu,L"更多操作  Shift + F10",idx);
    }
}

void App::libraryView(){
    const auto &t=ui::theme(settings.dark);
    const bool pane=ui::shelf::hasPane(W,H), split=W>=ui::shelf::splitImport;
    const bool shortView=H<580;
    const float inset=pane?ui::xl:ui::lg;
    const float padX=(pane?ui::shelf::paneWidth:0.f)+inset, right=W-inset;
    const float contentW=right-padX, barY=ui::header+(shortView?ui::sm:pane?ui::xl:ui::lg);
    const float barH=ui::controlHeight, chipY=barY+barH+(shortView?ui::xs:ui::sm);
    const float shelfTop=pane?barY+barH+ui::lg:chipY+ui::target+(shortView?ui::xs:ui::sm);
    const float shelfBottom=H-ui::footer;
    const float radius=ui::controlRadius;
    homeHeader();
    d.fill({0,ui::header,W,H},t.surface);

    auto stateColor=[&](Rect r,Action a,Color base){
        if(down.act==a && primaryDown(r))return t.pressed;
        return highlight(r)?t.hover:base;
    };
    // Keep the edit HWND aligned with its Direct2D outline, including the clear action.
    Rect importBtn=box(right-(split?112:92),barY,split?112:92,barH);
    Rect folderBtn=box(importBtn.l-108,barY,100,barH);
    Rect sortBtn=box((split?folderBtn.l:importBtn.l)-136,barY,128,barH);
    Rect searchBox=box(padX,barY,min(440.f,sortBtn.l-padX-ui::lg),barH);
    const bool searching=editSelection==int(Edit::LibSearch);
    fieldSurface(searchBox,searching);
    d.symbol(Icon::Search,searchBox.l+18,searchBox.cy(),17,t.secondary);
    libSearchEdit={searchBox.l+36,searchBox.t+4,searchBox.r-(libQuery.search.empty()?12.f:36.f),searchBox.b-4};
    if(testing)d.text(libQuery.search.empty()?L"搜索书名、作者、系列或标签":libQuery.search,
                      libSearchEdit,ui::body,libQuery.search.empty()?t.secondary:t.ink);
    addHit(searchBox,Action::LibSearchInput,L"搜索书库  Ctrl + F");
    if(!libQuery.search.empty())
        control(box(searchBox.r-34,searchBox.cy()-16,32,32),Icon::Close,Action::LibSearchClear,L"清除搜索",false,true,0,14);
    action(importBtn,split?L"导入文件":L"导入",Icon::Open,split?Action::ImportFiles:Action::ImportMenu,true);
    if(split)action(folderBtn,L"文件夹",Icon::PlusFolder,Action::ImportFolder);

    bool sortOpen=popup==Popup::Sort;
    d.fill(sortBtn,sortOpen?t.selected:stateColor(sortBtn,Action::LibSortMenu,t.surface),radius);
    d.symbol(Icon::Sort,sortBtn.l+14,sortBtn.cy(),17,sortOpen?t.accent:t.secondary);
    d.text(sortLabel(libQuery.sort)+wstring(libQuery.ascending?L" ↑":L" ↓"),
           box(sortBtn.l+28,barY,80,barH),ui::body,t.ink);
    d.symbol(Icon::Down,sortBtn.r-12,sortBtn.cy(),12,t.secondary);
    addHit(sortBtn,Action::LibSortMenu,L"排序方式");

    // One set of commands. Move to a horizontal strip when the rail would crowd the books.
    int total=0,favs=0,reading=0,unread=0,finished=0;
    library.countStates(total,favs,reading,unread,finished);
    const bool hasSeries=!library.allSeries().empty(), hasTags=!library.allTags().empty();
    const bool reset=libQuery.filter!=LibraryFilter::All || !libQuery.search.empty();
    const int facets=int(hasSeries)+int(hasTags);
    const float rowH=40, paneEnd=ui::shelf::paneWidth-ui::md;
    float x=pane?ui::md:padX, y=pane?barY+barH+ui::lg:chipY;
    if(pane){
        d.fill({0,ui::header,ui::shelf::paneWidth,shelfBottom},t.pane);
        d.fill(box(ui::shelf::paneWidth-1,ui::header,1,shelfBottom-ui::header),t.edge);
        d.text(L"我的书库",box(ui::xl,barY,152,barH),ui::subtitle,t.ink,ui::strong);
    }
    // Reserve the end of the row before measuring any user-supplied series or tag.
    const float resetW=reset?104.f:0.f;
    const float facetW=facets?clamp((contentW-432-resetW)/facets,84.f,144.f):0;
    const float filtersEnd=right-resetW-facets*facetW-ui::sm;
    const float tabW=min(96.f,(filtersEnd-padX)/5);
    auto nav=[&](const wstring &label,Icon icon,Action a,int arg,bool active,int count=-1){
        const bool dropdown=a==Action::LibSeriesMenu || a==Action::LibTagMenu;
        const float width=pane?paneEnd-x:dropdown?facetW:count<0?resetW:tabW;
        Rect r=box(x,y,width,pane?rowH:ui::target);
        if(pane && active)d.fill(r,t.selected,radius);
        else if(highlight(r))d.fill(r,stateColor(r,a,t.hover),radius);
        const Color fg=active?t.accent:t.ink;
        if(active){
            if(pane)d.fill(box(r.l,r.cy()-9,3,18),t.accent,1.5f);
            else d.fill(box(r.l+8,r.b-3,min(40.f,r.width()-16),3),t.accent,1.5f);
        }
        float tx=r.l+(pane?ui::md:ui::sm);
        if(pane || dropdown || count<0){
            d.symbol(icon,tx+8,r.cy(),pane?18:15,active?t.accent:t.secondary);
            tx+=pane?28:20;
        }
        float end=r.r-ui::sm;
        if(dropdown){d.symbol(Icon::Down,end-5,r.cy(),12,fg);end-=16;}
        if(count>=0){
            const auto n=to_wstring(count);
            const float nw=d.measure(n,ui::caption,ui::regular)+2;
            const float last=pane?end-4:tx+d.measure(label,ui::body,ui::strong)+6+nw;
            if(pane || last<=end+2){
                d.text(n,{last-nw,r.t,last,r.b},ui::caption,active?t.accent:t.secondary,ui::regular,Align::Right);
                end=last-nw-2;
            }
        }
        d.text(label,{tx,r.t,end,r.b},ui::body,fg,active?ui::strong:ui::regular);
        addHit(r,a,dropdown?label:L"",arg);
        if(pane)y+=rowH+ui::xs;
        else x+=width;
    };
    auto filter=[&](LibraryFilter f,const wchar_t *label,Icon icon,int count){
        nav(label,icon,Action::LibFilterSet,int(f),libQuery.filter==f,count);
    };
    filter(LibraryFilter::All,pane?L"全部图书":L"全部",Icon::Library,total);
    filter(LibraryFilter::Favorites,L"收藏",Icon::Star,favs);
    filter(LibraryFilter::Reading,L"在读",Icon::Book,reading);
    filter(LibraryFilter::Unread,L"未读",Icon::Bookmark,unread);
    filter(LibraryFilter::Finished,L"已读",Icon::Check,finished);
    if(pane && facets){
        d.fill(box(ui::xl,y+ui::sm,ui::shelf::paneWidth-2*ui::xl,1),t.edge);
        d.text(L"分类",box(ui::xl,y+20,120,20),ui::caption,t.secondary,ui::strong);
        y+=48;
    }
    if(!pane)x=right-resetW-facets*facetW;
    auto facet=[&](LibraryFilter f,const wchar_t *name,const wstring &value,Icon icon,Action a){
        const bool active=libQuery.filter==f;
        nav(active && !value.empty()?value:name,icon,a,0,active);
    };
    if(hasSeries)facet(LibraryFilter::Series,L"系列",libQuery.activeSeries,Icon::Series,Action::LibSeriesMenu);
    if(hasTags)facet(LibraryFilter::Tag,L"标签",libQuery.activeTag,Icon::Tag,Action::LibTagMenu);
    if(reset)nav(L"重置筛选",Icon::Close,Action::LibClearFilter,0,false);
    if(!pane)d.fill(box(padX,chipY+ui::target-1,contentW,1),t.edge);

    libBody={padX-ui::sm,shelfTop,right+ui::sm,shelfBottom};
    homeBody=libBody;

    coversInView.clear();
    coverQueue.clear();

    if(library.items.empty() || libResults.empty()){
        const bool empty=library.items.empty();
        const float mid=padX+contentW/2;
        const float top=shelfTop+max(ui::sm,(libBody.height()-264)*.38f);
        if(empty)d.art(box(mid-100,top,200,115),settings.dark);
        else{
            d.dot(mid,top+64,36,t.pane);
            d.symbol(Icon::Search,mid,top+64,32,t.secondary);
        }
        d.text(empty?L"建立你的本地书库":L"没有匹配的图书",box(padX,top+128,contentW,32),
               ui::subtitle,t.ink,ui::strong,Align::Center);
        d.text(empty?L"拖入文件或文件夹即可添加。只在本机保存索引和封面，不自动扫描目录。"
                    :L"试试其他关键词，或重置筛选查看全部图书。",
               box(padX,top+168,contentW,24),ui::body,t.secondary,ui::regular,Align::Center);
        if(empty){
            action(box(mid-138,top+216,132,40),L"导入文件",Icon::Open,Action::ImportFiles,true);
            action(box(mid+6,top+216,132,40),L"导入文件夹",Icon::PlusFolder,Action::ImportFolder);
        }else action(box(mid-60,top+216,120,40),L"重置筛选",Icon::None,Action::LibClearFilter);
    }else{
        // Keep progress and book actions above the status line even on short monitors.
        libGapX=pane?ui::xl:ui::lg;
        libGapY=pane?ui::xxl:ui::lg;
        const float minWidth=pane?156.f:152.f;
        libCols=max(2,int((contentW+libGapX)/(minWidth+libGapX)));
        libCardW=(contentW-libGapX*(libCols-1))/libCols;
        const float available=libBody.height()-2*ui::shelf::gridInset-ui::shelf::bookInfo;
        libCoverH=min(std::round(libCardW*1.42f),max(106.f,available));
        libCardH=libCoverH+ui::shelf::bookInfo;
        libLeft=padX;

        int rows=(int(libResults.size())+libCols-1)/libCols;
        libContentH=rows*(libCardH+libGapY)-libGapY+2*ui::shelf::gridInset;
        homeHeight=libContentH;
        homeY=clamp(homeY,0.,max(0.,libContentH-libBody.height()));

        int firstRow=max(0,int(homeY/(libCardH+libGapY)));
        int lastRow=min(rows-1,int((homeY+libBody.height())/(libCardH+libGapY))+1);

        d.clip(libBody);
        for(int r=firstRow;r<=lastRow;++r){
            float y=libBody.t+ui::shelf::gridInset+float(r*(libCardH+libGapY)-homeY);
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

    const float infoY=shelfBottom;
    d.fill(box(0,infoY,W,ui::footer),t.pane);
    d.fill(box(0,infoY,W,1),t.edge);
    d.dot(inset+4,infoY+16,3.5f,settings.remember?t.success:t.secondary);
    const wstring status=settings.remember?L"本地书库 · 自动记录阅读进度":L"本地书库 · 已暂停记录阅读进度";
    d.text(status,box(inset+16,infoY,300,ui::footer),ui::caption,t.secondary);
    const wstring count=library.items.empty()?L"":L"显示 "+to_wstring(libResults.size())+L" / "+
                        to_wstring(library.items.size())+L" 本  ·  ";
    d.text(count+L"EXReader "+fromUTF8(exr_version()),box(right-300,infoY,300,ui::footer),
           ui::caption,t.secondary,ui::regular,Align::Right);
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
        panelSurface(panel);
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
    dimBackground();
    if(popup==Popup::RemoveBook){
        int idx=library.indexById(menuBookId);
        if(idx<0){popup=Popup::None;return;}
        const auto &it=library.items[idx];
        float width=min(430.f,W-32),height=210;
        Rect r=popupRect=box((W-width)/2,(H-height)/2,width,height);
        panelSurface(r,true);
        float x=r.l+26,y=r.t+22;
        d.text(L"从书库移除这本书？",box(x,y-2,width-76,32), ui::subtitle, c.ink, ui::strong);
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
        panelSurface(r,true);
        float x=r.l+26,y=r.t+22;
        d.text(L"编辑图书信息",box(x,y-3,width-76,32), ui::subtitle, c.ink, ui::strong);
        d.text(it->path.filename().wstring(),box(x,y+30,width-52,20),ui::caption,c.muted);

        auto field=[&](int slot,const wstring &label,Rect boxRect,const wstring &placeholder){
            d.text(label,box(boxRect.l,boxRect.t-20,boxRect.width(),18),12,c.muted,600);
            fieldSurface(boxRect,editSelection==int(Edit::MetaTitle)+slot);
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
        d.fill(favBtn,editBookFav?c.focus:highlight(favBtn)?c.hover:c.side, ui::controlRadius);
        d.border(favBtn,editBookFav?c.accent:c.border, ui::controlRadius);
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
    // Anchor flyouts to the rendered command in either layout, also for keyboard activation.
    auto menuOrigin=[&](bool facet){
        for(const auto &h:hits)if(h.act==a){
            if(facet && ui::shelf::hasPane(W,H))return Point{h.rect.r+ui::xs,h.rect.t};
            return Point{facet?h.rect.l:h.rect.cx(),h.rect.b+ui::xs};
        }
        return mouse;
    };
    switch(a){
    case Action::HomeOverview:homeView=HomeView::Overview;clearFocus();homeY=0;redraw();return true;
    case Action::HomeLibrary:
        homeView=HomeView::Library;clearFocus();library.refreshMissing();refreshLibraryView(true);redraw();return true;
    case Action::ImportMenu:
        popupAt=menuOrigin(false);setPopup(Popup::Import);return true;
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
        popupAt=menuOrigin(false);setPopup(Popup::Sort);return true;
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
        popupAt=menuOrigin(true);setPopup(Popup::SeriesMenu);return true;
    case Action::LibSeriesPick:{
        if(arg<0){libQuery.filter=LibraryFilter::All;libQuery.activeSeries.clear();}
        else{
            auto s=library.allSeries();
            if(arg<int(s.size())){libQuery.filter=LibraryFilter::Series;libQuery.activeSeries=s[arg].name;}
        }
        refreshLibraryView(true);redraw();return true;
    }
    case Action::LibTagMenu:
        popupAt=menuOrigin(true);setPopup(Popup::TagMenu);return true;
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
