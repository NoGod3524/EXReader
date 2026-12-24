// SPDX-License-Identifier: MIT
#include "app.h"
#include <shobjidl.h>
#include <cmath>

namespace desk {
Rect App::CoverDraft::crop()const{
    if(!image.width || !image.height)return {};
    float scale=min(image.width/300.f,image.height/426.f)/zoom;
    float w=300*scale,h=426*scale;
    return box(clamp(x*image.width-w/2,0.f,max(0.f,image.width-w)),
               clamp(y*image.height-h/2,0.f,max(0.f,image.height-h)),w,h);
}

void App::CoverDraft::pan(float dx,float dy){
    if(!image.width || !preview.width())return;
    auto r=crop();
    x=(r.cx()-dx*r.width()/preview.width())/image.width;
    y=(r.cy()-dy*r.height()/preview.height())/image.height;
    r=crop();x=r.cx()/image.width;y=r.cy()/image.height;
}

Pixels App::CoverDraft::render()const{
    if(image.bytes.empty())return {};
    Pixels result{300,426,vector<uchar>(300*426*4)};
    auto r=crop();
    for(unsigned row=0;row<result.height;++row){
        float sy=clamp(r.t+(row+.5f)*r.height()/result.height-.5f,0.f,float(image.height-1));
        unsigned y0=unsigned(sy),y1=min(y0+1,image.height-1);
        for(unsigned col=0;col<result.width;++col){
            float sx=clamp(r.l+(col+.5f)*r.width()/result.width-.5f,0.f,float(image.width-1));
            unsigned x0=unsigned(sx),x1=min(x0+1,image.width-1);
            for(unsigned c=0;c<4;++c){
                auto sample=[&](unsigned u,unsigned v){return float(image.bytes[(v*image.width+u)*4+c]);};
                float a=std::lerp(sample(x0,y0),sample(x1,y0),sx-x0);
                float b=std::lerp(sample(x0,y1),sample(x1,y1),sx-x0);
                result.bytes[(row*result.width+col)*4+c]=uchar(std::lround(std::lerp(a,b,sy-y0)));
            }
        }
    }
    return result;
}

void App::chooseCover(const fs::path &preset){
    fs::path path=preset;
    if(path.empty()){
        if(testing || quietNative || !hwnd)return;
        ComPtr<IFileOpenDialog> dlg;
        if(FAILED(CoCreateInstance(CLSID_FileOpenDialog,nullptr,CLSCTX_INPROC_SERVER,IID_PPV_ARGS(&dlg)))){
            coverDraft.error=L"无法打开图片选择器";return;
        }
        COMDLG_FILTERSPEC types[]={{L"封面图片",L"*.png;*.jpg;*.jpeg"}};
        dlg->SetTitle(L"选择本地封面图片");
        dlg->SetFileTypes(1,types);
        dlg->SetOptions(FOS_FORCEFILESYSTEM|FOS_FILEMUSTEXIST|FOS_PATHMUSTEXIST|FOS_DONTADDTORECENT|FOS_NOCHANGEDIR);
        if(FAILED(dlg->Show(hwnd)))return;
        ComPtr<IShellItem> selected;
        PWSTR name=nullptr;
        if(FAILED(dlg->GetResult(&selected)) || FAILED(selected->GetDisplayName(SIGDN_FILESYSPATH,&name)))return;
        path=name;CoTaskMemFree(name);
    }
    if(!readCoverImage(path,coverDraft.image)){
        coverDraft.error=L"图片损坏、尺寸超限或格式不支持";return;
    }
    coverDraft.bitmap.Reset();coverDraft.error.clear();
    doAction(Action::CoverReset);
}

void App::applyCover(bool clear){
    auto it=library.find(menuBookId);
    if(!it || (coverDraft.series && it->series.empty()))return;
    if(clear && library.artworkFor(*it,coverDraft.series).empty())return;
    if(!clear && coverDraft.image.bytes.empty()){chooseCover();return;}
    auto pixels=clear?Pixels{}:coverDraft.render();
    if(!library.changeArtwork(it->id,coverDraft.series,clear?nullptr:&pixels)){
        coverDraft.error=L"保存失败，请检查本地数据目录";return;
    }
    bool series=coverDraft.series;
    setPopup(Popup::None);
    notice(clear?L"已恢复原来的封面设置":series?L"已应用到系列中使用自动封面的书籍":L"已更新本书封面",1800);
}

bool App::coverKey(UINT vk,bool shift){
    float step=shift?10.f:1.f;
    switch(vk){
    case VK_LEFT:coverDraft.pan(step,0);break;
    case VK_RIGHT:coverDraft.pan(-step,0);break;
    case VK_UP:coverDraft.pan(0,step);break;
    case VK_DOWN:coverDraft.pan(0,-step);break;
    case VK_OEM_PLUS:case VK_ADD:doAction(Action::CoverZoom,shift?10:1);break;
    case VK_OEM_MINUS:case VK_SUBTRACT:doAction(Action::CoverZoom,shift?-10:-1);break;
    case VK_HOME:doAction(Action::CoverReset);break;
    case 'O':doAction(Action::CoverPick);break;
    case VK_TAB:
        if(auto it=library.find(menuBookId);it && !it->series.empty())
            doAction(Action::CoverScope,!coverDraft.series);
        break;
    case VK_RETURN:doAction(Action::CoverApply);break;
    case VK_DELETE:doAction(Action::CoverClear);break;
    }
    redraw();return true;
}

void App::paintCoverEditor(){
    auto it=library.find(menuBookId);
    if(!it){setPopup(Popup::None);return;}
    auto &a=coverDraft;
    const auto &c=colors;
    const bool chosen=!a.image.bytes.empty();
    const bool canClear=!library.artworkFor(*it,a.series).empty();
    if(chosen && !a.bitmap)a.bitmap=d.create(a.image);
    d.fill(box(0,0,W,H),0x111822,0,settings.dark?.66f:.4f);
    float w=min(684.f,W-32),h=min(478.f,H-24);
    auto r=popupRect=box((W-w)/2,(H-h)/2,w,h);
    d.shadow(r,18,2);d.fill(r,c.panel,18);d.border(r,c.border,18);
    d.text(L"自定义封面",box(r.l+26,r.t+14,w-90,32),20,c.ink,650);
    control(box(r.r-50,r.t+13,34,34),Icon::Close,Action::Cancel,L"取消  Esc");
    Rect stage=box(r.l+24,r.t+60,260,h-140);
    d.fill(stage,c.canvas,11);
    float ph=min(310.f,stage.height()-28),pw=ph*300/426;
    auto view=a.preview=box(stage.cx()-pw/2,stage.cy()-ph/2,pw,ph);
    d.shadow(view,3,1.5f);d.fill(view,c.side,3);
    if(a.bitmap){
        auto crop=a.crop();
        float k=pw/crop.width();
        d.clip(view);
        d.bitmap(a.bitmap,box(view.l-crop.l*k,view.t-crop.t*k,a.image.width*k,a.image.height*k));
        if(drag==Drag::Artwork)for(int i=1;i<=2;++i){
            d.line(view.l+i*pw/3,view.t,view.l+i*pw/3,view.b,0xffffff,1,.6f);
            d.line(view.l,view.t+i*ph/3,view.r,view.t+i*ph/3,0xffffff,1,.6f);
        }
        d.releaseClip();
        addHit(view,Action::CoverPan,L"拖动图片调整位置，滚轮缩放");
    }else{
        d.symbol(Icon::Plus,view.cx(),view.cy()-18,32,c.accent);
        d.text(L"选择图片",box(view.l,view.cy()+6,pw,24),15,c.ink,600,Align::Center);
        d.text(L"PNG  /  JPEG",box(view.l,view.cy()+34,pw,20),12,c.muted,400,Align::Center);
        addHit(view,Action::CoverPick,L"选择本地图片  O");
    }
    d.border(view,c.border,2);
    float x=stage.r+26,y=stage.t,bw=r.r-24-x;
    d.text(it->title,box(x,y,bw,26),16,c.ink,650);
    d.text(it->series.empty()?L"未设置系列，可在编辑信息中添加":L"系列  ·  "+it->series,
           box(x,y+26,bw,22),13,c.muted);
    auto scope=[&](float left,bool series){
        bool active=a.series==series,enabled=!series || !it->series.empty();
        auto b=box(left,y+60,(bw-8)/2,34);
        d.fill(b,active?c.focus:highlight(b)&&enabled?c.hover:c.side,8);
        d.border(b,active?c.accent:c.border,8);
        d.text(series?L"整个系列":L"仅本书",b,14,!enabled?c.hint:active?c.accent:c.ink,600,Align::Center);
        addHit(b,Action::CoverScope,enabled?L"切换应用范围  Tab":L"请先添加系列",series,enabled);
    };
    scope(x,false);scope(x+(bw+8)/2,true);
    d.text(a.series?L"仅用于自动封面，保留各书手动设置":L"优先于系列封面，原书和原图保持不变",
           box(x,y+99,bw,22),12,c.muted);
    action(box(x,y+134,130,34),chosen?L"更换图片":L"选择图片",Icon::Folder,Action::CoverPick);
    d.text(L"PNG / JPEG  ·  ≤ 16 MB",box(x+137,y+134,bw-137,34),12,c.muted,400,Align::Right);
    control(box(x,y+183,34,34),Icon::Minus,Action::CoverZoom,L"缩小  −",false,chosen && a.zoom>1,-5);
    d.text(to_wstring(int(std::lround(a.zoom*100)))+L"%",box(x+36,y+183,61,34),15,c.ink,600,Align::Center);
    control(box(x+99,y+183,34,34),Icon::Plus,Action::CoverZoom,L"放大  +",false,chosen && a.zoom<4,5);
    action(box(r.r-122,y+183,98,34),L"重置",Icon::Reset,Action::CoverReset);
    d.text(L"拖动或方向键移动  ·  滚轮或 ± 缩放",box(x,y+228,bw,24),12.5f,c.muted);
    d.text(L"Tab 切换范围  ·  Home 重置  ·  Enter 应用",box(x,y+252,bw,24),12.5f,c.muted);
    d.text(a.error.empty()?L"裁剪结果仅保存在本机":a.error,
           box(x,stage.b-27,bw,26),13,a.error.empty()?c.muted:c.accent,500);
    d.line(r.l+24,r.b-64,r.r-24,r.b-64,c.border,1);
    if(canClear)action(box(r.l+24,r.b-51,152,36),a.series?L"移除系列封面":L"移除本书封面",Icon::Undo,Action::CoverClear);
    action(box(r.r-212,r.b-51,84,36),L"取消",Icon::None,Action::Cancel);
    action(box(r.r-118,r.b-51,94,36),chosen?L"应用":L"选图",Icon::None,chosen?Action::CoverApply:Action::CoverPick,true);
}
} // namespace desk
