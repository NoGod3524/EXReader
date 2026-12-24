// SPDX-License-Identifier: MIT
#pragma once
#include <atomic>
#include <cstdint>
#include <filesystem>
#include <string>

namespace desk {
namespace fs = std::filesystem;
using u64 = std::uint64_t;
struct Pixels;

// Optional, non-destructive enhancement applied to freshly rendered scan/comic
// buffers before they enter the bitmap cache. Values are normalized to [0,1].
struct EnhanceSettings {
    bool enabled = false;
    float sharpness = 0.35f;   // 0..1 unsharp mask amount
    float contrast = 0.25f;    // 0..1 contrast boost
    bool adaptive = true;      // conservative 1.5%/98.5% levels
    bool grayscale = false;    // neutral grayscale copy
    bool cleanup = false;      // paper/ink cleanup on near-neutral pixels
    bool operator==(const EnhanceSettings &) const = default;
};

EnhanceSettings enhanceDefaults(bool enabled = false);
EnhanceSettings enhancePresetScan();
EnhanceSettings enhancePresetComic();
EnhanceSettings enhanceSanitize(EnhanceSettings s);
u64 enhanceFingerprint(const EnhanceSettings &s);

// Applies the enhancement exactly once to a render buffer. The alpha channel is
// preserved byte-for-byte; fully transparent pixels keep their stored colors.
void applyEnhancement(Pixels &pixels, const EnhanceSettings &settings,
                      const std::atomic<bool> *cancel = nullptr);

// Small atomic line-based preference store (data/enhance.cfg).
class EnhanceStore {
    fs::path base;
public:
    EnhanceSettings settings;
    explicit EnhanceStore(fs::path folder) : base(std::move(folder)) {}
    void load();
    bool save() const;
    fs::path configPath() const { return base / "enhance.cfg"; }
};
} // namespace desk
