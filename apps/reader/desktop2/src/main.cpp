// SPDX-License-Identifier: MIT
#include "app.h"
#include <commctrl.h>
#include <cstdlib>
#include <string_view>

namespace desk {
bool App::settle(unsigned ms){
    auto deadline=GetTickCount64()+ms;
    do{
        if(relayoutQueued)scheduleRelayout(false,true);
        collectSpeech();collectTranslate();
        collect();paint();
        if(!busy && !reflowing && !relayoutQueued && !searching &&
           urgent.empty() && render.empty() && thumbs.empty() && prefetch.empty())return true;
        worker->wait(20);
    }while(GetTickCount64()<deadline);
    return false;
}
bool App::settleLibrary(unsigned ms){
    auto deadline=GetTickCount64()+ms;
    do{
        collectLibrary();paint();
        if(coverQueue.empty())return true;
        if(libWorker)libWorker->wait(25);
        else break;
    }while(GetTickCount64()<deadline);
    collectLibrary();paint();
    return coverQueue.empty();
}
void App::shot(const fs::path &name){
    tipReady=false;mouse={-1,-1};infoTip.clear();
    paint();d.savePNG(name);
}
int App::selfTest(const fs::path &out,const vector<fs::path> &inputs,bool makeIcon,const fs::path &fixtures,
                  const fs::path &sample,int testPage){
    fs::create_directories(out);
    std::ofstream log(out/"report.txt",std::ios::binary);
    if(!log)return 68;
    int failures=0;
    auto check=[&](bool passed,const string &s){
        log<<(passed?"PASS ":"FAIL ")<<s<<std::endl;
        if(!passed)++failures;
        return passed;
    };
    try{
        if(makeIcon)d.iconFile(out/L"EXReader.ico");
        init(nullptr);
        settings.items.clear();settings.dark=false;settings.sidebar=true;settings.remember=true;
        resize(1336,838,1);
        log<<"EXReader Desktop "<<utf8(desktopVersion)<<", SDK "<<exr_version()
           <<", ABI "<<exr_abi_version()<<std::endl;
        check(std::wstring(desktopVersion)==L"2.0.0" && fromUTF8(exr_version())==L"3.42.0" &&
              std::wstring(desktopVersion)!=fromUTF8(exr_version()),
              "desktop reader 2.0.0 version is distinct from SDK 3.42.0");
        {
            Draw probe;
            for(float scale:{1.f,1.25f,1.5f,2.f}){
                probe.offscreen(UINT(128*scale),UINT(56*scale),scale);
                probe.start(0xffffffffu);
                bool pdf=probe.fileIcon(L"book.PdF",24,28,40,0x20242b);
                bool epub=probe.fileIcon(L"book.EPUB",68,28,40,0x20242b);
                bool small=probe.fileIcon(L"item.epub",100,28,20,0x20242b);
                bool generic=!probe.fileIcon(L"item.unknown",119,28,16,0x20242b);
                check(probe.finish() && pdf && epub && small && generic,
                    "embedded PDF and EPUB icons and fallback at "+std::to_string(int(100*scale))+"%");
                probe.savePNG(out/("icons-"+std::to_string(int(100*scale))+".png"));
            }
            bool allIcons=true;
            std::set<exr_format> seenKinds;
            for(const auto &fmt:formats){
                wstring lower=wstring(L"item")+fmt.ext;
                wstring upper=wstring(L"ITEM")+fmt.ext;
                for(auto &ch:upper)if(ch>=L'a' && ch<=L'z')ch-=32;
                auto mapped=formatOf(upper);
                probe.offscreen(40,40,1);
                probe.start(0xffffffffu);
                bool loaded=probe.fileIcon(lower,20,20,32,0x20242b);
                allIcons=allIcons && probe.finish() && mapped==&fmt && supported(upper) && loaded;
                seenKinds.insert(fmt.kind);
            }
            check(allIcons && std::size(formats)==19 && seenKinds.size()==11 && !supported(L"item.unknown"),
                "all 19 extensions map to 11 SDK formats with embedded icons");
        }
        {
            const wchar_t *iconNames[]={
                L"7z",L"aac",L"avif",L"azw",L"azw3",L"bmp",L"cbz",L"docx",L"epub",L"fb2",
                L"fbz",L"flac",L"gif",L"htm",L"html",L"jpeg",L"jpg",L"kf8",L"m4a",L"m4b",
                L"mobi",L"mp3",L"otc",L"otf",L"pdf",L"png",L"ppt",L"pptx",L"prc",L"rtf",
                L"svg",L"tif",L"tiff",L"ttc",L"ttf",L"txt",L"wav",L"webp",L"xhtml",L"zip"};
            auto assets=applicationRoot()/L"assets";
            auto iconDir=assets/L"file-icons";
            std::error_code ec;
            bool namesOk=true;
            size_t matched=0;
            for(const auto *name:iconNames){
                auto file=iconDir/(wstring(name)+L".ico");
                if(!fs::is_regular_file(file,ec) || fs::file_size(file,ec)<=256)namesOk=false;
                else ++matched;
            }
            size_t icoCount=0;
            if(fs::is_directory(iconDir,ec)){
                for(const auto &entry:fs::directory_iterator(iconDir,ec)){
                    if(entry.is_regular_file(ec) && folded(entry.path().extension().wstring())==L".ico")
                        ++icoCount;
                }
            }
            check(namesOk && icoCount==40 && matched==40 && std::size(iconNames)==40 &&
                  fs::is_regular_file(assets/L"EXReader 阅读指南.pdf",ec) &&
                  fs::is_regular_file(assets/L"EXReader.ico",ec) &&
                  fs::is_regular_file(assets/L"translate-offline.tsv",ec) &&
                  fs::is_regular_file(assets/L"translate-offline-LICENSE.txt",ec) &&
                  fs::is_regular_file(iconDir/L"pdf.ico",ec) &&
                  fs::is_regular_file(iconDir/L"epub.ico",ec),
                  "all 40 packaged file icons and primary PDF/EPUB assets present");
        }
        if(!check(exr_abi_version()==EXR_ABI_VERSION,"compatible SDK"))return 4;
        auto actionPoint=[&](Action a,int arg=0){
            auto it=std::find_if(hits.begin(),hits.end(),[&](auto &h){return h.act==a && h.arg==arg && h.enabled;});
            if(it==hits.end())throw std::runtime_error("missing UI action "+std::to_string(int(a)));
            return Point{it->rect.cx(),it->rect.cy()};
        };
        auto click=[&](Action a,int arg=0){
            auto pt=actionPoint(a,arg);
            press(pt,1);release(pt,1);
        };
        auto imageReady=[&](int page){
            for(const auto &[k,b]:images)if(k.page==page && k.type==Work::Paint && b.bitmap && !b.error)return true;
            return false;
        };
        auto imageNonwhite=[&](int page,Work kind=Work::Paint){
            for(const auto &[k,b]:images)if(k.page==page && k.type==kind && b.bitmap && !b.error && b.nonwhite)return true;
            return false;
        };
        // Drive the real renderer at fixed times. Extra film frames are opt-in.
        const bool capture=std::getenv("EXR_CAPTURE_HOME_MOTION")!=nullptr;
        int filmFrame=0;
        auto checkMotion=[&](bool recent){
            resize(810,520,1);
            motion={};homeAnimations=true;
            u64 tick=1000;
            auto advance=[&](unsigned ms){
                paint(tick);
                for(unsigned i=0;capture && i<ms;i+=20){
                    if(i)paint(tick+i);
                    d.savePNG(out/("motion-"+std::to_string(filmFrame++)+".png"));
                }
                tick+=ms;paint(tick);
            };
            advance(80);
            check(motion.pending && motion.book.value>0 && motion.book.value<1,"home motion opens once");
            d.savePNG(out/(recent?"recent-opening.png":"home-opening.png"));
            advance(560);
            check(!motion.pending && motion.book.value==1,"home motion rests without more frames");
            d.savePNG(out/(recent?"recent-rest.png":"home-rest.png"));
            pointer(actionPoint(recent?Action::Recent:Action::Open));advance(420);
            check(motion.primary.value==1 && !motion.pending,"home motion primary hover completes");
            if(!recent){
                pointer(actionPoint(Action::Guide));advance(60);
                const float hover=motion.cards[0].value;
                check(hover>0 && hover<1 && hit(mouse).act==Action::Guide,"home motion keeps the card hit area");
                pointer({-1,-1});advance(40);
                check(motion.cards[0].value>0 && motion.cards[0].value<hover,"home motion reverses from current hover");
                pointer(actionPoint(Action::Guide));advance(400);
                d.savePNG(out/"home-hover.png");
                pointer(actionPoint(Action::Keys));advance(460);
                pointer(actionPoint(Action::SaveHistory));advance(460);
                pointer({-1,-1});advance(260);
                const float start=motion.marker.value;
                click(Action::HomeLibrary);advance(60);
                check(homeView==HomeView::Library && motion.marker.value>start &&
                      motion.marker.value<actionPoint(Action::HomeLibrary).x,"home motion follows the active tab");
                advance(560);click(Action::HomeOverview);advance(620);
            }
            pointer({-1,-1});advance(360);
            pointer(actionPoint(recent?Action::Recent:Action::Open));paint(tick);
            homeAnimations=false;paint(tick);
            check(!motion.pending && motion.primary.value==1,"home motion stops immediately when disabled");
            pointer({-1,-1});paint();
        };
        resize(810,520,1);shot(out/"01-home-narrow.png");
        checkMotion(false);
        resize(1698,1062,1.5f);shot(out/"01-home-hidpi.png");
        resize(1336,838,1);shot(out/"01-home.png");
        click(Action::Guide);
        if(!check(settle() && doc && doc->total()==6,"Chinese filename and six-page document"))return 5;
        log<<"Guide title "<<utf8(doc->title)<<", fallback faces "<<doc->fontCount<<std::endl;
        check(doc->title==L"EXReader 阅读指南","Chinese metadata");
        check(doc->chapters.size()==6 && doc->chapters[3].page==3,"native outline destinations");
        check(imageReady(0) && images.size()>=4,"page and thumbnails rendered");
        check(texts.contains(0) && texts.at(0).text->plain.find(L"阅读指南")!=wstring::npos,"Chinese text extraction");
        check(texts.at(0).text->links.size()==1 && texts.at(0).text->links[0].page==4,"internal link target");
        shot(out/"02-reader.png");
        if(!texts.at(0).text->links.empty()){
            auto area=texts.at(0).text->links.front().area;
            auto link=screenPoint(0,{area.cx(),area.cy()});
            press(link,1);release(link,1);
            check(settle() && current==4,"follow an internal PDF link");
            key(VK_LEFT,false,false,true);
            check(settle() && current==0,"return to the previous position");
        }
        key(VK_F4,false,false,false);
        beginSearch();
        check(visibleSidebar && !settings.sidebar,"search temporarily shows hidden sidebar");
        endSearch();
        check(!visibleSidebar && !settings.sidebar,"restore hidden sidebar after search");
        key(VK_F4,false,false,false);settle();
        click(Action::PickTab,1);settle();
        click(Action::PickPage,2);settle();
        check(current==2 && imageReady(2),"clickable outline navigation");
        shot(out/"03-outline.png");
        key('F',true,false,false);
        find(L"阅读");settle();
        check(!searching && matches.size()>=5 && activeMatch==0,"Chinese search and first match");
        log<<"Chinese matches "<<matches.size()<<std::endl;
        auto target=std::find_if(matches.begin(),matches.end(),[](auto &m){return m.page==2;});
        if(target!=matches.end())goMatch(int(target-matches.begin()));
        settle();
        check(current==2,"search jumps to result");
        shot(out/"04-search.png");
        int before=activeMatch;
        key(VK_F3,false,false,false);
        check(activeMatch!=before,"find next");
        key(VK_F3,false,true,false);settle();
        check(activeMatch==before,"find previous");
        find(L"a NEW page");settle();
        check(matches.size()==1 && current==2,"case-insensitive phrase search");
        {
            const wstring shy(1,wchar_t(0xad));
            PageText page;page.plain=L"x re"+shy+L"ader Reader";
            auto same=[&](const wstring &needle){
                auto found=page.find(3,needle,10);
                return found.size()==2 && found[0].page==3 && found[0].start==2 && found[0].end==9 &&
                       found[1].start==10 && found[1].end==16;
            };
            check(same(L"reader") && same(shy+L"rea"+shy+L"der"+shy),
                  "soft hyphens ignored in page text and query with original offsets");
            check(page.find(3,shy+L" "+shy,10).empty(),"query of only soft hyphens and blanks matches nothing");
        }
        key(VK_ESCAPE,false,false,false);settle();
        key('B',true,false,false);
        check(record.marks.contains(2),"page bookmark");
        auto txt=texts.at(2).text;
        auto pos=txt->plain.find(L"阅读让我们看见不同的风景");
        int a=-1,b=-1;
        if(pos!=wstring::npos){
            for(int i=0;i<int(txt->glyphs.size());++i){
                if(size_t(txt->glyphs[i].start)==pos)a=i;
                if(size_t(txt->glyphs[i].end)==pos+wstring(L"阅读让我们看见不同的风景").size())b=i;
            }
        }
        if(check(a>=0 && b>a,"Chinese selection endpoints")){
            auto point=[&](int index){
                auto g=txt->glyphs[index].area;
                return screenPoint(2,{g.cx(),g.cy()});
            };
            auto p=point(a),q=point(b);
            press(p,1);pointer(q);release(q,1);
            auto selected=copiedText();
            check(selected==L"阅读让我们看见不同的风景","drag selection and clipboard text");
            log<<"Selected "<<utf8(selected)<<std::endl;
        }
        shot(out/"05-selection.png");
        clearSelection();
        key(VK_RIGHT,false,false,false);settle();
        check(current==3 && doc->pages[3].width>doc->pages[3].height && imageReady(3),"mixed portrait and landscape pages");
        shot(out/"06-landscape.png");
        key('R',true,false,false);settle();
        check(record.rotation==1 && pages[current].h>pages[current].w,"clockwise rotation");
        auto xy=screenPoint(3,{57,43});
        auto uv=paperPoint(3,xy);
        check(fabsf(uv.x-57)<.01f && fabsf(uv.y-43)<.01f,"inverse viewport after rotation");
        shot(out/"07-rotation.png");
        for(int i=0;i<3;++i)rotate();
        jump(2);key('2',true,false,false);settle();
        check(record.zoom==Zoom::Width && pages[2].w>viewport.width()-.2f*viewport.width(),"fit width");
        shot(out/"08-fit-width.png");
        zoom(Zoom::Free,3,center());settle();
        size_t tileCount=0;
        for(const auto &[k,img]:images)if(k.page==2 && k.width>1950 && img.bitmap)++tileCount;
        check(tileCount>=2,"viewport tiles at 300% zoom");
        shot(out/"09-tiles.png");
        key('1',true,false,false);jump(4);chooseTab(Tab::Marks);toggleTheme();settle();
        shot(out/"10-bookmarks-dark.png");
        auto expected=offsetY;
        closeBook();settle();
        check(settings.items.size()==1 && settings.items.front().page==4,"recent file position");
        // Keep build paths out of screenshot evidence. Restore the saved record below.
        if(!settings.items.empty())settings.items.front().path=fs::path(L"示例文档")/guide.filename();
        shot(out/"11-recent.png");
        checkMotion(true);
        resize(1336,838,1);
        settings.items.clear();settings.load();
        check(settings.items.size()==1 && settings.items.front().marks.contains(2),"saved bookmarks reload");
        open(guide);settle();
        check(doc && current==4 && std::abs(offsetY-expected)<1.1,"restored reading position");
        if(settings.dark)toggleTheme();
        resize(1698,1062,1.5f);settle();
        shot(out/"12-high-dpi.png");
        resize(810,520,1);settle();
        shot(out/"13-narrow.png");
        doAction(Action::More);paint();
        bool moreTools=true;
        for(Action wanted:{Action::NotePanel,Action::SpeechOpen,Action::TranslateOpen,
                           Action::EnhanceOpen,Action::StatsOpen,Action::SyncOpen}){
            if(std::none_of(hits.begin(),hits.end(),[&](const Hit &h){
                   return h.act==wanted && h.enabled;
               }))moreTools=false;
        }
        check(popup==Popup::More && moreTools,
              "narrow toolbar overflow exposes new reader tools in More menu");
        check(!hits.empty() && std::all_of(hits.begin(),hits.end(),[&](const Hit &item){
            return item.rect.height()>=ui::target && item.rect.l>=0 && item.rect.r<=W &&
                   item.rect.t>=0 && item.rect.b<=H;
        }),"short window keeps More menu rows at least 32 DIP and inside the window");
        shot(out/"14-more-narrow.png");
        doAction(Action::Cancel);
        doAction(Action::Keys);paint();
        check(popup==Popup::Keys && popupRect.l>=0 && popupRect.t>=0 &&
              popupRect.r<=W+.5f && popupRect.b<=H+.5f,
              "shortcut reference fits narrow window and stays discoverable");
        shot(out/"14-keys.png");doAction(Action::Cancel);
        doAction(Action::About);paint();
        check(popup==Popup::About && popupRect.l>=0 && popupRect.t>=0 &&
              popupRect.r<=W+.5f && popupRect.b<=H+.5f,
              "about panel fits narrow window with reader and SDK versions");
        shot(out/"15-about.png");doAction(Action::Cancel);
        bool spacing=true;
        for(int width:{770,809,810,861,862,899,900,990,1012,1070,1120,1190,1200,1250,1336}){
            resize(width,640,1);paint();
            bool rotate=false,search=false,widthFit=false,pageFit=false;
            for(size_t i=0;i<hits.size();++i){
                auto &item=hits[i];
                if(item.rect.t>=56)continue;
                if(item.act==Action::Rotate)rotate=true;
                if(item.act==Action::Search)search=true;
                if(item.act==Action::FitWidth)widthFit=true;
                if(item.act==Action::FitPage)pageFit=true;
                if(item.rect.l<0 || item.rect.r>W)spacing=false;
                for(size_t j=i+1;j<hits.size();++j)
                    if(hits[j].rect.t<56 && item.rect.intersects(hits[j].rect))spacing=false;
            }
            spacing=spacing && rotate && search && (width<862 || (widthFit && pageFit));
        }
        check(spacing,"no toolbar hit-box overlap across ten widths");
        resize(1336,838,1);settle();
        check(!busy && doc && !doc->pages.empty(),"resizes and shortcuts");
        open(out/L"不存在的文件.pdf");settle();
        check(doc && doc->total()==6 && !lastError.empty(),"failed open retains existing book");
        {
            auto badDir=out/L"malformed";
            fs::create_directories(badDir);
            auto writeBad=[&](const wchar_t *name,const char *bytes,size_t n){
                auto p=badDir/name;
                std::ofstream f(p,std::ios::binary|std::ios::trunc);
                f.write(bytes,std::streamsize(n));
                return p;
            };
            const char junk[]="not a valid document";
            auto checkRetains=[&](const fs::path &p,const string &label){
                open(p);
                check(settle() && failedCode==EXR_FORMAT && doc && doc->path==guide && doc->total()==6 && !lastError.empty(),
                      label);
            };
            checkRetains(writeBad(L"bad.pdf",junk,sizeof(junk)-1),"malformed PDF retains open PDF");
            checkRetains(writeBad(L"bad.fbz",junk,sizeof(junk)-1),"malformed FBZ retains open PDF");
            checkRetains(writeBad(L"bad.docx",junk,sizeof(junk)-1),"malformed DOCX retains open PDF");
            checkRetains(writeBad(L"empty.txt","",0),"empty TXT retains open PDF");
            if(!fixtures.empty() && fs::exists(fixtures/"comic.cbz")){
                auto nonFb2Zip=badDir/L"not-fb2.zip";
                fs::copy_file(fixtures/"comic.cbz",nonFb2Zip,fs::copy_options::overwrite_existing);
                checkRetains(nonFb2Zip,"non-FB2 ZIP retains open PDF");
            }
        }
        closeBook();
        doAction(Action::SaveHistory);doAction(Action::Confirm);
        settings.load();
        check(!settings.remember && settings.items.empty(),"disable history and clear saved bookmarks");
        doAction(Action::SaveHistory);
        check(settings.remember,"enable local history again");
        settings.items.clear();
        {
            App native(out/L"window-state");
            native.quietNative=true;
            native.checkNative(fixtures,check);
        }
        settings.remember=false;
        checkLibrary(out,fixtures,check);
        checkFlow(out,fixtures,log,check);
        {
            App nativeFlow(out/L"native-flow-state");
            nativeFlow.quietNative=true;
            nativeFlow.checkNativeFlow(out,check);
        }
        checkNotes(out,fixtures,log,check);
        {
            App nativeNotes(out/L"native-notes-state");
            nativeNotes.quietNative=true;
            nativeNotes.checkNativeNotes(out,check);
        }
        checkComic(out,fixtures,log,check);
        checkStats(out,fixtures,log,check);
        {
            App nativeStats(out/L"native-stats-state");
            nativeStats.quietNative=true;
            nativeStats.checkNativeStats(out,check);
        }
        opds::check(out,fixtures,check);
        {
            App source(out/L"opds-ui-state",true);
            source.checkOpds(out,fixtures,check);
            App nativeSource(out/L"opds-native-state");
            nativeSource.quietNative=true;
            nativeSource.checkOpds(out,fixtures,check);
        }
        checkSync(out,fixtures,log,check);
        {
            App nativeSync(out/L"native-sync-state");
            nativeSync.quietNative=true;
            nativeSync.checkNativeSync(out,check);
        }
        checkMedia(out,fixtures,log,check);
        {
            App nativeMedia(out/L"native-media-state");
            nativeMedia.quietNative=true;
            nativeMedia.checkNativeMedia(out,check);
        }
        if(!fixtures.empty() || !sample.empty())checkTiles(out,fixtures,sample,testPage,log,check);
        unsigned index=0;
        vector<Record> examples;
        for(const auto &file:inputs){
            ++index;
            string name="test-"+std::to_string(index);
            log<<"Checking "<<utf8(file.filename().wstring())<<std::endl;
            open(file);
            if(!check(settle(50000),"input tasks completed"))break;
            if(popup==Popup::Password){
                check(failedCode==EXR_PASSWORD && !busy && !doc,"password prompt");
                shot(out/(name+"-password.png"));
                doAction(Action::Cancel);
                continue;
            }
            if(!check(bool(doc),"document open")){log<<"open status "<<failedCode<<std::endl;continue;}
            log<<"pages "<<doc->total()<<" chapters "<<doc->chapters.size()<<" bytes "<<doc->bytes<<std::endl;
            check(imageReady(current),"first page displayed");
            check(imageNonwhite(current),"first page has visible content");
            if(doc->total()>100)check(imageNonwhite(0,Work::Thumb),"long document cover thumbnail rendered");
            if(supported(file))examples.push_back(record);
            shot(out/(name+"-first.png"));
            jump(doc->total()-1);settle(30000);
            check(current==doc->total()-1 && imageReady(current),"last page displayed");
            check(imageNonwhite(current),"last page has visible content");
            shot(out/(name+"-last.png"));
            if(doc->total()>2){
                jump(doc->total()/2);settle(30000);check(imageReady(current),"middle page displayed");
                check(imageNonwhite(current),"middle page has visible content");
                shot(out/(name+"-middle.png"));
            }
            if(!doc->chapters.empty()){
                chooseTab(Tab::Outline);settle();shot(out/(name+"-outline.png"));
            }
            auto it=texts.find(current);
            wstring word;
            if(it!=texts.end() && it->second.text){
                auto text=it->second.text->plain;
                auto sample=oneLine(text,90);
                for(size_t j=0;j+3<sample.size();++j){
                    auto c=sample[j];
                    if((c>=0x4e00 && c<0x9fff) || (iswalpha(c)&&iswalpha(sample[j+1]))){
                        word=sample.substr(j,3);break;
                    }
                }
            }
            if(!word.empty()){
                if(!isFixed(doc->kind)){
                    selectAll();
                    check(copiedText().find(word)!=wstring::npos,"flow selection matches displayed text");
                    clearSelection();
                }
                beginSearch();find(word);
                bool done=settle(70000);
                check(done && !matches.empty(),"searchable text in additional document");
                if(folded(file.extension().wstring())==L".epub")
                    check(!matchSkipped,"all EPUB pages searched");
                log<<"query "<<utf8(word)<<", hits "<<matches.size()<<", skipped "<<matchSkipped<<std::endl;
                shot(out/(name+"-search.png"));endSearch();
            }
            closeBook();
        }
        if(!examples.empty()){
            settings.items=examples;settings.remember=true;
            resize(1220,760,1);settle();shot(out/"recent-formats.png");
            toggleTheme();resize(1525,950,1.25f);settle();shot(out/"recent-formats-dark.png");
        }
        log<<"Failures "<<failures<<std::endl;
        return failures?1:0;
    }catch(const std::exception &e){
        log<<"FAIL "<<e.what()<<std::endl;return 64;
    }catch(...){log<<"FAIL unexpected exception"<<std::endl;return 65;}
}
} // namespace desk

