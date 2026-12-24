// SPDX-License-Identifier: MIT
#pragma once
#include <algorithm>
#include <cmath>
#include <cstdint>
#include <string>
#include <vector>

namespace desk {
using std::vector;
using std::wstring;
using std::clamp;
using std::min;
using std::max;
using uchar = unsigned char;

struct Pixels;
struct Book;

enum class PageMode : int {
    Continuous = 0, // Vertical scroll with gaps (classic PDF)
    Single     = 1, // Page-at-a-time
    Dual       = 2, // Facing-pages spread
    Webtoon    = 3  // Seamless continuous vertical strip (zero gap)
};

enum class ReadDir : int {
    LTR = 0, // Left-to-right
    RTL = 1  // Right-to-left (manga)
};

struct FixedPrefs {
    PageMode mode = PageMode::Continuous;
    ReadDir dir = ReadDir::LTR;
    bool coverAlone = true;    // Keep first page solo in Dual mode
    bool autoCrop = false;     // Conservative white/dark border trimming
    bool showOriginal = false; // Toggle to view original uncropped page
    float cropSafety = 0.015f; // Manual safety gutter [0.0 .. 0.08] (fraction)

    void normalize() {
        int m = int(mode);
        if (m < 0 || m > 3) mode = PageMode::Continuous;
        int d = int(dir);
        if (d < 0 || d > 1) dir = ReadDir::LTR;
        if (!std::isfinite(cropSafety)) cropSafety = 0.015f;
        cropSafety = clamp(cropSafety, 0.f, 0.08f);
    }
    bool effectiveCrop() const { return autoCrop && !showOriginal; }
    bool operator==(const FixedPrefs &o) const {
        return mode == o.mode && dir == o.dir && coverAlone == o.coverAlone &&
               autoCrop == o.autoCrop && showOriginal == o.showOriginal &&
               std::fabs(cropSafety - o.cropSafety) < 0.0005f;
    }
};

struct CropBox {
    // Normalized [0..1] rectangle in unrotated, unit-scale page coordinates.
    float l = 0.f, t = 0.f, r = 1.f, b = 1.f;
    bool valid = false;
    bool trimmed = false;
    bool darkBorder = false;
    bool blank = false;
    int sampleW = 0, sampleH = 0;

    float width() const { return max(0.01f, r - l); }
    float height() const { return max(0.01f, b - t); }
    bool isFull() const { return l <= 0.001f && t <= 0.001f && r >= 0.999f && b >= 0.999f; }
};

struct Spread {
    vector<int> pages; // 1 or 2 page indices in reading order
    bool panoramic = false;
    bool contains(int p) const {
        return std::find(pages.begin(), pages.end(), p) != pages.end();
    }
};

const wchar_t *pageModeName(PageMode m);
const wchar_t *readDirName(ReadDir d);
CropBox analyzeCropBox(const Pixels &px);
CropBox effectiveCropBox(const CropBox &raw, const FixedPrefs &prefs);
bool isWidePage(double width, double height, int rotation);
vector<Spread> buildSpreads(const Book &book, const FixedPrefs &prefs, int rotation);
int spreadIndexForPage(const vector<Spread> &spreads, int page);
vector<int> visualSpreadOrder(const Spread &spread, ReadDir dir);

} // namespace desk
