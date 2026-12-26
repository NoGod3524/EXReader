// SPDX-License-Identifier: MIT
#pragma once
#include "reader.h"

namespace desk {

// One instance belongs to the worker's Document, never to a shared Book.
// A complex page can have a tighter ceiling than its neighbours. Forget
// the ceiling when that document closes and keep bitmap cache keys intact.
class AdaptiveTiles {
    std::set<int> smallPages;
    // A second-level failure can be highly local (for example, several
    // overlapping masks). Reuse its exact page, scale and rectangle only.
    std::deque<Key> smallAreas;
    static constexpr size_t maxAreas=128;
public:
    struct Trace {
        unsigned calls=0,limits=0,finished=0;
        int largest=0;
        Key failed{};
        string reason;
    };
    static constexpr unsigned maxCalls=128;
    static constexpr int firstEdge=512,lastEdge=256;

    // The caller requests one rectangle in scaled, cropped page pixels.
    // A split only changes its partition, never the PDF transform, scale,
    // transparency budget, clipping convention, or output pixel positions.
    exr_status render(exr_fixed_document *pdf,const Key &key,double scale,
                      const exr_fixed_render_options &options,Pixels &out,Trace *trace=nullptr,
                      int *reschedule=nullptr){
        if(reschedule)*reschedule=0;
        if(trace)*trace={};
        out={};
        if(key.page<0 || key.width<=0 || key.w<=0 || key.h<=0 || key.x<0 || key.y<0)return EXR_ARGUMENT;
        if(key.w>8192 || key.h>8192 || u64(key.w)*key.h>10*1024*1024)return EXR_LIMIT;
        auto &control=options.control;
        auto stopped=[&](){return control.cancelled && control.cancelled(control.context);};
        // Only commit after all subrectangles have succeeded. An interrupted
        // operation never publishes a partially initialized bitmap to the UI.
        Pixels assembled;
        unsigned calls=0;
        bool small=!smallPages.empty() && smallPages.contains(key.page);
        auto rect=[&](int x,int y,int w,int h){return Key{key.type,key.page,key.width,key.x+x,key.y+y,w,h};};
        auto draw=[&](int dx,int dy,int width,int height)->exr_status {
            if(trace){
                ++trace->calls;
                trace->largest=max(trace->largest,max(width,height));
            }
            exr_bitmap bmp{};
            exr_error error{};
            auto status=exr_fixed_render_tile(pdf,key.page,scale,unsigned(key.x)+dx,unsigned(key.y)+dy,
                                               width,height,&options,&bmp,&error);
            if(status!=EXR_OK){
                if(trace && status==EXR_LIMIT){
                    ++trace->limits;
                    trace->failed=rect(dx,dy,width,height);
                    trace->reason=error.message;
                }
                return status;
            }
            std::unique_ptr<exr_bitmap,decltype(&exr_bitmap_free)> owner(&bmp,exr_bitmap_free);
            if(bmp.width!=unsigned(width) || bmp.height!=unsigned(height) || bmp.channels!=4 ||
               !bmp.pixels || bmp.stride<4*bmp.width)return EXR_FORMAT;
            if(assembled.bytes.empty())assembled.bytes.resize(size_t(key.w)*key.h*4);
            for(unsigned y=0;y<bmp.height;++y){
                if((y&63)==0 && stopped())return EXR_CANCELLED;
                auto src=bmp.pixels+size_t(y)*bmp.stride;
                auto dst=assembled.bytes.data()+4*((size_t(dy)+y)*key.w+dx);
                // EXReader has already composited the page over opaque white.
                for(unsigned x=0;x<bmp.width;++x,src+=4,dst+=4){
                    dst[0]=src[2];dst[1]=src[1];dst[2]=src[0];dst[3]=255;
                }
            }
            if(trace)++trace->finished;
            return EXR_OK;
        };
        auto region=[&](auto &&self,int x,int y,int w,int h)->exr_status {
            if(stopped())return EXR_CANCELLED;
            int longest=max(w,h);
            int step=small && longest>firstEdge ? firstEdge : 0;
            if(!step && longest>lastEdge && longest<=firstEdge && !smallAreas.empty()){
                auto location=rect(x,y,w,h);
                if(std::find(smallAreas.begin(),smallAreas.end(),location)!=smallAreas.end())step=lastEdge;
            }
            if(!step){
                if(calls==maxCalls)return EXR_LIMIT;
                ++calls;
                auto result=draw(x,y,w,h);
                if(result!=EXR_LIMIT || longest<=lastEdge)return result;
                if(longest>firstEdge){
                    step=firstEdge;
                    smallPages.insert(key.page);
                    small=true;
                }else{
                    step=lastEdge;
                    if(smallAreas.size()==maxAreas)smallAreas.pop_front();
                    smallAreas.push_back(rect(x,y,w,h));
                }
            }
            // The live viewer requests only visible children. This avoids
            // delaying the first visible pixel while painting offscreen rows.
            // Individual 512px cells still assemble any smaller pieces here.
            if(reschedule && step==firstEdge){
                *reschedule=step;
                return EXR_LIMIT;
            }
            for(int v=0;v<h;v+=step){
                for(int u=0;u<w;u+=step){
                    auto result=self(self,x+u,y+v,min(step,w-u),min(step,h-v));
                    if(result!=EXR_OK)return result;
                }
            }
            return EXR_OK;
        };
        auto status=region(region,0,0,key.w,key.h);
        if(status!=EXR_OK)return status;
        if(stopped())return EXR_CANCELLED;
        assembled.width=unsigned(key.w);assembled.height=unsigned(key.h);
        out=std::move(assembled);
        return EXR_OK;
    }
};
} // namespace desk
