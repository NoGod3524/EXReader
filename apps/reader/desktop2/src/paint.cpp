// SPDX-License-Identifier: MIT
#include "app.h"
namespace desk {
namespace {
constexpr Color white=0xffffff;
wstring fraction(int n,int total){return to_wstring(n)+L" / "+to_wstring(total);}
wstring percentage(float value){return to_wstring(int(value*100+.5f))+L"%";}
bool hasIndex(int n,size_t size){return n>=0 && size_t(n)<size;}
Color blend(Color a,Color b,float t){
    auto channel=[&](int shift){
        return Color(std::lerp(float((a>>shift)&255),float((b>>shift)&255),t)+.5f)<<shift;
    };
    return channel(16)|channel(8)|channel(0);
}
}
float App::HomeMotion::step(Track &track,float target,unsigned ms){
    // Retarget from the last visible frame, including quick pointer reversals.
    if(!animate || !ms)track={target,target,target,now};
    else if(track.to!=target)track={track.value,track.value,target,now};
    if(track.value==target || now-track.start>=ms)return track.value=target;
    pending=true;
    const float remaining=1-float(now-track.start)/ms;
    return track.value=std::lerp(target,track.from,remaining*remaining*remaining);
}
Hit App::hit(Point p)const{
    if(busy)return {};
    for(auto it=hits.rbegin();it!=hits.rend();++it)if(it->rect.has(p))return *it;
    return {};
}
bool App::highlight(Rect r)const{return r.has(mouse) && !busy && drag==Drag::None;}
void App::addHit(Rect r,Action act,const wstring &tip,int arg,bool enable){
    hits.push_back({r,act,tip,arg,enable});
}
void App::dimBackground(){
    d.fill(box(0,0,W,H),0x111822,0,settings.dark?.62f:.34f);
}
void App::panelSurface(Rect r,bool dialog){
    const float radius=ui::overlayRadius;
    d.shadow(r,radius,dialog?2.f:1.6f);
    d.fill(r,colors.popup,radius);
    d.border(r,colors.border,radius);
}
void App::fieldSurface(Rect r,bool focused,bool error){
    const auto &c=colors;
    d.fill(r,c.panel,ui::controlRadius);
    d.border(r.pad(.5f,.5f),error?c.danger:highlight(r)?c.muted:c.outline,ui::controlRadius);
    float line=error || focused?ui::focusStroke:1;
    d.fill(box(r.l+2,r.b-line,r.width()-4,line),error?c.danger:focused?c.accent:c.muted,1);
}
void App::control(Rect r,Icon icon,Action a,const wstring &tip,bool selected,bool enable,int arg,float iconSize){
    const auto &c=colors;
    if(enable){
        if(primaryDown(r) && down.act==a)d.fill(r,c.pressed,ui::controlRadius);
        else if(selected)d.fill(r,c.focus,ui::controlRadius);
        else if(highlight(r))d.fill(r,c.hover,ui::controlRadius);
    }
    d.symbol(icon,r.cx(),r.cy(),iconSize,enable?(selected?c.accent:c.ink):c.rail);
    addHit(r,a,tip,arg,enable);
}
void App::action(Rect r,const wstring &s,Icon icon,Action a,bool primary,int arg){
    const auto &c=colors;
    const auto fg=primary?c.onBrand:c.ink;
    const bool pressed=primaryDown(r) && down.act==a,over=highlight(r);
    Color fill=c.button(pressed,over,primary);
    if(!doc && primary && (a==Action::Open || a==Action::Recent)){
        float t=motion.step(motion.primary,over?1.f:0.f,ui::hoverMs);
        if(!pressed)fill=blend(c.brand,c.brandHover,t);
    }
    d.fill(r,fill,ui::controlRadius);
    if(!primary)d.border(r.pad(.5f,.5f),c.outline,ui::controlRadius);
    float lead=icon==Icon::None?0:ui::xl;
    float width=min(d.measure(s,ui::body,ui::strong),r.width()-lead-ui::sm);
    float left=r.cx()-(width+lead)/2;
    if(icon!=Icon::None)d.symbol(icon,left+8,r.cy(),18,fg);
    d.text(s,box(left+lead,r.t,width+3,r.height()),ui::body,fg,ui::strong);
    addHit(r,a,{},arg);
}
void App::menuRow(Rect r,Icon icon,const wstring &s,const wstring &hint,Action a,int arg,bool enable){
    const auto &c=colors;
    if(enable && highlight(r))d.fill(r,primaryDown(r)?c.pressed:c.hover,ui::controlRadius);
    const auto fg=enable?c.ink:c.muted;
    d.symbol(icon,r.l+20,r.cy(),17,enable && icon==Icon::Check?c.accent:fg);
    // Keep shortcut and label in disjoint clipped columns, including scaled displays.
    float shortcutLeft=r.r-12-std::ceil(d.measure(hint,ui::caption,ui::regular))-3;
    float labelRight=hint.empty()?r.r-14:shortcutLeft-12;
    d.text(s,{r.l+39,r.t,labelRight,r.b},r.height()>=32?ui::body:13,fg);
    d.text(hint,{shortcutLeft,r.t,r.r-12,r.b},ui::caption,c.muted,ui::regular,Align::Right);
    addHit(r,a,{},arg,enable);
}
void App::home(){
    if(homeView!=HomeView::Overview){
        motion.book=motion.primary={};
        for(auto &card:motion.cards)card={};
        if(homeView==HomeView::Library)libraryView();
        else statsHomeView();
        return;
    }
    const auto &c=colors;
    homeHeader();
    const bool recent=!settings.items.empty() && settings.remember;
    const bool compact=W<920 || H<620;
    const float width=min(ui::contentMax,W-2*(compact?ui::xl:ui::xxl)),left=(W-width)/2;
    const float y=ui::header, bottom=H-ui::footer;
    const float bandH=clamp((H-y-ui::footer)*(recent?.38f:.48f),196.f,recent?260.f:328.f);
    const float mid=y+bandH/2, textW=width*.55f, right=left+width;
    d.fill(box(0,y,W,bottom-y),c.panel);
    d.fill(box(0,y,W,bandH),c.side);
    d.fill(box(0,y+bandH-1,W,1),c.border);
    const float artW=min(width*.41f,bandH*1.40f),artH=artW*230/400;
    const float open=motion.step(motion.book,1,ui::bookMs);
    d.art(box(right-artW,mid-artH/2,artW,artH),settings.dark,open);
    if(recent){
        const auto &r=settings.items.front();
        d.symbol(Icon::Clock,left+9,mid-71,16,c.accent);
        d.text(L"上次阅读",box(left+24,mid-83,145,24),ui::body,c.accent,ui::strong);
        d.text(shortTitle(r.path),box(left,mid-55,textW,40),compact?24:ui::title,c.ink,ui::strong);
        d.text(L"第 "+to_wstring(r.page+1)+L" 页  /  共 "+to_wstring(r.pages)+L" 页      "+sizeString(r.size),
               box(left,mid-11,textW,24),ui::body,c.muted);
        const float track=min(textW,320.f);
        d.fill(box(left,mid+21,track,4),c.border,2);
        if(r.pages>0)d.fill(box(left,mid+21,track*clamp((r.page+1.f)/r.pages,0.f,1.f)*open,4),c.accent,2);
        action(box(left,mid+43,132,40),L"继续阅读",Icon::Book,Action::Recent,true,0);
        action(box(left+144,mid+43,120,40),L"打开文件",Icon::Open,Action::Open);
    }else{
        d.text(L"打开文档，开始阅读",box(left,mid-76,textW,48),compact?24:ui::title,c.ink,ui::strong);
        d.text(L"支持 PDF、电子书、漫画和 Office 文档",box(left,mid-22,textW,28),ui::body,c.muted);
        action(box(left,mid+30,136,40),L"选择文件",Icon::Open,Action::Open,true);
        d.text(L"Ctrl + O",box(left+152,mid+30,90,40),ui::caption,c.muted);
    }
    const float labelY=y+bandH+(compact?ui::lg:ui::xxl);
    d.text(recent?L"最近阅读":L"快速上手",box(left,labelY,200,32),ui::subtitle,c.ink,ui::strong);
    if(recent){
        Rect clear=box(right-94,labelY,94,32);
        if(highlight(clear))d.fill(clear,c.hover,ui::controlRadius);
        d.text(L"清空记录",clear.pad(8,0),ui::body,highlight(clear)?c.danger:c.muted,ui::regular,Align::Right);
        addHit(clear,Action::Clear,L"清空阅读记录与本地书签");
    }
    homeBody={left,labelY+48,right,bottom};
    if(recent){
        homeHeight=62.f*settings.items.size();
        homeY=clamp(homeY,0.,max(0.,double(homeHeight-homeBody.height())));
        d.clip(homeBody);
        for(size_t i=0;i<settings.items.size();++i){
            Rect row=box(homeBody.l,homeBody.t+float(i*62-homeY),width,61);
            if(!row.intersects(homeBody))continue;
            auto &r=settings.items[i];
            Rect clickable{row.l,max(row.t,homeBody.t),row.r,min(row.b,homeBody.b)};
            addHit(clickable,Action::Recent,r.path.wstring(),int(i));
            if(highlight(clickable))d.fill(row,primaryDown(clickable)?c.pressed:c.hover,ui::controlRadius);
            else d.fill(box(row.l+6,row.b,width-12,1),c.border);
            d.fileIcon(r.path,row.l+27.5f,row.cy(),40,c.accent);
            d.text(shortTitle(r.path),{row.l+57,row.t+7,row.r-295,row.t+32},14,c.ink,600);
            d.text(oneLine(r.path.parent_path().wstring()),{row.l+57,row.t+32,row.r-295,row.t+52},ui::caption,c.muted);
            d.text(sizeString(r.size),box(row.r-276,row.t,77,61),12,c.muted);
            d.text(fraction(r.page+1,r.pages)+L" 页",box(row.r-177,row.t,105,61),13,c.muted,500);
            if(!r.marks.empty())d.symbol(Icon::Marked,row.r-64,row.cy(),15,c.accent);
            if(highlight(clickable) && row.cy()-16>=homeBody.t && row.cy()+16<=homeBody.b)
                control(box(row.r-44,row.cy()-16,ui::target,ui::target),Icon::Close,Action::Remove,L"移除阅读记录",false,true,int(i),17);
        }
        d.releaseClip();
        scrollBar(2,{homeBody.r+7,homeBody.t,homeBody.r+18,homeBody.b},homeY,homeHeight,homeBody.height());
    }else{
        const float gap=compact?ui::md:ui::lg,cardWidth=(width-gap*2)/3;
        const Icon icons[]={Icon::Book,Icon::Keyboard,Icon::Settings};
        const wstring titles[]={L"阅读指南",L"常用快捷键",L"阅读记录"};
        const wstring sub[]={L"试读 6 页示例文档",L"翻页、搜索与缩放",settings.remember?L"在本机保存进度与书签":L"已暂停保存阅读进度"};
        for(int i=0;i<3;++i){
            Rect r=box(left+i*(cardWidth+gap),homeBody.t,cardWidth,compact?100.f:124.f);
            const float t=motion.step(motion.cards[i],highlight(r)?1.f:0.f,ui::hoverMs);
            d.fill(r,primaryDown(r)?c.pressed:blend(c.panel,c.hover,t),ui::overlayRadius);
            d.border(r,blend(c.border,c.accent,t),ui::overlayRadius);
            d.symbol(icons[i],r.l+26,r.t+24,20,c.accent);
            const float shift=motion.animate?ui::xs*t:0;
            d.symbol(Icon::Next,r.r-24+shift,r.t+24,14,blend(c.muted,c.accent,t));
            d.text(titles[i],box(r.l+16,r.b-56,cardWidth-32,22),ui::body,c.ink,ui::strong);
            d.text(sub[i],box(r.l+16,r.b-32,cardWidth-32,20),ui::caption,c.muted);
            addHit(r,i==0?Action::Guide:i==1?Action::Keys:Action::SaveHistory,i==2?L"切换是否保留阅读记录":L"");
        }
    }
    d.fill(box(0,bottom,W,ui::footer),c.side);
    d.fill(box(0,bottom,W,1),c.border);
    d.dot(28,bottom+16,3.5f,c.success);
    d.text(L"本地阅读",box(40,bottom,120,ui::footer),ui::caption,c.muted);
    d.text(L"桌面阅读器 "+wstring(desktopVersion)+L"  ·  SDK "+fromUTF8(exr_version()),
           box(W-344,bottom,320,ui::footer),ui::caption,c.muted,ui::regular,Align::Right);
}

void App::toolbar(){
    if(focusView()){toolbarFocus();return;}
    if(flowDoc()){toolbarFlow();return;}
    auto &c=colors;
    d.fill(box(0,0,W,ui::toolbar),c.panel);d.fill(box(0,ui::toolbar-1,W,1),c.border);
    auto button=[&](float x,Icon icon,Action a,const wstring &tip,bool selected=false,bool enabled=true){
        control(box(x,10,36,36),icon,a,tip,selected,enabled);
    };
    auto divider=[&](float x){d.fill(box(x,17,1,22),c.border);};
    Rect brand=box(14,13,30,30);d.logo(brand);addHit(brand.pad(-3,-3),Action::Home,L"返回首页  Ctrl + W");
    button(54,Icon::Sidebar,Action::Sidebar,L"切换侧栏  F4",visibleSidebar);
    button(94,Icon::Open,Action::Open,L"打开文件  Ctrl + O");
    bool fitButtons=W>=862,themeButton=W>=900,notesButton=W>=940,speechButton=W>=980,comicButton=W>=1020,
         translateButton=W>=1060,cropButton=W>=1240,statsButton=W>=1140,syncButton=W>=1200;
    bool enhanceButton=fixedDoc() && W>=1190;
    // Narrow windows give the hand button's place to the reading view, More still has both.
    bool handButton=W>=800,viewLabel=W>=1290;
    float right=54.f+(viewLabel?87.f:39.f);
    if(comicButton)right+=39;
    if(cropButton)right+=39;
    right+=78; // search + bookmark
    if(notesButton)right+=39;
    if(statsButton)right+=39;
    if(syncButton)right+=39;
    if(speechButton)right+=39;
    if(translateButton)right+=39;
    if(enhanceButton)right+=39;
    if(handButton)right+=39;
    right+=40; // fullscreen
    if(themeButton)right+=40;
    float centerW=fitButtons?469:395;
    float start=clamp((W-centerW)*.5f,137.f,max(137.f,W-right-centerW-17));
    if(start>267){
        divider(140);
        auto title=shortTitle(doc->path);
        d.text(title,box(154,7,start-171,42),13,c.ink,600);
        addHit(box(150,7,start-165,42),Action::Properties,doc->path.filename().wstring());
    }
    d.fill(box(start,10,184,36),c.side,ui::controlRadius);
    float x=start;
    bool rtl=isRTL();
    button(x,Icon::Prev,Action::Prev,rtl?L"下一页  ←":L"上一页  ←",false,
           rtl?(fixedPaged()?activeSpread()+1<int(spreads.size()):current+1<doc->total()):(fixedPaged()?activeSpread()>0:current>0));x+=36;
    button(x,Icon::Next,Action::Next,rtl?L"上一页  →":L"下一页  →",false,
           rtl?(fixedPaged()?activeSpread()>0:current>0):(fixedPaged()?activeSpread()+1<int(spreads.size()):current+1<doc->total()));x+=42;
    pageEdit=box(x,12,48,32);
    fieldSurface(pageEdit,editSelection==0);
    if(testing || editSelection!=0)d.text(to_wstring(current+1),pageEdit,ui::body,c.ink,ui::strong,Align::Center);
    addHit(pageEdit,Action::Page,L"跳转页码  Ctrl + G");x+=53;
    d.text(L"/  "+to_wstring(doc->total()),box(x,10,56,36),13,c.muted);x+=53;
    divider(x);x+=9;
    button(x,Icon::Minus,Action::ZoomOut,L"缩小  Ctrl + −",false,actualRatio()>.1001f);x+=37;
    Rect value=box(x,12,77,32);
    if(highlight(value) || popup==Popup::Zoom)d.fill(value,c.hover, ui::controlRadius);
    d.text(percentage(actualRatio()),{value.l+1,value.t,value.r-18,value.b},13,c.ink,600,Align::Center);
    d.symbol(Icon::Down,value.r-12,value.cy(),13,c.muted);
    addHit(value,Action::ZoomList,L"缩放比例");x+=77;
    button(x,Icon::Plus,Action::ZoomIn,L"放大  Ctrl + +",false,actualRatio()<7.999f);x+=44;
    divider(x);x+=8;
    if(fitButtons){
        button(x,Icon::Fit,Action::FitPage,L"适合页面  Ctrl + 1",record.zoom==Zoom::Page);x+=37;
        button(x,Icon::Width,Action::FitWidth,L"适合宽度  Ctrl + 2",record.zoom==Zoom::Width);x+=37;
    }
    button(x,Icon::Rotate,Action::Rotate,L"顺时针旋转  Ctrl + R");
    x=W-right;
    viewButton(viewLabel?box(x,12,82,32):box(x,10,36,36),viewLabel);x+=viewLabel?87.f:39.f;
    if(comicButton){
        Icon modeIcon=comic.mode==PageMode::Dual?Icon::DualPage:comic.mode==PageMode::Single?Icon::SinglePage:
                      comic.mode==PageMode::Webtoon?Icon::Webtoon:Icon::ScrollMode;
        button(x,modeIcon,Action::ComicMenuOpen,L"阅读版式与裁边  Ctrl + Shift + M",popup==Popup::ComicMenu || comic.mode!=PageMode::Continuous);
        x+=39;
    }
    if(cropButton){
        button(x,Icon::Crop,Action::ComicAutoCrop,comic.autoCrop?L"关闭自动裁边  C":L"开启自动裁边  C",comic.effectiveCrop());
        x+=39;
    }
    button(x,Icon::Search,Action::Search,L"搜索全文  Ctrl + F",tab==Tab::Search);x+=39;
    bool marked=record.marks.contains(current);
    button(x,marked?Icon::Marked:Icon::Bookmark,Action::Bookmark,marked?L"移除书签  Ctrl + B":L"添加书签  Ctrl + B",marked);x+=39;
    if(notesButton){button(x,Icon::Note,Action::NotePanel,L"批注与笔记  Ctrl + Shift + N",tab==Tab::Notes);x+=39;}
    if(statsButton){button(x,Icon::Stats,Action::StatsOpen,L"阅读统计  Ctrl + Shift + S",popup==Popup::Stats);x+=39;}
    if(syncButton){button(x,Icon::Sync,Action::SyncOpen,L"WebDAV / NAS 同步  Ctrl + Shift + Y",popup==Popup::Sync || popup==Popup::SyncDisconnect);x+=39;}
    if(speechButton){
        bool active=speechPhase==SpeechPhase::Speaking || speechPhase==SpeechPhase::Paused;
        button(x,Icon::Speaker,Action::SpeechOpen,L"朗读  Ctrl+Shift+R",popup==Popup::Speech || active);x+=39;
    }
    if(translateButton){
        button(x,Icon::Translate,Action::TranslateOpen,L"选区与整页翻译  Ctrl+Shift+T",popup==Popup::Translate || popup==Popup::TranslateConfirm);x+=39;
    }
    if(enhanceButton){
        button(x,Icon::Enhance,Action::EnhanceOpen,L"扫描与漫画增强  Ctrl+Shift+E",
               popup==Popup::Enhance || (enhanceStore.settings.enabled && !enhanceShowOriginal));x+=39;
    }
    if(handButton){button(x,panMode?Icon::Select:Icon::Hand,Action::Hand,panMode?L"切换文字选择":L"拖动阅读",panMode);x+=39;}
    button(x,fullscreen?Icon::ExitFull:Icon::Full,Action::Fullscreen,L"切换全屏  F11",fullscreen);x+=40;
    if(themeButton){button(x,settings.dark?Icon::Sun:Icon::Moon,Action::SwitchTheme,settings.dark?L"浅色外观":L"深色外观");x+=40;}
    divider(x+1);
    button(W-48,Icon::More,Action::More,L"更多选项",popup==Popup::More);
}
void App::footer(){
    auto &c=colors;float y=H-ui::footer;
    if(focusView()){
        d.fill(box(0,H-4,W,4),c.border);
        d.fill(box(0,H-4,W*float((flowLast()+1.)/doc->total()),4),c.brand);
        return;
    }
    d.fill(box(0,y,W,ui::footer),c.side);d.fill(box(0,y,W,1),c.border);
    auto &p=doc->pages[current];
    bool hasLabel=!p.label.empty() && p.label!=to_wstring(current+1);
    wstring counter=fraction(current+1,doc->total());
    wstring numbered=hasLabel ? counter+L"  ·  页标 "+p.label : L"第 "+to_wstring(current+1)+L" 页  /  "+to_wstring(doc->total());
    float x=15;
    d.fileIcon(doc->path,x+9,y+15,20,c.muted);x+=24;
    d.text(doc->path.filename().wstring(),box(x,y+1,W*.49f-60,29),ui::caption,c.muted,500);
    x=W-18;
    float limit=W*.5f+(jumps.empty()?8.f:58.f)+(doc->locked?22.f:0.f);
    auto right=[&](const wstring &s){
        float width=d.measure(s,ui::caption,500)+2;
        if(x-width<limit)return;
        x-=width;
        d.text(s,box(x,y+1,width,29),ui::caption,c.muted,500);x-=20;
    };
    bool shortCounter=d.measure(numbered,ui::caption,500)>x-limit-98;
    right(shortCounter?counter:numbered);
    if(shortCounter && hasLabel)addHit({x+20,y,W-14,H},Action::None,numbered);
    right(sizeString(doc->bytes));
    if(W>905 && !flowDoc())right(to_wstring(int(p.w(record.rotation)+.5f))+L" × "+to_wstring(int(p.h(record.rotation)+.5f))+L" pt");
    if(fixedDoc() && (comic.mode!=PageMode::Continuous || comic.dir==ReadDir::RTL || comic.autoCrop)){
        wstring badge=pageModeName(comic.mode);
        if(isDual()){
            int si=activeSpread();
            if(si>=0 && si<int(spreads.size()) && spreads[si].pages.size()==2){
                auto vis=visualSpreadOrder(spreads[si],comic.dir);
                badge+=L" ("+to_wstring(vis[0]+1)+L"|"+to_wstring(vis[1]+1)+L")";
            }
        }
        if(comic.dir==ReadDir::RTL)badge+=L" · RTL";
        if(comic.autoCrop)badge+=comic.showOriginal?L" · 原图":L" · 裁边";
        right(badge);
    }
    if(flowDoc()){
        auto tc=activeFlow.colors();
        right(wstring(tc.name)+L" · "+(flowPaged()?L"翻页":L"滚动")+(doc->rtl?L" · RTL":L""));
        if(reflowing)right(L"排版中…");
    }
    if(doc->locked)d.symbol(Icon::Lock,x,y+15,14,c.hint);
    if(!jumps.empty()){
        auto r=box(W*.5f-48,y+1,96,28);
        if(highlight(r))d.fill(r,c.hover,5);
        d.symbol(Icon::Undo,r.l+15,r.cy(),14,c.muted);
        d.text(L"上次位置",box(r.l+28,r.t,65,r.height()),ui::caption,c.muted);
        addHit(r,Action::Restore,L"返回跳转前的位置  Alt + ←");
    }
    d.fill(box(0,H-2,W*float((current+1.)/doc->total()),2),c.brand);
}
void App::scrollBar(int which,Rect track,double pos,double total,double available){
    scrolls[which]={};
    if(total<=available+1 || available<=2)return;
    bool horizontal=which==3;
    float length=horizontal?track.width():track.height();
    if(length<=30)return;
    float size=clamp(float(length*available/total),26.f,length);
    float start=(length-size)*float(clamp(pos/(total-available),0.,1.));
    bool over=highlight(track) || (which==0 && drag==Drag::Rail) || (which==1 && drag==Drag::Sidebar)
              || (which==2 && drag==Drag::Recent) || (which==3 && drag==Drag::Horizontal);
    float thick=over?8:5;
    Rect knob=horizontal?box(track.l+start,track.cy()-thick/2,size,thick):box(track.cx()-thick/2,track.t+start,thick,size);
    d.fill(knob,over?colors.hint:colors.rail,thick/2);
    scrolls[which]={track,knob,pos,total,available};
    addHit(track,which==0?Action::VerticalRail:which==1?Action::SideRail:which==2?Action::HistoryRail:Action::HorizontalRail);
}
CachedImage* App::want(const Key &key,vector<Key> &list){
    inView.insert(key);
    auto found=images.find(key);
    if(found==images.end()){list.push_back(key);return nullptr;}
    auto &image=found->second;
    if(!image.bitmap && !image.backing.bytes.empty()){
        image.bitmap=image.restore(d);
        image.error=image.bitmap?EXR_OK:EXR_MEMORY;
    }
    image.stamp=frame;
    return &image;
}
void App::drawImage(const CachedImage *img,Rect bounds,int angle,float alpha){
    if(!img || !img->bitmap)return;
    d.paperTransform(bounds,angle);
    float w=bounds.width(),h=bounds.height();
    if(angle%2)std::swap(w,h);
    d.bitmap(img->bitmap,box(0,0,w,h),alpha);
    d.reset();
}
static Key thumbKey(const Paper &paper,int i,float dpi,u64 fx){
    float factor=min(135.f*dpi/max(.001f,float(paper.width)),161.f*dpi/max(.001f,float(paper.height)));
    int width=clamp(int(ceil(paper.width*factor)),1,960);
    int height=int(min(8192.,ceil(paper.height*(width/paper.width))));
    return {Work::Thumb,i,width,0,0,width,max(1,height),fx};
}
void App::paintThumb(int i,Rect r){
    auto &p=doc->pages[i];auto &c=colors;
    bool inActiveSpread=false;
    if(isDual()){
        int si=activeSpread();
        if(si>=0 && si<int(spreads.size()))inActiveSpread=spreads[si].contains(i);
    }
    bool chosen=(current==i) || inActiveSpread,hover=highlight(r);
    auto k=thumbKey(p,i,dpi*1.1f,enhanceFx);
    auto bm=want(k,thumbs);
    auto crop=effectiveCrop(i);
    float cw=float(p.width)*crop.width(),ch=float(p.height)*crop.height();
    float dw=(record.rotation&1)?ch:cw,dh=(record.rotation&1)?cw:ch;
    float factor=min(min(124.f,r.width()-28)/max(1.f,dw),139.f/max(1.f,dh));
    auto dest=box(0,0,max(1.f,dw*factor),max(1.f,dh*factor));
    dest=dest.offset(r.cx()-dest.width()/2,r.t+80-dest.height()/2);
    if(chosen || hover)d.fill(r,chosen?c.focus:c.hover,ui::controlRadius);
    if(chosen)d.fill(box(r.l,r.cy()-16,3,32),c.accent,1.5f);
    d.shadow(dest,1,.8f);
    d.fill(dest,flowDoc()?activeFlow.colors().bg:white,1);
    if(bm && bm->bitmap){
        if(crop.trimmed){
            d.clip(dest);
            d.paperTransformCropped(dest,record.rotation,crop.l*float(p.width)*factor,crop.t*float(p.height)*factor);
            d.bitmap(bm->bitmap,box(0,0,float(p.width)*factor,float(p.height)*factor));
            d.reset();
            d.releaseClip();
        }else{
            drawImage(bm,dest,record.rotation);
        }
    }
    else d.symbol(bm?Icon::Warning:Icon::File,dest.cx(),dest.cy(),22,bm?c.brand:c.rail);
    d.border(dest.pad(-.6f,-.6f),chosen?c.accent:c.outline,2,chosen?ui::focusStroke:1);
    if(record.marks.contains(i)){
        d.fill(box(dest.r-15,dest.t,10,14),c.brand);
        d.poly({{dest.r-15,dest.t+14},{dest.r-10,dest.t+11},{dest.r-5,dest.t+14}},white);
    }
    wstring label=to_wstring(i+1);
    if(!p.label.empty() && label!=p.label)label+=L"  ·  页标 "+p.label;
    d.text(label,box(r.l+6,r.t+154,r.width()-12,26),12.5f,chosen?c.accent:c.muted,chosen?600:400,Align::Center);
    addHit({r.l,max(r.t,sideBody.t),r.r,min(r.b,sideBody.b)},Action::PickPage,L"页面 "+label,i);
}
void App::thumbnails(){
    int start=max(0,int(sidebarY/193)-1);
    for(int i=start;i<doc->total();++i){
        auto r=box(16,sideBody.t+6+float(i*193.-sidebarY),sidebarW-32,184);
        if(r.t>=sideBody.b)break;
        if(r.b>sideBody.t)paintThumb(i,r);
    }
}
void App::sidebar(){
    auto &c=colors;
    if(!visibleSidebar)return;
    d.fill({0,viewport.t,sidebarW,viewport.b},c.side);
    d.fill({sidebarW-1,viewport.t,sidebarW,viewport.b},c.border);
    bool finding=tab==Tab::Search;
    float top=viewport.t;
    if(finding){
        d.text(L"搜索全文",box(16,top+6,131,34),14,c.ink,600);
        control(box(sidebarW-44,top+6,32,32),Icon::Close,Action::SearchExit,L"关闭搜索  Esc",false,true,0,17);
        Rect field=box(12,top+44,sidebarW-24,ui::controlHeight);
        fieldSurface(field,editSelection==1);
        d.symbol(Icon::Search,field.l+16,field.cy(),16,c.muted);
        searchEdit=field.pad(34,4);
        if(testing)d.text(query.empty()?L"输入关键词":query,searchEdit,13,query.empty()?c.hint:c.ink);
        addHit(searchEdit,Action::SearchInput);
        if(!query.empty())control(box(field.r-33,field.cy()-16,32,32),Icon::Close,Action::SearchClear,L"清除搜索",false,true,0,14);
        Rect status=box(16,top+82,sidebarW-91,35);
        wstring info;
        if(query.empty())info=L"在当前文档中查找";
        else if(searching)info=L"已扫描 "+fraction(matchScan,doc->total())+L" 页";
        else if(matches.empty())info=matchSkipped?L"部分文字无法读取":L"没有匹配项";
        else info=L"第 "+to_wstring(activeMatch+1)+L" / "+to_wstring(matches.size())+(matchCapped?L"+":L"")+L" 项";
        d.text(info,status,ui::caption,c.muted);
        control(box(sidebarW-80,top+83,32,32),Icon::Up,Action::PrevMatch,L"上一个  Shift + Enter",false,!matches.empty(),0,16);
        control(box(sidebarW-44,top+83,32,32),Icon::Down,Action::NextMatch,L"下一个  Enter",false,!matches.empty(),0,16);
        top+=119;
        if(searching)d.fill(box(0,top-2,sidebarW*matchScan/doc->total(),2),c.accent);
        sidebarHeight=matches.size()*65.f+12;
    }else{
        const Icon icons[]={Icon::Pages,Icon::Outline,Icon::Bookmark,Icon::Note};
        const wstring titles[]={L"页面",L"目录",L"书签",L"批注"};
        const int tabArgs[]={int(Tab::Pages),int(Tab::Outline),int(Tab::Marks),int(Tab::Notes)};
        float gap=2,item=(sidebarW-18-3*gap)/4;
        for(int i=0;i<4;++i){
            auto r=box(8+i*(item+gap),top+11,item,32);
            bool chosen=tabArgs[i]==int(tab);
            if(highlight(r))d.fill(r,primaryDown(r)?c.pressed:c.hover,ui::controlRadius);
            if(chosen)d.fill(box(r.cx()-14,r.b-2,28,3),c.accent,1.5f);
            auto fg=chosen?c.accent:c.muted;
            if(item>=56.f){
                d.symbol(icons[i],r.cx()-15,r.cy(),14.5f,fg);
                d.text(titles[i],box(r.cx()-3,r.t,31,r.height()),ui::caption,fg,chosen?ui::strong:ui::regular);
            }else{
                d.text(titles[i],r,ui::caption,fg,chosen?ui::strong:ui::regular,Align::Center);
            }
            addHit(r,Action::PickTab,titles[i],tabArgs[i]);
        }
        top+=54;
        if(tab==Tab::Notes){
            d.fill(box(0,top-1,sidebarW,1),c.border);
            notesSidebar(top);
            return;
        }
        sidebarHeight=tab==Tab::Pages?doc->total()*193.f+12:
            tab==Tab::Outline?doc->chapters.size()*40.f+14:record.marks.size()*52.f+14;
    }
    d.fill(box(0,top-1,sidebarW,1),c.border);
    sideBody={0,top,sidebarW-1,viewport.b};
    sidebarY=clamp(sidebarY,0.,max(0.,double(sidebarHeight-sideBody.height())));
    d.clip(sideBody);
    if(tab==Tab::Pages)thumbnails();
    else if((tab==Tab::Marks && record.marks.empty()) || (tab==Tab::Outline && doc->chapters.empty()) ||
            (finding && matches.empty())){
        float mid=min(sideBody.t+116,sideBody.cy()-24);
        d.dot(sideBody.cx(),mid,27,c.hover);
        d.symbol(tab==Tab::Marks?Icon::Bookmark:tab==Tab::Outline?Icon::Outline:Icon::Search,sideBody.cx(),mid,24,c.muted);
        wstring title=tab==Tab::Marks?L"还没有书签":tab==Tab::Outline?L"文档没有目录":
            query.empty()?L"输入要查找的文字":searching?L"正在搜索…":L"未找到匹配文字";
        wstring sub=tab==Tab::Marks?L"按 Ctrl + B 标记当前页":tab==Tab::Outline?L"可通过页面缩略图跳转":
            query.empty()?L"支持中文和英文，不区分大小写":searching?L"正在逐页读取文字层":L"扫描页可能没有文字层";
        d.text(title,box(12,mid+36,sidebarW-24,29),13,c.ink,600,Align::Center);
        d.text(sub,box(10,mid+65,sidebarW-20,22),ui::caption,c.muted,400,Align::Center);
    }else if(finding){
        for(int i=max(0,int(sidebarY/65)-1);i<int(matches.size());++i){
            auto row=box(9,top+5+float(65*i-sidebarY),sidebarW-23,61);
            if(row.t>=sideBody.b)break;
            if(row.b<sideBody.t)continue;
            auto &m=matches[i];
            bool chosen=i==activeMatch;
            if(chosen || highlight(row))d.fill(row,chosen?c.focus:c.hover,ui::controlRadius);
            if(chosen)d.fill(box(row.l,row.cy()-10,3,20),c.accent,1.5f);
            d.text(L"第 "+to_wstring(m.page+1)+L" 页",row.pad(12,0).offset(0,-13),ui::caption,chosen?c.accent:c.muted,600);
            d.text(m.snippet,row.pad(12,0).offset(0,11),12.7f,c.ink,400);
            addHit({row.l,max(row.t,top),row.r,min(row.b,sideBody.b)},Action::PickMatch,m.snippet,i);
        }
    }else if(tab==Tab::Outline){
        int chosen=-1;
        for(size_t i=0;i<doc->chapters.size();++i){
            auto &item=doc->chapters[i];
            if(item.page>=0 && item.page<=current)chosen=int(i);
        }
        for(int i=max(0,int(sidebarY/40)-1);i<int(doc->chapters.size());++i){
            auto row=box(9,top+7+float(i*40-sidebarY),sidebarW-23,37);
            if(row.t>=sideBody.b)break;
            if(row.b<sideBody.t)continue;
            auto &item=doc->chapters[i];
            if(i==chosen || (item.page>=0 && highlight(row)))d.fill(row,i==chosen?c.focus:c.hover, ui::controlRadius);
            if(i==chosen)d.fill(box(row.l,row.cy()-9,3,18),c.accent,1.5f);
            auto fg=i==chosen?c.accent:c.ink;
            d.text(item.title,{row.l+11+item.depth*11,row.t,row.r-43,row.b},13,fg,item.depth?400:600);
            if(item.page>=0)d.text(to_wstring(item.page+1),{row.r-42,row.t,row.r-9,row.b},ui::caption,i==chosen?c.accent:c.muted,400,Align::Right);
            addHit({row.l,max(row.t,top),row.r,min(row.b,sideBody.b)},Action::PickPage,item.title,item.page,item.page>=0);
        }
    }else{
        int count=0;
        for(auto n:record.marks){
            Rect row=box(9,top+7+float(count++*52-sidebarY),sidebarW-23,46);
            if(row.t>=sideBody.b)break;
            if(row.b<sideBody.t)continue;
            if(n==current || highlight(row))d.fill(row,n==current?c.focus:c.hover, ui::controlRadius);
            d.symbol(Icon::Marked,row.l+19,row.cy(),18,c.accent);
            wstring bmLabel;
            if(flowDoc()){
                auto it=std::find_if(flowMarks.begin(),flowMarks.end(),[&](const FlowBookmark &bm){return bm.page==n;});
                if(it!=flowMarks.end() && !it->label.empty())bmLabel=it->label;
            }
            if(!bmLabel.empty()){
                d.text(L"第 "+to_wstring(n+1)+L" 页",box(row.l+37,row.t+5,row.width()-74,17),ui::caption,n==current?c.accent:c.muted,600);
                d.text(bmLabel,box(row.l+37,row.t+22,row.width()-74,19),12.f,c.ink,400);
            }else{
                d.text(L"第 "+to_wstring(n+1)+L" 页",row.pad(37,0),13,c.ink,500);
            }
            addHit({row.l,max(row.t,top),row.r,min(row.b,sideBody.b)},Action::PickPage,L"跳转至书签",n);
            if(highlight(row))control(box(row.r-33,row.cy()-14,28,28),Icon::Close,Action::DropMark,L"移除书签",false,true,n,16);
        }
    }
    d.releaseClip();
    scrollBar(1,{sidebarW-12,top+3,sidebarW-1,sideBody.b-3},sidebarY,sidebarHeight,sideBody.height());
}
void App::textOverlay(int i,Rect r,float scale){
    auto t=texts.find(i);
    Key k{Work::Text,i};
    inView.insert(k);
    if(t==texts.end()){
        if(i==current)urgent.push_back(k);
        else render.push_back(k);
    }else{
        t->second.stamp=frame;
    }
    annotationsOverlay(i,r,scale);
    if(t==texts.end())return;
    const auto &text=*t->second.text;
    const auto range=selected(i);
    bool speechHere=false;
    int speechStart=0,speechEnd=0;
    if((speechPhase==SpeechPhase::Speaking || speechPhase==SpeechPhase::Paused) &&
       speechIndex>=0 && speechIndex<int(speechSentences.size())){
        const auto &ss=speechSentences[speechIndex];
        if(ss.page==i){speechHere=true;speechStart=ss.start;speechEnd=ss.end;}
    }
    auto begin=std::lower_bound(matches.begin(),matches.end(),i,[](const Match &m,int n){return m.page<n;});
    auto end=std::upper_bound(begin,matches.end(),i,[](int n,const Match &m){return n<m.page;});
    if(!range && begin==end && !speechHere)return;
    auto crop=effectiveCrop(i);
    float ox=crop.l*float(doc->pages[i].width)*scale,oy=crop.t*float(doc->pages[i].height)*scale;
    d.paperTransformCropped(r,record.rotation,ox,oy);
    for(const auto &g:text.glyphs){
        Color fg=0;float alpha=.4f;
        if(range && range->overlaps(g)){fg=0x3b8cee;alpha=.36f;}
        else if(begin!=end){
            auto at=std::lower_bound(begin,end,g.start,[](const Match &m,int offset){return m.end<=offset;});
            if(at!=end && at->overlaps(g)){
                bool chosen=at-matches.begin()==activeMatch;
                fg=chosen?0xf88434:0xf5d565;alpha=chosen?.58f:.44f;
            }
        }
        if(speechHere && g.end>speechStart && g.start<speechEnd){fg=0xf59e0b;alpha=.46f;}
        if(!fg)continue;
        auto &q=g.points;
        auto p=[&](int n){return Point{q[n].x*scale,q[n].y*scale};};
        if(fabsf(q[0].y-q[1].y)<.02f && fabsf(q[1].x-q[2].x)<.02f){
            auto b=g.area;
            d.fill({b.l*scale,b.t*scale,b.r*scale,b.b*scale},fg,0,alpha);
        }else d.poly({p(0),p(1),p(2),p(3)},fg,alpha);
    }
    d.reset();
}
static Rect intersected(Rect a,Rect b){return {max(a.l,b.l),max(a.t,b.t),min(a.r,b.r),min(a.b,b.b)};}
void App::pageImage(int i,Rect r){
    auto &p=doc->pages[i];auto &layout=pages[i];
    auto visible=intersected(r,viewport);
    if(visible.width()<=0 || visible.height()<=0)return;
    if(comic.effectiveCrop())queueCrop(i,i==current?urgent:render);
    auto crop=effectiveCrop(i);
    int fullWidth=clamp(int(ceil(min(10000000.,p.width*layout.scale*dpi))),1,10000000);
    double pixelScale=fullWidth/p.width;
    double fullHeight=ceil(p.height*pixelScale);
    if(!p.usable || fullHeight>10000000 || fullHeight<1){
        d.text(L"此页尺寸无法显示",visible,14,0x8c6358,600,Align::Center);return;
    }
    int width=fullWidth,height=int(fullHeight);
    bool tiled=u64(width)*height>3450000 || width>4096 || height>4096;
    int step=tiled?1280:max(width,height);
    auto limit=tileEdges.find(i);
    bool subdivided=limit!=tileEdges.end();
    if(subdivided){
        // Going back to a cached low zoom can reuse that exact full bitmap.
        auto cached=images.find(Key{Work::Paint,i,width,0,0,width,height,enhanceFx});
        if(!tiled && cached!=images.end() && cached->second.bitmap)subdivided=false;
        else step=min(step,limit->second);
    }
    Point a=paperPoint(i,{visible.l,visible.t}),b=paperPoint(i,{visible.r,visible.b});
    int firstX=clamp(int(floor(min(a.x,b.x)*pixelScale/step)),0,(width-1)/step)*step;
    int firstY=clamp(int(floor(min(a.y,b.y)*pixelScale/step)),0,(height-1)/step)*step;
    int lastX=clamp(int(ceil(max(a.x,b.x)*pixelScale)),1,width);
    int lastY=clamp(int(ceil(max(a.y,b.y)*pixelScale)),1,height);
    float ox=crop.l*float(p.width)*layout.scale,oy=crop.t*float(p.height)*layout.scale;
    int pending=0,drawn=0;
    vector<std::pair<const CachedImage*,Rect>> readyParts;
    exr_status problem=EXR_OK;
    for(int y=firstY;y<lastY;y+=step)for(int x=firstX;x<lastX;x+=step){
        Key key{Work::Paint,i,width,x,y,min(width-x,step),min(height-y,step),enhanceFx};
        auto img=want(key,i==current?urgent:render);
        if(!img){++pending;continue;}
        if(!img->bitmap){problem=img->error;continue;}
        Rect pixels{x/dpi,y/dpi,(x+key.w)/dpi,(y+key.h)/dpi};
        if(subdivided)readyParts.emplace_back(img,pixels);
        else{
            d.paperTransformCropped(r,record.rotation,ox,oy);
            d.bitmap(img->bitmap,pixels);
            d.reset();
        }
        ++drawn;
    }
    if(pending && (!drawn || subdivided)){
        const CachedImage *best=nullptr;
        int bestW=0;
        for(const auto &[key,img]:images){
            if(key.page==i && !key.x && !key.y && img.bitmap && key.fx==enhanceFx && key.width==key.w && key.width>bestW &&
               key.h==int(ceil(p.height*(key.width/p.width)))){
                best=&img;bestW=key.width;
            }
        }
        if(best){
            if(crop.trimmed){
                d.paperTransformCropped(r,record.rotation,ox,oy);
                d.bitmap(best->bitmap,box(0,0,float(p.width)*layout.scale,float(p.height)*layout.scale));
                d.reset();
            }else drawImage(best,r,record.rotation);
        }
        else if(!drawn && visible.height()>55)d.text(L"正在绘制第 "+to_wstring(i+1)+L" 页…",visible,13,0x858b91,400,Align::Center);
    }
    if(!readyParts.empty()){
        // Keep the old zoom or thumbnail as a preview underneath arriving
        // tiles. The final image always maps one bitmap pixel to one device pixel.
        d.paperTransformCropped(r,record.rotation,ox,oy);
        for(auto &[part,pixels]:readyParts)d.bitmap(part->bitmap,pixels);
        d.reset();
    }
    if(problem!=EXR_OK && visible.height()>42){
        Rect badge=box(visible.cx()-min(185.f,visible.width()*.47f),visible.cy()-24,min(370.f,visible.width()*.94f),48);
        auto error=problem==EXR_LIMIT ? L"此区域过于复杂，请按 Ctrl 和减号缩小后重试。" : messageFor(problem);
        d.fill(badge,colors.dangerBg,ui::controlRadius);d.text(error,badge.pad(11,0),ui::caption,colors.danger,500,Align::Center);
    }
    textOverlay(i,r,layout.scale);
    if(!panMode && drag==Drag::None && viewport.has(mouse) && r.has(mouse) && popup==Popup::None){
        auto link=hitLink(mouse);
        if(link){
            auto p1=screenPoint(i,{link->area.l,link->area.t}),p2=screenPoint(i,{link->area.r,link->area.b});
            Rect hi{min(p1.x,p2.x),min(p1.y,p2.y),max(p1.x,p2.x),max(p1.y,p2.y)};
            d.fill(hi,0x2a8ecf,2,.13f);d.border(hi,0x2a8ecf,2,1,.65f);
        }
    }
}
void App::canvas(){
    Color bgPage=flowDoc()?activeFlow.colors().bg:white;
    const bool novel=novelFlow(); // paper fills the window, without page edges
    Color bgCanvas=novel?bgPage:flowDoc()?activeFlow.colors().canvas:
        bookView.mode==ReadMode::Comic?0x15181c:colors.canvas;
    d.fill(viewport,bgCanvas);d.clip(viewport);
    int last=current;
    if(flowPaged()){
        const int first=flowFirst();
        last=flowLast();
        for(int i=first;i<=last;++i){
            Rect r=paperRect(i);
            if(!novel)d.shadow(r,2,activeFlow.colors().isDark?2.f:1.f);
            d.fill(r,bgPage);
            d.clip(intersected(r,viewport));
            pageImage(i,r);
            d.releaseClip();
        }
        if(first!=last){
            const auto r=paperRect(first);
            d.line(viewport.cx(),r.t+activeFlow.marginV,viewport.cx(),r.b-activeFlow.marginV,
                   activeFlow.colors().ink,1.f,.10f);
        }
    }else if(fixedPaged()){
        int si=activeSpread();
        if(si>=0 && si<int(spreads.size())){
            const auto &sp=spreads[si];
            auto vis=visualSpreadOrder(sp,comic.dir);
            if(vis.size()==2){
                Rect rl=paperRect(vis[0]),rr=paperRect(vis[1]);
                Rect united{min(rl.l,rr.l),min(rl.t,rr.t),max(rl.r,rr.r),max(rl.b,rr.b)};
                d.shadow(united,2,settings.dark?2.2f:1.1f);
            }
            for(int p:vis){
                last=max(last,p);
                Rect r=paperRect(p);
                if(vis.size()==1)d.shadow(r,1,settings.dark?2:1);
                d.fill(r,bgPage);
                if(!r.intersects(viewport))continue;
                d.clip(intersected(r,viewport));
                pageImage(p,r);
                d.releaseClip();
            }
            if(vis.size()==2){
                Rect rl=paperRect(vis[0]),rr=paperRect(vis[1]);
                float gx=(rl.r+rr.l)*.5f;
                d.line(gx,max(rl.t,rr.t),gx,min(rl.b,rr.b),settings.dark?0x0b0d10:0xb8bcc2,1.2f,.65f);
            }
        }
    }else{
        for(int i=visibleFirst();i<doc->total();++i){
            Rect r=paperRect(i);
            if(r.t>viewport.b+8)break;
            if(!r.intersects(viewport.pad(-8,-8)))continue;
            last=max(i,last);
            if(!novel)d.shadow(r,1,(settings.dark || (flowDoc() && activeFlow.colors().isDark))?2:1);
            d.fill(r,bgPage);
            if(!r.intersects(viewport))continue;
            d.clip(intersected(r,viewport));
            pageImage(i,r);
            d.releaseClip();
        }
    }
    d.releaseClip();
    if(!busy && !searching && !reflowing){
        vector<int> nearby;
        if(fixedPaged()){
            int si=activeSpread();
            if(si+1<int(spreads.size()))for(int p:spreads[si+1].pages)nearby.push_back(p);
            if(si>0)for(int p:spreads[si-1].pages)nearby.push_back(p);
        }else if(facingFlow()){
            const int first=flowFirst();
            nearby={last+1,last+2,first-1,first-2};
        }else{
            nearby.push_back(last+1);
            nearby.push_back(visibleFirst());
        }
        for(auto i:nearby){
            if(i<0 || i>=doc->total() || tileEdges.contains(i) || (!fixedPaged() && !flowPaged() && paperRect(i).intersects(viewport)))continue;
            if(comic.effectiveCrop())queueCrop(i,prefetch);
            auto &paper=doc->pages[i];
            int w=int(ceil(min(4097.,paper.width*pages[i].scale*dpi)));
            double h=ceil(paper.height*(w/paper.width));
            if(w>0 && w<=4096 && h>=1 && h<=4096 && w*h<=2800000.)
                want(Key{Work::Paint,i,w,0,0,w,int(h),enhanceFx},prefetch);
        }
    }
    if(!flowPaged()){
        if(!fixedPaged())
            scrollBar(0,{W-14,viewport.t+4,W-1,viewport.b-12},offsetY,totalHeight,viewport.height());
        else if(totalHeight>viewport.height()+2){
            int si=activeSpread();
            if(si>=0 && si<int(spreads.size())){
                float spreadH=pages[spreads[si].pages[0]].h;
                if(spreads[si].pages.size()==2)spreadH=max(spreadH,pages[spreads[si].pages[1]].h);
                if(spreadH+46.f>viewport.height())
                    scrollBar(0,{W-14,viewport.t+4,W-1,viewport.b-12},offsetY,totalHeight,viewport.height());
            }
        }
        scrollBar(3,{viewport.l+5,viewport.b-13,W-15,viewport.b-1},offsetX,widest,viewport.width());
    }
}
void App::hotkeys(Rect r){
    auto &c=colors;
    d.text(L"键盘快捷键",box(r.l+25,r.t+12,220,36),ui::subtitle,c.ink,ui::strong);
    d.text(L"新增工具也可从工具栏图标或“更多”菜单打开",
           box(r.l+25,r.t+35,r.width()-90,20),11,c.muted,400,Align::Right);
    struct Entry {const wchar_t *name,*key;};
    const Entry left[]={
        {L"打开文件",L"Ctrl + O"},{L"关闭文档 / 返回首页",L"Ctrl + W"},{L"搜索全文",L"Ctrl + F"},
        {L"跳转页码",L"Ctrl + G"},{L"返回上一位置",L"Alt + ←"},{L"添加 / 移除书签",L"Ctrl + B"},
        {L"目录面板",L"Ctrl + L"},{L"切换侧栏",L"F4"},{L"导入文件到书库",L"Ctrl + I"},
        {L"文档信息",L"Ctrl + D"},{L"切换全屏",L"F11"},{L"滚动 / 翻页模式",L"Ctrl + M"},
        {L"排版与主题",L"Ctrl + T"},{L"快捷键一览",L"F1"},{L"阅读方式与模式",L"Ctrl + Shift + V"}};
    const Entry right[]={
        {L"上一页 / 下一页",L"← / →"},{L"上滚 / 下滚",L"PgUp / PgDn"},{L"首页 / 末页",L"Home / End"},
        {L"放大 / 缩小",L"Ctrl + 加减号"},{L"实际大小 / 适合宽度",L"Ctrl + 0 / Ctrl + 2"},
        {L"适合页面 / 旋转",L"Ctrl + 1 / Ctrl + R"},{L"复制 / 全选当前页",L"Ctrl + C / Ctrl + A"},
        {L"高亮 / 添加笔记",L"Ctrl + H / Ctrl + N"},{L"批注与笔记面板",L"Ctrl + Shift + N"},
        {L"单页 / 双页 / 条漫",L"P / D / V"},{L"阅读版式与裁边",L"Ctrl + Shift + M"},
        {L"换向 / 裁边 / 原图",L"Shift + D / C / O"},{L"统计 / 同步",L"Ctrl + Shift + S / Y"},
        {L"朗读 / 翻译 / 增强",L"Ctrl + Shift + R / T / E"},{L"切换横向 / 纵向",L"Ctrl + Shift + H"}};
    static_assert(std::size(left)==std::size(right));
    constexpr int rows=int(std::size(left));
    const float gap=28.f,rowH=378.f/rows;
    float colW=(r.width()-52.f-gap)*.5f,keyW=min(146.f,colW*.5f),nameW=colW-keyW-10.f;
    float rowsY=r.t+64.f;
    auto column=[&](const Entry *entries,float x){
        for(int i=0;i<rows;++i){
            float y=rowsY+i*rowH;
            d.text(entries[i].name,box(x,y,nameW,24),12.3f,c.ink,500);
            d.text(entries[i].key,box(x+colW-keyW,y,keyW,24),11.4f,c.muted,500,Align::Right);
            if(i+1<rows)d.fill(box(x,y+rowH-2.f,colW,.7f),c.border);
        }
    };
    column(left,r.l+26.f);
    column(right,r.l+26.f+colW+gap);
    d.fill(box(r.cx(),rowsY,1,rows*rowH-4.f),c.border);
    d.text(L"Ctrl + Shift + O 打开图片 ZIP、CBZ、7Z、CB7（Copy / LZMA / LZMA2 / Delta，无加密） · Esc 关闭",
           box(r.l+16,r.b-24,r.width()-32,18),10.8f,c.muted,400,Align::Center);
}
void App::paintPopup(){
    if(popup==Popup::None){popupRect={};return;}
    if(popup==Popup::Typography){paintTypographyPopup();return;}
    if(popup==Popup::FontMenu){paintFontMenuPopup();return;}
    if(popup==Popup::EditNote){paintNoteEditorPopup();return;}
    if(popup==Popup::DeleteNote){paintDeleteNotePopup();return;}
    if(popup==Popup::ExportNotes){paintExportNotesPopup();return;}
    if(popup==Popup::ComicMenu){paintComicMenuPopup();return;}
    if(popup==Popup::View){paintViewPopup();return;}
    if(popup==Popup::Stats){paintStatsPopup();return;}
    if(popup==Popup::ResetStats){paintStatsResetPopup();return;}
    if(popup==Popup::ExportStats){paintStatsExportPopup();return;}
    if(popup==Popup::Opds){paintOpds();return;}
    if(popup==Popup::Sync){paintSyncPopup();return;}
    if(popup==Popup::SyncDisconnect){paintSyncDisconnectPopup();return;}
    if(popup==Popup::Speech){paintSpeechPopup();return;}
    if(popup==Popup::Enhance){paintEnhancePopup();return;}
    if(popup==Popup::Translate){paintTranslatePopup();return;}
    if(popup==Popup::TranslateConfirm){paintTranslateConfirmPopup();return;}
    if(popup==Popup::Import || popup==Popup::Sort || popup==Popup::SeriesMenu ||
       popup==Popup::TagMenu || popup==Popup::BookMenu || popup==Popup::EditBook ||
       popup==Popup::RemoveBook || popup==Popup::CoverEditor){
        paintLibraryPopup();return;
    }
    auto &c=colors;
    hits.clear();
    if(popup==Popup::More || popup==Popup::Zoom || popup==Popup::Text){
        float width=min(W-16,popup==Popup::More?294.f:popup==Popup::Text?270.f:215.f);
        struct Row {Icon icon;wstring label,key;Action action;int arg=0;bool enable=true;};
        vector<Row> choices;
        if(popup==Popup::More){
            choices.push_back({Icon::DualPage,L"打开漫画压缩包…",L"Ctrl+Shift+O",Action::OpenComic});
            if(doc){
                choices.push_back({Icon::Home,L"返回首页",L"Ctrl + W",Action::Home});
                choices.push_back({Icon::Info,L"文档信息",L"Ctrl + D",Action::Properties});
                choices.push_back({Icon::Outline,L"文档目录",L"Ctrl + L",Action::PickTab,int(Tab::Outline)});
                choices.push_back({Icon::Bookmark,L"我的书签",L"",Action::PickTab,int(Tab::Marks)});
                choices.push_back({Icon::Note,L"批注与笔记",L"Ctrl + Shift + N",Action::NotePanel});
                if(!notes.indicesForBook(currentBookKey()).empty())
                    choices.push_back({Icon::Export,L"导出批注…",L"",Action::NoteExportMenu});
                choices.push_back({Icon::Book,L"横向 / 纵向与模式…",L"Ctrl+Shift+V",Action::ViewOpen});
                choices.push_back({panMode?Icon::Select:Icon::Hand,panMode?L"切换文字选择":L"拖动阅读",L"",Action::Hand});
                if(flowDoc()){
                    choices.push_back({Icon::Typography,L"排版与主题",L"Ctrl + T",Action::TypoOpen});
                    choices.push_back({flowPaged()?Icon::ScrollMode:Icon::PagedMode,
                                       flowPaged()?L"切换滚动阅读":L"切换翻页阅读",L"Ctrl + M",Action::TypoMode});
                }else{
                    choices.push_back({Icon::DualPage,L"阅读版式与裁边…",L"Ctrl+Shift+M",Action::ComicMenuOpen});
                    choices.push_back({comic.dir==ReadDir::RTL?Icon::DirectionRTL:Icon::DirectionLTR,
                                       comic.dir==ReadDir::RTL?L"切换左→右翻页":L"切换右→左翻页",L"Shift+D",Action::ComicDirSet,comic.dir==ReadDir::RTL?0:1});
                    choices.push_back({Icon::Crop,comic.autoCrop?L"关闭自动裁边":L"开启自动裁边",L"C",Action::ComicAutoCrop});
                    if(comic.autoCrop)
                        choices.push_back({Icon::Eye,comic.showOriginal?L"恢复裁边视图":L"原图对照",L"O",Action::ComicOriginalToggle});
                }
                choices.push_back({Icon::Speaker,L"朗读",L"Ctrl+Shift+R",Action::SpeechOpen});
                choices.push_back({Icon::Translate,L"选区与整页翻译",L"Ctrl+Shift+T",Action::TranslateOpen});
                if(fixedDoc())
                    choices.push_back({Icon::Enhance,enhanceStore.settings.enabled?L"扫描与漫画增强":L"开启图像增强…",L"Ctrl+Shift+E",Action::EnhanceOpen});
            }else{
                choices.push_back({Icon::Open,L"导入文件到书库",L"Ctrl + I",Action::ImportFiles});
                choices.push_back({Icon::PlusFolder,L"导入文件夹到书库",L"",Action::ImportFolder});
                choices.push_back({Icon::Globe,L"在线书源",L"Ctrl + Shift + B",Action::OpdsOpen});
            }
            choices.push_back({Icon::Stats,L"阅读统计与热力图",L"Ctrl + Shift + S",Action::StatsOpen});
            choices.push_back({Icon::Sync,L"云同步 / NAS…",L"Ctrl + Shift + Y",Action::SyncOpen});
            choices.push_back({settings.dark?Icon::Sun:Icon::Moon,settings.dark?L"浅色外观":L"深色外观",L"",Action::SwitchTheme});
            choices.push_back({settings.remember?Icon::Check:Icon::None,L"保存阅读记录",settings.remember?L"已开启":L"已关闭",Action::SaveHistory});
            choices.push_back({Icon::Keyboard,L"键盘快捷键",L"F1",Action::Keys});
            choices.push_back({Icon::Book,L"阅读指南",L"",Action::Guide});
            choices.push_back({Icon::Info,L"关于 EXReader",L"",Action::About});
        }else if(popup==Popup::Zoom){
            choices.push_back({Icon::Fit,L"适合页面",L"Ctrl + 1",Action::FitPage});
            choices.push_back({Icon::Width,L"适合宽度",L"Ctrl + 2",Action::FitWidth});
            for(int pct:{50,75,100,125,150,200,300,400,600,800})
                choices.push_back({record.zoom==Zoom::Free && percentage(record.ratio)==to_wstring(pct)+L"%"?Icon::Check:Icon::None,
                                   to_wstring(pct)+L"%",pct==100?L"Ctrl + 0":L"",Action::ZoomValue,pct});
        }else if(doc){
            int ctxIdx=contextNoteId.empty()?-1:notes.indexById(contextNoteId);
            if(ctxIdx>=0){
                choices.push_back({Icon::Edit,L"编辑此批注",L"",Action::NoteEditOpen,ctxIdx,doc->canAnnotate});
                choices.push_back({Icon::Trash,L"删除此批注",L"",Action::NoteDeleteAsk,ctxIdx,doc->canAnnotate});
            }
            if(selection.active){
                choices.push_back({Icon::Note,L"高亮并添加笔记",L"Ctrl + N",Action::NoteAddOrEdit,0,doc->canAnnotate});
                choices.push_back({Icon::Copy,L"复制",L"Ctrl + C",Action::Copy,0,doc->canCopy});
                choices.push_back({Icon::Speaker,L"朗读选中文字",L"Ctrl+Shift+R",Action::SpeechStartSelection,0,doc->canSpeak});
                choices.push_back({Icon::Translate,L"翻译选中文字",L"Ctrl+Shift+T",Action::TranslateOpen,0,doc->canCopy});
            }else{
                choices.push_back({Icon::Note,L"添加页面笔记",L"Ctrl + N",Action::NotePageNote,0,doc->canAnnotate});
                choices.push_back({Icon::Note,L"批注与笔记",L"Ctrl + Shift + N",Action::NotePanel});
                choices.push_back({Icon::Speaker,L"朗读本页",L"Ctrl+Shift+R",Action::SpeechStartPage,0,doc->canSpeak});
                if(fixedDoc())
                    choices.push_back({Icon::Enhance,L"扫描与漫画增强…",L"Ctrl+Shift+E",Action::EnhanceOpen});
            }
            choices.push_back({Icon::Select,L"全选当前页",L"Ctrl + A",Action::SelectAll,0,doc->canCopy});
            choices.push_back({Icon::Search,L"搜索全文",L"Ctrl + F",Action::Search});
            choices.push_back({Icon::Bookmark,record.marks.contains(current)?L"移除书签":L"添加书签",L"Ctrl + B",Action::Bookmark});
            choices.push_back({Icon::Hand,panMode?L"文字选择":L"拖动阅读",L"",Action::Hand});
            if(flowDoc())choices.push_back({Icon::Typography,L"排版与主题",L"Ctrl + T",Action::TypoOpen});
        }
        bool showColorRow=(popup==Popup::Text && doc && selection.active);
        float extraTop=showColorRow?40.f:0.f;
        // Keep all commands visible without shrinking rows below the normal target.
        const bool split=popup==Popup::More && choices.size()*ui::target>H-76 && W>=680;
        const size_t rows=split?(choices.size()+1)/2:choices.size();
        const float columnWidth=split?316.f:width;
        width=split?columnWidth*2:width;
        float row=min(ui::controlHeight,(H-76-extraTop)/max(1.f,float(rows)));
        float height=float(rows)*row+12+extraTop;
        float x=popup==Popup::More?W-width-15:popup==Popup::Zoom?popupAt.x-width/2:popupAt.x;
        float y=popup==Popup::Text?popupAt.y:52;
        auto panel=box(clamp(x,8.f,W-width-8),clamp(y,8.f,H-height-8),width,height);
        popupRect=panel;panelSurface(panel);
        y=panel.t+6;
        if(showColorRow){
            d.text(L"高亮",box(panel.l+14,y+2,36,30),12,c.muted,500);
            for(int i=0;i<5;++i){
                const auto &sw=noteColorInfo(NoteColor(i));
                Rect sr=box(panel.l+52+i*30.f,y+2,26,28);
                if(highlight(sr))d.fill(sr,c.hover,13);
                d.dot(sr.cx(),sr.cy(),8.2f,sw.fillLight);
                d.circle(sr.cx(),sr.cy(),8.2f,sw.stroke,1.1f);
                addHit(sr,Action::NoteHighlight,wstring(sw.name)+L"高亮",i,doc->canAnnotate);
            }
            d.fill(box(panel.l+12,y+35,panel.width()-24,1),c.border);
            y+=extraTop;
        }
        if(split)d.fill(box(panel.cx(),panel.t+12,1,height-24),c.border);
        for(size_t i=0;i<choices.size();++i){
            const auto &entry=choices[i];
            float left=panel.l+6+(i>=rows?columnWidth:0);
            menuRow(box(left,y+float(i%rows)*row,columnWidth-12,row),entry.icon,entry.label,entry.key,entry.action,entry.arg,entry.enable);
        }
        return;
    }
    dimBackground();
    float width=popup==Popup::Keys?690:popup==Popup::Properties?512:422;
    float height=popup==Popup::Keys?476:popup==Popup::Properties?384:popup==Popup::About?302:
                 popup==Popup::Password?243:popup==Popup::External?244:205;
    auto r=popupRect=box((W-width)/2,(H-height)/2,width,height);
    panelSurface(r,true);
    float x=r.l+26,y=r.t+22;
    if(popup==Popup::Keys)hotkeys(r);
    else if(popup==Popup::About){
        d.logo(box(r.cx()-28,r.t+32,56,56));
        d.text(L"EXReader 桌面阅读器",box(x,y+80,width-52,42),25,c.ink,700,Align::Center);
        d.text(L"版本 "+wstring(desktopVersion)+L"  ·  Windows x64",box(x,y+122,width-52,30),13,c.muted,500,Align::Center);
        d.text(L"排版引擎：EXReader SDK "+fromUTF8(exr_version()),box(x,y+153,width-52,26),12,c.hint,400,Align::Center);
        d.text(L"核心阅读在本机离线完成，无需登录。",box(x,y+184,width-52,28),13,c.ink,400,Align::Center);
        action(box(r.cx()-53,r.b-58,106,36),L"知道了",Icon::None,Action::Cancel,true);
    }else if(popup==Popup::Properties && doc){
        d.text(L"文档信息",box(x,y-5,270,33),ui::subtitle,c.ink,ui::strong);
        auto &page=doc->pages[current];
        float top=y+51;
        auto row=[&](const wstring &name,const wstring &v){
            d.text(name,box(x,top,80,35),13,c.muted);
            d.text(v,box(x+90,top,width-144,35),13,c.ink,500);
            top+=36;
        };
        row(L"文件名",doc->path.filename().wstring());row(L"标题",doc->title);
        row(L"位置",doc->path.parent_path().wstring());row(L"文件大小",sizeString(doc->bytes));
        row(L"总页数",to_wstring(doc->total()));
        row(L"当前页面",to_wstring(int(page.width+.5))+L" × "+to_wstring(int(page.height+.5))+L" pt");
        row(L"文档权限",doc->locked?((doc->canCopy?wstring(L"可复制"):wstring(L"限制复制"))+L" · "+(doc->canAnnotate?L"可批注":L"限制批注")):L"未加密");
        if(flowDoc())d.text(L"流式排版  ·  "+wstring(doc->rtl?L"RTL":L"LTR")+L"  ·  字号 "+to_wstring(int(activeFlow.fontSize+.5f))+L" px",
                            box(x,r.b-66,width-52,20),ui::caption,c.accent);
        d.text(L"EXReader SDK "+fromUTF8(exr_version())+L"   ·   按需读取",box(x,r.b-47,width-52,27),ui::caption,c.muted);
    }else{
        bool password=popup==Popup::Password;
        bool ext=popup==Popup::External;
        bool forget=popup==Popup::Forget;
        wstring title=password?L"请输入文档密码":ext?L"在浏览器中打开链接？":forget?L"移除这条记录？":
                      markedForDeletion==-2?L"关闭阅读记录？":L"清空阅读记录？";
        d.text(title,box(x,y-3,width-79,32), ui::subtitle, c.ink, ui::strong);
        if(password){
            d.text(opening.filename().wstring(),box(x,y+34,width-52,27),13,c.muted);
            auto field=box(x,y+72,width-52,41);
            fieldSurface(field,editSelection==int(Edit::Password),wrongPass);
            d.symbol(Icon::Lock,field.l+19,field.cy(),17,c.muted);
            passwordEdit={field.l+36,field.t+8,field.r-45,field.b-6};
            addHit(passwordEdit,Action::Password);
            control(box(field.r-38,field.t+4,33,33),reveal?Icon::EyeOff:Icon::Eye,Action::Reveal,reveal?L"隐藏密码":L"显示密码",false,true,0,18);
            d.text(wrongPass?L"密码不正确，请重试。":L"密码仅用于本次打开。",box(x,y+119,width-52,26),12,wrongPass?c.danger:c.muted);
        }else if(ext){
            d.text(L"即将离开本地阅读器，请先核对链接地址。",box(x,y+34,width-50,32),13,c.muted);
            d.fill(box(x,y+74,width-52,50),c.hover,7);
            d.text(uri,box(x+10,y+74,width-72,50),12,c.ink,500);
        }else{
            if(forget && hasIndex(markedForDeletion,settings.items.size()))
                d.text(settings.items[markedForDeletion].path.filename().wstring(),box(x,y+39,width-52,25),13,c.ink,500);
            else d.text(markedForDeletion==-2?L"将停止保存阅读位置，并清空已有记录和书签。":L"所有阅读进度和本地书签都会被清空。",
                        box(x,y+39,width-52,25),13,c.ink);
        d.text(forget?L"对应的阅读进度和书签将被移除，原文件不受影响。":L"原始文档会保留在电脑上。",box(x,y+71,width-52,25),12.5f,c.muted);
        }
        action(box(r.r-221,r.b-61,86,37),L"取消",Icon::None,Action::Cancel);
        action(box(r.r-123,r.b-61,97,37),password?L"打开":ext?L"打开链接":forget?L"移除":markedForDeletion==-2?L"关闭记录":L"清空",
               Icon::None,ext?Action::ConfirmURI:Action::Confirm,true);
    }
    control(box(r.r-48,r.t+14,33,33),Icon::Close,Action::Cancel,L"关闭  Esc",false,true,0,19);
}
void App::notification(){
    if(!busy && (infoTip.empty() || GetTickCount64()>noticeUntil))return;
    auto text=busy ? L"正在打开 "+oneLine(opening.filename().wstring(),42)+L"…":infoTip;
    float w=min(W-44,d.measure(text,ui::body,ui::regular)+42);
    auto r=box((W-w)/2,H-98,w,42);
    d.shadow(r,ui::overlayRadius);d.fill(r,colors.ink,ui::overlayRadius,.97f);
    d.text(text,r.pad(15,0),ui::body,colors.panel,ui::regular,Align::Center);
}
void App::hint(){
    if(!tipReady || drag!=Drag::None || busy || down.act!=Action::None)return;
    auto currentHit=hit(mouse);
    auto s=currentHit.tip;
    if(s.empty() && popup==Popup::None && !panMode && doc){
        if(auto link=hitLink(mouse))s=link->page>=0?L"转到第 "+to_wstring(link->page+1)+L" 页":link->uri;
    }
    if(s.empty())return;
    float w=min(W-22,min(475.f,d.measure(s,12)+22));
    float y=mouse.y+21;if(y>H-38)y=mouse.y-39;
    auto r=box(clamp(mouse.x-w/2,8.f,W-w-8),y,w,30);
    d.shadow(r,ui::controlRadius);d.fill(r,colors.ink,ui::controlRadius,.97f);
    d.text(s,r.pad(10,0),ui::caption,colors.panel,ui::regular,Align::Center);
}
void App::paint(u64 timeMs){
    if(!ready || W<1 || H<1 || !d.ready())return;
    ++frame;
    hits.clear();urgent.clear();render.clear();thumbs.clear();prefetch.clear();inView.clear();
    scrolls={};pageEdit={};searchEdit={};passwordEdit={};libSearchEdit={};
    noteSearchEdit={};noteTextEdit={};pageNoteBadges.clear();
    syncPathEdit={};syncUrlEdit={};syncUserEdit={};syncPassEdit={};
    transUrlEdit={};transKeyEdit={};
    for(auto &m:metaEdits)m={};
    colors=Palette::withTheme(settings.dark);
    d.start(colors.background);
    if(doc){
        if(motion.marker.value)motion={};
        canvas();sidebar();toolbar();footer();
        if(findPending && activeMatch>=0 && activeMatch<int(matches.size())){
            int page=matches[activeMatch].page;
            if(!texts.contains(page))urgent.insert(urgent.begin(),Key{Work::Text,page});
        }
        if(translateWantPage>=0 && translateWantPage<doc->total() && doc->canCopy &&
           !texts.contains(translateWantPage) && !inView.contains(Key{Work::Text,translateWantPage}))
            urgent.insert(urgent.begin(),Key{Work::Text,translateWantPage});
        if(speechWantPage>=0 && speechWantPage<doc->total() && !texts.contains(speechWantPage))
            urgent.insert(urgent.begin(),Key{Work::Text,speechWantPage});
    }else{
        motion.animate=homeAnimations && winActive && !winMinimized && !busy && popup==Popup::None;
        motion.now=timeMs?timeMs:GetTickCount64();
        motion.pending=false;
        home();
    }
    setHomeTimer(motion.pending);
    paintPopup();notification();hint();
    if(!d.finish()){
        recoverTarget();
        return;
    }
    syncEdits();
    schedule();
}
} // namespace desk
