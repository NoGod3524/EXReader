// SPDX-License-Identifier: MIT
#pragma once
#include <algorithm>
#include <cmath>
#include <cstdint>
#include <filesystem>
#include <string>
#include <vector>

namespace desk {
namespace fs = std::filesystem;
using std::string;
using std::wstring;
using std::vector;
using std::size_t;
using std::clamp;
using std::min;
using std::max;

enum class ReaderTheme : int { Paper = 0, Day = 1, Sepia = 2, Dark = 3, Custom = 4 };
enum class FlowMode : int { Scroll = 0, Paged = 1 };
enum class TextAlignMode : int { Publisher = 0, Left = 1, Justify = 2 };

inline constexpr size_t maxFlowPages = 200000u;

struct TextPos {
    int part = -1;
    size_t offset = 0;
    unsigned image = 0; // One-based illustration in this part, independent of the text bytes.
    bool valid() const { return part >= 0; }
    bool matches(int pagePart, size_t start, size_t end, unsigned pageImage,
                 const vector<unsigned> &otherImages) const {
        if (part != pagePart) return false;
        if (image) return image == pageImage || std::binary_search(otherImages.begin(), otherImages.end(), image);
        return offset >= start && (offset < end || (start == end && offset == start));
    }
    auto operator<=>(const TextPos &) const = default;
};

struct FlowBookmark {
    TextPos pos;
    int page = 0;
    wstring label;
};

struct ThemeColors {
    unsigned bg = 0xf7f5efu;
    unsigned ink = 0x222222u;
    unsigned link = 0x1f5fa0u;
    unsigned muted = 0x686258u;
    unsigned border = 0xe6e0d2u;
    unsigned canvas = 0xdfddd6u;
    const wchar_t *name = L"纸感";
    bool isDark = false;
};

struct FontOption {
    int id = 0;
    const wchar_t *label = L"";
    const char *family = "";       // CSS family name matching exr_font_order
    const wchar_t *files[4]{};     // Regular, Bold, Italic, BoldItalic
    bool bundled = false;          // true -> assets/fonts, false -> %WINDIR%\Fonts
    unsigned faceIndex = 0;
};

extern const FontOption cjkFontOptions[];
extern const size_t cjkFontOptionCount;
extern const FontOption latinFontOptions[];
extern const size_t latinFontOptionCount;

bool fontOptionAvailable(const FontOption &opt, const fs::path &assetsFonts, const fs::path &sysFonts);
const FontOption &findCjkFont(int id);
const FontOption &findLatinFont(int id);
const wchar_t *themeName(ReaderTheme t);
ThemeColors themePalette(ReaderTheme t, unsigned customBg, unsigned customInk);
double contrastRatio(unsigned bgRgb, unsigned inkRgb);
bool parseHexColor(const wstring &raw, unsigned &outRgb);
wstring formatHexColor(unsigned rgb);

struct FlowStyle {
    // With publisher CSS enabled, these values are fallbacks for unspecified properties.
    static constexpr float defaultLineHeight = 1.65f;
    static constexpr float defaultParaSpacing = 0.6f;

    int cjkFont = 0;           // 0 = default system fallback
    int latinFont = 0;         // 0 = default / follow CJK / embedded
    float fontSize = 18.f;     // CSS px [12, 34]
    float lineHeight = defaultLineHeight;  // ratio [1.2, 2.4]
    float paraSpacing = defaultParaSpacing;  // em [0.0, 2.0]
    float marginH = 44.f;      // CSS px [12, 120]
    float marginV = 36.f;      // CSS px [12, 100]
    int indent = -1;           // -1 = publisher, 0 = none, 1 = 1em, 2 = 2em
    ReaderTheme theme = ReaderTheme::Paper;
    unsigned customBg = 0xf5efe0u;
    unsigned customInk = 0x24211cu;
    bool verticalRL = false;
    bool publisherCss = true;
    bool embeddedFonts = true;
    TextAlignMode align = TextAlignMode::Publisher;
    FlowMode mode = FlowMode::Scroll;
    bool perBook = false;

    void normalize();
    bool sameLayout(const FlowStyle &o) const;
    bool operator==(const FlowStyle &o) const;
    ThemeColors colors() const { return themePalette(theme, customBg, customInk); }
    string buildUserCSS() const;
};

// Fonts, sizes, spacing, margins, indent and alignment of `from`. Colors, writing
// direction, publisher styles and reading direction stay those of `base`.
FlowStyle withReadingLayout(FlowStyle base, const FlowStyle &from);
// Comfortable long-form layout for the window. Keeps a larger font size chosen by the reader.
FlowStyle novelLayout(const FlowStyle &base, float windowW, float pageW, float pageH, bool facing = false);

struct FlowParams {
    FlowStyle style;
    float pageW = 600.f;
    float pageH = 800.f;
    float dpi = 1.f;
    bool facing = false; // Each SDK page is one column of a wide novel spread.
    bool sameLayout(const FlowParams &o) const {
        return facing == o.facing && style.sameLayout(o.style) &&
               std::fabs(pageW - o.pageW) < .5f &&
               std::fabs(pageH - o.pageH) < .5f &&
               std::fabs(dpi - o.dpi) < .01f;
    }
    bool sameVisual(const FlowParams &o) const {
        return sameLayout(o) &&
               style.theme == o.style.theme &&
               style.customBg == o.style.customBg &&
               style.customInk == o.style.customInk;
    }
};
} // namespace desk
