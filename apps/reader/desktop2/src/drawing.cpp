// SPDX-License-Identifier: MIT
#include "drawing.h"
#include <cstring>

namespace desk {
static void required(HRESULT result){
    if(FAILED(result))throw std::runtime_error("Graphics resource unavailable");
}
static D2D1_RECT_F rect(Rect r){return D2D1::RectF(r.l,r.t,r.r,r.b);}
static D2D1_POINT_2F pt(Point p){return D2D1::Point2F(p.x,p.y);}
static D2D1_COLOR_F tint(Color c,float a=1.f){
    return D2D1::ColorF(((c>>16)&255)/255.f,((c>>8)&255)/255.f,(c&255)/255.f,a);
}
Draw::Draw(){
    required(D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED,factory.GetAddressOf()));
    required(DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED,__uuidof(IDWriteFactory),
             reinterpret_cast<IUnknown**>(write.GetAddressOf())));
    required(CoCreateInstance(CLSID_WICImagingFactory,nullptr,CLSCTX_INPROC_SERVER,
             IID_PPV_ARGS(wic.GetAddressOf())));
    auto style=D2D1::StrokeStyleProperties(D2D1_CAP_STYLE_ROUND,D2D1_CAP_STYLE_ROUND,
                D2D1_CAP_STYLE_ROUND,D2D1_LINE_JOIN_ROUND);
    required(factory->CreateStrokeStyle(style,nullptr,0,rounded.GetAddressOf()));
}
void Draw::configured(){
    target->SetDpi(96*dpi,96*dpi);
    target->SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
    required(target->CreateSolidColorBrush(tint(0),brush.ReleaseAndGetAddressOf()));
}
void Draw::detach(){
    fileIcons.clear();
    brush.Reset();target.Reset();windowTarget.Reset();image.Reset();
}
void Draw::attach(HWND hwnd,UINT w,UINT h,float scale){
    detach();dpi=scale;
    auto props=D2D1::RenderTargetProperties();
    auto hwndProps=D2D1::HwndRenderTargetProperties(hwnd,D2D1::SizeU(max(1u,w),max(1u,h)));
    required(factory->CreateHwndRenderTarget(props,hwndProps,windowTarget.GetAddressOf()));
    target=windowTarget;
    configured();
}
bool Draw::resize(UINT w,UINT h,float scale){
    dpi=scale;
    if(windowTarget && w && h){
        if(FAILED(windowTarget->Resize(D2D1::SizeU(w,h))))return false;
        target->SetDpi(scale*96,scale*96);
    }
    return true;
}
void Draw::offscreen(UINT w,UINT h,float scale){
    detach();dpi=scale;
    required(wic->CreateBitmap(w,h,GUID_WICPixelFormat32bppPBGRA,WICBitmapCacheOnLoad,image.GetAddressOf()));
    auto props=D2D1::RenderTargetProperties(D2D1_RENDER_TARGET_TYPE_SOFTWARE,
        D2D1::PixelFormat(DXGI_FORMAT_B8G8R8A8_UNORM,D2D1_ALPHA_MODE_PREMULTIPLIED),96*scale,96*scale);
    required(factory->CreateWicBitmapRenderTarget(image.Get(),props,target.GetAddressOf()));
    configured();
}
void Draw::start(Color bg){
    target->BeginDraw();reset();target->Clear(tint(bg,bg==0xffffffff?0.f:1.f));
}
bool Draw::finish(){return SUCCEEDED(target->EndDraw());}
void Draw::savePNG(const fs::path &path){
    if(!image)throw std::logic_error("snapshot requires offscreen target");
    UINT w=0,h=0;required(image->GetSize(&w,&h));
    ComPtr<IWICStream> stream;
    required(wic->CreateStream(stream.GetAddressOf()));
    required(stream->InitializeFromFilename(path.c_str(),GENERIC_WRITE));
    ComPtr<IWICBitmapEncoder> encoder;
    required(wic->CreateEncoder(GUID_ContainerFormatPng,nullptr,encoder.GetAddressOf()));
    required(encoder->Initialize(stream.Get(),WICBitmapEncoderNoCache));
    ComPtr<IWICBitmapFrameEncode> frame;ComPtr<IPropertyBag2> bag;
    required(encoder->CreateNewFrame(frame.GetAddressOf(),bag.GetAddressOf()));
    required(frame->Initialize(bag.Get()));required(frame->SetSize(w,h));
    WICPixelFormatGUID guid=GUID_WICPixelFormat32bppBGRA;
    required(frame->SetPixelFormat(&guid));
    ComPtr<IWICFormatConverter> converted;
    required(wic->CreateFormatConverter(converted.GetAddressOf()));
    required(converted->Initialize(image.Get(),guid,WICBitmapDitherTypeNone,nullptr,0,WICBitmapPaletteTypeCustom));
    required(frame->WriteSource(converted.Get(),nullptr));
    required(frame->Commit());required(encoder->Commit());
}
bool Draw::fileIcon(const fs::path &file,float x,float y,float size,Color fallback){
    const auto *type=formatOf(file);
    int resource=type?type->icon:0;
    // Select the first frame at or above the actual pixel size. Keep the
    // cached WIC conversion local to this render target and snap to pixels.
    const int pixels=max(1,int(std::round(size*dpi)));
    int frame=256;
    for(int n:{16,20,24,28,32,40,48,56,64,96,128,256}){
        if(n>=pixels){frame=n;break;}
    }
    if(resource){
        auto [pos,fresh]=fileIcons.try_emplace({resource,frame});
        auto &icon=pos->second;
        if(fresh){
            HICON handle=static_cast<HICON>(LoadImageW(GetModuleHandleW(nullptr),
                MAKEINTRESOURCEW(resource),IMAGE_ICON,frame,frame,LR_DEFAULTCOLOR));
            if(handle){
                ComPtr<IWICBitmap> src;
                auto status=wic->CreateBitmapFromHICON(handle,src.GetAddressOf());
                DestroyIcon(handle);
                ComPtr<IWICBitmapSource> rgba;
                if(SUCCEEDED(status) && SUCCEEDED(WICConvertBitmapSource(
                        GUID_WICPixelFormat32bppPBGRA,src.Get(),rgba.GetAddressOf())))
                    target->CreateBitmapFromWicBitmap(rgba.Get(),nullptr,icon.GetAddressOf());
            }
        }
        if(icon){
            const float left=std::round(x*dpi-pixels*.5f)/dpi;
            const float top=std::round(y*dpi-pixels*.5f)/dpi;
            bitmap(icon,box(left,top,pixels/dpi,pixels/dpi));
            return true;
        }
    }
    symbol(Icon::File,x,y,size*.72f,fallback);
    return false;
}
void Draw::iconFile(const fs::path &file){
    vector<vector<char>> images;
    const int sizes[]={16,20,24,32,40,48,64,128,256};
    for(int side:sizes){
        offscreen(side,side,1);
        start(0xffffffff);logo(box(0,0,float(side),float(side)));
        required(finish()?S_OK:E_FAIL);
        auto png=file.parent_path()/(L"icon-"+to_wstring(side)+L".png");
        savePNG(png);
        std::ifstream in(png,std::ios::binary);
        images.emplace_back(std::istreambuf_iterator<char>(in),std::istreambuf_iterator<char>());
        if(images.back().empty())throw std::runtime_error("empty icon");
    }
    std::ofstream out(file,std::ios::binary);
    auto put=[&](uint32_t n,int bytes=2){for(int i=0;i<bytes;i++)out.put(char(n>>(i*8)));};
    put(0);put(1);put(unsigned(images.size()));
    unsigned cursor=6+unsigned(images.size())*16;
    for(size_t i=0;i<images.size();++i){
        put(sizes[i],1);put(sizes[i],1);put(0);put(1);put(32);
        put(unsigned(images[i].size()),4);put(cursor,4);cursor+=unsigned(images[i].size());
    }
    for(auto &data:images)out.write(data.data(),data.size());
    if(!out)throw std::runtime_error("cannot write icon");
}
ID2D1SolidColorBrush *Draw::color(Color c,float alpha){brush->SetColor(tint(c,alpha));return brush.Get();}
IDWriteTextFormat *Draw::format(float size,int weight,Align align,bool serif){
    auto key=std::make_tuple(int(size*10+.5f),weight,align,serif);
    auto &fmt=formats[key];
    if(!fmt){
        required(write->CreateTextFormat(serif?L"Georgia":L"Microsoft YaHei UI",nullptr,
            DWRITE_FONT_WEIGHT(weight),DWRITE_FONT_STYLE_NORMAL,DWRITE_FONT_STRETCH_NORMAL,
            size,L"zh-CN",fmt.GetAddressOf()));
        fmt->SetTextAlignment(align==Align::Left ? DWRITE_TEXT_ALIGNMENT_LEADING :
                              align==Align::Center ? DWRITE_TEXT_ALIGNMENT_CENTER : DWRITE_TEXT_ALIGNMENT_TRAILING);
        fmt->SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
        fmt->SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
        DWRITE_TRIMMING trim{DWRITE_TRIMMING_GRANULARITY_CHARACTER,0,0};
        ComPtr<IDWriteInlineObject> ellipsis;
        if(SUCCEEDED(write->CreateEllipsisTrimmingSign(fmt.Get(),ellipsis.GetAddressOf())))
            fmt->SetTrimming(&trim,ellipsis.Get());
    }
    return fmt.Get();
}
void Draw::fill(Rect r,Color c,float radius,float alpha){
    if(r.width()<=0 || r.height()<=0)return;
    if(radius<=0)target->FillRectangle(rect(r),color(c,alpha));
    else target->FillRoundedRectangle(D2D1::RoundedRect(rect(r),radius,radius),color(c,alpha));
}
void Draw::border(Rect r,Color c,float radius,float stroke,float alpha){
    if(r.width()<=0 || r.height()<=0)return;
    target->DrawRoundedRectangle(D2D1::RoundedRect(rect(r),radius,radius),color(c,alpha),stroke);
}
void Draw::dot(float x,float y,float radius,Color c,float alpha){
    target->FillEllipse(D2D1::Ellipse({x,y},radius,radius),color(c,alpha));
}
void Draw::circle(float x,float y,float radius,Color c,float stroke){
    target->DrawEllipse(D2D1::Ellipse({x,y},radius,radius),color(c),stroke);
}
void Draw::line(float x1,float y1,float x2,float y2,Color c,float stroke,float alpha){
    target->DrawLine({x1,y1},{x2,y2},color(c,alpha),stroke,rounded.Get());
}
ComPtr<ID2D1PathGeometry> Draw::geometry(std::initializer_list<Point> points,bool closed){
    ComPtr<ID2D1PathGeometry> geo;
    required(factory->CreatePathGeometry(geo.GetAddressOf()));
    ComPtr<ID2D1GeometrySink> sink;
    required(geo->Open(sink.GetAddressOf()));
    auto first=points.begin();
    sink->BeginFigure(pt(*first),closed?D2D1_FIGURE_BEGIN_FILLED:D2D1_FIGURE_BEGIN_HOLLOW);
    for(auto p=first+1;p!=points.end();++p)sink->AddLine(pt(*p));
    sink->EndFigure(closed?D2D1_FIGURE_END_CLOSED:D2D1_FIGURE_END_OPEN);
    required(sink->Close());
    return geo;
}
void Draw::poly(std::initializer_list<Point> pts,Color c,float alpha){
    if(pts.size()>=3)target->FillGeometry(geometry(pts,true).Get(),color(c,alpha));
}
void Draw::path(std::initializer_list<Point> pts,Color c,float weight){
    if(pts.size()>=2)target->DrawGeometry(geometry(pts,false).Get(),color(c),weight,rounded.Get());
}
void Draw::text(const wstring &s,Rect r,float size,Color c,int weight,Align align,bool serif){
    if(s.empty() || r.width()<=0 || r.height()<=0)return;
    auto fmt=format(size,weight,align,serif);
    target->DrawText(s.data(),UINT(s.length()),fmt,rect(r),color(c),D2D1_DRAW_TEXT_OPTIONS_CLIP);
}
void Draw::textWrap(const wstring &s,Rect r,float size,Color c,int weight,Align align,bool serif,bool topAlign){
    if(s.empty() || r.width()<=0 || r.height()<=0)return;
    ComPtr<IDWriteTextFormat> fmt;
    if(FAILED(write->CreateTextFormat(serif?L"Georgia":L"Microsoft YaHei UI",nullptr,
        DWRITE_FONT_WEIGHT(weight),DWRITE_FONT_STYLE_NORMAL,DWRITE_FONT_STRETCH_NORMAL,
        size,L"zh-CN",fmt.GetAddressOf())))return;
    fmt->SetTextAlignment(align==Align::Left ? DWRITE_TEXT_ALIGNMENT_LEADING :
                          align==Align::Center ? DWRITE_TEXT_ALIGNMENT_CENTER : DWRITE_TEXT_ALIGNMENT_TRAILING);
    fmt->SetParagraphAlignment(topAlign?DWRITE_PARAGRAPH_ALIGNMENT_NEAR:DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
    fmt->SetWordWrapping(DWRITE_WORD_WRAPPING_WRAP);
    DWRITE_TRIMMING trim{DWRITE_TRIMMING_GRANULARITY_CHARACTER,0,0};
    ComPtr<IDWriteInlineObject> ellipsis;
    if(SUCCEEDED(write->CreateEllipsisTrimmingSign(fmt.Get(),ellipsis.GetAddressOf())))
        fmt->SetTrimming(&trim,ellipsis.Get());
    target->DrawText(s.data(),UINT(s.length()),fmt.Get(),rect(r),color(c),D2D1_DRAW_TEXT_OPTIONS_CLIP);
}
// Use a single untrimmed layout for measurement and drawing. A negative
// return value means the caller cannot offer an accurate preview.
float Draw::scrollText(const wstring &s,Rect r,float &offset,Color ink,Color rail){
    ComPtr<IDWriteTextFormat> fmt;
    ComPtr<IDWriteTextLayout> layout;
    DWRITE_TEXT_METRICS m{};
    if(r.width()<32 || r.height()<16 ||
       FAILED(write->CreateTextFormat(L"Microsoft YaHei UI",nullptr,DWRITE_FONT_WEIGHT_NORMAL,
            DWRITE_FONT_STYLE_NORMAL,DWRITE_FONT_STRETCH_NORMAL,13,L"zh-CN",&fmt)) ||
       FAILED(write->CreateTextLayout(s.data(),UINT(s.size()),fmt.Get(),r.width()-12,1000000.f,&layout)) ||
       FAILED(layout->GetMetrics(&m)) || m.width>r.width()-11)return -1;
    float limit=max(0.f,m.height-r.height());
    offset=std::clamp(offset,0.f,limit);
    clip(r);
    target->DrawTextLayout({r.l,r.t-offset},layout.Get(),color(ink));
    if(limit>0){
        float h=max(12.f,r.height()*r.height()/m.height);
        fill(box(r.r-4,r.t+(r.height()-h)*offset/limit,3,h),rail,2);
    }
    releaseClip();
    return limit;
}
void Draw::bitmapCover(const Bitmap &img,Rect r,float radius,Color mat){
    if(!img || r.width()<=0 || r.height()<=0)return;
    fill(r,mat,radius);
    auto sz=img->GetPixelSize();
    if(!sz.width || !sz.height)return;
    float imgAspect=float(sz.width)/float(sz.height);
    float boxAspect=r.width()/r.height();
    // Center-crop only when aspect ratios are reasonably close; keep full
    // landscape slides/sheets cleanly framed on a paper mat otherwise.
    bool crop=imgAspect>=0.52f && imgAspect<=1.08f && boxAspect>=0.52f && boxAspect<=1.08f;
    Rect dest=r;
    if(crop){
        float scale=max(r.width()/float(sz.width),r.height()/float(sz.height));
        float dw=sz.width*scale,dh=sz.height*scale;
        dest=box(r.cx()-dw*.5f,r.cy()-dh*.5f,dw,dh);
    }else{
        float pad=min(r.width(),r.height())*.05f;
        float aw=max(1.f,r.width()-pad*2),ah=max(1.f,r.height()-pad*2);
        float scale=min(aw/float(sz.width),ah/float(sz.height));
        float dw=sz.width*scale,dh=sz.height*scale;
        dest=box(r.cx()-dw*.5f,r.cy()-dh*.5f,dw,dh);
    }
    ComPtr<ID2D1RoundedRectangleGeometry> geo;
    if(radius>0 && SUCCEEDED(factory->CreateRoundedRectangleGeometry(
            D2D1::RoundedRect(rect(r),radius,radius),geo.GetAddressOf()))){
        ComPtr<ID2D1Layer> layer;
        if(SUCCEEDED(target->CreateLayer(layer.GetAddressOf()))){
            target->PushLayer(D2D1::LayerParameters(rect(r),geo.Get()),layer.Get());
            target->DrawBitmap(img.Get(),rect(dest),1.f,D2D1_BITMAP_INTERPOLATION_MODE_LINEAR);
            target->PopLayer();
        }else{
            clip(r);
            target->DrawBitmap(img.Get(),rect(dest),1.f,D2D1_BITMAP_INTERPOLATION_MODE_LINEAR);
            releaseClip();
        }
    }else{
        clip(r);
        target->DrawBitmap(img.Get(),rect(dest),1.f,D2D1_BITMAP_INTERPOLATION_MODE_LINEAR);
        releaseClip();
    }
    // Subtle physical book spine highlight along the left edge.
    fill(box(r.l+1,r.t+radius*.6f,2.f,max(1.f,r.height()-radius*1.2f)),0xffffff,0,.20f);
    fill(box(r.l+3,r.t+radius*.6f,1.f,max(1.f,r.height()-radius*1.2f)),0x000000,0,.07f);
}
void Draw::typoCover(Rect r,const wstring &title,const wstring &author,const wstring &badge,bool dark){
    struct Tone { Color bg,fg,accent,band; };
    static constexpr Tone tones[]={
        {0x8c3a2d,0xfff6f0,0xf6c9b2,0x742d22},
        {0x2b4b45,0xf2f7f5,0xa7cbbd,0x223c37},
        {0x2c3b57,0xf3f5fa,0xb3c4e2,0x233048},
        {0x4c3a32,0xfaf3ee,0xdfbeab,0x3d2e27},
        {0x4f3448,0xf8f2f7,0xdcb5d1,0x3f2839},
        {0x6b502a,0xfbf6ed,0xe9cf9f,0x574020},
        {0x2f5363,0xf2f8fa,0xa9cfd9,0x254350},
        {0x363b42,0xf4f5f7,0xf0937a,0x2a2e34},
    };
    u64 h=14695981039346656037ull;
    for(wchar_t ch:title){h^=u64(ch);h*=1099511628211ull;}
    const auto &t=tones[h%std::size(tones)];
    float rad=6.f;
    fill(r,t.bg,rad);
    // Subtle decorative lower fold matching EXReader's folded-paper mark.
    ComPtr<ID2D1RoundedRectangleGeometry> geo;
    if(SUCCEEDED(factory->CreateRoundedRectangleGeometry(
            D2D1::RoundedRect(rect(r),rad,rad),geo.GetAddressOf()))){
        ComPtr<ID2D1Layer> layer;
        if(SUCCEEDED(target->CreateLayer(layer.GetAddressOf()))){
            target->PushLayer(D2D1::LayerParameters(rect(r),geo.Get()),layer.Get());
            poly({{r.l,r.b-r.height()*.20f},{r.cx()+r.width()*.10f,r.b-r.height()*.28f},
                  {r.r,r.b-r.height()*.15f},{r.r,r.b},{r.l,r.b}},t.band,.92f);
            target->PopLayer();
        }
    }
    // Book spine groove on left edge.
    fill(box(r.l+4,r.t+6,1.2f,max(1.f,r.height()-12)),0xffffff,0,.14f);
    fill(box(r.l+6,r.t+6,1.f,max(1.f,r.height()-12)),0x000000,0,.16f);
    // Inner editorial hairline frame.
    border(r.pad(11,10),t.accent,3,0.9f,.32f);
    // Format badge pill placed clear of top-left series and top-right favorite badges.
    if(!badge.empty()){
        float bw=clamp(measure(badge,9.5f,650)+14.f,32.f,r.width()-32.f);
        Rect pill=box(r.l+16,r.t+36,bw,18);
        fill(pill,0xffffff,4,.18f);
        text(badge,pill,9.5f,t.fg,650,Align::Center);
    }
    // Accent rule + Title.
    fill(box(r.l+16,r.t+63,22,2.2f),t.accent,1,.88f);
    float titleH=max(24.f,r.height()-124.f);
    float fontSz=title.size()>18?13.2f:title.size()>10?14.5f:16.5f;
    textWrap(title,box(r.l+16,r.t+72,r.width()-30,titleH),fontSz,t.fg,700,Align::Left,true,true);
    // Author footer.
    if(!author.empty()){
        text(author,box(r.l+16,r.b-32,r.width()-30,18),10.5f,t.accent,500);
    }else{
        text(L"EXReader",box(r.l+16,r.b-30,r.width()-30,16),9.5f,t.accent,500,Align::Left,false);
    }
    if(dark)border(r,0xffffff,rad,.8f,.12f);
}
float Draw::measure(const wstring &s,float size,int weight){
    if(s.empty())return 0;
    ComPtr<IDWriteTextLayout> lay;
    if(FAILED(write->CreateTextLayout(s.data(),UINT(s.size()),format(size,weight,Align::Left,false),
          65535,512,lay.GetAddressOf())))return 0;
    DWRITE_TEXT_METRICS metrics{};
    lay->GetMetrics(&metrics);
    return metrics.widthIncludingTrailingWhitespace;
}
void Draw::shadow(Rect r,float radius,float intensity){
    fill(r.pad(-6,-6).offset(0,4),0x0b1824,radius+6,.018f*intensity);
    fill(r.pad(-3,-3).offset(0,3),0x0b1824,radius+3,.032f*intensity);
    fill(r.pad(-1,-1).offset(0,2),0x101e29,radius+1,.05f*intensity);
}
Bitmap Draw::create(const Pixels &pixels){
    Bitmap b;
    if(pixels.bytes.empty() || !target)return b;
    auto props=D2D1::BitmapProperties(D2D1::PixelFormat(DXGI_FORMAT_B8G8R8A8_UNORM,D2D1_ALPHA_MODE_IGNORE),96,96);
    target->CreateBitmap(D2D1::SizeU(pixels.width,pixels.height),pixels.bytes.data(),pixels.width*4,
                         props,b.GetAddressOf());
    return b;
}
void Draw::bitmap(const Bitmap &img,Rect r,float alpha){
    if(!img || r.width()<=0 || r.height()<=0)return;
    auto sz=img->GetPixelSize();
    bool native=fabsf(sz.width-r.width()*dpi)<.01f && fabsf(sz.height-r.height()*dpi)<.01f;
    target->DrawBitmap(img.Get(),rect(r),alpha,native ? D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR
                                                   : D2D1_BITMAP_INTERPOLATION_MODE_LINEAR);
}
void Draw::clip(Rect r){target->PushAxisAlignedClip(rect(r),D2D1_ANTIALIAS_MODE_ALIASED);}
void Draw::releaseClip(){target->PopAxisAlignedClip();}
void Draw::reset(){target->SetTransform(D2D1::Matrix3x2F::Identity());}
void Draw::paperTransform(Rect r,int rotate){
    D2D1::Matrix3x2F m;
    switch(rotate&3){
        case 1:m={0,1,-1,0,r.r,r.t};break;
        case 2:m={-1,0,0,-1,r.r,r.b};break;
        case 3:m={0,-1,1,0,r.l,r.b};break;
        default:m=D2D1::Matrix3x2F::Translation(r.l,r.t);
    }
    target->SetTransform(m);
}
void Draw::paperTransformCropped(Rect r,int rotation,float ox,float oy){
    D2D1_MATRIX_3X2_F m;
    switch(rotation&3){
        case 1:m={0,1,-1,0,r.r,r.t};break;
        case 2:m={-1,0,0,-1,r.r,r.b};break;
        case 3:m={0,-1,1,0,r.l,r.b};break;
        default:m=D2D1::Matrix3x2F::Translation(r.l,r.t);
    }
    target->SetTransform(D2D1::Matrix3x2F::Translation(-ox,-oy)*m);
}
void Draw::logo(Rect r){
    auto p=[&](float x,float y){return Point{r.l+x*r.width()/100,r.t+y*r.height()/100};};
    fill(r,0xd94c34,r.width()*.245f);
    poly({p(16,30),p(45,39),p(49,79),p(16,68)},0xffd9bb);
    poly({p(84,30),p(53,39),p(49,79),p(84,68)},0xfffcf4);
    poly({p(22,19),p(47,29),p(49,79),p(37,46)},0xfffdf4);
    poly({p(74,17),p(60,43),p(49,79),p(50,33)},0xffb28b);
    poly({p(31,58),p(49,79),p(40,50)},0xe06b4c);
}
void Draw::art(Rect r,bool night,float open){
    // A folded mountain landscape, drawn from the same planes as the app mark.
    auto p=[&](float x,float y){return Point{r.l+x*r.width()/400,r.t+y*r.height()/230};};
    float s=r.width()/400;
    const float rise=24*(1-open);
    auto sun=p(264,71+rise);
    dot(sun.x,sun.y,52*s,night?0xce573c:0xf58d6a);
    for(int i=0;i<3;i++){
        auto a=p(226+12*i,46+9*i+rise),b=p(296+6*i,46+9*i+rise);
        line(a.x,a.y,b.x,b.y,0xffead4,1.4f*s,.72f);
    }
    poly({p(58,144),p(177,75),p(221,103),p(303,74),p(379,142),p(201,202)},night?0x674039:0xf5b395);
    poly({p(40,139),p(114,86),p(181,128),p(219,112),p(279,131),p(323,101),p(385,156),p(212,201)},night?0x38615a:0x8daea3);
    poly({p(35,150),p(164,110),p(205,153),p(241,144),p(345,114),p(377,160),p(201,208)},0x325959);
    poly({p(28,156),p(201,193),p(377,162),p(325,189),p(201,215),p(85,190)},0x233e4c,.28f);
    poly({p(36,147),p(105,129),p(181,156),p(202,183),p(238,153),p(291,144),p(379,151),p(202,205)},0x213d46);
    poly({p(42,144),p(92,128),p(163,144),p(202,179),p(239,148),p(296,145),p(375,148),p(202,198)},0xd6bfa8);
    poly({p(63,125),p(165,137),p(202,177),p(202,198),p(144,164)},0xfdf4de);
    poly({p(202,198),p(202,170),p(249,139),p(362,134),p(269,169)},0xf2e1c5);
    // Fan the leaves around the fixed spine. The ink follows the left leaf.
    auto leaf=[&](float angle){
        const float a=angle*(1-open),co=cosf(a),si=sinf(a);
        return [&,co,si](float x,float y){
            return p(202+(x-202)*co-(y-198)*si,198+(x-202)*si+(y-198)*co);
        };
    };
    auto left=leaf(.16f),right=leaf(-.16f),inner=leaf(.21f),back=leaf(-.21f);
    const auto spine=p(202,198);
    poly({left(32,74),left(104,81),left(173,116),left(202,174),spine,left(144,141),left(65,116)},0xfffaf0);
    poly({spine,back(199,159),back(208,104),back(235,66),back(267,32),back(252,93),back(235,149)},0xf6d7ac);
    poly({spine,right(203,140),right(230,102),right(296,94),right(362,98),right(286,119),right(236,151)},0xfff8e8);
    poly({spine,inner(165,112),inner(106,53),inner(150,69),inner(185,100)},0xe96244);
    poly({spine,inner(185,100),inner(161,51),inner(200,91),inner(211,144)},0xffae7e);
    poly({spine,right(207,149),right(236,96),right(278,71),right(239,144)},0xfffdf3);
    for(int i=0;i<4;i++){
        float dy=i*7;
        path({left(76+3*i,93+dy),left(130+3*i,110+dy),left(163+3*i,134+dy)},0xdab9a6,.9f*s);
    }
    auto star=[&](float x,float y,float size,Color c){
        size*=.3f+.7f*open*open;
        poly({p(x,y-size),p(x+size*.18f,y-size*.2f),p(x+size*.8f,y),p(x+size*.18f,y+size*.2f),
            p(x,y+size),p(x-size*.18f,y+size*.2f),p(x-size*.8f,y),p(x-size*.18f,y-size*.2f)},c);
    };
    star(103,27,12,0xe06748);star(330,48,9,night?0xffd3b8:0x386261);
    star(86,44,5,0xf0a181);
}
void Draw::symbol(Icon icon,float x,float y,float sz,Color c){
    float s=sz/24,sw=clamp(1.85f*s,1.28f,2.6f);
    auto p=[&](float a,float b){return Point{x+(a-12)*s,y+(b-12)*s};};
    auto q=[&](float a,float b,float w,float h){auto u=p(a,b);return box(u.x,u.y,w*s,h*s);};
    auto l=[&](float x1,float y1,float x2,float y2){auto a=p(x1,y1),b=p(x2,y2);line(a.x,a.y,b.x,b.y,c,sw);};
    auto k=[&](float a,float b,float d=1.35f){auto u=p(a,b);dot(u.x,u.y,d*s,c);};
    auto o=[&](float a,float b,float d){auto u=p(a,b);circle(u.x,u.y,d*s,c,sw);};
    auto b=[&](float a,float z,float w,float h,float rad=2){border(q(a,z,w,h),c,rad*s,sw);};
    auto trail=[&](std::initializer_list<Point> pts){path(pts,c,sw);};
    switch(icon){
    case Icon::Home:trail({p(2,11),p(12,2.6),p(22,11)});trail({p(5,9),p(5,21),p(10,21),p(10,14),p(14,14),p(14,21),p(19,21),p(19,9)});break;
    case Icon::Folder:case Icon::Open:
        trail({p(3,19),p(2,5),p(9,5),p(11,7),p(20,7),p(20,11)});
        trail({p(3,19),p(6,11),p(22,11),p(19,19),p(3,19)});break;
    case Icon::Sun:o(12,12,4.4f);for(int j=0;j<8;j++){float a=j*.785398f;float xx=cosf(a),yy=sinf(a);l(12+xx*8,12+yy*8,12+xx*10,12+yy*10);}break;
    case Icon::Moon:trail({p(20.5,15.5),p(19,18),p(16.5,20),p(13,21),p(9.5,20.7),p(6.2,19),p(3.7,15.7),p(3,12.3),p(3.7,8.6),p(5.7,5.5),p(9.7,3),p(9,6),p(9.5,9.5),p(11.3,12.7),p(14,14.8),p(17.2,15.7),p(20.5,15.5)});break;
    case Icon::Help:o(12,12,9);trail({p(9,9),p(10,7.6),p(12,7),p(14.4,7.8),p(15,9.6),p(14.4,11.2),p(12,13),p(12,14)});k(12,17,1);break;
    case Icon::More:k(5,12,1.65f);k(12,12,1.65f);k(19,12,1.65f);break;
    case Icon::Settings:l(3,6,7,6);o(10,6,2.5f);l(13,6,21,6);l(3,17,12,17);o(15,17,2.5f);l(18,17,21,17);break;
    case Icon::Search:o(10,10,7);l(15.4f,15.4f,21,21);break;
    case Icon::Bookmark:case Icon::Marked:
        if(icon==Icon::Marked)poly({p(5,3),p(19,3),p(19,21),p(12,16.8f),p(5,21)},c);
        trail({p(5,21),p(5,5),p(6.5,3),p(17.5,3),p(19,5),p(19,21),p(12,16.8f),p(5,21)});break;
    case Icon::Sidebar:b(2.5,4,19,16,2.6);l(9,4,9,20);break;
    case Icon::Chevron:case Icon::Next:trail({p(9,5),p(16,12),p(9,19)});break;
    case Icon::Prev:trail({p(15,5),p(8,12),p(15,19)});break;
    case Icon::Up:trail({p(5,15),p(12,8),p(19,15)});break;
    case Icon::Down:trail({p(5,9),p(12,16),p(19,9)});break;
    case Icon::Plus:l(12,5,12,19);[[fallthrough]];
    case Icon::Minus:l(5,12,19,12);break;
    case Icon::Rotate:trail({p(5,7),p(8,4),p(12,3),p(16,4),p(19,6.7),p(20.7,10.5),p(20.2,14.3),p(18,17.9),p(14.5,20.2),p(10,20.5),p(6.5,19),p(4,16)});trail({p(4,3),p(4,9),p(10,9)});break;
    case Icon::Fit:b(5,2.5f,14,19,1.8);l(12,7,12,17);trail({p(9.5,9),p(12,6.5),p(14.5,9)});trail({p(9.5,15),p(12,17.5),p(14.5,15)});break;
    case Icon::Width:l(2.5f,4,2.5f,20);l(21.5f,4,21.5f,20);l(6,12,18,12);trail({p(9,9),p(6,12),p(9,15)});trail({p(15,9),p(18,12),p(15,15)});break;
    case Icon::Clock:o(12,12,9);trail({p(12,7),p(12,12),p(15.5,14.2)});break;
    case Icon::Close:l(6,6,18,18);l(6,18,18,6);break;
    case Icon::Full:case Icon::ExitFull:
        for(int a:{-1,1})for(int z:{-1,1}){
            int q=icon==Icon::Full?8:4,d=icon==Icon::Full?4:8;
            trail({p(12+q*a,12+d*z),p(12+q*a,12+q*z),p(12+d*a,12+q*z)});
        }break;
    case Icon::Pages:b(3,3,7,7,1);b(14,3,7,7,1);b(3,14,7,7,1);b(14,14,7,7,1);break;
    case Icon::Outline:for(int i=5;i<21;i+=7){k(4,i,1.25f);l(9,i,21,i);}break;
    case Icon::Book:trail({p(12,6),p(7,4),p(2,4),p(2,18),p(7,18),p(12,20),p(17,18),p(22,18),p(22,4),p(17,4),p(12,6),p(12,20)});break;
    case Icon::Hand:trail({p(7,12),p(7,5),p(8,4),p(10,4),p(10,11),p(10,3),p(11.5,2),p(13,3),p(13,11),p(13,4),p(15,3),p(16.5,4),p(16.5,12),p(16.5,7),p(18.5,6),p(20,8),p(20,15),p(17,21),p(9,21),p(3,12),p(4,11),p(7,14)});break;
    case Icon::Arrow:case Icon::Go:l(3,12,20,12);trail({p(14,6),p(20,12),p(14,18)});break;
    case Icon::Check:trail({p(4,12),p(10,18),p(20,6)});break;
    case Icon::Copy:b(8,8,13,13);trail({p(5,16),p(3,16),p(3,3),p(16,3),p(16,5)});break;
    case Icon::Info:o(12,12,9);k(12,7.5,1.1);l(12,11.3f,12,16.5f);break;
    case Icon::Trash:l(3,6,21,6);l(9,3,15,3);trail({p(6,6),p(7,21),p(17,21),p(18,6)});l(10,10,10,17);l(14,10,14,17);break;
    case Icon::Keyboard:b(1.5,5,21,14,2);for(int i=5;i<22;i+=3){k(i,9,.85);k(i,12,.85);}l(8,15.5,16,15.5);break;
    case Icon::File:trail({p(5,2),p(14,2),p(20,8),p(20,22),p(5,22),p(5,2)});trail({p(14,2),p(14,8),p(20,8)});l(9,13,16,13);l(9,17,15,17);break;
    case Icon::Select:l(8,4,16,4);l(12,4,12,20);l(8,20,16,20);break;
    case Icon::Corner:trail({p(3,11),p(11,4),p(11,9),p(17,9),p(21,13),p(21,18),p(17,15),p(11,15),p(11,19),p(3,11)});break;
    case Icon::Pin:trail({p(12,3),p(15,9),p(22,10),p(17,15),p(18,21),p(12,18),p(6,21),p(7,15),p(2,10),p(9,9),p(12,3)});break;
    case Icon::Eye:case Icon::EyeOff:
        trail({p(2,12),p(5,8),p(9,6),p(15,6),p(19,8),p(22,12),p(19,16),p(15,18),p(9,18),p(5,16),p(2,12)});
        o(12,12,3);if(icon==Icon::EyeOff)l(4,3,20,21);break;
    case Icon::Globe:o(12,12,9);l(3,12,21,12);trail({p(12,3),p(8,8),p(8,16),p(12,21),p(16,16),p(16,8),p(12,3)});break;
    case Icon::Lock:b(4,10,16,11,2);trail({p(7,10),p(7,6),p(9,3),p(15,3),p(17,6),p(17,10)});l(12,14,12,17);break;
    case Icon::Warning:trail({p(12,3),p(22,21),p(2,21),p(12,3)});l(12,10,12,14);k(12,17,1);break;
    case Icon::Undo:trail({p(8,5),p(3,10),p(8,15)});trail({p(3,10),p(16,10),p(20,14),p(20,19)});break;
    case Icon::Star:case Icon::StarFilled:
        if(icon==Icon::StarFilled)
            poly({p(12,2.5f),p(14.9f,8.5f),p(21.5f,9.4f),p(16.7f,14.1f),p(17.9f,20.6f),
                  p(12,17.5f),p(6.1f,20.6f),p(7.3f,14.1f),p(2.5f,9.4f),p(9.1f,8.5f)},c);
        trail({p(12,2.5f),p(14.9f,8.5f),p(21.5f,9.4f),p(16.7f,14.1f),p(17.9f,20.6f),
               p(12,17.5f),p(6.1f,20.6f),p(7.3f,14.1f),p(2.5f,9.4f),p(9.1f,8.5f),p(12,2.5f)});
        break;
    case Icon::Tag:
        trail({p(3,12),p(3,4),p(11,4),p(21,14),p(13,22),p(3,12)});k(7.5f,8.5f,1.4f);break;
    case Icon::Series:
        b(3,4,6,16,1.2f);b(10,3,6,17,1.2f);trail({p(17,6),p(21,5),p(22,19),p(18,20),p(17,6)});break;
    case Icon::PlusFolder:
        trail({p(3,19),p(2,5),p(9,5),p(11,7),p(20,7),p(20,11)});
        trail({p(3,19),p(6,11),p(22,11),p(19,19),p(3,19)});
        l(14,13,14,18);l(11.5f,15.5f,16.5f,15.5f);break;
    case Icon::Sort:
        l(4,7,14,7);l(4,12,11,12);l(4,17,8,17);
        l(17.5f,5,17.5f,19);trail({p(14.5f,16),p(17.5f,19),p(20.5f,16)});break;
    case Icon::Edit:
        trail({p(4,20),p(5.2f,15.2f),p(16.8f,3.6f),p(20.4f,7.2f),p(8.8f,18.8f),p(4,20)});
        l(14.5f,6,18,9.5f);break;
    case Icon::Refresh:
        trail({p(19.5f,12),p(18.5f,16.5f),p(15,19.5f),p(10,19.5f),p(6,16.5f),p(4.5f,12),p(6,7.5f),p(10,4.5f),p(15.5f,5),p(19,8.5f)});
        trail({p(19.5f,4),p(19.2f,8.8f),p(14.5f,8.8f)});break;
    case Icon::Library:
        b(3,4,4.5f,16,1);b(9.5f,4,4.5f,16,1);trail({p(16,5),p(20.5f,4),p(22,19),p(17.5f,20),p(16,5)});break;
    case Icon::Filter:
        trail({p(3,5),p(21,5),p(14,13),p(14,19),p(10,20.5f),p(10,13),p(3,5)});break;
    case Icon::External:
        trail({p(14,4),p(20,4),p(20,10)});l(11,13,20,4);
        trail({p(19,13.5f),p(19,19),p(5,19),p(5,5),p(10.5f,5)});break;
    case Icon::Typography:
        trail({p(3,19),p(8,5),p(13,19)});l(4.8f,14,11.2f,14);
        o(18,15.5f,3.3f);l(21.3f,12.2f,21.3f,19);break;
    case Icon::ScrollMode:
        b(5,3,14,18,2);l(8.5f,8,15.5f,8);l(8.5f,12,15.5f,12);l(8.5f,16,13.5f,16);break;
    case Icon::PagedMode:
        b(3,4,8.5f,16,1.5f);b(12.5f,4,8.5f,16,1.5f);break;
    case Icon::Reset:
        trail({p(5,12),p(5.8f,8.2f),p(8.5f,5.6f),p(12,4.8f),p(15.8f,5.8f),p(18.5f,8.5f),p(19.2f,12),p(18.2f,15.8f),p(15.5f,18.4f),p(12,19.2f),p(8.4f,18.2f)});
        trail({p(5,7),p(5,12),p(10,12)});break;
    case Icon::Note:
        trail({p(4,3),p(20,3),p(20,15),p(14,21),p(4,21),p(4,3)});
        trail({p(14,21),p(14,15),p(20,15)});
        l(8,8.5f,16,8.5f);l(8,12,13,12);break;
    case Icon::Highlight:
        trail({p(4,19),p(20,19)});
        trail({p(6.5f,15),p(14.5f,4),p(18.5f,6.8f),p(10.5f,17.8f),p(6.5f,15)});
        l(6.5f,15,5,19);l(10.5f,17.8f,8.5f,19);break;
    case Icon::Export:
        trail({p(12,15),p(12,4)});
        trail({p(7.5f,8.5f),p(12,4),p(16.5f,8.5f)});
        trail({p(4,14),p(4,19),p(20,19),p(20,14)});break;
    case Icon::SinglePage:
        b(5,3,14,18,2);l(8.5f,9,15.5f,9);l(8.5f,13,15.5f,13);break;
    case Icon::DualPage:
        b(2.5f,4,8.5f,16,1.5f);b(13,4,8.5f,16,1.5f);break;
    case Icon::Webtoon:
        b(6,2,12,8.5f,1.2f);b(6,13.5f,12,8.5f,1.2f);l(12,10.5f,12,13.5f);break;
    case Icon::Crop:
        trail({p(7,3),p(7,17),p(21,17)});
        trail({p(3,7),p(17,7),p(17,21)});break;
    case Icon::DirectionRTL:
        l(19,12,5,12);trail({p(10,7),p(5,12),p(10,17)});break;
    case Icon::DirectionLTR:
        l(5,12,19,12);trail({p(14,7),p(19,12),p(14,17)});break;
    case Icon::Stats:
        l(3,20,21,20);
        b(5,13,3.2f,7,.8f);b(10.4f,8,3.2f,12,.8f);b(15.8f,4,3.2f,16,.8f);break;
    case Icon::Calendar:
        b(3,5,18,16,2);l(3,10,21,10);l(8,3,8,6.5f);l(16,3,16,6.5f);
        k(8,14,1.1f);k(12,14,1.1f);k(16,14,1.1f);k(8,17.5f,1.1f);k(12,17.5f,1.1f);break;
    case Icon::Flame:
        trail({p(12,2.5f),p(15.8f,7.5f),p(19,11.5f),p(18.6f,16.5f),p(15.5f,20),p(12,21),
               p(8.5f,20),p(5.4f,16.5f),p(5,11.5f),p(8.2f,7.5f),p(12,2.5f)});
        trail({p(12,11.5f),p(14.2f,14.5f),p(13.8f,17.5f),p(12,18.8f),p(10.2f,17.5f),p(9.8f,14.5f),p(12,11.5f)});break;
    case Icon::Sync:
        trail({p(4,10),p(6.5f,6.5f),p(10.5f,4.5f),p(15,4.8f),p(18.5f,7.5f),p(19.5f,10)});
        trail({p(19.5f,5.5f),p(19.5f,10),p(15,10)});
        trail({p(20,14),p(17.5f,17.5f),p(13.5f,19.5f),p(9,19.2f),p(5.5f,16.5f),p(4.5f,14)});
        trail({p(4.5f,18.5f),p(4.5f,14),p(9,14)});break;
    case Icon::Speaker:
        poly({p(3,9.5f),p(7,9.5f),p(12,5.5f),p(12,18.5f),p(7,14.5f),p(3,14.5f)},c);
        trail({p(15,9),p(16.5f,10.5f),p(17,12),p(16.5f,13.5f),p(15,15)});
        trail({p(18,6.5f),p(20.2f,9.2f),p(21,12),p(20.2f,14.8f),p(18,17.5f)});break;
    case Icon::Play:
        poly({p(7,4.5f),p(19.5f,12),p(7,19.5f)},c);break;
    case Icon::Pause:
        fill(q(6.5f,5,4,14),c,1.2f*s);fill(q(13.5f,5,4,14),c,1.2f*s);break;
    case Icon::Stop:
        fill(q(5.5f,5.5f,13,13),c,1.8f*s);break;
    case Icon::Translate:
        trail({p(3.5f,5),p(13,5),p(13,13),p(9.5f,13),p(7,15.5f),p(7,13),p(3.5f,13),p(3.5f,5)});
        trail({p(11,11),p(20.5f,11),p(20.5f,18.5f),p(17.5f,18.5f),p(15.5f,20.5f),p(15.5f,18.5f),p(11,18.5f),p(11,11)});
        l(6,8,10.5f,8);l(8.2f,6,8.2f,10.5f);l(13.5f,14.5f,18,14.5f);break;
    case Icon::Enhance:
        l(3.5f,20.5f,14,10);
        trail({p(17,2.5f),p(17,9.5f)});trail({p(13.5f,6),p(20.5f,6)});
        trail({p(7.5f,4.5f),p(7.5f,8.5f)});trail({p(5.5f,6.5f),p(9.5f,6.5f)});
        trail({p(19.5f,15),p(19.5f,18)});trail({p(18,16.5f),p(21,16.5f)});break;
    default:break;
    }
}
} // namespace desk
