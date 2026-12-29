// SPDX-License-Identifier: MIT
#include "app.h"
#include "tiles.h"
#include <shlobj.h>
#include <cstring>

namespace desk {
namespace {
template<class T>void writeLegacyState(std::ofstream &out,const T &value){
    out.write(reinterpret_cast<const char*>(&value),sizeof(value));
}
bool writeSyntheticLegacyReadingDat(const fs::path &file,const fs::path &recordPath,unsigned flags,
                                    unsigned count){
    std::error_code ec;
    fs::create_directories(file.parent_path(),ec);
    if(ec)return false;
    std::ofstream out(file,std::ios::binary|std::ios::trunc);
    if(!out)return false;
    writeLegacyState(out,unsigned(0x45585004));
    writeLegacyState(out,flags);
    writeLegacyState(out,count);
    if(count>0){
        auto path=utf8(recordPath.wstring());
        writeLegacyState(out,unsigned(path.size()));
        out.write(path.data(),std::streamsize(path.size()));
        writeLegacyState(out,int(6));   // pages
        writeLegacyState(out,int(4));   // current page (zero-based)
        writeLegacyState(out,int(2));   // rotation
        writeLegacyState(out,float(0.5f));
        writeLegacyState(out,float(1.25f));
        writeLegacyState(out,float(0.4f));
        writeLegacyState(out,int(2));   // Zoom::Width
        writeLegacyState(out,u64(4096));
        writeLegacyState(out,u64(123456789));
        writeLegacyState(out,unsigned(2)); // bookmarks
        writeLegacyState(out,int(1));
        writeLegacyState(out,int(4));
    }
    out.close();
    return bool(out);
}
}
// The quiet native smoke test uses the real Win32 window, input controls, worker
// and HWND render target. It neither pumps unrelated messages nor activates any
// window. Only the shell picker result is substituted with a controlled path.
void App::checkNative(const fs::path &fixtures,const std::function<void(bool,const string&)> &check){
    if(!quietNative || testing || hwnd)throw std::logic_error("wrong test mode");
    HWND w=createMainWindow(GetModuleHandleW(nullptr));
    if(!w){check(false,"native window creation");return;}
    auto close=[](HWND window){if(IsWindow(window))DestroyWindow(window);};
    std::unique_ptr<std::remove_pointer_t<HWND>,decltype(close)> guard(w,close);
    auto invisible=[&](){
        if(!IsWindow(w) || IsWindowVisible(w) || (GetWindowLongPtrW(w,GWL_STYLE)&WS_VISIBLE))return false;
        if(!(GetWindowLongPtrW(w,GWL_EXSTYLE)&WS_EX_NOACTIVATE))return false;
        for(auto edit:edits)if(!IsWindow(edit) || (GetWindowLongPtrW(edit,GWL_STYLE)&WS_VISIBLE))return false;
        return !GetFocus() && !GetActiveWindow() && !GetCapture();
    };
    check(ready && invisible() && d.ready(),"hidden native HWND and edit controls");
    settings.items.clear();settings.sidebar=true;settings.remember=false;
    RECT r{};GetClientRect(w,&r);
    SendMessageW(w,WM_SIZE,SIZE_RESTORED,MAKELPARAM(r.right,r.bottom));
    auto paintWindow=[&](){
        InvalidateRect(w,nullptr,FALSE);
        auto prev=frame;
        SendMessageW(w,WM_PAINT,0,0);
        return prev!=frame;
    };
    auto hitAction=[&](Action action){
        for(auto &h:hits)if(h.act==action && h.enabled){
            auto pos=MAKELPARAM(int(h.rect.cx()*dpi+.5f),int(h.rect.cy()*dpi+.5f));
            SendMessageW(w,WM_LBUTTONDOWN,MK_LBUTTON,pos);
            SendMessageW(w,WM_LBUTTONUP,0,pos);
            return true;
        }
        return false;
    };
    auto escape=[&](){SendMessageW(w,WM_KEYDOWN,VK_ESCAPE,0);};
    check(paintWindow() && !hits.empty() && wpx==r.right && hpx==r.bottom,"native WM_SIZE and WM_PAINT");
    homeAnimations=true;motion={};
    check(paintWindow() && homeTimer,"native home motion requests a frame");
    SendMessageW(w,WM_SIZE,SIZE_MINIMIZED,0);
    check(!homeTimer,"native home motion pauses when minimized");
    SendMessageW(w,WM_SIZE,SIZE_RESTORED,MAKELPARAM(r.right,r.bottom));
    motion={};paintWindow();
    SendMessageW(w,WM_KEYDOWN,VK_F1,0);
    check(popup==Popup::Keys && paintWindow() && !homeTimer,"native keyboard shortcuts dialog interrupts home motion");
    escape();
    check(popup==Popup::None && paintWindow(),"native Escape dismisses dialog");
    check(hitAction(Action::HomeLibrary) && paintWindow() && homeTimer &&
          hitAction(Action::HomeOverview) && paintWindow() && homeView==HomeView::Overview,
          "native home motion accepts rapid mouse tab changes");
    SendMessageW(w,WM_SETTINGCHANGE,SPI_SETCLIENTAREAANIMATION,0);
    check(!homeTimer && paintWindow() && !motion.pending,"native home motion responds to disabled animations");
    check(key('O',true,false,false) && !busy && !doc,"Ctrl+O picker cancellation");
    testChoice=guide;
    check(key('O',true,false,false) && settle() && doc && doc->path==guide,
          "Ctrl+O with substituted Chinese file selection");
    check(hitAction(Action::More) && popup==Popup::More && paintWindow() &&
          hitAction(Action::Properties) && popup==Popup::Properties && paintWindow(),
          "native toolbar, overflow menu and document properties");
    escape();
    key('G',true,false,false);
    SetWindowTextW(edits[0],L"3");
    SendMessageW(edits[0],WM_KEYDOWN,VK_RETURN,0);
    check(settle() && current==2,"native page field and Enter");
    key('F',true,false,false);
    SetWindowTextW(edits[1],L"阅读");
    SendMessageW(w,WM_TIMER,4,0);
    check(settle() && query==L"阅读" && matches.size()>=5 && activeMatch==0,
          "native Chinese EDIT control, timer and search results");
    SendMessageW(edits[1],WM_KEYDOWN,VK_ESCAPE,0);
    check(tab!=Tab::Search && !searching,"native search cancellation");
    key('W',true,false,false);
    auto filename=guide.wstring();
    HGLOBAL memory=GlobalAlloc(GHND,sizeof(DROPFILES)+(filename.size()+2)*sizeof(wchar_t));
    auto drop=memory?static_cast<DROPFILES*>(GlobalLock(memory)):nullptr;
    if(!drop){
        if(memory)GlobalFree(memory);
        throw std::bad_alloc();
    }
    drop->pFiles=sizeof(DROPFILES);drop->fWide=TRUE;
    std::memcpy(drop+1,filename.c_str(),(filename.size()+1)*sizeof(wchar_t));
    GlobalUnlock(memory);
    SendMessageW(w,WM_DROPFILES,WPARAM(memory),0); // DragFinish releases the block.
    check(settle() && doc && doc->path==guide,"native WM_DROPFILES with spaces and Chinese characters");
    open(guide);escape();
    check(!busy && !doc && opening.empty(),"cancel a pending open");
    for(int n=0;n<4;++n){open(guide);escape();}
    open(guide);
    check(settle() && doc && doc->path==guide && !busy,"reopen a repeatedly cancelled document");
    if(!fixtures.empty()){
        // These two files are intentional negative cases in the SDK suite.
        open(fixtures/"pdf-outlines.pdf");
        check(settle() && failedCode==EXR_FORMAT && doc && doc->path==guide,
              "font catalogue lacking a page tree retains the open PDF");
        auto encrypted=fixtures/"pdf-crypto"/"r6.pdf";
        auto prompt=[&](){return settle() && popup==Popup::Password && failedCode==EXR_PASSWORD && !busy;};
        open(encrypted);
        check(prompt() && !wrongPass && getEntry(Edit::Password).empty(),"encrypted document prompts once");
        escape();
        check(popup==Popup::None && doc && doc->path==guide,"cancel password retains previous book");
        open(encrypted);
        check(prompt() && !wrongPass,"reopen cancelled password prompt");
        auto submit=[&](const wchar_t *password){
            if(popup!=Popup::Password)return;
            SetWindowTextW(edits[2],password);
            SendMessageW(edits[2],WM_KEYDOWN,VK_RETURN,0);
        };
        submit(L"intentionally incorrect");
        check(prompt() && wrongPass && getEntry(Edit::Password).empty(),"reject wrong password, clear and retry");
        submit(L"reader"); // Public test password for this specific SDK fixture.
        auto ownPage=[&](int index,exr_status code){
            for(auto &[key,value]:images)if(key.type==Work::Paint && key.page==index &&
                value.error==code && bool(value.bitmap)==(code==EXR_OK))return true;
            return false;
        };
        bool decrypted=settle() && doc && doc->path==encrypted && doc->total()==2 && doc->locked && ownPage(0,EXR_OK);
        check(decrypted && getEntry(Edit::Password).empty() && !wrongPass && popup==Popup::None,
              "correct password after failed attempt, first page renders");
        if(decrypted){
            jump(1);
            check(settle() && current==1 && ownPage(1,EXR_FORMAT),"intentional second-page error is isolated");
            forgetImages();texts.clear();jump(0);
            check(settle() && current==0 && ownPage(0,EXR_OK),"render first page again after error");
        }
    }
    SendMessageW(w,WM_TIMER,3,0);
    // Native library UI, edits[3..8], multi-file/folder WM_DROPFILES and keyboard controls.
    {
        auto dropDir=library.directory()/L"drop-test";
        fs::create_directories(dropDir/L"sub");
        auto copyA=dropDir/L"中文 书籍.pdf";
        auto copyB=dropDir/L"sub"/L"note.txt";
        fs::copy_file(guide,copyA,fs::copy_options::overwrite_existing);
        {std::ofstream f(copyB,std::ios::binary);f<<"Hello EXReader Library";}
        // Drop folder via real WM_DROPFILES
        auto folderStr=dropDir.wstring();
        HGLOBAL hMem=GlobalAlloc(GHND,sizeof(DROPFILES)+(folderStr.size()+2)*sizeof(wchar_t));
        auto df=hMem?static_cast<DROPFILES*>(GlobalLock(hMem)):nullptr;
        if(df){
            df->pFiles=sizeof(DROPFILES);df->fWide=TRUE;
            std::memcpy(df+1,folderStr.c_str(),(folderStr.size()+1)*sizeof(wchar_t));
            GlobalUnlock(hMem);
            SendMessageW(w,WM_DROPFILES,WPARAM(hMem),0);
        }
        check(homeView==HomeView::Library && library.items.size()>=2 && paintWindow(),
              "native folder WM_DROPFILES imports supported files and shows library");
        // Search EDIT control (edits[3])
        key('F',true,false,false);
        SetWindowTextW(edits[int(Edit::LibSearch)],L"中文");
        SendMessageW(w,WM_TIMER,7,0);
        check(libResults.size()==1 && paintWindow(),"native library search EDIT and debounce timer");
        SendMessageW(edits[int(Edit::LibSearch)],WM_KEYDOWN,VK_ESCAPE,0);
        check(libQuery.search.empty() && libResults.size()>=2,"native library search Escape clears filter");
        // Edit metadata modal (edits[4..8]) with Tab & Enter
        key(VK_F2,false,false,false);
        check(popup==Popup::EditBook && paintWindow(),"native F2 opens metadata editor modal");
        SetWindowTextW(edits[int(Edit::MetaTitle)],L"测试标题 αβ");
        SetWindowTextW(edits[int(Edit::MetaAuthor)],L"Yinuo Xu");
        SetWindowTextW(edits[int(Edit::MetaSeries)],L"精选集");
        SetWindowTextW(edits[int(Edit::MetaIndex)],L"2");
        SetWindowTextW(edits[int(Edit::MetaTags)],L"技术，参考");
        SendMessageW(edits[int(Edit::MetaTitle)],WM_KEYDOWN,VK_RETURN,0);
        auto *edited=library.find(focusedBookId);
        check(popup==Popup::None && edited && edited->title==L"测试标题 αβ" &&
              edited->author==L"Yinuo Xu" && edited->series==L"精选集" &&
              edited->seriesIndex==2 && edited->tags.size()==2,
              "native metadata EDIT controls save Unicode fields on Enter");
        // Safe remove confirmation via Delete key does NOT delete original file
        auto origPath=edited?edited->path:fs::path{};
        size_t beforeCount=library.items.size();
        key(VK_DELETE,false,false,false);
        check(popup==Popup::RemoveBook && paintWindow(),"native Delete opens safe removal dialog");
        SendMessageW(w,WM_KEYDOWN,VK_RETURN,0);
        check(popup==Popup::None && library.items.size()==beforeCount-1 && fs::exists(origPath),
              "native library remove keeps original file on disk");
        std::error_code ec;fs::remove_all(dropDir,ec);
    }
    check(invisible(),"native test remained invisible without focus or mouse capture");
    SendMessageW(w,WM_CLOSE,0,0);
    check(!IsWindow(w) && !ready,"native WM_CLOSE and WM_DESTROY");
}

void App::checkLibrary(const fs::path &out,const fs::path &fixtures,const std::function<void(bool,const string&)> &check){
    if(!testing)throw std::logic_error("library checks require headless mode");
    auto libState=out/L"lib-state";
    std::error_code ec;fs::remove_all(libState,ec);
    fs::create_directories(libState/L"samples"/L"nested");
    // Copy test documents into isolated QA folder so destructive-safety checks are real.
    auto makeCopy=[&](const fs::path &src,const wchar_t *rel)->fs::path{
        if(!fs::exists(src))return {};
        auto dst=libState/L"samples"/rel;
        fs::create_directories(dst.parent_path(),ec);
        fs::copy_file(src,dst,fs::copy_options::overwrite_existing,ec);
        return ec?fs::path{}:dst;
    };
    auto pGuide=makeCopy(guide,L"EXReader 阅读指南.pdf");
    auto pJp=makeCopy(guide,L"日本語 テスト.pdf");
    auto pKo=makeCopy(guide,L"한국어 문서.pdf");
    auto pEpub=!fixtures.empty()?makeCopy(fixtures/"sample.epub",L"nested/sample.epub"):fs::path{};
    auto pCbz=!fixtures.empty()?makeCopy(fixtures/"comic.cbz",L"nested/comic.cbz"):fs::path{};
    auto pDocx=!fixtures.empty()?makeCopy(fixtures/"rich.docx",L"rich.docx"):fs::path{};
    auto pPptx=!fixtures.empty()?makeCopy(fixtures/"pptx-text"/"hello.pptx",L"hello.pptx"):fs::path{};
    auto pTxt=!fixtures.empty()?makeCopy(fixtures/"sample.txt",L"sample.txt"):fs::path{};
    auto pFb2=!fixtures.empty()?makeCopy(fixtures/"rich.fb2",L"rich.fb2"):fs::path{};
    auto pMobi=!fixtures.empty()?makeCopy(fixtures/"sample.mobi",L"sample.mobi"):fs::path{};
    auto pAzw3=!fixtures.empty()?makeCopy(fixtures/"kf8-basic.azw3",L"kf8-basic.azw3"):fs::path{};
    // Unsupported & malformed test files
    {std::ofstream f(libState/L"samples"/L"ignore.xyz");f<<"unsupported";}
    auto pBad=libState/L"samples"/L"broken.pdf";
    {std::ofstream f(pBad,std::ios::binary);f<<"not a valid pdf";}

    // Unit checks on Library service (persistence, history independence, Unicode, sorting, safety)
    {
        Library lib(libState);
        auto sum=lib.importPaths({libState/L"samples"});
        check(sum.added>=4 && sum.skipped>=1,"folder import adds supported docs and skips unsupported");
        auto sumDup=lib.importPaths({pGuide});
        check(sumDup.added==0 && sumDup.existing==1,"re-import deduplicates without duplicating entries");

        // Tag parsing & deduplication with Chinese and ASCII separators
        auto tags=parseTags(L"文学，经典; Science, 文学; science ");
        check(tags.size()==3 && tags[0]==L"文学" && tags[1]==L"经典" && tags[2]==L"Science",
              "Unicode tag parsing and case-insensitive deduplication");

        // Metadata editing & series sorting (natural number order: Vol 2 before Vol 10)
        u64 idGuide=lib.addOrFind(pGuide);
        u64 idJp=lib.addOrFind(pJp);
        u64 idKo=lib.addOrFind(pKo);
        check(lib.updateMetadata(idGuide,L"阅读指南 Vol 2",L"Yinuo Xu",L"EXReader 系列",2,L"指南，中文",true),"update Unicode metadata + favorite");
        check(lib.updateMetadata(idJp,L"阅读指南 Vol 10",L"佐藤 花子",L"EXReader 系列",10,L"日本語, 指南",false),"update Japanese metadata");
        check(lib.updateMetadata(idKo,L"한국어 핸드북",L"김철수",L"기타 시리즈",1,L"한국어",true),"update Korean metadata");

        // Respect disabled history: allowHistory=false must NOT change page/lastOpened
        lib.recordProgress(pGuide,4,6,false);
        check(lib.find(idGuide)->page==0 && lib.find(idGuide)->lastOpened==0 && lib.find(idGuide)->pages==6,
              "disabled history updates page count without recording position or timestamp");
        lib.recordProgress(pGuide,2,6,true);
        check(lib.find(idGuide)->page==2 && lib.find(idGuide)->lastOpened>0,
              "enabled history records progress and lastOpened");

        // Search, filter & sort
        LibraryQuery q;
        q.filter=LibraryFilter::Favorites;
        check(lib.query(q).size()==2,"filter favorites");
        q.filter=LibraryFilter::Reading;
        check(lib.query(q).size()==1 && lib.items[lib.query(q)[0]].id==idGuide,"filter reading");
        q.filter=LibraryFilter::Series;q.activeSeries=L"exreader 系列";
        q.sort=LibrarySort::Series;q.ascending=true;
        auto sr=lib.query(q);
        check(sr.size()==2 && lib.items[sr[0]].id==idGuide && lib.items[sr[1]].id==idJp,
              "series filter and volume-number sort");
        q.filter=LibraryFilter::All;q.activeSeries.clear();q.search=L"ＳＣＩＥＮＣＥ"; // no match
        check(lib.query(q).empty(),"fullwidth search returns empty when absent");
        q.search=L"指南";q.sort=LibrarySort::Title;q.ascending=true;
        auto tr=lib.query(q);
        check(tr.size()==2 && lib.items[tr[0]].id==idGuide && lib.items[tr[1]].id==idJp,
              "natural Unicode title sort places Vol 2 before Vol 10");
        q.search=L"김철수";
        check(lib.query(q).size()==1 && lib.items[lib.query(q)[0]].id==idKo,"search Korean author");

        // Persistence independent of reading.dat history
        lib.setCoverMode(idGuide,CoverMode::Original);
        lib.setCoverMode(idJp,CoverMode::Designed);
        lib.find(idJp)->coverSparse=true;
        Settings hist(libState);
        hist.remember=false;hist.items.clear();
        check(hist.save() && lib.save(),"save empty history and populated library separately");
        Settings hist2(libState);hist2.load();
        Library lib2(libState);lib2.load();
        check(!hist2.remember && hist2.items.empty() && lib2.items.size()==lib.items.size(),
              "library persists across restart independent of disabled history");
        // EXReader 1.1.1-compatible legacy history (synthetic only): same stateVersion
        // 0x45585004, but written before the remember bit existed.
        {
            auto legacyDir=fs::absolute(libState/L"legacy-1.1.1").lexically_normal();
            auto legacyRecord=legacyDir/L"合成旧版阅读记录.pdf";
            check(writeSyntheticLegacyReadingDat(legacyDir/L"reading.dat",legacyRecord,3u,1u),
                  "write synthetic EXReader 1.1.1 reading.dat");
            Settings legacy(legacyDir);
            legacy.load();
            const auto *item=legacy.items.empty()?nullptr:&legacy.items.front();
            check(legacy.dark && legacy.sidebar && legacy.remember && item &&
                  item->path==legacyRecord && item->pages==6 && item->page==4 &&
                  item->rotation==2 && item->zoom==Zoom::Width &&
                  std::fabs(item->fraction-0.5f)<0.001f &&
                  std::fabs(item->ratio-1.25f)<0.001f &&
                  std::fabs(item->pan-0.4f)<0.001f &&
                  item->size==4096 && item->stamp==123456789 &&
                  item->marks==std::set<int>{1,4},
                  "EXReader 1.1.1-compatible legacy reading.dat (stateVersion 0x45585004) restores");
            if(legacy.save()){
                std::ifstream saved(legacyDir/L"reading.dat",std::ios::binary);
                unsigned version=0,flags=0;
                saved.read(reinterpret_cast<char*>(&version),sizeof(version));
                saved.read(reinterpret_cast<char*>(&flags),sizeof(flags));
                check(version==0x45585004 && (flags&4u)!=0u,
                      "legacy reading.dat is rewritten in current 0x45585004 format");
            }
            auto disabledDir=fs::absolute(libState/L"disabled-history").lexically_normal();
            check(writeSyntheticLegacyReadingDat(disabledDir/L"reading.dat",{},0u,0u),
                  "write synthetic disabled history state");
            Settings disabled(disabledDir);
            disabled.load();
            check(!disabled.remember && disabled.items.empty(),
                  "current zero-record disabled history remains disabled");
        }
        // Full-width and ASCII file names are separate files in the library and history.
        {
            auto dir=fs::absolute(libState/L"width").lexically_normal();
            const auto ascii=dir/L"A.txt",wide=dir/L"Ａ.txt",moved=dir/L"Ｂ.txt";
            fs::create_directories(dir);
            for(const auto &p:{ascii,wide})std::ofstream(p,std::ios::binary)<<"text";
            check(folded(L"Ａ.TXT")==L"a.txt" && pathKey(ascii.wstring())!=pathKey(wide.wstring()) &&
                  pathKey((dir/L"ａ.TXT").wstring())==pathKey(wide.wstring()),
                  "path keys ignore case but keep full-width characters");
            Library lib3(dir);
            auto imported=lib3.importPaths({dir});
            check(imported.added==2 && lib3.indexByPath(ascii)>=0 && lib3.indexByPath(wide)>=0 &&
                  lib3.indexByPath(ascii)!=lib3.indexByPath(wide) &&
                  lib3.indexByPath(dir/L"ａ.TXT")==lib3.indexByPath(wide) &&
                  coverKeyFor(ascii,4,1)!=coverKeyFor(wide,4,1),
                  "folder import keeps full-width and ASCII file names apart");
            // "\\?\" starts like a network share but stays on this machine.
            const wstring extended=L"\\\\?\\"+ascii.wstring();
            Library lib4(dir);
            check(lib4.importPaths({fs::path(extended)}).added==1 && lib4.items.size()==1 &&
                  lib4.items[0].path.wstring()==extended && !lib4.items[0].missing,
                  "library import keeps both leading backslashes of a path");
            // Saved books keep these paths after a restart. Shares are only classified as text.
            const wstring gone=L"\\\\?\\"+(dir/L"gone.txt").wstring();
            const u64 goneId=lib4.addOrFind(gone);
            LibraryItem relative;relative.id=9002;relative.path=L"A.txt";
            lib4.items.push_back(relative);
            check(goneId && lib4.find(goneId)->missing && lib4.save(),"save library with extended paths");
            Library lib5(dir);lib5.load();
            check(lib5.items.size()==2 && lib5.items[0].path.wstring()==extended &&
                  lib5.items[0].id==lib4.items[0].id && lib5.items[1].path.wstring()==gone,
                  "library reload keeps extended paths and drops a relative path");
            const bool unprobed=lib5.items.size()==2 && !lib5.items[1].missing;
            lib5.refreshMissing();
            check(unprobed && !lib5.items[0].missing && lib5.items[1].missing,
                  "library reload checks extended paths only on a later refresh");
            Settings recent(dir);
            Record entry;entry.pages=6;entry.page=4;entry.marks={1,4};
            for(const auto &p:{fs::path(L"A.txt"),fs::path(extended)}){entry.path=p;recent.update(entry);}
            check(recent.items.size()==2 && recent.save(),"save history with an extended path");
            Settings recent2(dir);recent2.load();
            check(recent2.items.size()==1 && recent2.items[0].path.wstring()==extended &&
                  recent2.items[0].page==4 && recent2.items[0].marks==std::set<int>{1,4},
                  "history reload keeps an extended path and drops a relative path");
            bool fullKept=true,othersRejected=true;
            for(const wchar_t *p:{L"C:\\A.txt",L"c:/dir/A.txt",L"\\\\server\\share\\A.txt",L"//server/share/dir/A.txt",
                                  L"\\\\?\\C:\\dir\\A.txt",L"\\\\?\\UNC\\server\\share\\A.txt",
                                  L"\\\\?\\Volume{01234567-89ab-cdef-0123-456789ABCDEF}\\A.txt"})
                fullKept=fullKept && isFullFilePath(p);
            for(const wchar_t *p:{L"",L"A.txt",L"dir\\A.txt",L"..\\A.txt",L"C:A.txt",L"\\A.txt",L"/dir/A.txt",
                                  L"C:\\",L"1:\\A.txt",L"\\\\",L"\\\\server",L"\\\\server\\A.txt",L"\\\\server\\share\\",
                                  L"\\\\\\server\\share\\A.txt",L"\\\\server\\\\share\\A.txt",L"\\\\ser|ver\\share\\A.txt",
                                  L"\\\\?\\",L"\\\\?\\A.txt",L"\\\\?\\C:A.txt",L"\\\\?\\C:/A.txt",L"\\\\?\\C:\\\\A.txt",
                                  L"\\\\?\\UNC\\server\\A.txt",L"\\\\?\\Volume{0}\\A.txt",
                                  L"\\\\?\\GLOBALROOT\\Device\\HarddiskVolume1\\A.txt",
                                  L"\\\\.\\C:\\A.txt",L"\\\\.\\pipe\\A.txt",L"\\??\\C:\\A.txt"})
                othersRejected=othersRejected && !isFullFilePath(p);
            check(fullKept && othersRejected,"only full drive, volume and share paths count as saved book paths");
            Settings states(dir);
            states.setFlowMarks(ascii,{{{0,1},0,L"ascii"}});
            states.setFlowMarks(wide,{{{0,2},0,L"wide"}});
            FixedPrefs prefs;prefs.autoCrop=true;
            states.setFixedPrefsFor(wide,prefs);
            check(states.saveTypography() && states.saveFixedPrefs(),"save full-width and ASCII history");
            Settings again(dir);
            again.loadTypography();again.loadFixedPrefs();
            again.restorePathKeys({wide});
            auto *a=again.findFlowState(ascii),*w=again.findFlowState(wide);
            check(a && w && a->marks.size()==1 && a->marks[0].label==L"ascii" &&
                  w->marks.size()==1 && w->marks[0].label==L"wide" &&
                  again.fixedPrefsFor(wide,EXR_PDF).autoCrop && !again.fixedPrefsFor(ascii,EXR_PDF).autoCrop,
                  "bookmarks and layout stay with their exact file after reload");

            // Files of an earlier build have width-folded keys and no trailer.
            Settings old(dir);
            old.flowStates[folded(wide.wstring())].marks={{{0,3},0,L"shared"}};
            old.flowStates[folded(moved.wstring())].marks={{{0,4},0,L"moved"}};
            old.fixedPrefs[folded(moved.wstring())]=prefs;
            check(old.saveTypography() && old.saveFixedPrefs(),"write legacy history fixture");
            for(auto name:{L"typography.dat",L"fixed_layout.dat"})
                fs::resize_file(dir/name,fs::file_size(dir/name)-sizeof(unsigned));
            Settings upgraded(dir);
            upgraded.loadTypography();upgraded.loadFixedPrefs();
            upgraded.restorePathKeys({wide,moved});
            check(upgraded.saveTypography() && upgraded.saveFixedPrefs(),"save upgraded history");
            Settings reopened(dir);
            reopened.loadTypography();reopened.loadFixedPrefs();
            auto *m=reopened.findFlowState(moved);
            check(m && m->marks.size()==1 && m->marks[0].label==L"moved" &&
                  reopened.fixedPrefsFor(moved,EXR_PDF).autoCrop,
                  "legacy bookmarks and layout return to the only matching full-width file");
            check(!reopened.findFlowState(wide) && reopened.findFlowState(ascii) && reopened.flowStates.size()==2,
                  "ambiguous legacy bookmarks are kept without moving to another file");

            // A missing share cannot confirm absence; a folded "?" can never be a real file.
            const auto probeDir=dir/L"probe",question=dir/L"Ｃ？.txt";
            const fs::path remote=L"\\\\127.0.0.1\\exreader-missing-share\\Ｃ.txt";
            const fs::path device=L"\\\\?\\UNC\\127.0.0.1\\exreader-missing-share\\Ｃ.txt";
            Settings probe(probeDir);
            probe.flowStates[folded(remote.wstring())].marks={{{0,5},0,L"remote"}};
            probe.flowStates[folded(device.wstring())].marks={{{0,7},0,L"device"}};
            probe.flowStates[folded(question.wstring())].marks={{{0,6},0,L"question"}};
            check(probe.saveTypography(),"write unconfirmed legacy history fixture");
            fs::resize_file(probeDir/L"typography.dat",fs::file_size(probeDir/L"typography.dat")-sizeof(unsigned));
            Settings probed(probeDir);
            probed.loadTypography();
            probed.restorePathKeys({remote,device,question});
            check(!probed.findFlowState(remote) && probed.flowStates.contains(folded(remote.wstring())) &&
                  !probed.findFlowState(device) && probed.flowStates.contains(folded(device.wstring())),
                  "legacy bookmarks stay as saved when the old path cannot be checked");
            auto *q=probed.findFlowState(question);
            check(q && q->marks.size()==1 && q->marks[0].label==L"question",
                  "legacy bookmarks return to a file whose folded name is invalid");
        }
        auto *reloaded=lib2.find(idGuide);
        auto *reloadedJp=lib2.find(idJp);
        check(reloaded && reloaded->title==L"阅读指南 Vol 2" && reloaded->author==L"Yinuo Xu" &&
              reloaded->series==L"EXReader 系列" && reloaded->seriesIndex==2 &&
              reloaded->favorite && reloaded->tags.size()==2 && reloaded->page==2 &&
              reloaded->coverMode==CoverMode::Original && reloadedJp &&
              reloadedJp->coverMode==CoverMode::Designed && reloadedJp->coverSparse,
              "reloaded library preserves metadata, series, tags, favorites, progress and cover mode");

        // Objective cover richness classifier checks
        auto makeTestPixels=[&](Color bg,Color fg,int stride){
            Pixels p{120,160,vector<uchar>(120*160*4,255)};
            for(unsigned y=0;y<p.height;++y)for(unsigned x=0;x<p.width;++x){
                Color c=(stride>0 && (y%unsigned(stride)==0) && x>12 && x<108)?fg:bg;
                auto *px=p.bytes.data()+(size_t(y)*p.width+x)*4;
                px[0]=uchar(c&255);px[1]=uchar((c>>8)&255);px[2]=uchar((c>>16)&255);px[3]=255;
            }
            return p;
        };
        Pixels sparseText=makeTestPixels(0xffffff,0x202020,16);
        Pixels richColor=makeTestPixels(0xffffff,0xd65239,2);
        Pixels denseMono=makeTestPixels(0xffffff,0x303030,3);
        check(isSparseCover(sparseText) && !isSparseCover(richColor) && !isSparseCover(denseMono),
              "cover classifier flags sparse white text pages and keeps rich/dense covers");

        // Destructive-action safety: remove deletes record + cover cache, preserves original file
        auto origSize=fs::file_size(pKo,ec);
        auto dummyHash=wstring(L"deadbeef01234567");
        fs::create_directories(lib2.coversDir(),ec);
        auto dummyCover=lib2.coversDir()/(dummyHash+L".png");
        {std::ofstream f(dummyCover,std::ios::binary);f<<"png";}
        lib2.find(idKo)->coverHash=dummyHash;
        check(lib2.remove(idKo) && !lib2.find(idKo) && !fs::exists(dummyCover) &&
              fs::exists(pKo) && fs::file_size(pKo,ec)==origSize,
              "remove clears record and cached cover without touching original file");
    }

    // Visual & background cover-rendering tests using App's real shelf renderer
    App shelf(libState,true);
    shelf.init(nullptr);
    shelf.library.items.clear();
    shelf.settings.dark=false;
    shelf.homeView=HomeView::Library;
    shelf.resize(1336,838,1);
    shelf.shot(out/"02-shelf-empty.png");

    // Populate shelf with real documents + organized metadata
    auto addItem=[&](const fs::path &p,const wstring &title,const wstring &author,
                     const wstring &series,int vol,const wstring &tags,bool fav,int page,int pages){
        if(p.empty())return u64(0);
        u64 id=shelf.library.addOrFind(p);
        shelf.library.updateMetadata(id,title,author,series,vol,tags,fav);
        if(pages>0)shelf.library.recordProgress(p,page,pages,true);
        return id;
    };
    addItem(pGuide,L"EXReader 阅读指南",L"Yinuo Xu",L"EXReader",1,L"指南, 推荐",true,3,6);
    addItem(pEpub,L"Sample EPUB",L"EXReader Team",L"电子书精选",1,L"EPUB, 文学",true,0,0);
    addItem(pCbz,L"Comic Anthology",L"Visual Press",L"漫画集",1,L"漫画, CBZ",false,0,0);
    addItem(pDocx,L"Rich Document",L"Design Studio",L"EXReader",2,L"Office, 排版",false,0,0);
    addItem(pPptx,L"Hello Slides",L"Presentation",L"",0,L"演示",false,0,0);
    addItem(pTxt,L"Plain Text Notes",L"EXReader Team",L"",0,L"笔记, 纯文本",false,0,0);
    addItem(pFb2,L"Fiction Book 2",L"Classic Author",L"电子书精选",2,L"小说, FB2",false,0,0);
    addItem(pMobi,L"Kindle Legacy",L"Old Reader",L"电子书精选",3,L"MOBI",false,0,0);
    addItem(pAzw3,L"KF8 Modern",L"Modern Press",L"",0,L"AZW3",true,0,0);
    addItem(pJp,L"日本語 テスト",L"佐藤 花子",L"国際",1,L"日本語, PDF",false,5,6);
    addItem(pKo,L"한국어 문서",L"김철수",L"국제",2,L"한국어",false,0,0);
    addItem(pBad,L"破损文件示例（排版封面）",L"Fallback Cover",L"",0,L"测试",false,0,0);
    // Add a missing-file entry to test graceful typographic fallback + missing badge
    {
        LibraryItem miss;
        miss.id=9001;miss.path=libState/L"missing-classic.epub";
        miss.title=L"消失的经典 · 排版封面";miss.author=L"离线作者";
        miss.series=L"典藏";miss.seriesIndex=3;miss.tags={L"典藏"};
        miss.missing=true;miss.coverAttempted=true;miss.coverFailed=true;
        miss.addedAt=nowStamp();
        shelf.library.items.push_back(std::move(miss));
    }
    shelf.refreshLibraryView(true);
    shelf.paint();
    check(shelf.settleLibrary(30000),"background cover worker completed visible shelf");
    int realCovers=0,diskPngs=0,sparseDetected=0,richDetected=0;
    for(const auto &it:shelf.library.items){
        if(shelf.coverCache.contains(it.id) && shelf.coverCache[it.id].bitmap)++realCovers;
        if(!it.coverHash.empty() && fs::exists(shelf.library.coversDir()/(it.coverHash+L".png")))++diskPngs;
        if(!it.coverFailed && !it.missing){
            if(it.coverSparse)++sparseDetected;
            else ++richDetected;
        }
    }
    check(realCovers>=3 && diskPngs>=3,"genuine covers rendered from documents and cached as PNG ("+
          std::to_string(realCovers)+" bitmaps, "+std::to_string(diskPngs)+" disk PNGs)");
    int gIdx=shelf.library.indexByPath(pGuide),cIdx=pCbz.empty()?-1:shelf.library.indexByPath(pCbz);
    int tIdx=pTxt.empty()?-1:shelf.library.indexByPath(pTxt),pIdx=pPptx.empty()?-1:shelf.library.indexByPath(pPptx);
    check(gIdx>=0 && !shelf.library.items[gIdx].coverSparse && !shelf.library.items[gIdx].preferDesigned() &&
          (cIdx<0 || (!shelf.library.items[cIdx].coverSparse && !shelf.library.items[cIdx].preferDesigned())),
          "rich illustrated covers stay real in Auto mode ("+std::to_string(richDetected)+" rich)");
    check((tIdx<0 || (shelf.library.items[tIdx].coverSparse && shelf.library.items[tIdx].preferDesigned() &&
                      !shelf.library.items[tIdx].coverHash.empty())) &&
          (pIdx<0 || (shelf.library.items[pIdx].coverSparse && shelf.library.items[pIdx].preferDesigned())),
          "sparse text/slide previews use designed covers while keeping cached PNGs ("+
          std::to_string(sparseDetected)+" sparse)");
    if(tIdx>=0){
        auto tid=shelf.library.items[tIdx].id;
        shelf.library.setCoverMode(tid,CoverMode::Original);
        check(!shelf.library.items[tIdx].preferDesigned(),"per-book Original mode overrides Auto sparse cover");
        shelf.library.setCoverMode(tid,CoverMode::Designed);
        check(shelf.library.items[tIdx].preferDesigned(),"per-book Designed mode forces typographic cover");
        shelf.library.setCoverMode(tid,CoverMode::Auto);
    }

    // Reload from disk PNG cache after clearing in-memory bitmap cache
    shelf.coverCache.clear();
    shelf.paint();
    check(shelf.settleLibrary(15000) && shelf.coverCache.size()==size_t(realCovers),
          "cover bitmaps reload from disk PNG cache");

    // Populated shelf screenshots: bright, dark, narrow, high-DPI, filtered, menu, edit, remove, original, typo covers
    shelf.resize(1336,838,1);shelf.settleLibrary(8000);
    shelf.shot(out/"02-shelf-light.png");
    shelf.toggleTheme();shelf.shot(out/"02-shelf-dark.png");
    shelf.resize(1698,1062,1.5f);shelf.shot(out/"02-shelf-high-dpi.png");
    shelf.toggleTheme();shelf.resize(810,520,1);shelf.shot(out/"02-shelf-narrow.png");
    check(shelf.libBody.t+8.f+shelf.libCardH<=shelf.libBody.b+0.5f,
          "810x520 short narrow shelf fits complete first row metadata above footer");

    // With long user-defined facets the active filter and reset must stay reachable.
    shelf.resize(980,640,1);shelf.shot(out/"02-shelf-medium.png");
    const auto originalQuery=shelf.libQuery;
    const auto initialFocus=shelf.focusedBookId;
    shelf.libQuery.filter=LibraryFilter::Series;
    shelf.libQuery.activeSeries=L"城市与自然 · 世界建筑和景观设计的双语长篇图文典藏版";
    shelf.refreshLibraryView(true);
    bool reachable=true;
    for(int width:{770,810,919,920,1007,1008,1336,1920}){
        for(int height:{520,560,580,838}){
            shelf.resize(width,height,1);shelf.paint();
            int filters=0,facets=0,resets=0;
            for(const auto &h:shelf.hits){
                if(h.act==Action::LibFilterSet)++filters;
                else if(h.act==Action::LibSeriesMenu || h.act==Action::LibTagMenu)++facets;
                else if(h.act==Action::LibClearFilter)++resets;
                else continue;
                const auto at=shelf.hit({h.rect.cx(),h.rect.cy()});
                reachable=reachable && at.act==h.act && at.arg==h.arg && h.rect.l>=0 &&
                    h.rect.r<=shelf.W && h.rect.b<=shelf.H-32 && h.rect.height()>=32;
                for(const auto &other:shelf.hits)
                    if(&other!=&h && other.rect.intersects(h.rect))reachable=false;
            }
            reachable=reachable && filters==5 && facets==2 && resets==2;
        }
    }
    check(reachable,"shelf layout keeps five statuses, both facets and reset reachable at 32 sizes");
    shelf.resize(810,520,1);shelf.shot(out/"02-shelf-long-filter.png");
    const auto originalMouse=shelf.mouse;
    auto clickCommand=[&](Action action){
        shelf.paint();
        Rect trigger{};
        for(const auto &h:shelf.hits)if(h.act==action){trigger=h.rect;break;}
        if(trigger.width()>0){
            Point point{trigger.cx(),trigger.cy()};
            shelf.press(point,1);shelf.release(point,1);
        }
        return trigger;
    };
    check(clickCommand(Action::LibClearFilter).width()>0 && shelf.libResults.size()==shelf.library.items.size(),
          "shelf reset restores all books");
    shelf.libQuery.search=L"Sample EPUB";shelf.refreshLibraryView(true);
    check(clickCommand(Action::LibSearchClear).width()>0 && shelf.libQuery.search.empty() &&
          shelf.libResults.size()==shelf.library.items.size(),"clear button wins over the search field");
    shelf.libQuery=originalQuery;shelf.refreshLibraryView(true);
    auto menuFits=[&](Action action,Popup kind,bool side){
        const auto trigger=clickCommand(action);
        if(trigger.width()<=0)return false;
        shelf.paint();
        const auto panel=shelf.popupRect;
        const bool fits=shelf.popup==kind && panel.l>=0 && panel.t>=0 &&
            panel.r<=shelf.W && panel.b<=shelf.H &&
            (side?panel.l>=trigger.r:panel.t>=trigger.b);
        shelf.setPopup(Popup::None);
        return fits;
    };
    check(menuFits(Action::ImportMenu,Popup::Import,false) &&
          menuFits(Action::LibSortMenu,Popup::Sort,false),
          "compact import and sort menus open below the actual controls");
    shelf.resize(1336,838,1);
    check(menuFits(Action::LibSeriesMenu,Popup::SeriesMenu,true) &&
          menuFits(Action::LibTagMenu,Popup::TagMenu,true),
          "wide shelf menus open beside the filter pane");
    shelf.mouse=originalMouse;
    shelf.resize(810,520,1);
    shelf.paint();
    if(!shelf.libResults.empty()){
        shelf.key(VK_END,false,false,false);
        shelf.paint();
        bool visible=false;
        for(const auto &h:shelf.hits)
            if(h.act==Action::LibBookMenu && h.arg==shelf.libResults.back() && h.rect.b<=shelf.libBody.b)
                visible=true;
        check(visible && shelf.focusedBookId==shelf.library.items[shelf.libResults.back()].id,
              "keyboard navigation exposes the final book and its menu above the footer");
    }
    shelf.focusedBookId=initialFocus;shelf.refreshLibraryView(true);

    // Filtered & searched view
    shelf.resize(1336,838,1);
    shelf.libQuery.filter=LibraryFilter::Favorites;
    shelf.refreshLibraryView(true);shelf.shot(out/"02-shelf-filtered.png");
    shelf.libQuery.filter=LibraryFilter::All;shelf.refreshLibraryView(true);

    // Per-item menu, edit modal, and safe remove dialog
    shelf.menuBookId=shelf.library.items[0].id;
    shelf.popupAt={260,290};
    shelf.setPopup(Popup::BookMenu);shelf.shot(out/"02-shelf-menu.png");
    shelf.startEditBook(shelf.library.items[0].id);shelf.shot(out/"02-shelf-edit.png");
    shelf.setPopup(Popup::RemoveBook);shelf.shot(out/"02-shelf-remove.png");
    shelf.setPopup(Popup::None);

    // Local artwork lifecycle on a real shelf. Generate a landscape image with asymmetric detail.
    if(!pEpub.empty() && !pFb2.empty() && !pMobi.empty()){
        auto &lib=shelf.library;
        auto &book=lib.items.at(lib.indexByPath(pEpub.lexically_normal()));
        auto &other=lib.items.at(lib.indexByPath(pFb2.lexically_normal()));
        auto &manual=lib.items.at(lib.indexByPath(pMobi.lexically_normal()));
        auto source=libState/L"samples"/L"private-fixture-封面.png";
        auto bytes=[](const fs::path &p){
            std::ifstream f(p,std::ios::binary);
            return string(std::istreambuf_iterator<char>(f),{});
        };
        Draw art;
        art.offscreen(960,720);art.start(0xf4c390);
        art.dot(535,275,126,0xfdf2c3);
        art.poly({{0,490},{220,263},{402,422},{660,309},{960,451},{960,720},{0,720}},0xca654e);
        art.poly({{0,550},{397,390},{600,502},{910,270},{960,290},{960,720},{0,720}},0x32616a);
        art.poly({{0,634},{620,482},{960,562},{960,720},{0,720}},0x133945);
        art.text(L"暮色山行",box(290,98,400,92),62,0x192f40,650,Align::Center,true);
        art.text(L"M O U N T A I N S",box(290,572,400,45),21,0xffe6bf,500,Align::Center);
        art.finish();art.savePNG(source);
        auto original=bytes(source),document=bytes(pEpub);
        lib.setCoverMode(manual.id,CoverMode::Designed);
        lib.save();
        Library legacy(libState);legacy.load();
        check(legacy.items.size()==lib.items.size() && legacy.find(manual.id) &&
              legacy.find(manual.id)->coverMode==CoverMode::Designed && legacy.activeArtwork(book).empty(),
              "library without artwork trailer keeps IDs and manual modes");
        shelf.focusedBookId=book.id;
        shelf.key(VK_F3,false,false,false);
        shelf.chooseCover(source);shelf.paint();
        auto &a=shelf.coverDraft;
        check(shelf.popup==Popup::CoverEditor && a.image.width==960 && a.bitmap,
              "F3 opens custom cover editor and WIC decodes synthetic PNG");
        auto initial=a.render().bytes;
        Point center{a.preview.cx(),a.preview.cy()};
        shelf.press(center,1,false);shelf.pointer({center.x-43,center.y});shelf.release({center.x-43,center.y},1);
        check(a.render().bytes!=initial,"dragging focal point changes cropped pixels");
        shelf.key(VK_HOME,false,false,false);
        check(a.render().bytes==initial,"Home restores exact centered crop");
        shelf.key(VK_ESCAPE,false,false,false);
        check(shelf.popup==Popup::None && a.image.bytes.empty() && lib.activeArtwork(book).empty(),
              "cancel discards the crop without writing artwork");
        shelf.doAction(Action::CoverOpen);
        auto huge=libState/L"samples"/L"oversize.png";
        {std::ofstream f(huge,std::ios::binary);f.seekp(16*1024*1024);f.put('x');}
        shelf.chooseCover(huge);
        check(!a.error.empty() && a.image.bytes.empty(),"reject custom image over 16 MiB");
        shelf.chooseCover(source);shelf.chooseCover(pBad);
        check(!a.error.empty() && a.render().bytes==initial,"corrupt image cannot replace valid draft");
        shelf.key(VK_TAB,false,false,false);
        shelf.key(VK_ADD,false,true,false);
        shelf.key(VK_RIGHT,false,false,false);
        auto crop=a.render();
        check(a.series && a.zoom>1 && crop.bytes!=initial,"keyboard scope, zoom and fine crop controls");
        shelf.shot(out/"10-cover-preview.png");
        shelf.toggleTheme();shelf.resize(1215,780,1.5f);
        shelf.shot(out/"10-cover-narrow-dark.png");
        check(shelf.popupRect.b<shelf.H && a.preview.height()>160 && a.bitmap,
              "dark narrow 150 percent DPI cover preview preserves draft and fits");
        shelf.toggleTheme();shelf.resize(1336,838,1);
        shelf.key(VK_RETURN,false,false,false);
        auto series=lib.activeArtwork(book);
        check(!series.empty() && series==lib.activeArtwork(other) && lib.activeArtwork(manual).empty(),
              "series applies only to automatic books, preserving manual overrides");
        shelf.libQuery.filter=LibraryFilter::Series;shelf.libQuery.activeSeries=book.series;
        shelf.refreshLibraryView(true);
        check(shelf.settleLibrary(12000) && shelf.coverCache[book.id].bitmap && shelf.coverCache[book.id].hash==series,
              "shelf worker loads applied series thumbnail");
        shelf.shot(out/"10-cover-series.png");
        shelf.doAction(Action::CoverOpen);shelf.chooseCover(source);shelf.doAction(Action::CoverApply);
        auto own=lib.activeArtwork(book);
        Library reload(libState);reload.load();
        auto png=lib.coversDir()/L"art"/(series+L".png");
        Pixels restored;
        check(!own.empty() && own!=series && reload.find(book.id) && reload.activeArtwork(*reload.find(book.id))==own &&
              reload.activeArtwork(other)==series && readCoverImage(png,restored) && restored.bytes==crop.bytes,
              "reopened library retains local book override and pixel-identical series PNG");
        check(bytes(libState/L"library.dat").find("private-fixture")==string::npos &&
              bytes(png).find("private-fixture")==string::npos && bytes(source)==original && bytes(pEpub)==document,
              "no picker path in library or artwork, original image and document unchanged");
        shelf.doAction(Action::CoverOpen);shelf.doAction(Action::CoverClear);
        check(lib.activeArtwork(book)==series,"clearing book artwork falls back to series");
        shelf.doAction(Action::CoverOpen);shelf.doAction(Action::CoverScope,1);shelf.doAction(Action::CoverClear);
        check(lib.activeArtwork(book).empty() && lib.activeArtwork(other).empty() &&
              manual.coverMode==CoverMode::Designed && !fs::exists(png) && bytes(source)==original,
              "clearing series preserves per-book choices and source image");
        shelf.libQuery={};shelf.refreshLibraryView(true);shelf.settleLibrary(12000);
    }

    // Original-cover override showcase vs default Auto mixed shelf
    for(auto &it:shelf.library.items)if(!it.missing && !it.coverFailed)it.coverMode=CoverMode::Original;
    shelf.shot(out/"02-shelf-original.png");
    for(auto &it:shelf.library.items)it.coverMode=CoverMode::Auto;

    // Dedicated typographic covers showcase (clear bitmaps temporarily)
    shelf.coverCache.clear();
    for(auto &it:shelf.library.items){it.coverAttempted=true;it.coverFailed=true;}
    shelf.shot(out/"02-shelf-typo.png");

    // Verify no toolbar/header hit-box overlap across widths in Library view
    bool noOverlap=true;
    for(int width:{770,810,900,1020,1220,1336}){
        shelf.resize(width,640,1);shelf.paint();
        for(size_t i=0;i<shelf.hits.size();++i){
            auto &a=shelf.hits[i];
            if(a.rect.t>=122)continue;
            if(a.rect.l<0 || a.rect.r>shelf.W+0.5f)noOverlap=false;
            for(size_t j=i+1;j<shelf.hits.size();++j){
                auto &b=shelf.hits[j];
                if(b.rect.t>=122)continue;
                if(a.rect.intersects(b.rect))noOverlap=false;
            }
        }
    }
    check(noOverlap,"no library header or toolbar hit-box overlap across six widths");

    shelf.libQuery={};shelf.libQuery.search=L"EXReader 阅读指南";
    shelf.refreshLibraryView(true);
    check(clickCommand(Action::LibBookOpen).width()>0 && shelf.settle(15000) &&
          shelf.doc && shelf.doc->path==pGuide,"clicking the filtered cover opens the selected book");
    if(shelf.doc){shelf.closeBook();shelf.settle(10000);}

    // Clean up temporary sample copies while keeping report & screenshots.
    std::error_code rmEc;fs::remove_all(libState/L"samples",rmEc);
}

// Independent reference renders use a different grid. Compare RGBA from the
// SDK with the reader's assembled BGRA, including every seam and corner.
static bool compareTiles(exr_fixed_document *document,const Key &key,double scale,
                         const Pixels &actual,int step,std::ostream &log){
    if(actual.width!=unsigned(key.w) || actual.height!=unsigned(key.h) ||
       actual.bytes.size()!=size_t(key.w)*key.h*4)return false;
    exr_fixed_render_options normal{};
    normal.channels=4;normal.background=0xffffffffu;
    size_t changed=0,nonwhite=0;
    int worst=0;
    unsigned calls=0;
    auto inspect=[&](auto &&self,int x,int y,int w,int h)->bool {
        if(++calls>192)return false;
        exr_bitmap bitmap{};exr_error error{};
        auto status=exr_fixed_render_tile(document,key.page,scale,key.x+x,key.y+y,w,h,&normal,&bitmap,&error);
        // The reference has its own ceiling. Halve just the longer side if
        // this independently chosen rectangle overlaps too many live masks.
        if(status==EXR_LIMIT && max(w,h)>192){
            if(w>=h)return self(self,x,y,w/2,h) && self(self,x+w/2,y,w-w/2,h);
            return self(self,x,y,w,h/2) && self(self,x,y+h/2,w,h-h/2);
        }
        if(status!=EXR_OK){log<<"reference status "<<status<<", "<<error.message<<std::endl;return false;}
        std::unique_ptr<exr_bitmap,decltype(&exr_bitmap_free)> owner(&bitmap,exr_bitmap_free);
        if(bitmap.width!=unsigned(w) || bitmap.height!=unsigned(h) || bitmap.channels!=4 ||
           bitmap.stride<4*bitmap.width || !bitmap.pixels)return false;
        for(int j=0;j<h;++j){
            auto src=bitmap.pixels+size_t(j)*bitmap.stride;
            auto dst=actual.bytes.data()+4*(size_t(j+y)*key.w+x);
            for(int i=0;i<w;++i,src+=4,dst+=4){
                if(src[0]!=255 || src[1]!=255 || src[2]!=255)++nonwhite;
                int delta=std::max({abs(src[0]-dst[2]),abs(src[1]-dst[1]),abs(src[2]-dst[0]),abs(src[3]-dst[3])});
                if(delta){++changed;worst=max(worst,delta);}
            }
        }
        return true;
    };
    for(int y=0;y<key.h;y+=step)for(int x=0;x<key.w;x+=step)
        if(!inspect(inspect,x,y,min(key.w-x,step),min(key.h-y,step)))return false;
    log<<"reference grid "<<step<<", calls "<<calls<<", compared "<<size_t(key.w)*key.h<<", non-white "<<nonwhite
       <<", different pixels "<<changed<<", largest channel difference "<<worst<<std::endl;
    return !changed;
}

void App::checkTiles(const fs::path &out,const fs::path &fixtures,const fs::path &sample,int page,
                     std::ostream &log,const std::function<void(bool,const string&)> &check){
    if(!testing)throw std::logic_error("tile checks require headless mode");
    auto inspect=[&](const fs::path &file,int index,bool fixture){
        // Independent in-memory source only for reference comparisons. The
        // live viewport test below uses the normal seekable file and worker.
        std::ifstream input(file,std::ios::binary|std::ios::ate);
        auto length=input.tellg();
        if(!input || length<=0 || length>128*1024*1024){
            check(false,"pixel reference input must be readable and at most 128 MiB");return;
        }
        vector<uchar> data(static_cast<size_t>(length));
        input.seekg(0);
        if(!input.read(reinterpret_cast<char*>(data.data()),length)){check(false,"read tile sample");return;}
        exr_fixed_document *raw=nullptr;exr_error error{};
        auto status=exr_fixed_open_memory(EXR_PDF,data.data(),data.size(),nullptr,&raw,&error);
        std::unique_ptr<exr_fixed_document,decltype(&exr_fixed_free)> docHandle(raw,exr_fixed_free);
        const exr_fixed_page *sheet=nullptr;exr_viewport viewport{};
        if(status!=EXR_OK || !raw || index<0 || index>=int(exr_fixed_page_count(raw)) ||
           exr_fixed_page_at(raw,index,nullptr,&sheet,&error)!=EXR_OK || !sheet ||
           exr_viewport_create(&sheet->geometry,1,&viewport,&error)!=EXR_OK ||
           viewport.width<=0 || viewport.height<=0){check(false,"read tile sample page geometry");return;}
        exr_fixed_render_options options{};
        options.channels=4;options.background=0xffffffffu;
        AdaptiveTiles::Trace trace;
        Pixels pixels;
        if(fixture){
            // A transparent CMYK image with a soft mask. Artificially tighten
            // the ceiling in this test only, leaving production SDK defaults.
            Key key{Work::Paint,index,1201,0,0,1201,1201};
            double scale=key.width/viewport.width;
            AdaptiveTiles normal;
            auto render=[&](AdaptiveTiles &renderer){
                return renderer.render(raw,key,scale,options,pixels,&trace);
            };
            check(render(normal)==EXR_OK && trace.calls==1 && trace.finished==1 && !trace.limits,
                  "ordinary transparent image uses one SDK call");
            AdaptiveTiles small;
            options.layer_budget=10*1024*1024;
            check(render(small)==EXR_OK && trace.limits==1 && trace.finished==9 &&
                  compareTiles(raw,key,scale,pixels,1201,log),
                  "512-pixel recovery equals full transparent image byte for byte");
            check(render(small)==EXR_OK && trace.largest<=512 && !trace.limits,
                  "known page avoids a second over-budget attempt");
            AdaptiveTiles live;
            int edge=0;
            check(live.render(raw,key,scale,options,pixels,&trace,&edge)==EXR_LIMIT && edge==512 &&
                  trace.calls==1 && pixels.bytes.empty(),"interactive renderer requests visible children before drawing offscreen rows");
            check(live.render(raw,key,scale,options,pixels,&trace,&edge)==EXR_LIMIT && edge==512 &&
                  !trace.calls && pixels.bytes.empty(),"duplicate oversized queue entries make no SDK calls");
            AdaptiveTiles smaller;
            options.layer_budget=3*1024*1024;
            check(render(smaller)==EXR_OK && trace.limits>=2 && trace.finished>9 && trace.calls<=AdaptiveTiles::maxCalls &&
                  compareTiles(raw,key,scale,pixels,1201,log),
                  "256-pixel second refinement covers odd edge sizes exactly");
            auto completeCount=trace.finished;
            options.control.context=&trace;
            options.control.cancelled=[](void *p)->int{return static_cast<AdaptiveTiles::Trace*>(p)->finished>0;};
            check(render(smaller)==EXR_CANCELLED && trace.finished==1 && trace.calls==1 && pixels.bytes.empty() &&
                  !pixels.width && !pixels.height,"mid-assembly cancellation publishes no partial pixels");
            options.control.cancelled=[](void*)->int{return 1;};
            check(render(smaller)==EXR_CANCELLED && !trace.calls && pixels.bytes.empty(),"early cancellation skips SDK");
            options.control={};
            check(render(smaller)==EXR_OK && trace.finished==completeCount && !trace.limits &&
                  compareTiles(raw,key,scale,pixels,1201,log),"render after cancellation remains exact");
            Key narrow{Work::Paint,index,key.width,123,357,512,79};
            check(smaller.render(raw,narrow,scale,options,pixels,&trace)==EXR_OK && trace.calls==1 &&
                  compareTiles(raw,narrow,scale,pixels,512,log),"one dense region does not over-divide other areas");
            AdaptiveTiles blocked;
            options.layer_budget=64;
            check(render(blocked)==EXR_LIMIT && trace.calls==3 && trace.limits==3 && pixels.bytes.empty(),
                  "persistent resource limit stops at the smallest tile");
            key.x=1201;
            check(render(normal)==EXR_ARGUMENT && trace.calls==1 && !trace.limits && pixels.bytes.empty(),
                  "non-limit errors do not retry");
            return;
        }
        AdaptiveTiles adaptive;
        bool learned=false;
        for(int width:{640,1200,2000,6000}){
            double scale=width/viewport.width;
            double height=ceil(viewport.height*scale);
            if(height<1 || height>1e7){check(false,"valid scaled test image height");break;}
            int w=width,h=int(height);
            Key key{Work::Paint,index,width,0,0,w,h};
            if(width==6000 || u64(w)*h>10*1024*1024 || h>8192){
                key.w=min(w,1279);key.h=min(h,1197);
                key.x=(w-key.w)/2;
                key.y=clamp((width==6000 ? h/4 : h/2)-key.h/2,0,h-key.h);
            }
            auto start=GetTickCount64();
            status=adaptive.render(raw,key,scale,options,pixels,&trace);
            log<<"page "<<index+1<<", width "<<width<<", rect "<<key.x<<","<<key.y<<","<<key.w<<"x"<<key.h
               <<", status "<<status<<", calls "<<trace.calls<<", limits "<<trace.limits
               <<", max edge "<<trace.largest<<", elapsed "<<GetTickCount64()-start<<" ms"<<std::endl;
            if(trace.limits){
                auto &area=trace.failed;
                log<<"last limit at "<<area.x<<","<<area.y<<","<<area.w<<"x"<<area.h<<": "<<trace.reason<<std::endl;
            }
            check(status==EXR_OK && trace.finished && trace.calls<=AdaptiveTiles::maxCalls,
                  "bounded rendering at width "+std::to_string(width));
            if(learned)check(trace.largest<=512,"skip known oversized attempts at width "+std::to_string(width));
            if(trace.limits)learned=true;
            if(status==EXR_OK){
                check(compareTiles(raw,key,scale,pixels,487,log),
                      "alternate grid pixel comparison at width "+std::to_string(width));
            }
        }
    };
    if(!fixtures.empty())inspect(fixtures/"pdf-color"/"native-image-mask.pdf",0,true);
    if(sample.empty())return;
    inspect(sample,page,false);
    bool prev=settings.sidebar;
    settings.sidebar=false;
    open(sample);
    if(!settle(60000) || !doc || page<0 || page>=doc->total()){
        check(false,"open viewport sample");closeBook();settings.sidebar=prev;return;
    }
    auto view=[&](float ratio){
        jump(page,false);zoom(Zoom::Free,ratio,center());jump(page,false);
        if(ratio>3.f){
            // High zoom at the top of a paper often shows just the margin.
            // Exercise offset tiles inside the upper quarter of the page.
            setOffsets(pages[page].top+pages[page].h*.25-viewport.height()*.5,offsetX);
        }
        paint();
    };
    auto ready=[&](){
        size_t count=0;
        for(auto &k:inView)if(k.page==page && k.type==Work::Paint){
            auto found=images.find(k);
            if(found==images.end() || !found->second.bitmap || found->second.error!=EXR_OK)return false;
            ++count;
        }
        return current==page && count>0;
    };
    for(int width:{1200,2000}){
        auto started=GetTickCount64();
        view(float((width-.2)*.75/doc->pages[page].width));
        check(settle(120000) && ready(),"complete live viewport at width "+std::to_string(width));
        unsigned active=0,oversized=0;
        for(auto &k:inView)if(k.page==page && k.type==Work::Paint){
            ++active;
            if(tileEdges.contains(page) && max(k.w,k.h)>tileEdges.at(page))++oversized;
        }
        log<<"viewport "<<width<<", tiles "<<active<<", elapsed "<<GetTickCount64()-started<<" ms"<<std::endl;
        check(active && !oversized,"live tiles obey the learned page ceiling");
        shot(out/("tiles-"+std::to_string(width)+".png"));
    }
    // Supersede active worker requests as a fast series of real zoom changes.
    for(float zoom:{2.15f,4.75f,3.85f,6.05f}){view(zoom);worker->wait(3);}
    view(8.f);
    auto highStart=GetTickCount64();
    check(settle(120000) && ready(),"800% viewport after rapid zoom cancellation");
    log<<"viewport 800%, elapsed "<<GetTickCount64()-highStart<<" ms"<<std::endl;
    shot(out/L"tiles-800pct.png");
    closeBook();settings.sidebar=prev;
}
} // namespace desk
