// SPDX-License-Identifier: MIT
#include "app.h"
#include <cstring>
#include <sstream>

namespace desk {
namespace {

// Minimal CRC32 + stored-ZIP writer for generating genuine CBZ test fixtures in C++20.
uint32_t crc32(const uchar *data, size_t len) {
    uint32_t crc = 0xffffffffu;
    for (size_t i = 0; i < len; ++i) {
        crc ^= data[i];
        for (int b = 0; b < 8; ++b)
            crc = (crc >> 1) ^ (0xedb88320u & (0u - (crc & 1u)));
    }
    return ~crc;
}

void putU16(vector<uchar> &out, uint16_t v) {
    out.push_back(uchar(v & 0xff));
    out.push_back(uchar((v >> 8) & 0xff));
}
void putU32(vector<uchar> &out, uint32_t v) {
    for (int i = 0; i < 4; ++i) out.push_back(uchar((v >> (i * 8)) & 0xff));
}

bool writeCbz(const fs::path &dest, const vector<std::pair<string, vector<uchar>>> &entries) {
    vector<uchar> zip;
    struct Central { string name; uint32_t crc, size, offset; };
    vector<Central> cd;
    for (const auto &[name, data] : entries) {
        uint32_t offset = uint32_t(zip.size());
        uint32_t c = crc32(data.data(), data.size());
        uint32_t sz = uint32_t(data.size());
        putU32(zip, 0x04034b50u);
        putU16(zip, 20); putU16(zip, 0); putU16(zip, 0);
        putU16(zip, 0); putU16(zip, 0);
        putU32(zip, c); putU32(zip, sz); putU32(zip, sz);
        putU16(zip, uint16_t(name.size())); putU16(zip, 0);
        zip.insert(zip.end(), name.begin(), name.end());
        zip.insert(zip.end(), data.begin(), data.end());
        cd.push_back({name, c, sz, offset});
    }
    uint32_t cdOffset = uint32_t(zip.size());
    for (const auto &e : cd) {
        putU32(zip, 0x02014b50u);
        putU16(zip, 20); putU16(zip, 20); putU16(zip, 0); putU16(zip, 0);
        putU16(zip, 0); putU16(zip, 0);
        putU32(zip, e.crc); putU32(zip, e.size); putU32(zip, e.size);
        putU16(zip, uint16_t(e.name.size())); putU16(zip, 0); putU16(zip, 0);
        putU16(zip, 0); putU16(zip, 0); putU32(zip, 0); putU32(zip, e.offset);
        zip.insert(zip.end(), e.name.begin(), e.name.end());
    }
    uint32_t cdSize = uint32_t(zip.size()) - cdOffset;
    putU32(zip, 0x06054b50u);
    putU16(zip, 0); putU16(zip, 0);
    putU16(zip, uint16_t(cd.size())); putU16(zip, uint16_t(cd.size()));
    putU32(zip, cdSize); putU32(zip, cdOffset); putU16(zip, 0);
    std::ofstream f(dest, std::ios::binary | std::ios::trunc);
    if (!f) return false;
    f.write(reinterpret_cast<const char *>(zip.data()), std::streamsize(zip.size()));
    return bool(f);
}

// Standard 7Z signature, independent Copy folders, UTF-16 names and header CRCs.
bool writeSeven(const fs::path &path,const vector<std::pair<wstring,vector<uchar>>> &pages,
                unsigned declared=0,bool encrypted=false,bool lzma2=false){
    auto count=uchar(pages.size());
    vector<uchar> header{1,4,6,0,count,9},body,names{0};
    auto number=[&](unsigned value){header.push_back(0xff);putU32(header,value);putU32(header,0);};
    for(const auto &[name,data]:pages){
        if(lzma2){
            // LZMA2 uncompressed chunk with dictionary reset and stream terminator.
            if(data.empty() || data.size()>65536)return false;
            number(unsigned(data.size()+4));
            body.insert(body.end(),{1,uchar((data.size()-1)>>8),uchar(data.size()-1)});
            body.insert(body.end(),data.begin(),data.end());body.push_back(0);
        }else{
            number(unsigned(data.size()));body.insert(body.end(),data.begin(),data.end());
        }
        for(auto ch:name)putU16(names,ch);
        putU16(names,0);
    }
    header.insert(header.end(),{0,7,11,count,0});
    for(size_t i=0;i<pages.size();++i){
        if(encrypted)header.insert(header.end(),{1,4,6,0xf1,7,1});
        else if(lzma2)header.insert(header.end(),{1,0x21,0x21,1,0});
        else header.insert(header.end(),{1,1,0});
    }
    header.push_back(12);
    for(const auto &page:pages)number(declared?declared:unsigned(page.second.size()));
    header.insert(header.end(),{0,0,5,count,17});
    number(unsigned(names.size()));header.insert(header.end(),names.begin(),names.end());
    header.insert(header.end(),{0,0});
    vector<uchar> signature{'7','z',0xbc,0xaf,0x27,0x1c,0,4},start;
    putU32(start,unsigned(body.size()));putU32(start,0);
    putU32(start,unsigned(header.size()));putU32(start,0);
    putU32(start,crc32(header.data(),header.size()));
    putU32(signature,crc32(start.data(),start.size()));
    std::ofstream file(path,std::ios::binary);
    for(auto bytes:{&signature,&start,&body,&header})
        file.write(reinterpret_cast<const char*>(bytes->data()),std::streamsize(bytes->size()));
    return bool(file);
}

// Encode synthetic images using Windows WIC, with no external utilities.
vector<uchar> encodeImage(const Pixels &px,bool jpeg=false) {
    ComPtr<IWICImagingFactory> wic;
    if (FAILED(CoCreateInstance(CLSID_WICImagingFactory, nullptr, CLSCTX_INPROC_SERVER,
                                IID_PPV_ARGS(wic.GetAddressOf())))) return {};
    ComPtr<IStream> mem;
    if (FAILED(CreateStreamOnHGlobal(nullptr, TRUE, mem.GetAddressOf()))) return {};
    ComPtr<IWICBitmapEncoder> enc;
    if (FAILED(wic->CreateEncoder(jpeg?GUID_ContainerFormatJpeg:GUID_ContainerFormatPng, nullptr, enc.GetAddressOf()))) return {};
    if (FAILED(enc->Initialize(mem.Get(), WICBitmapEncoderNoCache))) return {};
    ComPtr<IWICBitmapFrameEncode> frame;
    ComPtr<IPropertyBag2> bag;
    if (FAILED(enc->CreateNewFrame(frame.GetAddressOf(), bag.GetAddressOf()))) return {};
    if (FAILED(frame->Initialize(bag.Get()))) return {};
    if (FAILED(frame->SetSize(px.width, px.height))) return {};
    WICPixelFormatGUID fmt = GUID_WICPixelFormat32bppBGRA;
    if (FAILED(frame->SetPixelFormat(&fmt))) return {};
    vector<uchar> copy = px.bytes;
    if(jpeg){
        ComPtr<IWICBitmap> source;
        if(FAILED(wic->CreateBitmapFromMemory(px.width,px.height,GUID_WICPixelFormat32bppBGRA,
                    px.width*4,UINT(copy.size()),copy.data(),&source)) ||
           FAILED(frame->WriteSource(source.Get(),nullptr)))return {};
    }else if (FAILED(frame->WritePixels(px.height, px.width * 4, UINT(copy.size()), copy.data()))) return {};
    if (FAILED(frame->Commit()) || FAILED(enc->Commit())) return {};
    STATSTG st{};
    if (FAILED(mem->Stat(&st, STATFLAG_NONAME))) return {};
    LARGE_INTEGER zero{};
    mem->Seek(zero, STREAM_SEEK_SET, nullptr);
    vector<uchar> out(size_t(st.cbSize.QuadPart));
    ULONG read = 0;
    if (FAILED(mem->Read(out.data(), ULONG(out.size()), &read))) return {};
    out.resize(read);
    return out;
}

Pixels makeSolid(unsigned w, unsigned h, Color c) {
    Pixels p{w, h, vector<uchar>(size_t(w) * h * 4, 255)};
    const uchar b = uchar(c & 255), g = uchar((c >> 8) & 255), r = uchar((c >> 16) & 255);
    for (size_t i = 0; i + 3 < p.bytes.size(); i += 4) {
        p.bytes[i] = b; p.bytes[i + 1] = g; p.bytes[i + 2] = r; p.bytes[i + 3] = 255;
    }
    return p;
}

void fillRectPx(Pixels &p, int x0, int y0, int x1, int y1, Color c) {
    x0 = max(0, x0); y0 = max(0, y0);
    x1 = min(int(p.width), x1); y1 = min(int(p.height), y1);
    const uchar b = uchar(c & 255), g = uchar((c >> 8) & 255), r = uchar((c >> 16) & 255);
    for (int y = y0; y < y1; ++y) {
        uchar *row = p.bytes.data() + size_t(y) * p.width * 4;
        for (int x = x0; x < x1; ++x) {
            row[x * 4] = b; row[x * 4 + 1] = g; row[x * 4 + 2] = r; row[x * 4 + 3] = 255;
        }
    }
}

void drawPanelFrame(Pixels &p, int x0, int y0, int x1, int y1, int thick, Color border, Color fill) {
    fillRectPx(p, x0, y0, x1, y1, border);
    fillRectPx(p, x0 + thick, y0 + thick, x1 - thick, y1 - thick, fill);
}

// Minimal valid multi-page scanned PDF writer (uncompressed RGB image XObjects, exact xref).
bool writeScannedPdf(const fs::path &dest, const vector<Pixels> &imgs) {
    string pdf = "%PDF-1.4\n";
    vector<size_t> offsets{0}; // obj 0 unused
    auto addObj = [&](const string &body) {
        offsets.push_back(pdf.size());
        pdf += std::to_string(offsets.size() - 1) + " 0 obj\n" + body + "\nendobj\n";
    };
    addObj("<< /Type /Catalog /Pages 2 0 R >>"); // obj 1
    string kids;
    for (size_t i = 0; i < imgs.size(); ++i) {
        if (i) kids += " ";
        kids += std::to_string(3 + i * 3) + " 0 R";
    }
    addObj("<< /Type /Pages /Kids [ " + kids + " ] /Count " + std::to_string(imgs.size()) + " >>"); // obj 2
    for (size_t i = 0; i < imgs.size(); ++i) {
        const auto &im = imgs[i];
        int pageObj = int(3 + i * 3);
        int imgObj = pageObj + 1;
        int contObj = pageObj + 2;
        addObj("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 " +
               std::to_string(im.width) + " " + std::to_string(im.height) +
               "] /Resources << /XObject << /Im0 " + std::to_string(imgObj) +
               " 0 R >> >> /Contents " + std::to_string(contObj) + " 0 R >>");
        string rgb;
        rgb.reserve(size_t(im.width) * im.height * 3);
        for (size_t k = 0; k + 3 < im.bytes.size(); k += 4) {
            rgb.push_back(char(im.bytes[k + 2])); // R
            rgb.push_back(char(im.bytes[k + 1])); // G
            rgb.push_back(char(im.bytes[k]));     // B
        }
        addObj("<< /Type /XObject /Subtype /Image /Width " + std::to_string(im.width) +
               " /Height " + std::to_string(im.height) +
               " /ColorSpace /DeviceRGB /BitsPerComponent 8 /Length " +
               std::to_string(rgb.size()) + " >>\nstream\n" + rgb + "\nendstream");
        string cs = "q " + std::to_string(im.width) + " 0 0 " + std::to_string(im.height) + " 0 0 cm /Im0 Do Q";
        addObj("<< /Length " + std::to_string(cs.size()) + " >>\nstream\n" + cs + "\nendstream");
    }
    size_t xrefPos = pdf.size();
    pdf += "xref\n0 " + std::to_string(offsets.size()) + "\n";
    pdf += "0000000000 65535 f \n";
    for (size_t i = 1; i < offsets.size(); ++i) {
        char buf[32];
        std::snprintf(buf, sizeof(buf), "%010zu 00000 n \n", offsets[i]);
        pdf += buf;
    }
    pdf += "trailer\n<< /Size " + std::to_string(offsets.size()) + " /Root 1 0 R >>\nstartxref\n" +
           std::to_string(xrefPos) + "\n%%EOF\n";
    std::ofstream f(dest, std::ios::binary | std::ios::trunc);
    if (!f) return false;
    f.write(pdf.data(), std::streamsize(pdf.size()));
    return bool(f);
}

bool approx(float a, float b, float eps = 0.03f) { return std::fabs(a - b) <= eps; }

} // namespace

void App::checkComic(const fs::path &out, const fs::path &fixtures, std::ostream &log,
                     const std::function<void(bool, const string &)> &check) {
    if (!testing) throw std::logic_error("comic checks require headless mode");
    log << "--- Milestone 5: Comic & Facing-Pages ---" << std::endl;

    // 1. Spread grouping unit tests (odd/even, coverAlone, panoramic, RTL/LTR, rotation).
    {
        Book b;
        auto addPage = [&](double w, double h) {
            Paper p; p.width = w; p.height = h; p.usable = true; b.pages.push_back(p);
        };
        addPage(600, 900);  // 0 cover (P)
        addPage(600, 900);  // 1 (P)
        addPage(600, 900);  // 2 (P)
        addPage(1200, 800); // 3 panoramic (L)
        addPage(600, 900);  // 4 (P)
        addPage(600, 900);  // 5 (P)
        addPage(600, 900);  // 6 odd final (P)

        FixedPrefs dualCover{PageMode::Dual, ReadDir::LTR, true, false, false, 0.015f};
        auto sp = buildSpreads(b, dualCover, 0);
        check(sp.size() == 5 &&
              sp[0].pages == vector<int>{0} &&
              sp[1].pages == vector<int>{1, 2} &&
              sp[2].pages == vector<int>{3} && sp[2].panoramic &&
              sp[3].pages == vector<int>{4, 5} &&
              sp[4].pages == vector<int>{6},
              "dual spreads: cover alone, panoramic solo, and odd final page solo");

        FixedPrefs dualNoCover = dualCover; dualNoCover.coverAlone = false;
        auto sp2 = buildSpreads(b, dualNoCover, 0);
        check(sp2.size() == 5 &&
              sp2[0].pages == vector<int>{0, 1} &&
              sp2[1].pages == vector<int>{2} &&
              sp2[2].pages == vector<int>{3} && sp2[2].panoramic &&
              sp2[3].pages == vector<int>{4, 5} &&
              sp2[4].pages == vector<int>{6},
              "dual spreads without coverAlone isolate neighbor before panoramic");

        check(visualSpreadOrder(sp[1], ReadDir::LTR) == vector<int>{1, 2} &&
              visualSpreadOrder(sp[1], ReadDir::RTL) == vector<int>{2, 1},
              "spread visual ordering respects LTR and RTL manga directions");

        auto spRot = buildSpreads(b, dualCover, 1);
        check(spRot.size() == 7 && spRot[0].panoramic && spRot[1].panoramic,
              "rotated portrait pages become panoramic solo spreads");
    }

    // 2. Conservative crop analysis unit tests (white, dark, full-bleed, edge ink, blank, safety gutter, original).
    {
        Pixels whiteM = makeSolid(300, 400, 0xffffff);
        fillRectPx(whiteM, 48, 60, 252, 340, 0x264653);
        auto cw = analyzeCropBox(whiteM);
        check(cw.valid && cw.trimmed && !cw.darkBorder && !cw.blank &&
              cw.l > 0.13f && cw.r < 0.87f && cw.t > 0.12f && cw.b < 0.88f &&
              cw.l <= 48.f / 300.f + 0.004f && cw.r >= 252.f / 300.f - 0.004f &&
              cw.t <= 60.f / 400.f + 0.004f && cw.b >= 340.f / 400.f - 0.004f,
              "auto-crop removes white scan margins without clipping content");

        Pixels darkM = makeSolid(300, 400, 0x101012);
        fillRectPx(darkM, 45, 56, 255, 344, 0xf2e8cf);
        auto cd = analyzeCropBox(darkM);
        check(cd.valid && cd.trimmed && cd.darkBorder && !cd.blank &&
              cd.l > 0.12f && cd.r < 0.88f && cd.t > 0.11f && cd.b < 0.89f &&
              cd.l <= 45.f / 300.f + 0.004f && cd.r >= 255.f / 300.f - 0.004f,
              "auto-crop removes dark borders without clipping bright panel");

        Pixels fullBleed = makeSolid(300, 400, 0x2a9d8f);
        fillRectPx(fullBleed, 0, 0, 300, 200, 0xe76f51);
        auto cf = analyzeCropBox(fullBleed);
        check(cf.valid && !cf.trimmed && cf.isFull(),
              "auto-crop leaves full-bleed artwork completely uncropped");

        Pixels nearEdge = makeSolid(300, 400, 0xffffff);
        fillRectPx(nearEdge, 48, 60, 252, 340, 0x333333);
        fillRectPx(nearEdge, 4, 180, 7, 210, 0x111111); // thin ink mark 4px from left edge!
        auto ce = analyzeCropBox(nearEdge);
        check(ce.valid && ce.l == 0.f && ce.t > 0.12f && ce.b < 0.88f,
              "auto-crop preserves near-edge ink while trimming clean margins");

        Pixels blankW = makeSolid(300, 400, 0xffffff);
        Pixels blankB = makeSolid(300, 400, 0x050505);
        check(analyzeCropBox(blankW).blank && !analyzeCropBox(blankW).trimmed &&
              analyzeCropBox(blankB).blank && !analyzeCropBox(blankB).trimmed,
              "auto-crop leaves blank white and dark pages untouched");

        FixedPrefs cropOn{PageMode::Single, ReadDir::LTR, true, true, false, 0.02f};
        auto eff = effectiveCropBox(cw, cropOn);
        check(eff.trimmed && eff.l < cw.l && eff.r > cw.r && eff.t < cw.t && eff.b > cw.b,
              "manual safety gutter expands crop box outward without losing content");

        FixedPrefs orig = cropOn; orig.showOriginal = true;
        check(!effectiveCropBox(cw, orig).trimmed && effectiveCropBox(cw, orig).isFull(),
              "original toggle temporarily restores full uncropped page");
    }

    // 3. Generate real CBZ & scanned PDF fixtures in isolated QA dir.
    auto comicDir = out / L"comic-fixtures";
    fs::create_directories(comicDir);

    // 7-page CBZ: cover(0), white-margin(1), dark-margin(2), panoramic(3), edge-ink(4), dark-margin(5), odd-final(6)
    vector<std::pair<string, vector<uchar>>> comicPages;
    {
        // Page 1: colorful full-bleed cover
        Pixels p = makeSolid(420, 600, 0x1d3557);
        fillRectPx(p, 0, 380, 420, 600, 0xe63946);
        fillRectPx(p, 48, 70, 372, 340, 0xf1faee);
        fillRectPx(p, 80, 100, 340, 160, 0x457b9d);
        fillRectPx(p, 80, 190, 280, 218, 0xd65239);
        fillRectPx(p, 80, 232, 320, 248, 0x1d3557);
        comicPages.emplace_back("01_cover.png", encodeImage(p));
    }
    {
        // Page 2: generous white margin + 1-bar marker
        Pixels p = makeSolid(420, 600, 0xffffff);
        drawPanelFrame(p, 64, 82, 356, 518, 6, 0x22262e, 0xfff8eb);
        fillRectPx(p, 92, 112, 328, 280, 0x2a9d8f);
        fillRectPx(p, 92, 304, 204, 488, 0xe9c46a);
        fillRectPx(p, 222, 304, 328, 488, 0x264653);
        fillRectPx(p, 196, 130, 224, 260, 0xffffff); // "1" bar
        comicPages.emplace_back("02_white_margin.png", encodeImage(p));
    }
    {
        // Page 3: generous dark border + 2-bar marker
        Pixels p = makeSolid(420, 600, 0x111317);
        drawPanelFrame(p, 60, 78, 360, 522, 6, 0xe76f51, 0xf8f4ec);
        fillRectPx(p, 88, 108, 332, 290, 0x3b6978);
        fillRectPx(p, 88, 314, 332, 492, 0xf4a261);
        fillRectPx(p, 168, 130, 194, 266, 0xffffff); // "2" bars
        fillRectPx(p, 222, 130, 248, 266, 0xffffff);
        comicPages.emplace_back("03_dark_margin.png", encodeImage(p));
    }
    {
        // Page 4: panoramic double-page landscape spread (840x520)
        Pixels p = makeSolid(840, 520, 0x1f3a4d);
        fillRectPx(p, 24, 24, 816, 496, 0xf4f1de);
        fillRectPx(p, 44, 44, 410, 476, 0x3d405b);
        fillRectPx(p, 430, 44, 796, 476, 0xe07a5f);
        fillRectPx(p, 320, 160, 520, 360, 0xf2cc8f); // spans center seam!
        comicPages.emplace_back("04_panoramic.png", encodeImage(p));
    }
    {
        // Page 5: white margins + near-edge ink line on left edge
        Pixels p = makeSolid(420, 600, 0xffffff);
        drawPanelFrame(p, 58, 76, 362, 524, 5, 0x2b2d42, 0xfdfdfd);
        fillRectPx(p, 86, 108, 334, 492, 0x8d99ae);
        fillRectPx(p, 6, 200, 10, 380, 0xd62828); // red ink mark near left edge
        comicPages.emplace_back("05_edge_ink.png", encodeImage(p));
    }
    {
        // Page 6: portrait page with dark borders
        Pixels p = makeSolid(420, 600, 0x0f1014);
        drawPanelFrame(p, 54, 70, 366, 530, 6, 0xf6bd60, 0xf7ede2);
        fillRectPx(p, 84, 104, 336, 300, 0x84a59d);
        fillRectPx(p, 84, 320, 336, 496, 0xf28482);
        comicPages.emplace_back("06_dark_page.png", encodeImage(p));
    }
    {
        // Page 7: odd final page
        Pixels p = makeSolid(420, 600, 0xf7f3e9);
        drawPanelFrame(p, 28, 36, 392, 564, 5, 0xd65239, 0xfffaf0);
        fillRectPx(p, 80, 180, 340, 420, 0x264653);
        fillRectPx(p, 130, 230, 290, 370, 0xe9c46a);
        comicPages.emplace_back("07_odd_final.png", encodeImage(p));
    }
    auto cbzPath = comicDir / L"漫画测试.cbz";
    check(writeCbz(cbzPath, comicPages), "generate 7-page Chinese CBZ fixture with margins, dark borders, panoramic & edge ink");

    // 2-page long vertical webtoon CBZ (400 x 1800 each)
    vector<std::pair<string, vector<uchar>>> webtoonPages;
    for (int idx = 0; idx < 2; ++idx) {
        Pixels p = makeSolid(400, 1800, 0xffffff);
        Color cTop = idx == 0 ? 0x264653 : 0xe76f51;
        Color cBot = idx == 0 ? 0xe76f51 : 0x2a9d8f;
        for (int y = 0; y < 1800; ++y) {
            float t = float(y) / 1799.f;
            unsigned r = unsigned(((cTop >> 16) & 255) * (1 - t) + ((cBot >> 16) & 255) * t);
            unsigned g = unsigned(((cTop >> 8) & 255) * (1 - t) + ((cBot >> 8) & 255) * t);
            unsigned b = unsigned((cTop & 255) * (1 - t) + (cBot & 255) * t);
            fillRectPx(p, 36, y, 364, y + 1, (r << 16) | (g << 8) | b);
        }
        for (int k = 0; k < 4; ++k) {
            drawPanelFrame(p, 58, 90 + k * 420, 342, 410 + k * 420, 4, 0x1a1d22, 0xfffaf0);
            fillRectPx(p, 80, 120 + k * 420, 320, 360 + k * 420, (k % 2 == 0) ? 0x457b9d : 0xf4a261);
        }
        webtoonPages.emplace_back("strip_" + std::to_string(idx + 1) + ".png", encodeImage(p));
    }
    auto webtoonPath = comicDir / L"webtoon.cbz";
    check(writeCbz(webtoonPath, webtoonPages), "generate long vertical webtoon CBZ fixture (400x1800 x2)");

    // 2-page scanned PDF with white scan margin & dark scan border
    vector<Pixels> scanImgs;
    {
        Pixels p1 = makeSolid(420, 594, 0xffffff);
        drawPanelFrame(p1, 68, 86, 352, 508, 4, 0x20242b, 0xfaf6ec);
        fillRectPx(p1, 96, 120, 324, 290, 0x3b6978);
        fillRectPx(p1, 96, 316, 324, 474, 0xe07a5f);
        scanImgs.push_back(std::move(p1));
        Pixels p2 = makeSolid(420, 594, 0x121418);
        drawPanelFrame(p2, 62, 82, 358, 512, 5, 0xf4a261, 0xf7f5ef);
        fillRectPx(p2, 92, 118, 328, 476, 0x2a9d8f);
        scanImgs.push_back(std::move(p2));
    }
    auto scanPdfPath = comicDir / L"scanned-margin.pdf";
    check(writeScannedPdf(scanPdfPath, scanImgs), "generate 2-page scanned PDF fixture with white and dark borders");

    // Archive adapters share the real fixed-document worker, not a test decoder.
    {
        auto state=out/L"archive-state";
        auto seven=comicDir/L"图册.7z",cb7=comicDir/L"画集.CB7",zip=comicDir/L"图片.zip";
        auto art=makeSolid(275,431,0x16736c);
        drawPanelFrame(art,16,16,259,241,4,0x102f35,0xffe5b1);
        for(int y=35;y<185;++y)for(int x=80;x<220;++x)
            if((x-150)*(x-150)+(y-110)*(y-110)<62*62)
                fillRectPx(art,x,y,x+1,y+1,0xe65e3c);
        for(int x=20;x<255;++x){
            int ridge=155+int(18*std::sin(x*.042)+.21*(x-145));
            fillRectPx(art,x,ridge,x+1,237,0x16736c);
            fillRectPx(art,x,209-int(17*std::sin(x*.034)),x+1,237,0x102f35);
        }
        drawPanelFrame(art,16,252,121,415,4,0x102f35,0xefd07b);
        drawPanelFrame(art,132,252,259,415,4,0x102f35,0x102f35);
        for(int y=0;y<6;++y){
            fillRectPx(art,20,270+y*21,117-y*10,279+y*21,0xe65e3c);
            fillRectPx(art,145+y*9,270+y*21,246,279+y*21,0xffe5b1);
        }
        auto jpeg=encodeImage(art,true);
        auto jpgPath=comicDir/L"封面.jpg";
        {std::ofstream f(jpgPath,std::ios::binary);f.write(reinterpret_cast<const char*>(jpeg.data()),jpeg.size());}
        Pixels decoded;
        check(!jpeg.empty() && readCoverImage(jpgPath,decoded) && decoded.width==275 && decoded.height==431 &&
              decoded.bytes[1]>95 && decoded.bytes[2]<40,"cover picker decodes real WIC JPEG pixels");
        vector<std::pair<wstring,vector<uchar>>> members={{L"卷/10.png",comicPages[3].second},
            {L"卷/2.jpg",jpeg},{L"卷/1.png",comicPages[0].second}};
        check(writeSeven(seven,members) && writeSeven(cb7,members,0,false,true) &&
              writeCbz(zip,{{"10.png",comicPages[3].second},{"2.jpg",jpeg},{"1.png",comicPages[0].second}}),
              "generate genuine 7Z, CB7 and image ZIP fixtures");
        check(std::size(comicArchives)==2 && supported(seven) && supported(cb7) &&
              formatOf(zip)->kind==EXR_FB2 && formatOf(zip,true)->kind==EXR_CBZ,
              "archive adapter extensions preserve generic FB2 ZIP routing");
        App app(state,true);app.init(nullptr);app.resize(1072,740,1);
        app.settings.remember=true;app.settings.sidebar=false;
        auto id=app.library.addOrFind(zip);
        app.library.addOrFind(seven);app.library.addOrFind(cb7);
        app.open(seven);
        check(app.settle() && app.doc && app.doc->path==seven && app.doc->kind==EXR_CBZ &&
              app.doc->bytes==fs::file_size(seven) && app.doc->total()==3 &&
              app.doc->pages[1].width<app.doc->pages[1].height && app.doc->pages[2].width>app.doc->pages[2].height,
              "SDK opens real Unicode 7Z in natural 1, 2, 10 order with original archive identity");
        check(app.doc && app.doc->fontCount==0,"image archives skip the text fallback fonts");
        app.key(VK_RIGHT,false,false,false);app.settle();
        auto shot=out/"11-archive-seven.png";app.shot(shot);
        Pixels rendered;size_t teal=0,coral=0;
        if(readCoverImage(shot,rendered))for(size_t p=0;p+3<rendered.bytes.size();p+=4){
            if(rendered.bytes[p]>90 && rendered.bytes[p]<130 && rendered.bytes[p+1]>95 &&
               rendered.bytes[p+1]<135 && rendered.bytes[p+2]<40)++teal;
            if(rendered.bytes[p]>40 && rendered.bytes[p]<80 && rendered.bytes[p+1]>75 &&
               rendered.bytes[p+1]<115 && rendered.bytes[p+2]>210)++coral;
        }
        check(app.current==1 && teal>10000 && coral>10000,"7Z next page renders nonblank JPEG through tiled reader");
        app.key('B',true,false,false);app.closeBook();
        app.open(cb7);
        check(app.settle() && app.doc && app.doc->path==cb7 && app.doc->total()==3,
              "uppercase CB7 with LZMA2 literal chunks opens via normal document action");
        auto retained=app.doc;
        auto reject=[&](const fs::path &path,bool explicitZip,const string &label){
            app.open(path,{},explicitZip);
            check(app.settle() && app.failedCode!=EXR_OK && app.doc && app.doc==retained,label);
        };
        reject(zip,false,"generic image ZIP rejected without closing previous comic");
        auto bad=comicDir/L"invalid.7z";
        writeSeven(bad,{{L"../page.png",comicPages[0].second}});
        reject(bad,false,"7Z rejects traversal without writing members");
        writeSeven(bad,{{L"page.png",comicPages[0].second},{L"info.txt",{'x'}}});
        reject(bad,false,"mixed 7Z is not a comic");
        writeSeven(bad,{{L"page.png",{'x'}}},33*1024*1024);
        reject(bad,false,"7Z declared oversized page rejected before extraction");
        writeSeven(bad,{{L"page.png",{'x'}}},0,true);
        reject(bad,false,"encrypted 7Z coder rejected without password prompt");
        writeSeven(bad,{{L"page.png",{'x'}}});
        reject(bad,false,"corrupt 7Z image leaves reading session intact");
        auto mixed=comicDir/L"mixed.zip";
        writeCbz(mixed,{{"page.png",comicPages[0].second},{"notes.txt",{'x'}}});
        reject(mixed,true,"explicit image ZIP rejects mixed content");
        app.doAction(Action::More);app.shot(out/"11-archive-menu.png");
        check(std::any_of(app.hits.begin(),app.hits.end(),[](auto &h){
            return h.act==Action::OpenComic && h.enabled;
        }),"reader overflow menu exposes comic archive action");
        auto menuCount=app.hits.size();
        app.toggleTheme();app.resize(1170,750,1.5f);
        app.shot(out/"11-archive-menu-narrow.png");
        bool fits=app.hits.size()==menuCount && app.popupRect.b<=app.H-7 && app.popupRect.r<=app.W-7;
        for(auto &h:app.hits){
            auto r=h.rect;
            fits=fits && r.t>=app.popupRect.t && r.b<=app.popupRect.b && r.height()>=19 &&
                app.hit({r.cx(),r.cy()}).act==h.act;
        }
        check(fits && !app.hits.empty() && app.hits.back().act==Action::About &&
              app.d.measure(L"阅读统计与热力图",13,500)+app.d.measure(L"Ctrl + Shift + S",12,400)+79
                  <=app.popupRect.width(),
              "150 percent narrow menu fits label, shortcut gutter and all commands through About");
        if(!app.hits.empty()){
            auto last=app.hits.back().rect;
            app.press({last.cx(),last.cy()},1,false);app.release({last.cx(),last.cy()},1);
        }
        check(app.popup==Popup::About,"last overflow command opens from short high-DPI menu");
        app.key(VK_ESCAPE,false,false,false);
        app.toggleTheme();app.resize(1072,740,1);
        app.testChoice=zip;
        check(app.key('O',true,true,false) && app.settle() && app.doc && app.doc->path==zip &&
              app.doc->total()==3 && app.record.comicZip && app.library.find(id)->comicZip,
              "Ctrl+Shift+O image ZIP picker commits comic mode only after successful open");
        app.key(VK_RIGHT,false,false,false);app.settle();app.key('B',true,false,false);
        app.shot(out/"11-archive-zip.png");app.closeBook();
        app.homeView=HomeView::Library;app.refreshLibraryView(true);
        check(app.settleLibrary() && app.coverCache.size()==3 && app.coverCache[id].bitmap,
              "archive shelf renders covers for ZIP, 7Z and CB7");
        app.shot(out/"11-archive-shelf.png");app.saveLibrary();
        App reopened(state,true);reopened.init(nullptr);reopened.resize(1072,740,1);
        auto recent=reopened.settings.index(zip);
        reopened.doAction(Action::Recent,recent);
        check(recent>=0 && reopened.settle() && reopened.doc && reopened.doc->path==zip &&
              reopened.current==1 && reopened.record.marks.contains(1),
              "recent image ZIP restores page and bookmark after restart");
        reopened.open(seven);
        check(reopened.settle() && reopened.doc && reopened.doc->path==seven &&
              reopened.current==1 && reopened.record.marks.contains(1),
              "7Z restores original-path bookmark and progress");
        reopened.openBookItem(id);
        check(reopened.settle() && reopened.doc && reopened.doc->path==zip && reopened.doc->kind==EXR_CBZ,
              "library restores explicit image ZIP mode independently of generic open");
    }

    // 4. Interactive end-to-end tests in isolated App state.
    auto comicState = out / L"comic-state";
    std::error_code ec;
    fs::remove_all(comicState, ec);

    {
        App app(comicState, true);
        app.init(nullptr);
        app.settings.items.clear();
        app.settings.dark = false;
        app.settings.sidebar = true;
        app.settings.remember = true;
        app.resize(1336, 838, 1);

        // Open CBZ: defaults to Single mode
        app.open(cbzPath);
        check(app.settle(30000) && app.doc && app.doc->total() == 7 &&
              app.comic.mode == PageMode::Single,
              "CBZ opens in Single page-at-a-time mode by default");
        check(app.doc && app.doc->fontCount==0,"CBZ pages do not load text fallback fonts");
        app.shot(out / "05-cbz-single-light.png");

        // Switch to Dual mode via keyboard 'D'
        app.key('D', false, false, false);
        app.settle(20000);
        check(app.comic.mode == PageMode::Dual && app.spreads.size() == 5 &&
              app.activeSpread() == 0 && app.spreads[0].pages.size() == 1,
              "Dual mode (D) displays cover page 1 alone");

        // Turn forward (LTR: Right arrow) -> spread {1, 2}
        app.key(VK_RIGHT, false, false, false);
        app.settle(20000);
        check(app.activeSpread() == 1 &&
              app.paperRect(1).r < app.paperRect(2).l,
              "Dual LTR spread places page 2 left of page 3");
        app.shot(out / "05-cbz-dual-ltr.png");

        // Toggle RTL manga direction (Shift+D) -> page 3 left of page 2
        app.key('D', false, true, false);
        app.settle(20000);
        check(app.comic.dir == ReadDir::RTL &&
              app.paperRect(2).r < app.paperRect(1).l,
              "Dual RTL spread places page 3 left of page 2");
        app.shot(out / "05-cbz-dual-rtl.png");

        // Precise RTL directional turn: Left arrow moves FORWARD to panoramic page 3!
        app.key(VK_LEFT, false, false, false);
        app.settle(20000);
        check(app.activeSpread() == 2 && app.current == 3 && app.spreads[2].panoramic,
              "RTL Left arrow advances to panoramic solo spread");
        app.shot(out / "05-cbz-panoramic.png");

        // Advance twice to odd final page 6 (index 6)
        app.key(VK_LEFT, false, false, false);
        app.key(VK_LEFT, false, false, false);
        app.settle(20000);
        check(app.activeSpread() == 4 && app.current == 6 && app.spreads[4].pages.size() == 1,
              "odd final page displays cleanly solo");
        app.shot(out / "05-cbz-odd-final.png");

        // Return to spread {1, 2} and test Auto-Crop (C) + Original toggle (O) + safety gutter
        app.jump(1, false);
        app.settle(20000);
        app.key('C', false, false, false);
        app.settle(30000);
        auto c1 = app.effectiveCrop(1);
        auto c2 = app.effectiveCrop(2);
        check(app.comic.autoCrop && c1.trimmed && !c1.darkBorder &&
              c2.trimmed && c2.darkBorder,
              "async auto-crop trims both white and dark borders in live Dual spread");
        app.shot(out / "05-cbz-cropped.png");

        // Safety gutter adjustment expands crop outward instantaneously
        float prevL = c1.l;
        app.stepCropSafety(0.02f);
        app.settle(15000);
        check(app.effectiveCrop(1).l < prevL,
              "manual safety gutter expands live crop box outward");

        // Original toggle restores full page while keeping crop cache
        app.key('O', false, false, false);
        app.settle(15000);
        check(app.comic.showOriginal && !app.effectiveCrop(1).trimmed && app.crops.contains(1),
              "original toggle (O) shows uncropped page while retaining crop cache");
        app.shot(out / "05-cbz-original.png");

        // Restore cropped view and open Comic Menu popup
        app.key('O', false, false, false);
        app.settle(15000);
        app.doAction(Action::ComicMenuOpen);
        app.shot(out / "05-comic-menu.png");
        app.toggleTheme();
        app.shot(out / "05-comic-menu-dark.png");
        app.setPopup(Popup::None);
        app.toggleTheme();

        // Check edge-ink page (index 4) preserves left edge ink
        app.jump(4, false);
        app.settle(25000);
        check(app.crops.contains(4) && app.crops.at(4).l == 0.f,
              "live CBZ page with near-edge red ink retains full left edge");

        // Save state & check exact resume page + per-book persistence
        app.jump(5, false);
        app.save();
        app.closeBook();

        // Open webtoon CBZ (independent per-book prefs!)
        app.open(webtoonPath);
        app.settle(30000);
        app.key('V', false, false, false);
        app.settle(30000);
        float gap = std::fabs(app.paperRect(1).t - app.paperRect(0).b);
        check(app.comic.mode == PageMode::Webtoon && gap < 1.5f,
              "webtoon mode (V) stacks long vertical images with zero gap (gap=" + std::to_string(gap) + ")");
        app.shot(out / "05-webtoon.png");
        // Scroll directly to the seamless join between strip_1 and strip_2
        app.setOffsets(app.pages[1].top - app.viewport.height() * .5, app.offsetX);
        app.settle(25000);
        app.shot(out / "05-webtoon-scrolled.png");
        app.save();
        app.closeBook();

        // Open scanned PDF and test white & dark margin removal side by side
        app.open(scanPdfPath);
        app.settle(30000);
        app.key('D', false, false, false);
        app.doAction(Action::ComicCoverAlone); // pair page 1 (white margin) and page 2 (dark border)
        app.key('C', false, false, false);
        app.settle(30000);
        check(app.activeSpread() == 0 && app.spreads[0].pages.size() == 2 &&
              app.effectiveCrop(0).trimmed && !app.effectiveCrop(0).darkBorder &&
              app.effectiveCrop(1).trimmed && app.effectiveCrop(1).darkBorder,
              "scanned PDF trims white and dark borders conservatively in Dual spread");
        app.shot(out / "05-scanned-crop.png");
        app.key('O', false, false, false);
        app.settle(15000);
        app.shot(out / "05-scanned-original.png");
        app.closeBook();

        // Verify per-book persistence across simulated restart!
        {
            App restarted(comicState, true);
            restarted.init(nullptr);
            restarted.resize(1336, 838, 1);
            restarted.open(cbzPath);
            restarted.settle(30000);
            check(restarted.comic.mode == PageMode::Dual &&
                  restarted.comic.dir == ReadDir::RTL &&
                  restarted.comic.autoCrop &&
                  !restarted.comic.showOriginal &&
                  approx(restarted.comic.cropSafety, 0.035f, 0.002f) &&
                  restarted.current == 5,
                  "per-book layout, RTL, crop, safety gutter and exact resume page persist across restart");
            restarted.open(webtoonPath);
            restarted.settle(30000);
            check(restarted.comic.mode == PageMode::Webtoon && !restarted.comic.autoCrop,
                  "second book retains independent per-book Webtoon preference");
            restarted.closeBook();
        }

        // Coordinate agreement test on real PDF (EXReader 阅读指南.pdf):
        // crop + rotation (0/90/180/270) + zoom + dual spread + text selection + search + highlights + bookmarks
        app.open(guide);
        app.settle(30000);
        app.key('D', false, false, false);
        app.key('C', false, false, false);
        app.settle(30000);
        app.jump(2, false);
        app.settle(30000);
        bool coordsExact = true;
        for (int rot = 0; rot < 4; ++rot) {
            app.record.rotation = rot;
            app.recompute();
            app.jump(2, false);
            app.paint();
            Point testPt{120.f, 160.f};
            Point sc = app.screenPoint(2, testPt);
            Point back = app.paperPoint(2, sc);
            if (!approx(back.x, testPt.x, 0.05f) || !approx(back.y, testPt.y, 0.05f)) coordsExact = false;
        }
        check(coordsExact, "crop + dual spread + rotation 0/90/180/270 round-trip coordinates agree");
        app.record.rotation = 0;
        app.recompute();
        app.jump(2, false);
        app.settle(30000);

        // Text selection on cropped Dual spread page 3 (right side of spread {1,2})
        auto txIt = app.texts.find(2);
        bool selOk = false;
        if (txIt != app.texts.end() && txIt->second.text) {
            const wstring needle = L"阅读让我们看见不同的风景";
            auto pos = txIt->second.text->plain.find(needle);
            int aIdx = -1, bIdx = -1;
            if (pos != wstring::npos) {
                for (int i = 0; i < int(txIt->second.text->glyphs.size()); ++i) {
                    if (size_t(txIt->second.text->glyphs[i].start) == pos) aIdx = i;
                    if (size_t(txIt->second.text->glyphs[i].end) == pos + needle.size()) bIdx = i;
                }
            }
            if (aIdx >= 0 && bIdx > aIdx) {
                auto p1 = app.screenPoint(2, {txIt->second.text->glyphs[aIdx].area.cx(),
                                              txIt->second.text->glyphs[aIdx].area.cy()});
                auto p2 = app.screenPoint(2, {txIt->second.text->glyphs[bIdx].area.cx(),
                                              txIt->second.text->glyphs[bIdx].area.cy()});
                app.press(p1, 1); app.pointer(p2); app.release(p2, 1);
                selOk = (app.copiedText() == needle);
                if (selOk) {
                    wstring noteId = app.createHighlightFromSelection(NoteColor::Yellow, false);
                    app.paint();
                    auto hitId = app.findNoteAt({(p1.x + p2.x) * .5f, (p1.y + p2.y) * .5f});
                    check(!noteId.empty() && hitId == noteId,
                          "highlight creation and hit-test agree on cropped Dual spread page");
                }
            }
        }
        check(selOk, "drag text selection agrees on coordinates inside cropped Dual spread");
        app.shot(out / "05-pdf-dual-light.png");

        // Search & bookmark jump inside Dual spread
        app.key('B', true, false, false);
        check(app.record.marks.contains(2), "bookmark toggles on active page in Dual spread");
        app.beginSearch();
        app.find(L"a NEW page");
        app.settle(30000);
        check(!app.matches.empty() && app.current == 2, "search jumps into Dual spread containing match");
        app.endSearch();

        // Dark + High DPI (1.5x) screenshot
        app.toggleTheme();
        app.resize(1698, 1062, 1.5f);
        app.settle(25000);
        app.shot(out / "05-pdf-dual-dark-hidpi.png");

        // Narrow window (810x520)
        app.toggleTheme();
        app.resize(810, 520, 1);
        app.settle(25000);
        app.shot(out / "05-pdf-narrow.png");

        // Zoom + pan + rotate on cropped PDF
        app.resize(1336, 838, 1);
        app.zoom(Zoom::Free, 1.8f, app.center());
        app.rotate();
        app.jump(2, false);
        app.settle(25000);
        app.shot(out / "05-pdf-crop-rotate.png");

        // Toolbar hit-box overlap check across widths including comic/crop breakpoints
        bool noOverlap = true;
        for (int w : {770, 809, 810, 861, 862, 899, 900, 940, 1019, 1020, 1089, 1090, 1220, 1336}) {
            app.resize(w, 640, 1);
            app.paint();
            for (size_t i = 0; i < app.hits.size(); ++i) {
                const auto &a = app.hits[i];
                if (a.rect.t >= 56) continue;
                if (a.rect.l < 0 || a.rect.r > app.W + 0.5f) noOverlap = false;
                for (size_t j = i + 1; j < app.hits.size(); ++j) {
                    const auto &b = app.hits[j];
                    if (b.rect.t < 56 && a.rect.intersects(b.rect)) noOverlap = false;
                }
            }
        }
        check(noOverlap, "no fixed-reader toolbar hit-box overlap across 14 widths");
        app.closeBook();

        // Reflowable book regression check
        if (!fixtures.empty() && fs::exists(fixtures / "sample.epub")) {
            app.open(fixtures / "sample.epub");
            check(app.settle(30000) && app.doc && app.flowDoc() && !app.fixedDoc(),
                  "reflowable EPUB still opens in flow mode unaffected by comic controls");
            app.closeBook();
        }
    }

    // 5. Reading view on fixed pages: comic mode borrows the layout and gives it back.
    {
        const auto viewState = out / L"comic-view-state";
        fs::remove_all(viewState, ec);
        auto tap = [](App &app, Point at) { app.press(at, 1); app.release(at, 1); };
        {
            App app(viewState, true);
            app.init(nullptr);
            app.settings.remember = true;
            app.settings.sidebar = true;
            app.resize(1336, 838, 1);
            app.open(cbzPath);
            app.settle(30000);
            app.zoom(Zoom::Width, 1, app.center());
            app.jump(2, false);
            app.key('B', true, false, false);
            app.settle(20000);
            app.doAction(Action::ViewMode, int(ReadMode::Comic));
            app.settle(20000);
            check(app.focusView() && app.comic.mode == PageMode::Dual && app.record.zoom == Zoom::Page &&
                  app.current == 2 && !app.visibleSidebar && app.settings.sidebar &&
                  app.settings.fixedPrefsFor(cbzPath, EXR_CBZ).mode == PageMode::Single,
                  "comic mode fits facing pages on a wide window and keeps the manual layout stored");

            app.key('V', true, true, false);
            app.paint();
            auto order = std::find_if(app.hits.begin(), app.hits.end(), [](const Hit &h) {
                return h.act == Action::ComicDirSet && h.arg == int(ReadDir::RTL);
            });
            if (order != app.hits.end()) tap(app, {order->rect.cx(), order->rect.cy()});
            check(app.popup == Popup::View && app.comic.dir == ReadDir::RTL && app.comic.mode == PageMode::Dual,
                  "reading order changes in the view panel independently of mode and direction");
            app.shot(out / "view-06-comic-panel.png");
            app.key(VK_ESCAPE, false, false, false);
            app.settle(20000);
            app.shot(out / "view-07-comic.png");
            tap(app, {app.viewport.l + 20, app.viewport.cy()});
            const bool forward = app.current == 3;
            tap(app, {app.viewport.r - 20, app.viewport.cy()});
            check(forward && app.activeSpread() == 1, "right-to-left click zones turn whole spreads");

            app.doAction(Action::ViewTurn, 1);
            app.settle(20000);
            check(app.focusView() && app.comic.mode == PageMode::Webtoon && app.comic.dir == ReadDir::RTL &&
                  std::fabs(app.paperRect(1).t - app.paperRect(0).b) < 1.5f &&
                  app.paperRect(app.current).width() < app.viewport.width() * .75f,
                  "vertical comic mode joins pages at a comfortable width");
            app.shot(out / "view-08-comic-strip.png");
            app.closeBook();
        }
        App app(viewState, true);
        app.init(nullptr);
        app.resize(1336, 838, 1);
        app.open(cbzPath);
        app.settle(30000);
        const bool restored = app.bookView.mode == ReadMode::Comic && app.comic.mode == PageMode::Webtoon;
        app.key(VK_ESCAPE, false, false, false);
        app.settle(20000);
        check(restored && !app.focusView() && app.comic.mode == PageMode::Single && app.comic.dir == ReadDir::RTL &&
              app.record.zoom == Zoom::Width && app.visibleSidebar && app.record.marks.contains(2),
              "comic view returns after restart and Escape restores manual layout, zoom and sidebar");

        // An enlarged page scrolls to its edge first, then turns, and never leaves the window.
        app.zoom(Zoom::Free, 2, app.center());
        app.jump(1, false);
        app.mouse = app.center();
        int steps = 0;
        bool visible = true;
        while (app.current == 1 && steps < 40) {
            app.wheel(-1, false);
            visible = visible && app.paperRect(app.current).intersects(app.viewport);
            ++steps;
        }
        check(app.current == 2 && steps > 2 && steps < 40 && visible,
              "enlarged single page scrolls to its edge before turning");

        app.open(webtoonPath);
        app.settle(30000);
        const bool separate = !app.focusView() && app.comic.mode == PageMode::Single && app.comic.dir == ReadDir::LTR;
        app.doAction(Action::ViewMode, int(ReadMode::Comic));
        app.settle(20000);
        check(separate && app.comic.mode == PageMode::Webtoon,
              "other comics stay in standard mode and long strips choose vertical reading");

        app.open(scanPdfPath);
        app.settle(30000);
        app.key('D', false, false, false);
        app.key('H', true, true, false);
        const bool down = app.comic.mode == PageMode::Continuous && !app.focusView();
        app.key('H', true, true, false);
        check(down && app.comic.mode == PageMode::Dual, "PDF direction switch remembers the facing-page layout");
        app.doAction(Action::ViewMode, int(ReadMode::Novel));
        app.settle(20000);
        check(app.focusView() && app.comic.mode == PageMode::Single && app.record.zoom == Zoom::Page,
              "novel mode reads PDF pages one at a time without typography changes");
        app.closeBook();
        app.settle(10000);
    }

    std::error_code rmEc;
    fs::remove_all(comicDir, rmEc);
}

} // namespace desk
