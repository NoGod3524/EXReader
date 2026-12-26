// SPDX-License-Identifier: MIT
#pragma once
#include "reader.h"
#include <d2d1.h>
#include <dwrite.h>
#include <wincodec.h>
#include <wrl/client.h>
#include <initializer_list>

namespace desk {
using Microsoft::WRL::ComPtr;
using Color=unsigned;
using Bitmap=ComPtr<ID2D1Bitmap>;
struct Palette {
    Color background=0xf7f6f3,panel=0xffffff,side=0xfdfcfb,canvas=0xe5e6e8;
    Color ink=0x20242b,muted=0x626973,hint=0x89909a,border=0xe7e6e3;
    Color hover=0xf1f1ef,pressed=0xe9e9e7,focus=0xffede7,accent=0xcf4c34;
    Color brand=0xd65239,sheet=0xfff7ee,rail=0xc4c7ca,popup=0xffffff;
    static Palette withTheme(bool dark){
        if(!dark)return {};
        return {0x181b20,0x23262c,0x202329,0x15181c,0xf1f2f4,0xb4bac3,0x9099a4,
                0x373b43,0x30343b,0x383e46,0x452d2b,0xff937d,0xd65239,0x362b29,
                0x565d66,0x292d34};
    }
};
enum class Icon {
    None,Home,Open,Sun,Moon,Help,More,Settings,Search,Bookmark,Marked,Sidebar,
    Prev,Next,Up,Down,Plus,Minus,Rotate,Fit,Width,Clock,Close,Full,ExitFull,
    Pages,Outline,Book,Hand,Arrow,Go,Globe,Check,Copy,Info,Trash,Keyboard,File,
    Select,Corner,Pin,Eye,EyeOff,Folder,Chevron,Lock,Warning,Undo,
    Star,StarFilled,Tag,Series,PlusFolder,Sort,Edit,Refresh,Library,Filter,External,
    Typography,ScrollMode,PagedMode,Reset,
    Note,Highlight,Export,
    SinglePage,DualPage,Webtoon,Crop,DirectionRTL,DirectionLTR,
    Stats,Calendar,Flame,Sync
    ,Speaker,Play,Pause,Stop,Translate,Enhance
};
enum class Align {Left,Center,Right};
class Draw {
    ComPtr<ID2D1Factory> factory;
    ComPtr<IDWriteFactory> write;
    ComPtr<IWICImagingFactory> wic;
    ComPtr<IWICBitmap> image;
    ComPtr<ID2D1HwndRenderTarget> windowTarget;
    ComPtr<ID2D1RenderTarget> target;
    ComPtr<ID2D1SolidColorBrush> brush;
    ComPtr<ID2D1StrokeStyle> rounded;
    std::map<std::tuple<int,int,Align,bool>,ComPtr<IDWriteTextFormat>> formats;
    std::map<std::pair<int,int>,Bitmap> fileIcons;
    IDWriteTextFormat* format(float size,int weight,Align align,bool serif);
    ID2D1SolidColorBrush* color(Color hex,float alpha=1.f);
    ComPtr<ID2D1PathGeometry> geometry(std::initializer_list<Point> points,bool fill);
    void configured();
public:
    float dpi=1;
    Draw();
    void attach(HWND hwnd,UINT width,UINT height,float scale);
    void offscreen(UINT width,UINT height,float scale=1);
    void detach();
    bool ready()const{return target!=nullptr;}
    bool resize(UINT width,UINT height,float scale);
    void start(Color bg);
    bool finish();
    void savePNG(const fs::path &path);
    void iconFile(const fs::path &file);
    bool fileIcon(const fs::path &file,float x,float y,float size,Color fallback);
    void fill(Rect r,Color c,float radius=0,float alpha=1);
    void border(Rect r,Color c,float radius=0,float stroke=1,float alpha=1);
    void dot(float x,float y,float radius,Color c,float alpha=1);
    void circle(float x,float y,float radius,Color c,float stroke=1.5f);
    void line(float x1,float y1,float x2,float y2,Color c,float stroke=1.5f,float alpha=1);
    void poly(std::initializer_list<Point> pts,Color c,float alpha=1);
    void path(std::initializer_list<Point> pts,Color c,float weight=1.5f);
    void text(const wstring &s,Rect r,float size,Color c,int weight=400,Align align=Align::Left,bool serif=false);
    void textWrap(const wstring &s,Rect r,float size,Color c,int weight=400,Align align=Align::Left,bool serif=false,bool topAlign=false);
    float scrollText(const wstring &s,Rect r,float &offset,Color ink,Color rail);
    float measure(const wstring &s,float size,int weight=400);
    void symbol(Icon type,float x,float y,float size,Color c);
    void logo(Rect r);
    void art(Rect r,bool dark);
    void typoCover(Rect r,const wstring &title,const wstring &author,const wstring &badge,bool dark);
    void bitmapCover(const Bitmap &img,Rect r,float radius=6,Color mat=0xffffff);
    void shadow(Rect r,float radius,float intensity=1);
    Bitmap create(const Pixels &pixels);
    void bitmap(const Bitmap &img,Rect r,float alpha=1);
    void clip(Rect r);
    void releaseClip();
    void reset();
    void paperTransform(Rect r,int rotation);
    void paperTransformCropped(Rect r,int rotation,float ox,float oy);
};
} // namespace desk
