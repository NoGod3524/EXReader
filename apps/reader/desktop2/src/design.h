// SPDX-License-Identifier: MIT
#pragma once

namespace desk {
using Color=unsigned;
}

// Desktop layout uses Direct2D DIPs. See DESIGN.md. Page artwork and reader-selected paper colors are separate.
namespace desk::ui {
inline constexpr float xs=4, sm=8, md=12, lg=16, xl=24, xxl=32;
inline constexpr float caption=12, body=14, subtitle=20, title=28;
inline constexpr int regular=400, strong=600;
inline constexpr float controlRadius=4, coverRadius=6, overlayRadius=8;
inline constexpr float target=32, controlHeight=36, focusStroke=2;
inline constexpr unsigned hoverMs=140, tabMs=200, bookMs=380;

struct Theme {
    Color surface, pane, ink, secondary, edge, outline, hover, pressed;
    Color accent, selected, action, actionHover, actionPressed, onAction, danger, success;
};
inline constexpr Theme light{
    0xffffff,0xf6f6f5,0x20242b,0x565d67,0xe5e5e3,0xbabdc2,0xf0efee,0xe5e4e2,
    0xad3823,0xfbe6de,0xbd4028,0xa93420,0x902b19,0xffffff,0xa52c24,0x227458};
inline constexpr Theme dark{
    0x23262c,0x1c1f24,0xf4f4f5,0xbfc4cd,0x3b4047,0x686f79,0x343940,0x404650,
    0xffa68e,0x4b302b,0xff9c80,0xffb39d,0xf18a70,0x321911,0xffaaa2,0x76cfad};
constexpr const Theme& theme(bool night){return night?dark:light;}

inline constexpr float header=66, footer=32, toolbar=56, contentMax=1080;
namespace shelf {
inline constexpr float paneWidth=200;
inline constexpr float large=1008, paneMinHeight=560, splitImport=920;
inline constexpr float bookInfo=72, gridInset=8;
inline constexpr bool hasPane(float width,float height){
    return width>=large && height>=paneMinHeight;
}
}
} // namespace desk::ui

namespace desk {
// Existing views use these role names, all derived from the same two themes.
struct Palette {
    Color background, panel, side, canvas, ink, muted, hint, border;
    Color hover, pressed, focus, accent, brand, rail, popup, outline;
    Color onBrand, brandHover, brandPressed, danger, success, dangerBg, successBg;
    static constexpr Palette withTheme(bool dark){
        const auto &t=ui::theme(dark);
        return {t.pane,t.surface,t.pane,dark?0x15181cu:0xe5e6e8u,t.ink,t.secondary,t.secondary,t.edge,
                t.hover,t.pressed,t.selected,t.accent,t.action,t.outline,t.surface,t.outline,
                t.onAction,t.actionHover,t.actionPressed,t.danger,t.success,
                dark?0x49292au:0xfdecebu,dark?0x193b32u:0xe7f5eeu};
    }
    constexpr Color button(bool down,bool over,bool primary)const{
        return primary?(down?brandPressed:over?brandHover:brand):(down?pressed:over?hover:panel);
    }
};
} // namespace desk
