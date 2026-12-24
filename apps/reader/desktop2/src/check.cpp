// SPDX-License-Identifier: MIT
#include "app.h"
#include "tiles.h"
#include <shlobj.h>
#include <cstring>

namespace desk {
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
    check(ready && invisible() && d.ready(),"hidden native HWND and three edit controls");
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
    SendMessageW(w,WM_KEYDOWN,VK_F1,0);
    check(popup==Popup::Keys && paintWindow(),"native keyboard shortcuts dialog");
    escape();
    check(popup==Popup::None && paintWindow(),"native Escape dismisses dialog");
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
    check(invisible(),"native test remained invisible without focus or mouse capture");
    SendMessageW(w,WM_CLOSE,0,0);
    check(!IsWindow(w) && !ready,"native WM_CLOSE and WM_DESTROY");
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
