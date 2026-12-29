// SPDX-License-Identifier: MIT
#include "app.h"
#include <windowsx.h>
#include <commctrl.h>
#include <shobjidl.h>
#include <dwmapi.h>
#include <imm.h>
#include <cstring>

namespace desk {
namespace {
constexpr int editBase=230;
constexpr UINT_PTR homeFrameTimer=14;
bool clientAnimations(){
    BOOL enabled=FALSE;
    return SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION,0,&enabled,0) && enabled;
}
constexpr wchar_t className[]=L"EXReader.Desktop.Native.1";
bool held(int vk){return (GetKeyState(vk)&0x8000)!=0;}
bool menu(Popup p){
    return p==Popup::Zoom || p==Popup::Text || p==Popup::More ||
           p==Popup::Import || p==Popup::Sort || p==Popup::SeriesMenu ||
           p==Popup::TagMenu || p==Popup::BookMenu ||
           p==Popup::Typography || p==Popup::FontMenu ||
           p==Popup::ComicMenu || p==Popup::View;
}
bool validItem(int i,size_t count){return i>=0 && size_t(i)<count;}
}
void App::setHomeTimer(bool run){
    if(!hwnd || run==homeTimer)return;
    if(run){
        homeTimer=SetTimer(hwnd,homeFrameTimer,16,nullptr)!=0;
        if(!homeTimer){homeAnimations=false;redraw();}
    }else{
        KillTimer(hwnd,homeFrameTimer);
        homeTimer=false;
    }
}
void App::init(HWND w){
    hwnd=w;
    homeAnimations=interactive() && clientAnimations();
    settings.load();colors=Palette::withTheme(settings.dark);
    library.load();
    vector<fs::path> libraryPaths;
    for(const auto &it:library.items)libraryPaths.push_back(it.path);
    settings.restorePathKeys(libraryPaths);
    notes.load();
    stats.load();
    sync.load();
    enhanceStore.load();
    translateStore.load();
    speechStore.load();
    speechVoiceSel=speechStore.prefs.voiceIndex;
    speechRate=speechStore.prefs.rate;
    speechContinue=speechStore.prefs.continuePages;
    translateSourceLang=translateStore.config.sourceLang;
    translateTargetLang=translateStore.config.targetLang;
    tracker.onHistoryEnabledChanged(settings.remember,ReadingTracker::systemNow());
    ensureStatsDates();
    homeView=library.items.empty()?HomeView::Overview:HomeView::Library;
    refreshLibraryView(true);
    worker=std::make_unique<Worker>(hwnd);
    syncEnhanceToWorker();
    libWorker=std::make_unique<LibraryWorker>(hwnd,library.coversDir());
    syncWorker=std::make_unique<SyncWorker>(hwnd,sync.directory());
    if(hwnd){
        dpi=max(1.f,GetDpiForWindow(w)/96.f);
        RECT r{};GetClientRect(hwnd,&r);
        wpx=max(1L,r.right);hpx=max(1L,r.bottom);
        d.attach(w,wpx,hpx,dpi);
        for(int i=0;i<int(std::size(edits));i++){
            DWORD style=WS_CHILD|WS_TABSTOP;
            if(i==int(Edit::NoteText))style|=ES_MULTILINE|ES_AUTOVSCROLL|ES_WANTRETURN|WS_VSCROLL;
            else style|=ES_AUTOHSCROLL;
            if(i==0 || i==int(Edit::MetaIndex))style|=ES_NUMBER;
            if(i==0)style|=ES_CENTER;
            if(i==2 || i==int(Edit::SyncPass) || i==int(Edit::TransKey) || i==int(Edit::OpdsPass))style|=ES_PASSWORD;
            edits[i]=CreateWindowExW(0,L"EDIT",L"",style,0,0,0,0,w,HMENU(INT_PTR(editBase+i)),
                GetModuleHandleW(nullptr),nullptr);
            if(!edits[i])throw std::runtime_error("edit creation");
            SetWindowSubclass(edits[i],editProcedure,UINT_PTR(i),DWORD_PTR(this));
            int limit=i==0?7:i==1?180:i==2?255:i==int(Edit::MetaIndex)?4:i==int(Edit::MetaTags)?512:
                      i==int(Edit::NoteText)?int(maxNoteTextChars):
                      i==int(Edit::OpdsUrl)?4096:
                      (i==int(Edit::SyncPath)||i==int(Edit::SyncUrl)||i==int(Edit::TransUrl))?2048:256;
            SendMessageW(edits[i],EM_SETLIMITTEXT,limit,0);
            SendMessageW(edits[i],EM_SETMARGINS,EC_LEFTMARGIN|EC_RIGHTMARGIN,0);
        }
        SendMessageW(edits[1],EM_SETCUEBANNER,TRUE,LPARAM(L"输入关键词"));
        SendMessageW(edits[int(Edit::LibSearch)],EM_SETCUEBANNER,TRUE,LPARAM(L"搜索书名、作者、系列或标签"));
        SendMessageW(edits[int(Edit::MetaTags)],EM_SETCUEBANNER,TRUE,LPARAM(L"例如：文学, 经典"));
        SendMessageW(edits[int(Edit::CustomBg)],EM_SETCUEBANNER,TRUE,LPARAM(L"#F5EFE0"));
        SendMessageW(edits[int(Edit::CustomInk)],EM_SETCUEBANNER,TRUE,LPARAM(L"#24211C"));
        SendMessageW(edits[int(Edit::CustomBg)],EM_SETLIMITTEXT,12,0);
        SendMessageW(edits[int(Edit::CustomInk)],EM_SETLIMITTEXT,12,0);
        SendMessageW(edits[int(Edit::NoteSearch)],EM_SETCUEBANNER,TRUE,LPARAM(L"搜索批注与摘录"));
        SendMessageW(edits[int(Edit::SyncPath)],EM_SETCUEBANNER,TRUE,LPARAM(L"例如：D:\\Sync 或 \\\\NAS\\EXReader"));
        SendMessageW(edits[int(Edit::SyncUrl)],EM_SETCUEBANNER,TRUE,LPARAM(L"https://nas.example.com/dav/EXReader/"));
        SendMessageW(edits[int(Edit::SyncUser)],EM_SETCUEBANNER,TRUE,LPARAM(L"WebDAV 用户名"));
        SendMessageW(edits[int(Edit::SyncPass)],EM_SETCUEBANNER,TRUE,LPARAM(L"留空则保留已保存的密码"));
        SendMessageW(edits[int(Edit::TransUrl)],EM_SETCUEBANNER,TRUE,LPARAM(L"https://libretranslate.example.com 或 http://127.0.0.1:5000"));
        SendMessageW(edits[int(Edit::TransKey)],EM_SETCUEBANNER,TRUE,LPARAM(L"可选 API 密钥（保存于 Windows 凭据管理器）"));
        SendMessageW(edits[int(Edit::OpdsUrl)],EM_SETCUEBANNER,TRUE,LPARAM(L"https://books.example.org/opds"));
        SendMessageW(edits[int(Edit::OpdsUser)],EM_SETCUEBANNER,TRUE,LPARAM(L"公开目录可留空"));
        SendMessageW(edits[int(Edit::OpdsPass)],EM_SETCUEBANNER,TRUE,LPARAM(L"仅本次使用"));
        SendMessageW(edits[int(Edit::OpdsQuery)],EM_SETCUEBANNER,TRUE,LPARAM(L"按书名或作者筛选本页"));
        fontEdits();
        DragAcceptFiles(hwnd,TRUE);
        BOOL dark=settings.dark;
        DwmSetWindowAttribute(hwnd,20,&dark,sizeof(dark));
    }
    ready=true;
    W=wpx/dpi;H=hpx/dpi;
    recompute();
    // Retry a blocked annotation file, or merge edits parked by an earlier session.
    if(notes.loadBlocked() || notes.isDirty())queueNotesSave();
}
void App::resize(int width,int height,float scale){
    if(!ready || width<=0 || height<=0)return;
    auto a=anchor(center());
    bool changed=dpi!=scale;
    wpx=width;hpx=height;dpi=scale;W=wpx/dpi;H=hpx/dpi;
    if(testing){
        forgetImages();
        coverDraft.bitmap.Reset();
        d.offscreen(width,height,scale);
    }else{
        if(changed)fontEdits();
        if(!d.resize(wpx,hpx,scale))recoverTarget();
    }
    recompute();
    if(doc){
        reflow(center(),a);
        if(flowDoc()){
            if(novelFlow())activeFlow=activeStyle();
            auto next=currentFlowParams();
            // The in-flight layout can differ even when the window returns to its original size.
            if(reflowing || !next.sameLayout(doc->flowParams))scheduleRelayout(false,false);
        }
    }
    redraw();
}
void App::recoverTarget(){
    coverDraft.bitmap.Reset();coverCache.clear();forgetImages();d.detach();
    if(testing)throw std::runtime_error("render target lost");
    if(hwnd){d.attach(hwnd,wpx,hpx,dpi);redraw();}
}
void App::buildWindowTitle(){
    if(!hwnd)return;
    wstring title=doc ? doc->path.filename().wstring()+L"   —   EXReader "+desktopVersion
                      : L"EXReader 桌面阅读器 "+wstring(desktopVersion);
    SetWindowTextW(hwnd,title.c_str());
}
void App::selectFile(bool comicOnly){
    if(busy || (!testing && !hwnd))return;
    if(quietNative || testing){
        fs::path chosen;chosen.swap(testChoice);
        if(!chosen.empty())open(chosen,{},comicOnly);
        return;
    }
    ComPtr<IFileOpenDialog> dialog;
    if(FAILED(CoCreateInstance(CLSID_FileOpenDialog,nullptr,CLSCTX_INPROC_SERVER,IID_PPV_ARGS(dialog.GetAddressOf())))){
        notice(L"无法打开文件选择器，请将文件拖到窗口。");return;
    }
    wstring all=L"*.7z;*.cb7";
    for(const auto &type:formats){if(!all.empty())all+=L";";all+=L"*";all+=type.ext;}
    COMDLG_FILTERSPEC types[]={{L"所有支持的文档",all.c_str()},{L"PDF 文档",L"*.pdf"},
        {L"电子书",L"*.epub;*.fb2;*.fbz;*.mobi;*.azw;*.azw3;*.prc;*.kf8;*.zip"},
        {L"Office 文档",L"*.docx;*.ppt;*.pptx"},{L"文字与网页",L"*.txt;*.rtf;*.html;*.htm;*.xhtml"},
        {L"漫画",L"*.cbz;*.7z;*.cb7"}};
    COMDLG_FILTERSPEC comics[]={{L"漫画压缩包（无加密）",L"*.cbz;*.7z;*.cb7;*.zip"}};
    dialog->SetTitle(comicOnly?L"打开漫画 · 图片 ZIP / CBZ / 7Z / CB7":L"打开文档");
    dialog->SetFileTypes(comicOnly?1:UINT(std::size(types)),comicOnly?comics:types);
    FILEOPENDIALOGOPTIONS opts{};
    dialog->GetOptions(&opts);
    dialog->SetOptions(opts|FOS_DONTADDTORECENT|FOS_FORCEFILESYSTEM|FOS_FILEMUSTEXIST|FOS_PATHMUSTEXIST);
    if(FAILED(dialog->Show(hwnd)))return;
    ComPtr<IShellItem> item;
    if(FAILED(dialog->GetResult(item.GetAddressOf())))return;
    PWSTR path=nullptr;
    if(SUCCEEDED(item->GetDisplayName(SIGDN_FILESYSPATH,&path))){
        auto p=fs::path(path);CoTaskMemFree(path);open(p,{},comicOnly);
    }
}
void App::drop(HDROP files){
    UINT count=DragQueryFileW(files,0xffffffff,nullptr,0);
    vector<fs::path> all;
    for(UINT i=0;i<min(count,512u);++i){
        auto n=DragQueryFileW(files,i,nullptr,0);
        if(!n || n>32767)continue;
        vector<wchar_t> name(n+1);
        if(DragQueryFileW(files,i,name.data(),n+1)){
            all.emplace_back(name.data());
        }
    }
    DragFinish(files);
    if(busy || all.empty())return;
    bool singleFile=all.size()==1;
    if(singleFile){
        auto attrs=GetFileAttributesW(all[0].c_str());
        if(attrs!=INVALID_FILE_ATTRIBUTES && (attrs&FILE_ATTRIBUTE_DIRECTORY))singleFile=false;
    }
    // Preserve Step 1: dropping a single supported file while reading opens it directly.
    if(singleFile && doc){
        if(supported(all[0]))open(all[0]);
        else notice(L"请拖入支持的文档、电子书或漫画。");
        return;
    }
    if(singleFile && homeView==HomeView::Overview){
        if(supported(all[0]))open(all[0]);
        else notice(L"请拖入支持的文档、电子书或漫画。");
        return;
    }
    // Dropping multiple files, a folder, or anything onto Library imports into the shelf.
    importDropPaths(all);
}
void App::enterFull(){
    if(!interactive()){fullscreen=!fullscreen;return;}
    if(!fullscreen){
        savedPlacement.length=sizeof(savedPlacement);
        savedStyle=DWORD(GetWindowLongPtrW(hwnd,GWL_STYLE));
        MONITORINFO monitor{};monitor.cbSize=sizeof(monitor);
        if(!GetWindowPlacement(hwnd,&savedPlacement) ||
           !GetMonitorInfoW(MonitorFromWindow(hwnd,MONITOR_DEFAULTTONEAREST),&monitor))return;
        fullscreen=true;
        SetWindowLongPtrW(hwnd,GWL_STYLE,savedStyle & ~DWORD(WS_OVERLAPPEDWINDOW));
        auto area=monitor.rcMonitor;
        SetWindowPos(hwnd,HWND_TOP,area.left,area.top,area.right-area.left,area.bottom-area.top,
                     SWP_FRAMECHANGED|SWP_NOOWNERZORDER);
    }else{
        fullscreen=false;
        SetWindowLongPtrW(hwnd,GWL_STYLE,savedStyle);
        SetWindowPlacement(hwnd,&savedPlacement);
        SetWindowPos(hwnd,nullptr,0,0,0,0,SWP_NOMOVE|SWP_NOSIZE|SWP_NOZORDER|SWP_FRAMECHANGED|SWP_NOOWNERZORDER);
    }
    redraw();
}
void App::toggleTheme(){
    settings.dark=!settings.dark;colors=Palette::withTheme(settings.dark);
    if(hwnd){
        BOOL dark=settings.dark;
        DwmSetWindowAttribute(hwnd,20,&dark,sizeof(dark));
        fontEdits();
        for(auto w:edits)InvalidateRect(w,nullptr,TRUE);
    }
    if(flowDoc()){
        FlowStyle next=activeFlow;
        if(settings.dark && next.theme!=ReaderTheme::Dark && next.theme!=ReaderTheme::Custom){
            next.theme=ReaderTheme::Dark;
            applyFlowStyle(next,true,true);
        }else if(!settings.dark && next.theme==ReaderTheme::Dark){
            next.theme=ReaderTheme::Paper;
            applyFlowStyle(next,true,true);
        }
    }
    queueSave();redraw();
}
void App::notice(const wstring &text,unsigned ms){
    infoTip=text;noticeUntil=GetTickCount64()+ms;
    if(hwnd)SetTimer(hwnd,2,ms+30,nullptr);
    redraw();
}
void App::setPopup(Popup which){
    if(popup==Popup::Opds && which!=Popup::Opds)resetOpds(true);
    if(popup==Popup::CoverEditor && which!=Popup::CoverEditor)coverDraft={};
    if(popup==Popup::Password && which!=Popup::Password){setEntry(Edit::Password,L"");reveal=false;}
    if(popup==Popup::Sync && which!=Popup::Sync && which!=Popup::SyncDisconnect){
        auto oldPass=getEntry(Edit::SyncPass);
        syncWipeWString(oldPass);
        setEntry(Edit::SyncPass,L"");
        syncRevealPass=false;
    }
    if(popup==Popup::TranslateConfirm && which!=popup){
        translateReviewed=false;
        translateScroll=translateLimit=0;
        if(!translatePendingKey.empty())SecureZeroMemory(translatePendingKey.data(),translatePendingKey.size());
        translatePendingKey.clear();
        translatePendingText.clear();
        translatePendingNorm.clear();
    }
    if((popup==Popup::Translate || popup==Popup::TranslateConfirm) &&
       which!=Popup::Translate && which!=Popup::TranslateConfirm){
        cancelTranslation(true);
        auto oldKey=getEntry(Edit::TransKey);
        if(!oldKey.empty())SecureZeroMemory(oldKey.data(),oldKey.size()*sizeof(wchar_t));
        setEntry(Edit::TransKey,L"");
        translateRevealKey=false;
        if(hwnd)SendMessageW(edits[int(Edit::TransKey)],EM_SETPASSWORDCHAR,0x25cf,0);
    }
    if(which!=Popup::None){clearFocus();tipReady=false;}
    popup=which;
    if(popup==Popup::Password){
        setEntry(Edit::Password,L"");
        if(hwnd)SendMessageW(edits[2],EM_SETPASSWORDCHAR,0x25cf,0);
        requestEdit(Edit::Password);
    }else if(popup==Popup::Typography){
        customColorError.clear();
        setEntry(Edit::CustomBg,formatHexColor(activeFlow.customBg));
        setEntry(Edit::CustomInk,formatHexColor(activeFlow.customInk));
    }else if(editSelection==2)clearFocus();
    tracker.onModalChanged(popup!=Popup::None,ReadingTracker::systemNow());
    syncStatsTimer();
    redraw();
}
void App::clearFocus(){
    if(interactive() && editSelection>=0)SetFocus(hwnd);
    editSelection=-1;focusRequested=false;
}
void App::requestEdit(Edit edit){
    int i=int(edit);
    if(edit==Edit::Page)setEntry(edit,to_wstring(current+1));
    editSelection=i;focusRequested=true;
    redraw();
}
void App::setEntry(Edit e,const wstring &value){
    if(!hwnd)return;
    suppressEdit=true;
    SetWindowTextW(edits[int(e)],value.c_str());
    suppressEdit=false;
}
wstring App::getEntry(Edit e)const{
    if(!hwnd)return e==Edit::Search?query:wstring();
    auto h=edits[int(e)];
    int n=GetWindowTextLengthW(h);
    wstring s(n+1,L'\0');
    int read=GetWindowTextW(h,s.data(),n+1);
    s.resize(max(0,read));return s;
}
void App::fontEdits(){
    auto old=editFont;
    if(editBrush)DeleteObject(editBrush);
    auto c=colors.panel;
    editBrush=CreateSolidBrush(RGB(c>>16,(c>>8)&255,c&255));
    editFont=CreateFontW(-int(ui::body*dpi+.5f),0,0,0,FW_NORMAL,FALSE,FALSE,FALSE,DEFAULT_CHARSET,
                         OUT_DEFAULT_PRECIS,CLIP_DEFAULT_PRECIS,CLEARTYPE_QUALITY,DEFAULT_PITCH,L"Microsoft YaHei UI");
    for(auto w:edits)SendMessageW(w,WM_SETFONT,WPARAM(editFont),TRUE);
    if(old)DeleteObject(old);
}
void App::syncEdits(){
    if(!interactive())return;
    auto arrange=[&](int i,Rect r,bool show){
        auto w=edits[i];
        if(!show || r.width()<2){
            if(IsWindowVisible(w))ShowWindow(w,SW_HIDE);
            return;
        }
        int h=int(20*dpi+.5f);
        int x=int(r.l*dpi+.5f),y=int(r.cy()*dpi-h*.5f+.5f);
        int width=int(r.width()*dpi+.5f);
        RECT now{};GetWindowRect(w,&now);MapWindowPoints(nullptr,hwnd,reinterpret_cast<POINT*>(&now),2);
        if(now.left!=x || now.top!=y || now.right!=x+width || now.bottom!=y+h || !IsWindowVisible(w))
            SetWindowPos(w,HWND_TOP,x,y,width,h,SWP_NOACTIVATE|SWP_SHOWWINDOW);
    };
    arrange(0,pageEdit.pad(3,2),doc && editSelection==0 && popup==Popup::None && !busy);
    arrange(1,searchEdit,doc && tab==Tab::Search && visibleSidebar && popup==Popup::None && !busy);
    arrange(2,passwordEdit,popup==Popup::Password);
    arrange(int(Edit::LibSearch),libSearchEdit,!doc && homeView==HomeView::Library && popup==Popup::None && !busy);
    bool showMeta=popup==Popup::EditBook;
    for(int m=0;m<5;++m)arrange(int(Edit::MetaTitle)+m,metaEdits[m],showMeta);
    auto arrangeBox=[&](int i,Rect r,bool show){
        auto w=edits[i];
        if(!show || r.width()<4 || r.height()<12){
            if(IsWindowVisible(w))ShowWindow(w,SW_HIDE);
            return;
        }
        int x=int(r.l*dpi+.5f),y=int(r.t*dpi+.5f);
        int width=int(r.width()*dpi+.5f),h=int(r.height()*dpi+.5f);
        RECT now{};GetWindowRect(w,&now);MapWindowPoints(nullptr,hwnd,reinterpret_cast<POINT*>(&now),2);
        if(now.left!=x || now.top!=y || now.right!=x+width || now.bottom!=y+h || !IsWindowVisible(w))
            SetWindowPos(w,HWND_TOP,x,y,width,h,SWP_NOACTIVATE|SWP_SHOWWINDOW);
    };
    bool showCustom=popup==Popup::Typography && activeFlow.theme==ReaderTheme::Custom;
    arrange(int(Edit::CustomBg),customBgEdit,showCustom);
    arrange(int(Edit::CustomInk),customInkEdit,showCustom);
    arrange(int(Edit::NoteSearch),noteSearchEdit,doc && tab==Tab::Notes && visibleSidebar && popup==Popup::None && !busy);
    arrangeBox(int(Edit::NoteText),noteTextEdit,popup==Popup::EditNote);
    bool showSyncFolder=(popup==Popup::Sync && syncDraftBackend==SyncBackend::Folder);
    bool showSyncDav=(popup==Popup::Sync && syncDraftBackend==SyncBackend::WebDAV);
    arrange(int(Edit::SyncPath),syncPathEdit,showSyncFolder);
    arrange(int(Edit::SyncUrl),syncUrlEdit,showSyncDav);
    arrange(int(Edit::SyncUser),syncUserEdit,showSyncDav);
    arrange(int(Edit::SyncPass),syncPassEdit,showSyncDav);
    bool showTrans=(popup==Popup::Translate && translateMode==1 && !translateBusy);
    arrange(int(Edit::TransUrl),transUrlEdit,showTrans);
    arrange(int(Edit::TransKey),transKeyEdit,showTrans);
    bool source=popup==Popup::Opds && !catalog.worker.busy();
    arrange(int(Edit::OpdsUrl),catalog.urlBox,source && catalog.page.url.empty());
    arrange(int(Edit::OpdsUser),catalog.userBox,source && catalog.page.url.empty());
    arrange(int(Edit::OpdsPass),catalog.passwordBox,source && catalog.page.url.empty());
    arrange(int(Edit::OpdsQuery),catalog.queryBox,source && !catalog.page.url.empty());
    if(focusRequested && editSelection>=0 && IsWindowVisible(edits[editSelection])){
        focusRequested=false;auto w=edits[editSelection];
        SetFocus(w);
        if(editSelection==int(Edit::NoteText)){
            int len=GetWindowTextLengthW(w);
            SendMessageW(w,EM_SETSEL,len,len);
        }else SendMessageW(w,EM_SETSEL,0,-1);
    }
}
void App::editChanged(int index){
    if(suppressEdit)return;
    if(popup==Popup::Opds){
        if(index==int(Edit::OpdsUrl) || index==int(Edit::OpdsUser)){
            setEntry(Edit::OpdsPass,L"");
            SendMessageW(edits[int(Edit::OpdsPass)],EM_EMPTYUNDOBUFFER,0,0);
        }
        if(index==int(Edit::OpdsQuery)){
            catalog.filter=folded(trimSpace(getEntry(Edit::OpdsQuery)));
            catalog.offset=0;catalog.selected=-1;
            redraw();
        }
    }
    if(index==1 && tab==Tab::Search){
        KillTimer(hwnd,4);SetTimer(hwnd,4,165,nullptr);
    }
    if(index==int(Edit::LibSearch) && !doc && homeView==HomeView::Library){
        KillTimer(hwnd,7);SetTimer(hwnd,7,140,nullptr);
    }
    if(index==int(Edit::NoteSearch) && doc && tab==Tab::Notes){
        KillTimer(hwnd,9);SetTimer(hwnd,9,120,nullptr);
    }
    if(index==int(Edit::NoteText) && popup==Popup::EditNote){
        editingNoteDraft=getEntry(Edit::NoteText);
    }
    if(index==2 && wrongPass){wrongPass=false;redraw();}
}
void App::commitEdit(int index,bool backwards){
    if(index==0 && doc){
        auto value=getEntry(Edit::Page);
        long n=wcstol(value.c_str(),nullptr,10);
        clearFocus();
        if(n>0 && n<=doc->total())jump(int(n)-1);
        else notice(L"请输入 1 到 "+to_wstring(doc->total())+L" 之间的页码。");
    }else if(index==1){
        if(hwnd)KillTimer(hwnd,4);
        auto value=getEntry(Edit::Search);
        if(oneLine(value,180)!=query)find(value);
        else if(!matches.empty())goMatch(activeMatch+(backwards?-1:1));
    }else if(index==2){
        auto pass=getEntry(Edit::Password);
        if(pass.empty()){notice(L"请输入打开密码。");return;}
        open(opening,pass);
        SecureZeroMemory(pass.data(),pass.size()*sizeof(wchar_t));
    }else if(index==int(Edit::CustomBg) || index==int(Edit::CustomInk)){
        commitCustomColors();
    }
    redraw();
}
LRESULT CALLBACK App::editProcedure(HWND w,UINT msg,WPARAM wp,LPARAM lp,UINT_PTR id,DWORD_PTR context){
    auto app=reinterpret_cast<App*>(context);
    switch(msg){
    case WM_SETFOCUS:app->editSelection=int(id);app->redraw();break;
    case WM_KILLFOCUS:
        if(app->editSelection==int(id))app->editSelection=-1;
        app->redraw();break;
    case WM_KEYDOWN:
        if(app->interactive() && (wp==VK_RETURN || wp==VK_ESCAPE)){
            HIMC ime=ImmGetContext(w);
            bool composing=ime && ImmGetCompositionStringW(ime,GCS_COMPSTR,nullptr,0)>0;
            if(ime)ImmReleaseContext(w,ime);
            if(composing)break;
        }
        if(app->key(UINT(wp),held(VK_CONTROL),held(VK_SHIFT),held(VK_MENU),int(id)))return 0;
        break;
    case WM_CHAR:
        if(id!=int(Edit::NoteText) && (wp==VK_RETURN || wp==VK_ESCAPE || wp==VK_TAB))return 0;
        if(id==int(Edit::NoteText) && (wp==VK_ESCAPE || wp==L'\n'))return 0;
        break;
    case WM_MOUSEWHEEL:if(id!=int(Edit::NoteText)){SendMessageW(app->hwnd,msg,wp,lp);return 0;}break;
    case WM_NCDESTROY:RemoveWindowSubclass(w,editProcedure,id);break;
    }
    return DefSubclassProc(w,msg,wp,lp);
}
void App::copy(){
    if(!doc)return;
    if(!doc->canCopy){notice(L"这份文档限制复制文字。");return;}
    auto s=copiedText();
    if(s.empty()){notice(selection.active ? L"选择范围过大或页面尚未加载，请分段复制。" : L"请先选择文字。");return;}
    if(!interactive())return;
    size_t size=(s.size()+1)*sizeof(wchar_t);
    HGLOBAL block=GlobalAlloc(GMEM_MOVEABLE,size);
    void *bytes=block?GlobalLock(block):nullptr;
    if(!bytes){if(block)GlobalFree(block);notice(L"无法分配剪贴板空间。");return;}
    memcpy(bytes,s.c_str(),size);GlobalUnlock(block);
    if(!OpenClipboard(hwnd)){GlobalFree(block);notice(L"剪贴板正忙，请重试。");return;}
    bool sent=EmptyClipboard() && SetClipboardData(CF_UNICODETEXT,block);
    CloseClipboard();
    if(!sent)GlobalFree(block);
    notice(sent?L"已复制选中文字":L"无法复制，请重试。",1500);
}
void App::sendURI(){
    auto link=uri;setPopup(Popup::None);
    auto lower=folded(link);
    if(!interactive())return;
    if(!(lower.starts_with(L"http://") || lower.starts_with(L"https://")) ||
       link.find_first_of(L"\"\n\r\t")!=wstring::npos){
        notice(L"仅可打开网页链接。");return;
    }
    if(INT_PTR(ShellExecuteW(hwnd,L"open",link.c_str(),nullptr,nullptr,SW_SHOWNORMAL))<=32)
        notice(L"无法打开此链接。");
}
void App::doAction(Action a,int arg){
    if(busy)return;
    auto prev=popup;
    if(menu(popup) && a!=Action::TypoFontMenu &&
       !(popup==Popup::Typography && int(a)>=int(Action::TypoOpen) && int(a)<=int(Action::TypoScrollRail)) &&
       !(popup==Popup::FontMenu && a==Action::TypoFontPick) &&
       !(popup==Popup::ComicMenu && int(a)>=int(Action::ComicModeSet) && int(a)<=int(Action::ComicReset)) &&
       !(popup==Popup::View && (a==Action::ViewMode || a==Action::ViewTurn || a==Action::ComicDirSet)))
        setPopup(Popup::None);
    tipReady=false;
    if(handleLibraryAction(a,arg,prev)){redraw();return;}
    if(handleFlowAction(a,arg)){redraw();return;}
    if(handleNoteAction(a,arg)){redraw();return;}
    if(handleComicAction(a,arg)){redraw();return;}
    if(handleStatsAction(a,arg)){redraw();return;}
    if(handleOpds(a,arg)){redraw();return;}
    if(handleSyncAction(a,arg)){redraw();return;}
    if(handleMediaAction(a,arg)){redraw();return;}
    if(handleViewAction(a,arg)){redraw();return;}
    switch(a){
    case Action::None:break;
    case Action::Home:case Action::Close:closeBook();break;
    case Action::Open:selectFile();break;
    case Action::OpenComic:selectFile(true);break;
    case Action::Guide:open(guide);break;
    case Action::SwitchTheme:toggleTheme();break;
    case Action::Keys:setPopup(Popup::Keys);break;
    case Action::More:setPopup(Popup::More);break;
    case Action::About:setPopup(Popup::About);break;
    case Action::Recent:if(validItem(arg,settings.items.size()))open(settings.items[arg].path,{},settings.items[arg].comicZip);break;
    case Action::Remove:markedForDeletion=arg;setPopup(Popup::Forget);break;
    case Action::Clear:markedForDeletion=-1;setPopup(Popup::Clear);break;
    case Action::SaveHistory:
        if(settings.remember){
            markedForDeletion=-2;setPopup(Popup::Clear);
        }else{
            settings.remember=true;remember();queueSave();
            tracker.onHistoryEnabledChanged(true,ReadingTracker::systemNow());
            syncStatsTimer();
            notice(L"已开启阅读记录，数据仅保留在本机。");
        }break;
    case Action::Sidebar:toggleSide();break;
    case Action::Prev:
        stepSpread(isRTL()?1:-1);
        break;
    case Action::Next:
        stepSpread(isRTL()?-1:1);
        break;
    case Action::Page:requestEdit(Edit::Page);break;
    case Action::ZoomIn:zoomBy(1,center());break;
    case Action::ZoomOut:zoomBy(-1,center());break;
    case Action::ZoomList:popupAt={pageEdit.l+190,53};setPopup(Popup::Zoom);break;
    case Action::ZoomValue:zoom(Zoom::Free,arg/100.f,center());break;
    case Action::FitWidth:zoom(Zoom::Width,1,center());break;
    case Action::FitPage:zoom(Zoom::Page,1,center());break;
    case Action::Rotate:rotate();break;
    case Action::Bookmark:bookmark(current);break;
    case Action::Hand:panMode=!panMode;clearSelection();break;
    case Action::Fullscreen:enterFull();break;
    case Action::Properties:if(doc)setPopup(Popup::Properties);break;
    case Action::Search:beginSearch();break;
    case Action::SearchInput:requestEdit(Edit::Search);break;
    case Action::SearchClear:setEntry(Edit::Search,L"");find({});requestEdit(Edit::Search);break;
    case Action::SearchExit:endSearch();break;
    case Action::PrevMatch:goMatch(activeMatch-1);break;
    case Action::NextMatch:goMatch(activeMatch+1);break;
    case Action::PickMatch:goMatch(arg);break;
    case Action::PickTab:chooseTab(Tab(arg));break;
    case Action::PickPage:jump(arg);break;
    case Action::DropMark:bookmark(arg);break;
    case Action::Restore:restoreJump();break;
    case Action::Copy:copy();break;
    case Action::SelectAll:selectAll();break;
    case Action::Confirm:
        if(prev==Popup::Password){commitEdit(2);return;}
        if(prev==Popup::Forget || prev==Popup::Clear){
            if(prev==Popup::Forget && validItem(markedForDeletion,settings.items.size())){
                settings.eraseFlowHistory(settings.items[markedForDeletion].path);
                settings.items.erase(settings.items.begin()+markedForDeletion);
            }
            if(prev==Popup::Clear){
                settings.items.clear();record.marks.clear();flowMarks.clear();
                settings.clearAllFlowHistory();
                if(markedForDeletion==-2){
                    settings.remember=false;
                    tracker.onHistoryEnabledChanged(false,ReadingTracker::systemNow());
                    syncStatsTimer();
                }
            }
            homeY=0;
            savePending=true;save();
            notice(settings.remember?L"记录已移除，原文件已保留。":L"已关闭阅读记录。");
        }
        setPopup(Popup::None);break;
    case Action::Cancel:
        if(prev==Popup::EditNote){
            if(editingNoteIsNew && !editingNoteId.empty()){
                if(auto *a=notes.find(editingNoteId); a && a->note.empty() && a->kind==NoteKind::PageNote){
                    notes.remove(editingNoteId,false);
                    syncNotesPages();
                    queueNotesSave();
                }
            }
            editingNoteId.clear();editingNoteIsNew=false;
        }
        if(prev==Popup::DeleteNote)deleteNoteId.clear();
        wrongPass=false;setPopup(Popup::None);break;
    case Action::Password:requestEdit(Edit::Password);break;
    case Action::Reveal:
        reveal=!reveal;
        if(interactive()){SendMessageW(edits[2],EM_SETPASSWORDCHAR,reveal?0:0x25cf,0);InvalidateRect(edits[2],nullptr,TRUE);SetFocus(edits[2]);}
        break;
    case Action::ConfirmURI:sendURI();break;
    case Action::Retry:forgetImages();break;
    default:break;
    }
    redraw();
}
bool App::key(UINT vk,bool ctrl,bool shift,bool alt,int edit){
    if(vk==VK_ESCAPE){
        if(popup!=Popup::None){doAction(Action::Cancel);return true;}
        if(busy){closeBook();notice(L"已取消打开文档。",1400);return true;}
        if(edit==0){clearFocus();redraw();return true;}
        if(edit==int(Edit::LibSearch))return libraryKey(vk,ctrl,shift,alt,edit);
        if(tab==Tab::Search){endSearch();return true;}
        if(selection.active){clearSelection();return true;}
        if(fullscreen){enterFull();return true;}
        if(focusView()){setReadMode(ReadMode::Standard);return true;}
        return false;
    }
    if(busy)return true;
    if(popup!=Popup::None){
        if(popup==Popup::ResetStats){
            if(vk==VK_RETURN){doAction(Action::StatsResetConfirm);return true;}
            return true;
        }
        if(popup==Popup::ExportStats)return true;
        if(popup==Popup::Stats){
            if(statsKey(vk,ctrl,shift,alt,edit))return true;
            return true;
        }
        if(popup==Popup::Opds)return opdsKey(vk,ctrl,shift,alt,edit);
        if(popup==Popup::Sync || popup==Popup::SyncDisconnect){
            if(syncKey(vk,ctrl,shift,alt,edit))return true;
            if(popup==Popup::Sync && (edit>=int(Edit::SyncPath) && edit<=int(Edit::SyncPass)))return false;
            return true;
        }
        if(popup==Popup::Speech || popup==Popup::Enhance ||
           popup==Popup::Translate || popup==Popup::TranslateConfirm){
            if(mediaKey(vk,ctrl,shift,alt,edit))return true;
            if(popup==Popup::Translate && (edit==int(Edit::TransUrl) || edit==int(Edit::TransKey)))return false;
            return true;
        }
        if(popup==Popup::EditNote || popup==Popup::DeleteNote || popup==Popup::ExportNotes){
            if(noteKey(vk,ctrl,shift,alt,edit))return true;
            if(popup==Popup::EditNote)return false;
            return true;
        }
        if(popup==Popup::CoverEditor)return coverKey(vk,shift);
        if(popup==Popup::EditBook || popup==Popup::RemoveBook){
            if(libraryKey(vk,ctrl,shift,alt,edit))return true;
            if(popup==Popup::EditBook)return false;
            return true;
        }
        if(popup==Popup::Typography){
            if(edit==int(Edit::CustomBg) || edit==int(Edit::CustomInk)){
                if(vk==VK_RETURN){commitCustomColors();return true;}
                if(vk==VK_TAB){
                    requestEdit(edit==int(Edit::CustomBg)?Edit::CustomInk:Edit::CustomBg);
                    return true;
                }
                return false;
            }
            if(ctrl && vk=='T'){setPopup(Popup::None);return true;}
            if(vk==VK_RETURN){if(activeFlow.theme==ReaderTheme::Custom)commitCustomColors();else setPopup(Popup::None);return true;}
            if(vk==VK_UP || vk==VK_DOWN){
                typoScrollY=clamp(typoScrollY+(vk==VK_DOWN?44.:-44.),0.,max(0.,typoContentH-typoBody.height()));
                redraw();return true;
            }
            if(flowDoc() && flowKey(vk,ctrl,shift,alt,edit))return true;
    if(fixedDoc() && comicKey(vk,ctrl,shift,alt,edit))return true;
            return true;
        }
        if(popup==Popup::View && viewKey(vk,ctrl,shift,alt,edit))return true;
        if(vk==VK_RETURN){
            if(popup==Popup::Password)commitEdit(2);
            else if(popup==Popup::Keys || popup==Popup::About || popup==Popup::Properties)doAction(Action::Cancel);
            return true;
        }
        if(edit==2)return false;
        if(!menu(popup))return true;
        setPopup(Popup::None);
    }
    if(!doc && ctrl && shift && vk=='B'){doAction(Action::OpdsOpen);return true;}
    if(edit==int(Edit::LibSearch))return libraryKey(vk,ctrl,shift,alt,edit);
    if(edit==int(Edit::NoteSearch))return noteKey(vk,ctrl,shift,alt,edit);
    if(edit==int(Edit::CustomBg) || edit==int(Edit::CustomInk)){
        if(vk==VK_RETURN){commitCustomColors();return true;}
        if(vk==VK_ESCAPE){setPopup(Popup::None);return true;}
        return false;
    }
    if(edit!=-1 && vk==VK_RETURN){commitEdit(edit,shift);return true;}
    if(edit!=-1 && vk==VK_TAB){clearFocus();redraw();return true;}
    if(edit!=-1 && !(ctrl && (vk=='G'||vk=='F'||vk=='O'||vk=='W'||vk=='T')) && vk!=VK_F3 && vk!=VK_F11)return false;
    if(ctrl && vk=='O'){doAction(shift?Action::OpenComic:Action::Open);return true;}
    if(statsKey(vk,ctrl,shift,alt,edit))return true;
    if(syncKey(vk,ctrl,shift,alt,edit))return true;
    if(mediaKey(vk,ctrl,shift,alt,edit))return true;
    if(vk==VK_F1){doAction(Action::Keys);return true;}
    if(vk==VK_F11){doAction(Action::Fullscreen);return true;}
    if(!doc)return libraryKey(vk,ctrl,shift,alt,edit);
    if(tracker.hasDocument()){tracker.onActivity(ReadingTracker::systemNow());syncStatsTimer();}
    if(alt && vk==VK_LEFT){restoreJump();return true;}
    if(noteKey(vk,ctrl,shift,alt,edit))return true;
    if(viewKey(vk,ctrl,shift,alt,edit))return true;
    if(flowDoc() && flowKey(vk,ctrl,shift,alt,edit))return true;
    if(fixedDoc() && comicKey(vk,ctrl,shift,alt,edit))return true;
    if(ctrl){
        switch(vk){
        case 'W':closeBook();break;
        case 'F':beginSearch();break;
        case 'G':requestEdit(Edit::Page);break;
        case 'B':bookmark(current);break;
        case 'L':chooseTab(Tab::Outline);break;
        case 'D':doAction(Action::Properties);break;
        case 'A':selectAll();break;
        case 'C':copy();break;
        case 'R':rotate();break;
        case VK_OEM_PLUS:case VK_ADD:zoomBy(1,center());break;
        case VK_OEM_MINUS:case VK_SUBTRACT:zoomBy(-1,center());break;
        case '0':case VK_NUMPAD0:zoom(Zoom::Free,1,center());break;
        case '1':case VK_NUMPAD1:zoom(Zoom::Page,1,center());break;
        case '2':case VK_NUMPAD2:zoom(Zoom::Width,1,center());break;
        case VK_HOME:jump(0);break;
        case VK_END:jump(doc->total()-1);break;
        default:return false;
        }
        return true;
    }
    switch(vk){
    case VK_F3:if(tab!=Tab::Search)beginSearch();else goMatch(activeMatch+(shift?-1:1));break;
    case VK_F4:toggleSide();break;
    case VK_LEFT:
        stepSpread(isRTL()?1:-1);
        break;
    case VK_RIGHT:
        stepSpread(isRTL()?-1:1);
        break;
    case VK_HOME:jump(0);break;
    case VK_END:jump(doc->total()-1);break;
    case VK_DOWN:case VK_UP:scrollBy(vk==VK_DOWN?55:-55);break;
    case VK_SPACE:case VK_NEXT:case VK_PRIOR:
        scrollBy((vk==VK_PRIOR || (vk==VK_SPACE && shift)?-1:1)*(viewport.height()-45));break;
    case VK_BACK:restoreJump();break;
    case VK_RETURN:if(tab==Tab::Search)goMatch(activeMatch+(shift?-1:1));break;
    default:return false;
    }
    return true;
}
void App::wheel(float n,bool horizontal){
    tipReady=false;
    if(popup==Popup::TranslateConfirm || popup==Popup::Translate){
        doAction(Action::TranslateScroll,n>0?-1:1);return;
    }
    if(popup==Popup::Opds && popupRect.has(mouse)){
        doAction(Action::OpdsScroll,n>0?-3:3);return;
    }
    if(popup==Popup::CoverEditor && coverDraft.preview.has(mouse)){
        doAction(Action::CoverZoom,n>0?5:-5);return;
    }
    if(popup==Popup::Typography && popupRect.has(mouse)){
        typoScrollY=clamp(typoScrollY-n*44.,0.,max(0.,typoContentH-typoBody.height()));
        redraw();return;
    }
    if(popup==Popup::Stats && popupRect.has(mouse)){
        statsScrollY=clamp(statsScrollY-n*68.,0.,max(0.,statsContentH-double(statsBody.height())));
        redraw();return;
    }
    if(popup!=Popup::None || busy)return;
    if(doc){
        if(tracker.hasDocument()){tracker.onActivity(ReadingTracker::systemNow());syncStatsTimer();}
        if(held(VK_CONTROL) && !horizontal){
            if(flowDoc()){stepFlowFontSize(n>0?1:-1);return;}
            auto at=viewport.has(mouse)?mouse:center();
            float ratio=actualRatio()*powf(1.135f,n);
            zoom(Zoom::Free,ratio,at);return;
        }
        if(visibleSidebar && mouse.x<sidebarW){adjustSide(-n*83);return;}
        if(flowPaged() && !horizontal){
            if(int turn=wheelTurn(n))stepSpread(-turn);
            return;
        }
        if(fixedPaged() && !horizontal){
            if(!spreadOverflows()){
                if(int turn=wheelTurn(n))stepSpread(-turn);
                return;
            }
            if(!held(VK_SHIFT)){scrollSpread(-n*104);return;}
        }
        if(horizontal && horizontalView() && (bookView.picked || focusView()) &&
           (flowDoc() || (record.zoom!=Zoom::Free && !spreadOverflows()))){
            // A sideways swipe or tilt turns pages like the arrow keys.
            if(int turn=wheelTurn(n))doAction(turn>0?Action::Next:Action::Prev);
            return;
        }
        if(horizontal || held(VK_SHIFT)){setOffsets(offsetY,offsetX+n*(horizontal?75:-75));return;}
        scrollBy(-n*104);
    }else if(homeView==HomeView::Stats){
        statsScrollY=clamp(statsScrollY-n*68.,0.,max(0.,statsContentH-double(statsBody.height())));redraw();
    }else{
        homeY=clamp(homeY-n*69,0.,max(0.,double(homeHeight-homeBody.height())));redraw();
    }
}
void App::track(){
    if(!hwnd)return;
    if(!tracking){
        TRACKMOUSEEVENT track{sizeof(track),TME_LEAVE,hwnd,0};
        TrackMouseEvent(&track);tracking=true;
    }
    KillTimer(hwnd,1);tipReady=false;
    if(drag==Drag::None)SetTimer(hwnd,1,570,nullptr);
}
void App::pointer(Point p){
    auto prev=mouse;mouse=p;
    if(p.x==prev.x && p.y==prev.y)return;
    track();
    if(drag==Drag::Artwork && popup==Popup::CoverEditor)coverDraft.pan(p.x-lastPoint.x,p.y-lastPoint.y);
    else if(drag==Drag::Pan && doc)setOffsets(offsetY-(p.y-lastPoint.y),offsetX-(p.x-lastPoint.x));
    else if(drag==Drag::Text && doc){
        Point inside{clamp(p.x,viewport.l+1,viewport.r-1),clamp(p.y,viewport.t+1,viewport.b-1)};
        auto c=hitText(inside,false);
        if(c.valid() && (selection.active || fabsf(p.x-pressedAt.x)+fabsf(p.y-pressedAt.y)>3)){
            selection.end=c;selection.active=true;
        }
        if(hwnd){
            if(!viewport.has(p))SetTimer(hwnd,5,25,nullptr);
            else KillTimer(hwnd,5);
        }
    }else if(drag==Drag::Rail && doc)setOffsets(scrolls[0].position(p.y,dragGrip),offsetX);
    else if(drag==Drag::Horizontal && doc)setOffsets(offsetY,float(scrolls[3].position(p.x,dragGrip,true)));
    else if(drag==Drag::Sidebar)sidebarY=scrolls[1].position(p.y,dragGrip);
    else if(drag==Drag::Recent){
        if(popup==Popup::Stats || (!doc && homeView==HomeView::Stats))statsScrollY=scrolls[2].position(p.y,dragGrip);
        else homeY=scrolls[2].position(p.y,dragGrip);
    }
    if(doc && popup==Popup::None && tracker.hasDocument() && viewport.has(p)){
        tracker.onActivity(ReadingTracker::systemNow());
        syncStatsTimer();
    }
    lastPoint=p;
    if(drag!=Drag::None || !doc || !viewport.has(prev) || !viewport.has(p) ||
       hit(prev).act!=Action::None || hit(p).act!=Action::None || hitLink(prev) || hitLink(p) ||
       popup!=Popup::None || down.act!=Action::None)redraw();
}
void App::press(Point p,int button,bool twice){
    tipReady=false;mouse=p;pressedAt=p;lastPoint=p;turnArmed=false;
    if(busy)return;
    if(popup!=Popup::None && !popupRect.has(p)){
        if(menu(popup))setPopup(Popup::None);
        return;
    }
    if(popup==Popup::None)clearFocus();
    Hit h=hit(p);
    if(button==2){
        if(popup!=Popup::None){if(menu(popup))setPopup(Popup::None);return;}
        if(doc && viewport.has(p)){
            contextNoteId=findNoteAt(p);
            popupAt=p;setPopup(Popup::Text);
        }
        else if(!doc && homeView==HomeView::Library && h.act==Action::LibBookOpen && validItem(h.arg,library.items.size())){
            menuBookId=library.items[h.arg].id;
            focusedBookId=menuBookId;
            popupAt={clamp(p.x,12.f,W-250),clamp(p.y,12.f,H-240)};
            setPopup(Popup::BookMenu);
        }
        return;
    }
    if(button==1 && !h.enabled)return;
    if(interactive())SetCapture(hwnd);
    down=h;
    if(button==1 && h.act==Action::CoverPan){drag=Drag::Artwork;return;}
    if(h.act!=Action::None && button==1){
        int rail=-1;
        if(h.act==Action::VerticalRail)rail=0;
        if(h.act==Action::SideRail)rail=1;
        if(h.act==Action::HistoryRail)rail=2;
        if(h.act==Action::HorizontalRail)rail=3;
        if(rail>=0){
            const auto &s=scrolls[rail];
            bool horizontal=rail==3;
            float pos=horizontal?p.x:p.y;
            float a=horizontal?s.thumb.l:s.thumb.t,b=horizontal?s.thumb.r:s.thumb.b;
            if(pos>=a && pos<=b)dragGrip=pos-a;
            else{
                dragGrip=(b-a)/2;
                auto offset=s.position(pos,dragGrip,horizontal);
                if(rail==0)setOffsets(offset,offsetX);
                if(rail==1)sidebarY=offset;
                if(rail==2)homeY=offset;
                if(rail==3)setOffsets(offsetY,float(offset));
            }
            drag=rail==0?Drag::Rail:rail==1?Drag::Sidebar:rail==2?Drag::Recent:Drag::Horizontal;
        }
    }else if(doc && viewport.has(p) && popup==Popup::None){
        if(panMode || button==3)drag=Drag::Pan;
        else if(twice && chooseWord(p))drag=Drag::None;
        else{
            // A click that only dismisses a selection must not turn the page as well.
            turnArmed=button==1 && !selection.active;
            selection={};
            auto c=hitText(p,true);
            if(c.valid()){selection.start=selection.end=c;drag=Drag::Text;}
        }
    }
    redraw();
}
void App::release(Point p,int button){
    if(button==2 || busy)return;
    auto mode=drag;
    auto pressed=down;
    drag=Drag::None;down={};mouse=p;
    if(hwnd){
        KillTimer(hwnd,5);
        if(interactive() && GetCapture()==hwnd)ReleaseCapture();
    }
    if(button==1 && mode==Drag::None && pressed.act!=Action::None && pressed.hot(p)){
        doAction(pressed.act,pressed.arg);
    }else if(button==1 && doc && mode!=Drag::Pan && pressed.act==Action::None &&
             popup==Popup::None && !selection.active && fabsf(p.x-pressedAt.x)+fabsf(p.y-pressedAt.y)<4){
        if(auto link=hitLink(p)){
            if(link->page>=0)jump(link->page);
            else{uri=link->uri;setPopup(Popup::External);}
        }else if(turnArmed){
            if(int side=turnZone(p))doAction(side<0?Action::Prev:Action::Next);
        }
    }
    turnArmed=false;
    redraw();
}
LRESULT CALLBACK App::windowProcedure(HWND w,UINT msg,WPARAM wp,LPARAM lp){
    auto app=reinterpret_cast<App*>(GetWindowLongPtrW(w,GWLP_USERDATA));
    if(msg==WM_NCCREATE){
        app=reinterpret_cast<App*>(reinterpret_cast<CREATESTRUCTW*>(lp)->lpCreateParams);
        app->hwnd=w;
        SetWindowLongPtrW(w,GWLP_USERDATA,LONG_PTR(app));
    }
    if(!app)return DefWindowProcW(w,msg,wp,lp);
    try{return app->handle(msg,wp,lp);}
    catch(...){
        if(msg==WM_CREATE)return -1;
        if(msg==WM_PAINT)ValidateRect(w,nullptr);
        PostMessageW(w,WM_CLOSE,0,0);return 0;
    }
}
LRESULT App::handle(UINT msg,WPARAM wp,LPARAM lp){
    auto p=[&](){return Point{GET_X_LPARAM(lp)/dpi,GET_Y_LPARAM(lp)/dpi};};
    switch(msg){
    case WM_CREATE:init(hwnd);buildWindowTitle();return 0;
    case WM_SETTINGCHANGE:
        homeAnimations=interactive() && clientAnimations();
        if(!homeAnimations)setHomeTimer(false);
        if(!doc)redraw();
        break;
    case WM_ERASEBKGND:return 1;
    case WM_PAINT:{
        PAINTSTRUCT ps{};BeginPaint(hwnd,&ps);
        try{paint();}catch(...){EndPaint(hwnd,&ps);throw;}
        EndPaint(hwnd,&ps);return 0;
    }
    case ReadyMessage:if(worker)collect();return 0;
    case LibraryMessage:if(libWorker)collectLibrary();return 0;
    case opds::readyMessage:collectOpds();return 0;
    case SyncMessage:if(syncWorker)collectSync();return 0;
    case SpeechMessage:collectSpeech();return 0;
    case TranslateNotifyMessage:collectTranslate();return 0;
    case WM_DPICHANGED:{
        auto rc=reinterpret_cast<RECT*>(lp);
        float scale=HIWORD(wp)/96.f;
        resize(wpx,hpx,scale);
        SetWindowPos(hwnd,nullptr,rc->left,rc->top,rc->right-rc->left,rc->bottom-rc->top,
                     SWP_NOACTIVATE|SWP_NOZORDER);
        return 0;
    }
    case WM_SIZE:
        if(wp==SIZE_MINIMIZED){
            setHomeTimer(false);
            if(!winMinimized){
                winMinimized=true;
                tracker.onMinimizedChanged(true,ReadingTracker::systemNow());
                syncStatsTimer();
                if(statsSavePending || stats.isDirty())saveStats();
            }
        }else{
            if(winMinimized){
                winMinimized=false;
                tracker.onMinimizedChanged(false,ReadingTracker::systemNow());
                syncStatsTimer();
            }
            resize(LOWORD(lp),HIWORD(lp),GetDpiForWindow(hwnd)/96.f);
        }
        return 0;
    case WM_GETMINMAXINFO:{
        auto mm=reinterpret_cast<MINMAXINFO*>(lp);
        float s=GetDpiForWindow(hwnd)/96.f;
        mm->ptMinTrackSize={LONG(795*s),LONG(541*s)};return 0;
    }
    case WM_CTLCOLORSTATIC:case WM_CTLCOLOREDIT:{
        HDC dc=reinterpret_cast<HDC>(wp);
        auto win=[](Color c){return RGB(c>>16,(c>>8)&255,c&255);};
        SetTextColor(dc,win(colors.ink));SetBkColor(dc,win(colors.panel));return LRESULT(editBrush);
    }
    case WM_COMMAND:
        if(LOWORD(wp)>=editBase && LOWORD(wp)<editBase+int(std::size(edits)) && HIWORD(wp)==EN_CHANGE)
            editChanged(LOWORD(wp)-editBase);
        return 0;
    case WM_KEYDOWN:case WM_SYSKEYDOWN:
        if(key(UINT(wp),held(VK_CONTROL),held(VK_SHIFT),held(VK_MENU)))return 0;
        break;
    case WM_DROPFILES:drop(HDROP(wp));return 0;
    case WM_LBUTTONDOWN:case WM_LBUTTONDBLCLK:press(p(),1,msg==WM_LBUTTONDBLCLK);return 0;
    case WM_RBUTTONDOWN:press(p(),2);return 0;
    case WM_MBUTTONDOWN:press(p(),3);return 0;
    case WM_LBUTTONUP:release(p(),1);return 0;
    case WM_RBUTTONUP:release(p(),2);return 0;
    case WM_MBUTTONUP:release(p(),3);return 0;
    case WM_XBUTTONUP:if(GET_XBUTTON_WPARAM(wp)==XBUTTON1)restoreJump();return TRUE;
    case WM_MOUSEMOVE:pointer(p());return 0;
    case WM_MOUSELEAVE:
        mouse={-1,-1};tracking=false;tipReady=false;KillTimer(hwnd,1);redraw();return 0;
    case WM_CAPTURECHANGED:drag=Drag::None;down={};KillTimer(hwnd,5);redraw();return 0;
    case WM_MOUSEHWHEEL:case WM_MOUSEWHEEL:{
        POINT screen{GET_X_LPARAM(lp),GET_Y_LPARAM(lp)};
        ScreenToClient(hwnd,&screen);mouse={screen.x/dpi,screen.y/dpi};
        wheel(float(GET_WHEEL_DELTA_WPARAM(wp))/WHEEL_DELTA,msg==WM_MOUSEHWHEEL);return 0;
    }
    case WM_SETCURSOR:
        if(quietNative)return TRUE;
        if(LOWORD(lp)==HTCLIENT){
            auto h=hit(mouse);
            auto cursor=IDC_ARROW;
            if(busy)cursor=IDC_APPSTARTING;
            else if(h.enabled && h.act!=Action::None)cursor=IDC_HAND;
            else if(doc && viewport.has(mouse) && popup==Popup::None){
                if(drag==Drag::Pan)cursor=IDC_SIZEALL;
                else if(panMode || hitLink(mouse))cursor=IDC_HAND;
                else if(hitText(mouse,true).valid())cursor=IDC_IBEAM;
                else if(turnZone(mouse))cursor=IDC_HAND;
            }
            SetCursor(LoadCursorW(nullptr,cursor));return TRUE;
        }
        break;
    case WM_TIMER:
        switch(wp){
        case homeFrameTimer:if(homeTimer)redraw();break;
        case 1:KillTimer(hwnd,1);tipReady=true;redraw();break;
        case 2:KillTimer(hwnd,2);infoTip.clear();redraw();break;
        case 3:save();break;
        case 4:KillTimer(hwnd,4);if(tab==Tab::Search)find(getEntry(Edit::Search));break;
        case 6:saveLibrary();break;
        case 7:
            KillTimer(hwnd,7);
            if(!doc && homeView==HomeView::Library){
                libQuery.search=getEntry(Edit::LibSearch);
                refreshLibraryView(true);redraw();
            }
            break;
        case 8:
            KillTimer(hwnd,8);
            if(relayoutQueued)scheduleRelayout(false,true);
            break;
        case 9:
            KillTimer(hwnd,9);
            if(doc && tab==Tab::Notes){
                noteFilter.search=getEntry(Edit::NoteSearch);
                refreshNotesView();redraw();
            }
            break;
        case 10:
            saveNotes();
            break;
        case 11:
            statsHeartbeatTick();
            break;
        case 12:
            saveStats();
            break;
        case 13:
            glideStep();
            break;
        case 5:
            if(drag==Drag::Text && doc){
                Point p=mouse;
                float delta=p.y<viewport.t?p.y-viewport.t:p.y>viewport.b?p.y-viewport.b:0;
                if(delta){
                    setOffsets(offsetY+clamp(delta,-38.f,38.f),offsetX);
                    auto c=hitText({clamp(p.x,viewport.l+1,viewport.r-1),clamp(p.y,viewport.t+1,viewport.b-1)},false);
                    if(c.valid()){selection.end=c;selection.active=true;}
                }
            }else KillTimer(hwnd,5);
            break;
        }
        return 0;
    case WM_ACTIVATE:
        if(LOWORD(wp)==WA_INACTIVE){
            winActive=false;
            if(homeTimer){setHomeTimer(false);redraw();}
            tracker.onFocusChanged(false,ReadingTracker::systemNow());
            syncStatsTimer();
            if(menu(popup))setPopup(Popup::None);
            if(savePending)save();
            if(libSavePending)saveLibrary();
            if(noteSavePending)saveNotes();
            if(statsSavePending || stats.isDirty())saveStats();
        }else{
            winActive=true;
            tracker.onFocusChanged(true,ReadingTracker::systemNow());
            syncStatsTimer();
        }
        break;
    case WM_CLOSE:
        stopSpeech(true);cancelTranslation(true);
        if(ready){tracker.onDocumentClosed(ReadingTracker::systemNow());syncStatsTimer();save();saveLibrary();saveNotes();saveStats();}
        DestroyWindow(hwnd);return 0;
    case WM_ENDSESSION:if(wp){stopSpeech(true);cancelTranslation(true);if(ready){tracker.onDocumentClosed(ReadingTracker::systemNow());syncStatsTimer();save();saveLibrary();saveNotes();saveStats();}}return 0;
    case WM_DESTROY:
        setHomeTimer(false);
        stopSpeech(true);cancelTranslation(true);
        ready=false;
        if(!quietNative)PostQuitMessage(0);
        return 0;
    case WM_NCDESTROY:SetWindowLongPtrW(hwnd,GWLP_USERDATA,0);break;
    }
    return DefWindowProcW(hwnd,msg,wp,lp);
}
HWND App::createMainWindow(HINSTANCE instance){
    WNDCLASSEXW wc{};wc.cbSize=sizeof(wc);
    wc.hInstance=instance;wc.lpszClassName=className;wc.style=CS_DBLCLKS|CS_HREDRAW|CS_VREDRAW;
    wc.lpfnWndProc=windowProcedure;
    wc.hIcon=LoadIconW(instance,MAKEINTRESOURCEW(101));
    wc.hIconSm=HICON(LoadImageW(instance,MAKEINTRESOURCEW(101),IMAGE_ICON,
                              GetSystemMetrics(SM_CXSMICON),GetSystemMetrics(SM_CYSMICON),LR_SHARED));
    wc.hCursor=LoadCursorW(nullptr,IDC_ARROW);
    if(!RegisterClassExW(&wc) && GetLastError()!=ERROR_CLASS_ALREADY_EXISTS)return nullptr;
    constexpr DWORD style=WS_OVERLAPPEDWINDOW|WS_CLIPCHILDREN;
    if(quietNative)
        return CreateWindowExW(WS_EX_TOOLWINDOW|WS_EX_NOACTIVATE,className,L"EXReader",style,
            0,0,1180,770,nullptr,nullptr,instance,this);
    RECT area{};SystemParametersInfoW(SPI_GETWORKAREA,0,&area,0);
    float s=GetDpiForSystem()/96.f;
    int w=min(int(area.right-area.left),max(int(795*s),min(int(1380*s),int((area.right-area.left)*.91f))));
    int h=min(int(area.bottom-area.top),max(int(541*s),min(int(924*s),int((area.bottom-area.top)*.913f))));
    return CreateWindowExW(WS_EX_APPWINDOW,className,L"EXReader",style,
        area.left+(area.right-area.left-w)/2,area.top+(area.bottom-area.top-h)/2,w,h,
        nullptr,nullptr,instance,this);
}
int App::run(HINSTANCE instance,const fs::path &openPath){
    if(testing || quietNative)return 71;
    HWND created=createMainWindow(instance);
    if(!created)return 72;
    ShowWindow(created,SW_SHOWNORMAL);UpdateWindow(created);
    if(!openPath.empty())open(openPath);
    MSG msg{};
    while(GetMessageW(&msg,nullptr,0,0)>0){
        TranslateMessage(&msg);DispatchMessageW(&msg);
    }
    return int(msg.wParam);
}
} // namespace desk