int WINAPI wWinMain(HINSTANCE instance,HINSTANCE,wchar_t*,int){
    using namespace desk;
    SetErrorMode(SEM_FAILCRITICALERRORS|SEM_NOGPFAULTERRORBOX|SEM_NOOPENFILEERRORBOX);
    SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    if(FAILED(CoInitializeEx(nullptr,COINIT_APARTMENTTHREADED)))return 60;
    INITCOMMONCONTROLSEX controls{sizeof(controls),ICC_STANDARD_CLASSES};
    InitCommonControlsEx(&controls);
    int result=61;
    try{
        int count=0;
        auto args=CommandLineToArgvW(GetCommandLineW(),&count);
        bool test=count>=2 && std::wstring_view(args[1])==L"--self-test";
        bool icon=false;
        fs::path out=applicationRoot()/L"dev"/L"check",fixtures,sample;
        int testPage=-1;
        vector<fs::path> files;
        for(int i=test?2:1;i<count;++i){
            if(test && std::wstring_view(args[i])==L"--output" && i+1<count)out=fs::absolute(args[++i]);
            else if(test && std::wstring_view(args[i])==L"--fixtures" && i+1<count)fixtures=fs::absolute(args[++i]).lexically_normal();
            else if(test && std::wstring_view(args[i])==L"--tile-check"){
                if(i+2>=count)throw std::invalid_argument("--tile-check expects a page number and a PDF");
                wchar_t *tail=nullptr;
                long number=wcstol(args[++i],&tail,10);
                if(number<1 || number>200000 || *tail)throw std::invalid_argument("invalid PDF page number");
                testPage=int(number)-1;
                sample=fs::absolute(args[++i]).lexically_normal();
            }
            else if(test && std::wstring_view(args[i])==L"--icon")icon=true;
            else files.emplace_back(args[i]);
        }
        if(args)LocalFree(args);
        App app(test?out/L"state":applicationRoot()/L"data",test);
        result=test?app.selfTest(out,files,icon,fixtures,sample,testPage):app.run(instance,files.empty()?fs::path{}:files.front());
    }catch(...){result=62;}
    CoUninitialize();
    return result;
}
