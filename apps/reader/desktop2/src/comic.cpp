// SPDX-License-Identifier: MIT
#include "comic.h"
#include "reader.h"
#include <numeric>

namespace desk {

const wchar_t *pageModeName(PageMode m) {
    switch (m) {
    case PageMode::Single: return L"单页";
    case PageMode::Dual: return L"双页";
    case PageMode::Webtoon: return L"条漫";
    default: return L"连续";
    }
}

const wchar_t *readDirName(ReadDir d) {
    return d == ReadDir::RTL ? L"右→左" : L"左→右";
}

bool isWidePage(double width, double height, int rotation) {
    double w = (rotation & 1) ? height : width;
    double h = (rotation & 1) ? width : height;
    return w > h * 1.12;
}

vector<Spread> buildSpreads(const Book &book, const FixedPrefs &prefs, int rotation) {
    vector<Spread> out;
    const int n = book.total();
    if (n <= 0) return out;
    out.reserve(size_t(n));
    if (prefs.mode != PageMode::Dual) {
        for (int i = 0; i < n; ++i) {
            bool wide = book.pages[i].usable && isWidePage(book.pages[i].width, book.pages[i].height, rotation);
            out.push_back({{i}, wide});
        }
        return out;
    }
    for (int i = 0; i < n; ++i) {
        const auto &p = book.pages[i];
        bool wide = p.usable && isWidePage(p.width, p.height, rotation);
        if (!p.usable || wide) {
            out.push_back({{i}, wide});
            continue;
        }
        if (i == 0 && prefs.coverAlone) {
            out.push_back({{0}, false});
            continue;
        }
        if (i + 1 < n) {
            const auto &q = book.pages[i + 1];
            bool nextWide = q.usable && isWidePage(q.width, q.height, rotation);
            if (q.usable && !nextWide) {
                out.push_back({{i, i + 1}, false});
                ++i;
                continue;
            }
        }
        out.push_back({{i}, false});
    }
    return out;
}

int spreadIndexForPage(const vector<Spread> &spreads, int page) {
    for (size_t i = 0; i < spreads.size(); ++i) {
        if (spreads[i].contains(page)) return int(i);
    }
    return 0;
}

vector<int> visualSpreadOrder(const Spread &spread, ReadDir dir) {
    if (spread.pages.size() == 2 && dir == ReadDir::RTL) {
        return {spread.pages[1], spread.pages[0]};
    }
    return spread.pages;
}

CropBox effectiveCropBox(const CropBox &raw, const FixedPrefs &prefs) {
    if (!prefs.effectiveCrop() || !raw.valid || !raw.trimmed || raw.blank) return {};
    const float s = clamp(prefs.cropSafety, 0.f, 0.08f);
    CropBox c;
    c.l = max(0.f, raw.l - s);
    c.t = max(0.f, raw.t - s);
    c.r = min(1.f, raw.r + s);
    c.b = min(1.f, raw.b + s);
    if (c.r - c.l < 0.45f || c.b - c.t < 0.45f) return {};
    c.valid = true;
    c.trimmed = !c.isFull();
    c.darkBorder = raw.darkBorder;
    c.blank = false;
    c.sampleW = raw.sampleW;
    c.sampleH = raw.sampleH;
    return c;
}

namespace {
inline void pixelStats(const uchar *bgra, int &lum, int &chroma) {
    const int b = bgra[0], g = bgra[1], r = bgra[2];
    lum = (54 * r + 183 * g + 19 * b) >> 8;
    const int hi = max({r, g, b});
    const int lo = min({r, g, b});
    chroma = hi - lo;
}
} // namespace

// Conservative border detector for white (paper) or dark (letterbox/scan) margins.
// Refuses to trim full-bleed art, mixed borders, near-edge ink, or blank pages.
CropBox analyzeCropBox(const Pixels &px) {
    CropBox res;
    res.sampleW = int(px.width);
    res.sampleH = int(px.height);
    if (px.width < 16 || px.height < 16 || px.bytes.size() < size_t(px.width) * px.height * 4) {
        return res;
    }
    res.valid = true;
    const int W = int(px.width);
    const int H = int(px.height);
    const uchar *data = px.bytes.data();

    // Sample the perimeter (top/bottom rows and left/right columns).
    int borderTotal = 0, lightCount = 0, darkCount = 0;
    vector<int> lightLums, darkLums;
    lightLums.reserve(size_t(W + H) * 2);
    darkLums.reserve(size_t(W + H) * 2);
    auto sampleBorder = [&](int x, int y) {
        int lum = 0, chroma = 0;
        pixelStats(data + (size_t(y) * W + x) * 4, lum, chroma);
        ++borderTotal;
        if (lum >= 228 && chroma <= 28) {
            ++lightCount;
            lightLums.push_back(lum);
        } else if (lum <= 32 && chroma <= 24) {
            ++darkCount;
            darkLums.push_back(lum);
        }
    };
    for (int x = 0; x < W; ++x) {
        sampleBorder(x, 0);
        sampleBorder(x, H - 1);
    }
    for (int y = 1; y < H - 1; ++y) {
        sampleBorder(0, y);
        sampleBorder(W - 1, y);
    }

    const bool isLight = (lightCount * 100 >= borderTotal * 88);
    const bool isDark = !isLight && (darkCount * 100 >= borderTotal * 88);
    if (!isLight && !isDark) {
        // Full-bleed or mixed border colors: preserve full original page.
        return res;
    }

    auto &bgSamples = isDark ? darkLums : lightLums;
    std::nth_element(bgSamples.begin(), bgSamples.begin() + bgSamples.size() / 2, bgSamples.end());
    const int bgLum = bgSamples[bgSamples.size() / 2];
    res.darkBorder = isDark;

    // A pixel counts as ink/content if it deviates meaningfully from border background.
    // Strong contrast even on 1 pixel protects thin lines/punctuation near page edges.
    auto isContent = [&](int x, int y, bool &strong) {
        int lum = 0, chroma = 0;
        pixelStats(data + (size_t(y) * W + x) * 4, lum, chroma);
        const int diff = std::abs(lum - bgLum);
        strong = (diff > 54 || chroma > 44);
        return strong || diff > 22 || chroma > 24;
    };

    auto rowHasContent = [&](int y) {
        int hits = 0;
        for (int x = 0; x < W; ++x) {
            bool strong = false;
            if (isContent(x, y, strong)) {
                if (strong || ++hits >= 2) return true;
            }
        }
        return false;
    };
    auto colHasContent = [&](int x, int y0, int y1) {
        int hits = 0;
        for (int y = y0; y <= y1; ++y) {
            bool strong = false;
            if (isContent(x, y, strong)) {
                if (strong || ++hits >= 2) return true;
            }
        }
        return false;
    };

    int top = 0;
    while (top < H && !rowHasContent(top)) ++top;
    if (top >= H) {
        // Blank / solid-color page: preserve full dimensions.
        res.blank = true;
        return res;
    }
    int bottom = H - 1;
    while (bottom > top && !rowHasContent(bottom)) --bottom;

    int left = 0;
    while (left < W && !colHasContent(left, top, bottom)) ++left;
    int right = W - 1;
    while (right > left && !colHasContent(right, top, bottom)) --right;

    // Cap maximum trim per side to protect sparse pages/title spreads.
    const int maxTrimX = int(W * 0.30f);
    const int maxTrimY = int(H * 0.30f);
    const int trimL = min(left, maxTrimX);
    const int trimR = min(W - 1 - right, maxTrimX);
    const int trimT = min(top, maxTrimY);
    const int trimB = min(H - 1 - bottom, maxTrimY);

    // Ignore negligible borders (< 1.8%) to prevent tiny jitter.
    const int minTrimX = max(2, int(W * 0.018f));
    const int minTrimY = max(2, int(H * 0.018f));
    const int finalL = trimL >= minTrimX ? trimL : 0;
    const int finalR = trimR >= minTrimX ? (W - trimR) : W;
    const int finalT = trimT >= minTrimY ? trimT : 0;
    const int finalB = trimB >= minTrimY ? (H - trimB) : H;

    if (finalR - finalL < int(W * 0.45f) || finalB - finalT < int(H * 0.45f)) {
        // Too little content box remaining: stay conservative.
        return res;
    }

    res.l = float(finalL) / float(W);
    res.t = float(finalT) / float(H);
    res.r = float(finalR) / float(W);
    res.b = float(finalB) / float(H);
    res.trimmed = !res.isFull();
    return res;
}

} // namespace desk
