// SPDX-License-Identifier: MIT
#include "flow_style.h"
#include <cstdio>
#include <cwctype>

namespace desk {
const FontOption cjkFontOptions[] = {
    {0, L"默认（系统回退）", "", {}, false, 0},
    {1, L"微软雅黑", "Microsoft YaHei", {L"msyh.ttc", L"msyhbd.ttc", nullptr, nullptr}, false, 0},
    {2, L"宋体", "SimSun", {L"simsun.ttc", nullptr, nullptr, nullptr}, false, 0},
    {3, L"黑体", "SimHei", {L"simhei.ttf", nullptr, nullptr, nullptr}, false, 0},
    {4, L"楷体", "KaiTi", {L"simkai.ttf", nullptr, nullptr, nullptr}, false, 0},
    {5, L"仿宋", "FangSong", {L"simfang.ttf", nullptr, nullptr, nullptr}, false, 0},
    {6, L"等线", "DengXian", {L"Deng.ttf", L"Dengb.ttf", nullptr, nullptr}, false, 0},
    {7, L"Noto Sans CJK SC", "Noto Sans CJK SC", {L"NotoSansCJKsc-Regular.otf"}, true, 0},
};
const size_t cjkFontOptionCount = sizeof(cjkFontOptions) / sizeof(cjkFontOptions[0]);

const FontOption latinFontOptions[] = {
    {0, L"默认（跟随中文）", "", {}, false, 0},
    {1, L"Georgia", "Georgia", {L"georgia.ttf", L"georgiab.ttf", L"georgiai.ttf", L"georgiaz.ttf"}, false, 0},
    {2, L"Times New Roman", "Times New Roman", {L"times.ttf", L"timesbd.ttf", L"timesi.ttf", L"timesbi.ttf"}, false, 0},
    {3, L"Palatino Linotype", "Palatino Linotype", {L"pala.ttf", L"palab.ttf", L"palai.ttf", L"palabi.ttf"}, false, 0},
    {4, L"Liberation Sans", "Liberation Sans", {L"LiberationSans-Regular.ttf", L"LiberationSans-Bold.ttf", L"LiberationSans-Italic.ttf", L"LiberationSans-BoldItalic.ttf"}, true, 0},
    {5, L"Noto Sans", "Noto Sans", {L"NotoSans-Regular.ttf", nullptr, nullptr, nullptr}, true, 0},
    {6, L"Roboto", "Roboto", {L"Roboto-Regular.ttf", nullptr, nullptr, nullptr}, true, 0},
    {7, L"Calibri", "Calibri", {L"calibri.ttf", L"calibrib.ttf", L"calibrii.ttf", L"calibriz.ttf"}, false, 0},
    {8, L"Consolas", "Consolas", {L"consola.ttf", L"consolab.ttf", L"consolai.ttf", L"consolaz.ttf"}, false, 0},
};
const size_t latinFontOptionCount = sizeof(latinFontOptions) / sizeof(latinFontOptions[0]);

bool fontOptionAvailable(const FontOption &opt, const fs::path &assetsFonts, const fs::path &sysFonts) {
    if (opt.id == 0) return true;
    const auto &dir = opt.bundled ? assetsFonts : sysFonts;
    if (dir.empty() || !opt.files[0]) return false;
    std::error_code ec;
    return fs::is_regular_file(dir / opt.files[0], ec);
}

const FontOption &findCjkFont(int id) {
    for (size_t i = 0; i < cjkFontOptionCount; ++i)
        if (cjkFontOptions[i].id == id) return cjkFontOptions[i];
    return cjkFontOptions[0];
}

const FontOption &findLatinFont(int id) {
    for (size_t i = 0; i < latinFontOptionCount; ++i)
        if (latinFontOptions[i].id == id) return latinFontOptions[i];
    return latinFontOptions[0];
}

const wchar_t *themeName(ReaderTheme t) {
    switch (t) {
    case ReaderTheme::Paper: return L"纸感";
    case ReaderTheme::Day: return L"日间";
    case ReaderTheme::Sepia: return L"护眼";
    case ReaderTheme::Dark: return L"夜间";
    case ReaderTheme::Custom: return L"自定义";
    }
    return L"纸感";
}

static double relLum(unsigned rgb) {
    auto ch = [](unsigned v) {
        double c = (v & 255u) / 255.0;
        return c <= 0.03928 ? c / 12.92 : std::pow((c + 0.055) / 1.055, 2.4);
    };
    return 0.2126 * ch(rgb >> 16) + 0.7152 * ch(rgb >> 8) + 0.0722 * ch(rgb);
}

double contrastRatio(unsigned bgRgb, unsigned inkRgb) {
    double a = relLum(bgRgb), b = relLum(inkRgb);
    if (a < b) std::swap(a, b);
    return (a + 0.05) / (b + 0.05);
}

static unsigned mixRgb(unsigned a, unsigned b, float t) {
    unsigned out = 0;
    for (int shift : {16, 8, 0}) {
        float ca = float((a >> shift) & 255u);
        float cb = float((b >> shift) & 255u);
        unsigned c = unsigned(clamp(ca * (1.f - t) + cb * t + .5f, 0.f, 255.f));
        out |= (c << shift);
    }
    return out;
}

ThemeColors themePalette(ReaderTheme t, unsigned customBg, unsigned customInk) {
    switch (t) {
    case ReaderTheme::Day:
        return {0xffffffu, 0x1b1e23u, 0x1f5fa0u, 0x5f6773u, 0xe4e6eau, 0xe6e7eau, L"日间", false};
    case ReaderTheme::Sepia:
        return {0xf4ecd8u, 0x3a2f22u, 0x7c4d21u, 0x75644eu, 0xe2d6bau, 0xe0d6beu, L"护眼", false};
    case ReaderTheme::Dark:
        return {0x1c1f24u, 0xdcdad2u, 0x7eb6ffu, 0x8f969eu, 0x323740u, 0x13161au, L"夜间", true};
    case ReaderTheme::Custom: {
        unsigned bg = customBg & 0xffffffu;
        unsigned ink = customInk & 0xffffffu;
        bool dark = relLum(bg) < 0.35;
        unsigned link = dark ? 0x7eb6ffu : 0x1f5fa0u;
        if (contrastRatio(bg, link) < 3.0) link = ink;
        return {bg, ink, link, mixRgb(bg, ink, 0.58f), mixRgb(bg, ink, 0.14f),
                dark ? mixRgb(bg, 0x000000u, 0.25f) : mixRgb(bg, 0x000000u, 0.08f), L"自定义", dark};
    }
    case ReaderTheme::Paper:
    default:
        return {0xf7f5efu, 0x222222u, 0x1f5fa0u, 0x686258u, 0xe6e0d2u, 0xe3e0d8u, L"纸感", false};
    }
}

bool parseHexColor(const wstring &raw, unsigned &outRgb) {
    wstring s;
    for (wchar_t ch : raw) {
        if (iswspace(ch)) continue;
        s.push_back(ch);
    }
    if (!s.empty() && s.front() == L'#') s.erase(s.begin());
    if (s.size() == 3) {
        wstring expanded;
        for (wchar_t ch : s) { expanded.push_back(ch); expanded.push_back(ch); }
        s.swap(expanded);
    }
    if (s.size() != 6) return false;
    unsigned v = 0;
    for (wchar_t ch : s) {
        unsigned digit = 0;
        if (ch >= L'0' && ch <= L'9') digit = unsigned(ch - L'0');
        else if (ch >= L'a' && ch <= L'f') digit = unsigned(ch - L'a' + 10);
        else if (ch >= L'A' && ch <= L'F') digit = unsigned(ch - L'A' + 10);
        else return false;
        v = (v << 4) | digit;
    }
    outRgb = v;
    return true;
}

wstring formatHexColor(unsigned rgb) {
    wchar_t buf[16];
    std::swprintf(buf, 16, L"#%06X", rgb & 0xffffffu);
    return buf;
}

void FlowStyle::normalize() {
    if (cjkFont < 0 || size_t(cjkFont) >= cjkFontOptionCount) cjkFont = 0;
    if (latinFont < 0 || size_t(latinFont) >= latinFontOptionCount) latinFont = 0;
    if (!std::isfinite(fontSize)) fontSize = 18.f;
    fontSize = std::round(clamp(fontSize, 12.f, 34.f));
    if (!std::isfinite(lineHeight)) lineHeight = defaultLineHeight;
    lineHeight = std::round(clamp(lineHeight, 1.2f, 2.4f) * 100.f) / 100.f;
    if (!std::isfinite(paraSpacing)) paraSpacing = defaultParaSpacing;
    paraSpacing = std::round(clamp(paraSpacing, 0.f, 2.f) * 10.f) / 10.f;
    if (!std::isfinite(marginH)) marginH = 44.f;
    marginH = std::round(clamp(marginH, 12.f, 120.f));
    if (!std::isfinite(marginV)) marginV = 36.f;
    marginV = std::round(clamp(marginV, 12.f, 100.f));
    indent = clamp(indent, -1, 2);
    if (theme < ReaderTheme::Paper || theme > ReaderTheme::Custom) theme = ReaderTheme::Paper;
    customBg &= 0xffffffu;
    customInk &= 0xffffffu;
    if (align < TextAlignMode::Publisher || align > TextAlignMode::Justify) align = TextAlignMode::Publisher;
    if (mode < FlowMode::Scroll || mode > FlowMode::Paged) mode = FlowMode::Scroll;
}

bool FlowStyle::sameLayout(const FlowStyle &o) const {
    return cjkFont == o.cjkFont &&
           latinFont == o.latinFont &&
           std::fabs(fontSize - o.fontSize) < .05f &&
           std::fabs(lineHeight - o.lineHeight) < .005f &&
           std::fabs(paraSpacing - o.paraSpacing) < .005f &&
           std::fabs(marginH - o.marginH) < .2f &&
           std::fabs(marginV - o.marginV) < .2f &&
           indent == o.indent &&
           verticalRL == o.verticalRL && publisherCss == o.publisherCss &&
           embeddedFonts == o.embeddedFonts &&
           align == o.align;
}

bool FlowStyle::operator==(const FlowStyle &o) const {
    return sameLayout(o) &&
           theme == o.theme &&
           customBg == o.customBg &&
           customInk == o.customInk &&
           mode == o.mode &&
           perBook == o.perBook;
}

FlowStyle withReadingLayout(FlowStyle base, const FlowStyle &from) {
    base.cjkFont = from.cjkFont;
    base.latinFont = from.latinFont;
    base.fontSize = from.fontSize;
    base.lineHeight = from.lineHeight;
    base.paraSpacing = from.paraSpacing;
    base.marginH = from.marginH;
    base.marginV = from.marginV;
    base.indent = from.indent;
    base.align = from.align;
    return base;
}

FlowStyle novelLayout(const FlowStyle &base, float windowW, float pageW, float pageH, bool facing) {
    FlowStyle s = base;
    if (facing && !s.verticalRL) {
        // Work in the column's own coordinates. Reserve room for two full
        // ems of indentation without stretching short lines on wide displays.
        s.fontSize = max(base.fontSize, clamp(std::round(pageW / 38.f), 19.f, 24.f));
        s.lineHeight = 1.7f;
        s.paraSpacing = 0.2f;
        s.indent = 2;
        s.align = TextAlignMode::Justify;
        s.marginH = max(20.f, (pageW - s.fontSize * 34.f) * .5f);
        s.marginV = clamp(pageH * .055f, 24.f, 60.f);
        s.normalize();
        return s;
    }
    s.fontSize = max(base.fontSize, windowW < 700.f ? 18.f : windowW < 1100.f ? 20.f : 22.f);
    s.lineHeight = 1.8f;
    s.paraSpacing = 0.5f;
    s.indent = 2;
    // About 36 characters per line. Vertical text runs along the page height.
    auto measure = [&](float length) { return max(length * .06f, (length - s.fontSize * 36.f) * .5f); };
    if (s.verticalRL) {
        s.marginH = clamp(pageW * .06f, 24.f, 64.f);
        s.marginV = measure(pageH);
    } else {
        s.align = TextAlignMode::Justify;
        s.marginH = measure(pageW);
        s.marginV = clamp(pageH * .06f, 24.f, 64.f);
    }
    s.normalize();
    return s;
}

string FlowStyle::buildUserCSS() const {
    // Only emit CSS properties verified in src/style.c (exr_style parser).
    auto tc = colors();
    char buf[128];
    string css;
    css.reserve(512);

    std::snprintf(buf, sizeof(buf), "*{color:#%06x!important", tc.ink);
    css += buf;
    // User CSS takes precedence over the book even without !important. The SDK
    // already supplies the default line height and paragraph gap through the page config.
    if (!publisherCss || lineHeight != defaultLineHeight) {
        std::snprintf(buf, sizeof(buf), ";line-height:%.2f!important", lineHeight);
        css += buf;
    }
    if (verticalRL)
        css += ";writing-mode:vertical-rl!important;text-orientation:mixed!important";
    if (!publisherCss || theme == ReaderTheme::Dark || theme == ReaderTheme::Sepia || theme == ReaderTheme::Custom) {
        css += ";background-color:transparent!important";
    }
    const auto &latin = findLatinFont(latinFont);
    const auto &cjk = findCjkFont(cjkFont);
    if (latin.id != 0 || cjk.id != 0) {
        css += ";font-family:";
        if (latin.id != 0) {
            css += '"';
            css += latin.family;
            css += '"';
            if (cjk.id != 0) css += ',';
        }
        if (cjk.id != 0) {
            css += '"';
            css += cjk.family;
            css += '"';
        }
        css += "!important";
    }
    css += '}';

    if (publisherCss && (theme == ReaderTheme::Paper || theme == ReaderTheme::Day)) {
        css += "html,body{background-color:transparent!important}";
    }

    std::snprintf(buf, sizeof(buf), "a{color:#%06x!important}", tc.link);
    css += buf;

    const bool overrideSpacing = !publisherCss || paraSpacing != defaultParaSpacing;
    if (overrideSpacing || indent >= 0) {
        css += "p{";
        if (overrideSpacing) {
            std::snprintf(buf, sizeof(buf),
                "margin-top:0!important;margin-bottom:%.2fem!important;", paraSpacing);
            css += buf;
        }
        if (indent >= 0) {
            std::snprintf(buf, sizeof(buf), "text-indent:%dem!important", indent);
            css += buf;
        }
        css += '}';
    }

    if (align == TextAlignMode::Left) {
        css += "p,li,blockquote{text-align:left!important}";
    } else if (align == TextAlignMode::Justify) {
        css += "p,li,blockquote{text-align:justify!important}";
    }
    return css;
}
} // namespace desk
