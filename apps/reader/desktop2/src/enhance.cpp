// SPDX-License-Identifier: MIT
#include "enhance.h"
#include "reader.h"
#include <algorithm>
#include <cmath>
#include <cstdio>
#include <fstream>
#include <sstream>

namespace desk {
namespace {
std::string trimLine(const std::string &s) {
    size_t a = s.find_first_not_of(" \t\r\n");
    if (a == std::string::npos) return {};
    size_t b = s.find_last_not_of(" \t\r\n");
    return s.substr(a, b - a + 1);
}

float parseUnit(const std::string &s, float fallback) {
    try {
        size_t used = 0;
        double v = std::stod(s, &used);
        if (used == 0 || !std::isfinite(v)) return fallback;
        return float(std::clamp(v, 0.0, 1.0));
    } catch (...) {
        return fallback;
    }
}

inline float lumaOf(const uchar *p) {
    return 0.299f * p[2] + 0.587f * p[1] + 0.114f * p[0];
}

inline uchar clampByte(float v) {
    return uchar(std::clamp(v + .5f, 0.f, 255.f));
}

void writeAtomic(const fs::path &dest, const std::string &text) {
    std::error_code ec;
    fs::create_directories(dest.parent_path(), ec);
    auto tmp = dest;
    tmp += L".tmp";
    {
        std::ofstream out(tmp, std::ios::binary | std::ios::trunc);
        if (!out) return;
        out.write(text.data(), std::streamsize(text.size()));
        out.flush();
        if (!out) return;
    }
    MoveFileExW(tmp.c_str(), dest.c_str(), MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH);
}
} // namespace

EnhanceSettings enhanceDefaults(bool enabled) {
    EnhanceSettings s;
    s.enabled = enabled;
    return s;
}

EnhanceSettings enhancePresetScan() {
    EnhanceSettings s;
    s.enabled = true;
    s.sharpness = 0.45f;
    s.contrast = 0.30f;
    s.adaptive = true;
    s.grayscale = true;
    s.cleanup = true;
    return s;
}

EnhanceSettings enhancePresetComic() {
    EnhanceSettings s;
    s.enabled = true;
    s.sharpness = 0.32f;
    s.contrast = 0.22f;
    s.adaptive = true;
    s.grayscale = false;
    s.cleanup = false;
    return s;
}

EnhanceSettings enhanceSanitize(EnhanceSettings s) {
    s.sharpness = std::clamp(std::isfinite(s.sharpness) ? s.sharpness : 0.35f, 0.f, 1.f);
    s.contrast = std::clamp(std::isfinite(s.contrast) ? s.contrast : 0.25f, 0.f, 1.f);
    return s;
}

u64 enhanceFingerprint(const EnhanceSettings &raw) {
    EnhanceSettings s = enhanceSanitize(raw);
    if (!s.enabled) return 0;
    // Quantize to the same precision used by the UI so visually identical
    // settings reuse cached bitmaps, while any real change invalidates them.
    u64 h = 14695981039346656037ull;
    auto mix = [&](u64 v) {
        h ^= v;
        h *= 1099511628211ull;
    };
    mix(0x454e48ull); // marker
    mix(u64(std::lround(s.sharpness * 100.f)));
    mix(u64(std::lround(s.contrast * 100.f)));
    mix((s.adaptive ? 1u : 0u) | (s.grayscale ? 2u : 0u) | (s.cleanup ? 4u : 0u));
    return (h & 0x7fffffffffffffffull) | 1ull; // never zero while enabled
}

void applyEnhancement(Pixels &px, const EnhanceSettings &raw, const std::atomic<bool> *cancel) {
    EnhanceSettings s = enhanceSanitize(raw);
    if (!s.enabled || px.width == 0 || px.height == 0) return;
    const size_t w = px.width, h = px.height;
    if (px.bytes.size() < w * h * 4) return;
    const size_t total = w * h;
    uchar *base = px.bytes.data();
    auto cancelled = [&]() { return cancel && cancel->load(std::memory_order_relaxed); };

    // 1. Adaptive levels: luminance-based conservative percentile stretch.
    if (s.adaptive) {
        std::array<u64, 256> hist{};
        const size_t stride = std::max<size_t>(1, total / 800000);
        u64 samples = 0;
        for (size_t i = 0; i < total; i += stride) {
            const uchar *p = base + i * 4;
            if (p[3] == 0) continue;
            int l = int(lumaOf(p) + .5f);
            ++hist[size_t(std::clamp(l, 0, 255))];
            ++samples;
        }
        if (samples > 64) {
            u64 lowTarget = samples * 15 / 1000;   // 1.5%
            u64 highTarget = samples * 985 / 1000; // 98.5%
            int lo = 0, hi = 255;
            u64 acc = 0;
            for (int i = 0; i < 256; ++i) {
                acc += hist[size_t(i)];
                if (acc > lowTarget) { lo = i; break; }
            }
            acc = 0;
            for (int i = 0; i < 256; ++i) {
                acc += hist[size_t(i)];
                if (acc >= highTarget) { hi = i; break; }
            }
            if (hi - lo >= 20 && (lo > 2 || hi < 253)) {
                const float gain = std::min(3.0f, 255.f / float(hi - lo));
                for (size_t i = 0; i < total; ++i) {
                    if ((i & 0x3ffffu) == 0 && cancelled()) return;
                    uchar *p = base + i * 4;
                    if (p[3] == 0) continue;
                    float l = lumaOf(p);
                    float nl = std::clamp((l - float(lo)) * gain, 0.f, 255.f);
                    float delta = nl - l;
                    p[0] = clampByte(float(p[0]) + delta);
                    p[1] = clampByte(float(p[1]) + delta);
                    p[2] = clampByte(float(p[2]) + delta);
                }
            }
        }
    }
    if (cancelled()) return;

    // 2. Contrast around mid-gray.
    if (s.contrast > 0.004f) {
        const float factor = 1.f + s.contrast * 1.2f;
        for (size_t i = 0; i < total; ++i) {
            if ((i & 0x3ffffu) == 0 && cancelled()) return;
            uchar *p = base + i * 4;
            if (p[3] == 0) continue;
            for (int c = 0; c < 3; ++c) {
                float v = (float(p[c]) - 127.5f) * factor + 127.5f;
                p[c] = clampByte(v);
            }
        }
    }
    if (cancelled()) return;

    // 3. Grayscale (Rec.601 luma, neutral RGB).
    if (s.grayscale) {
        for (size_t i = 0; i < total; ++i) {
            if ((i & 0x3ffffu) == 0 && cancelled()) return;
            uchar *p = base + i * 4;
            if (p[3] == 0) continue;
            uchar l = clampByte(lumaOf(p));
            p[0] = p[1] = p[2] = l;
        }
    }
    if (cancelled()) return;

    // 4. Paper / ink cleanup on near-neutral pixels only.
    if (s.cleanup) {
        for (size_t i = 0; i < total; ++i) {
            if ((i & 0x3ffffu) == 0 && cancelled()) return;
            uchar *p = base + i * 4;
            if (p[3] == 0) continue;
            int mn = std::min({p[0], p[1], p[2]});
            int mx = std::max({p[0], p[1], p[2]});
            if (mx - mn > 28) continue; // keep chromatic comic/photo colors
            float l = lumaOf(p);
            if (l >= 205.f) {
                float t = std::clamp((l - 205.f) / 38.f, 0.f, 1.f);
                for (int c = 0; c < 3; ++c) p[c] = clampByte(float(p[c]) + (255.f - float(p[c])) * t);
            } else if (l <= 50.f) {
                float t = std::clamp((50.f - l) / 42.f, 0.f, 1.f);
                for (int c = 0; c < 3; ++c) p[c] = clampByte(float(p[c]) * (1.f - t));
            }
        }
    }
    if (cancelled()) return;

    // 5. Unsharp mask on luminance (bounded memory: three rows of floats).
    if (s.sharpness > 0.004f && total <= 12'000'000ull) {
        const float amount = s.sharpness * 1.25f;
        std::vector<float> prev(w), cur(w), next(w);
        auto lumaRow = [&](size_t y, std::vector<float> &dst) {
            const uchar *row = base + y * w * 4;
            for (size_t x = 0; x < w; ++x) dst[x] = lumaOf(row + x * 4);
        };
        lumaRow(0, prev);
        lumaRow(0, cur);
        lumaRow(h > 1 ? 1 : 0, next);
        for (size_t y = 0; y < h; ++y) {
            if ((y & 63u) == 0 && cancelled()) return;
            uchar *row = base + y * w * 4;
            for (size_t x = 0; x < w; ++x) {
                uchar *p = row + x * 4;
                if (p[3] == 0) continue;
                size_t xm = x > 0 ? x - 1 : x;
                size_t xp = x + 1 < w ? x + 1 : x;
                float blur = (cur[x] * 4.f +
                              (cur[xm] + cur[xp]) * 2.f +
                              prev[x] + next[x] +
                              prev[xm] + prev[xp] + next[xm] + next[xp]) / 16.f;
                float delta = amount * (cur[x] - blur);
                if (delta > 0.25f || delta < -0.25f) {
                    p[0] = clampByte(float(p[0]) + delta);
                    p[1] = clampByte(float(p[1]) + delta);
                    p[2] = clampByte(float(p[2]) + delta);
                }
            }
            prev.swap(cur);
            cur.swap(next); // cur is now the next row, next holds an old buffer
            if (y + 2 < h) lumaRow(y + 2, next);
            else lumaRow(h - 1, next);
        }
    }
}

void EnhanceStore::load() {
    settings = enhanceDefaults(false);
    std::ifstream in(configPath(), std::ios::binary);
    if (!in) return;
    std::string line;
    while (std::getline(in, line)) {
        if (!line.empty() && line.back() == '\r') line.pop_back();
        auto eq = line.find('=');
        if (eq == std::string::npos) continue;
        auto key = trimLine(line.substr(0, eq));
        auto val = trimLine(line.substr(eq + 1));
        if (key == "enabled") settings.enabled = val == "1" || val == "true";
        else if (key == "sharpness") settings.sharpness = parseUnit(val, settings.sharpness);
        else if (key == "contrast") settings.contrast = parseUnit(val, settings.contrast);
        else if (key == "adaptive") settings.adaptive = val == "1" || val == "true";
        else if (key == "grayscale") settings.grayscale = val == "1" || val == "true";
        else if (key == "cleanup") settings.cleanup = val == "1" || val == "true";
    }
    settings = enhanceSanitize(settings);
}

bool EnhanceStore::save() const {
    EnhanceSettings s = enhanceSanitize(settings);
    std::ostringstream out;
    out << "version=1\n";
    out << "enabled=" << (s.enabled ? 1 : 0) << "\n";
    char buf[64];
    std::snprintf(buf, sizeof(buf), "sharpness=%.4f\n", double(s.sharpness));
    out << buf;
    std::snprintf(buf, sizeof(buf), "contrast=%.4f\n", double(s.contrast));
    out << buf;
    out << "adaptive=" << (s.adaptive ? 1 : 0) << "\n";
    out << "grayscale=" << (s.grayscale ? 1 : 0) << "\n";
    out << "cleanup=" << (s.cleanup ? 1 : 0) << "\n";
    writeAtomic(configPath(), out.str());
    std::ifstream verify(configPath(), std::ios::binary);
    return bool(verify);
}
} // namespace desk
