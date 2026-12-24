// SPDX-License-Identifier: MIT
// Optional Windows smoke test. Exercise the OS decoder at each advertised size.
#define NOMINMAX
#include <windows.h>
#include <algorithm>
#include <cstdint>
#include <cstdio>
#include <filesystem>
#include <vector>

namespace fs = std::filesystem;

static bool loadFrame(const fs::path& file, int side) {
    HICON icon = static_cast<HICON>(LoadImageW(nullptr, file.c_str(), IMAGE_ICON,
                                              side, side, LR_LOADFROMFILE));
    if (!icon) return false;
    ICONINFO info{};
    BITMAP bitmap{};
    const bool shape = GetIconInfo(icon, &info) && info.fIcon && info.hbmColor &&
                       GetObjectW(info.hbmColor, sizeof(bitmap), &bitmap) &&
                       bitmap.bmWidth == side && bitmap.bmHeight == side &&
                       bitmap.bmBitsPixel == 32;
    bool ok = false;
    if (shape) {
        BITMAPINFO fmt{};
        fmt.bmiHeader.biSize = sizeof(BITMAPINFOHEADER);
        fmt.bmiHeader.biWidth = side;
        fmt.bmiHeader.biHeight = -side;
        fmt.bmiHeader.biPlanes = 1;
        fmt.bmiHeader.biBitCount = 32;
        fmt.bmiHeader.biCompression = BI_RGB;
        std::vector<std::uint32_t> pixels(side * side);
        HDC dc = GetDC(nullptr);
        if (dc && GetDIBits(dc,info.hbmColor,0,side,pixels.data(),&fmt,DIB_RGB_COLORS) == side) {
            const auto visible = std::count_if(pixels.begin(),pixels.end(),
                                                [](auto p){return (p >> 24) >= 128;});
            ok = (pixels.front() >> 24) == 0 && (pixels.back() >> 24) == 0 &&
                 visible > side * side / 2 && visible < side * side * 9 / 10;
        }
        if (dc) ReleaseDC(nullptr,dc);
    }
    if (info.hbmColor) DeleteObject(info.hbmColor);
    if (info.hbmMask) DeleteObject(info.hbmMask);
    DestroyIcon(icon);
    return ok;
}

int wmain(int argc, wchar_t** argv) {
    if (argc != 2 || !fs::is_directory(argv[1])) return 2;
    constexpr int sizes[] = {16,20,24,28,32,40,48,56,64,96,128,256};
    int icons = 0, passed = 0, failed = 0;
    for (const auto& entry : fs::directory_iterator(argv[1])) {
        if (entry.path().extension() != L".ico") continue;
        ++icons;
        for (const int size : sizes) {
            if (loadFrame(entry.path(),size)) ++passed;
            else {
                std::fwprintf(stderr,L"Failed %ls at %d px\n",entry.path().c_str(),size);
                ++failed;
            }
        }
    }
    std::printf("%d ICO files, %d Windows loads passed, %d failed.\n",icons,passed,failed);
    return icons == 0 || failed != 0;
}
