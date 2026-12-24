// SPDX-License-Identifier: MIT
// Standalone C++20 fixture writer. No SDK, network or platform dependencies.
#include <filesystem>
#include <fstream>
#include <iomanip>
#include <iostream>
#include <sstream>
#include <vector>

namespace fs = std::filesystem;
constexpr int side = 1024, pixels = side * side * 3;
constexpr int limit = 128 * 1024 * 1024;

std::string panels(int page) {
    std::string data(pixels, '\0');
    for (int y = 0; y < side; ++y) {
        for (int x = 0; x < side; ++x) {
            int at = (side * y + x) * 3;
            bool light = ((x / 512) ^ (y / 512) ^ page) & 1;
            data[at] = light ? 220 : 20;
            data[at + 1] = light ? 180 : 40;
            data[at + 2] = 80 + page * 3;
        }
    }
    return data;
}

void pdf(std::ostream &s, int count, bool boundary) {
    s << "%PDF-1.4\n%\xe2\xe3\xcf\xd3\n";
    std::vector<long> offsets;
    auto obj = [&] {
        offsets.push_back(static_cast<long>(s.tellp()));
        s << offsets.size() << " 0 obj\n";
    };
    obj();
    s << "<< /Type /Catalog /Pages 2 0 R >>\nendobj\n";
    obj();
    s << "<< /Type /Pages /Count " << count << " /Kids [";
    for (int i = 0; i < count; ++i) s << 4 + i * 3 << " 0 R ";
    s << "] >>\nendobj\n";
    obj();
    s << "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>\nendobj\n";
    for (int i = 0; i < count; ++i) {
        obj();
        s << "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 512 512] /Resources << "
             "/Font << /F1 3 0 R >> /XObject << /Scan " << 5 + i * 3
          << " 0 R >> >> /Contents " << 6 + i * 3 << " 0 R >>\nendobj\n";
        obj();
        s << "<< /Type /XObject /Subtype /Image /Width 1024 /Height 1024 "
             "/ColorSpace /DeviceRGB /BitsPerComponent 8 /Length " << pixels
          << " >>\nstream\n" << panels(i) << "\nendstream\nendobj\n";
        obj();
        auto commands = "q 512 0 0 512 0 0 cm /Scan Do Q\nBT /F1 16 Tf 20 20 Td (Panel "
                      + std::to_string(i + 1) + ") Tj ET\n";
        s << "<< /Length " << commands.size() << " >>\nstream\n" << commands << "endstream\nendobj\n";
    }
    std::ostringstream tail;
    tail << "xref\n0 " << offsets.size() + 1 << "\n0000000000 65535 f \n";
    for (auto pos : offsets) tail << std::setw(10) << std::setfill('0') << pos << " 00000 n \n";
    tail << "trailer\n<< /Size " << offsets.size() + 1 << " /Root 1 0 R >>\nstartxref\n";
    if (boundary) {
        // Nine digits in the xref offset plus newline and %%EOF with newline.
        auto pad = limit - long(s.tellp()) - long(tail.tellp()) - 16;
        s << std::string(pad, '\n');
    }
    auto start = s.tellp();
    s << tail.str() << start << "\n%%EOF\n";
}

void little(std::ostream &s, uint32_t value, int bytes = 4) {
    for (int i = 0; i < bytes; ++i) s.put(char(value >> (i * 8)));
}

uint32_t crc(const std::string &data) {
    uint32_t table[256];
    for (unsigned i = 0; i < 256; ++i) {
        unsigned v = i;
        for (int j = 0; j < 8; ++j) v = (v >> 1) ^ ((v & 1) ? 0xedb88320u : 0);
        table[i] = v;
    }
    uint32_t c = ~0u;
    for (unsigned char ch : data) c = (c >> 8) ^ table[(c ^ ch) & 255];
    return ~c;
}

void comic(std::ostream &s, int count, bool boundary) {
    std::ostringstream index;
    auto member = [&](std::string name, const std::string &data) {
        uint32_t offset = uint32_t(s.tellp());
        uint32_t check = crc(data);
        for (auto out : {&s, static_cast<std::ostream *>(&index)}) {
            bool directory = out == &index;
            little(*out, directory ? 0x02014b50 : 0x04034b50);
            if (directory) little(*out, 20, 2);
            little(*out, 20); little(*out, 0); little(*out, 33, 2);
            little(*out, check); little(*out, data.size()); little(*out, data.size());
            little(*out, name.size());
            if (directory) {
                little(*out, 0); little(*out, 0); little(*out, 0, 2); little(*out, offset);
            }
            *out << name;
        }
        s << data;
    };
    for (int i = 0; i < count; ++i) {
        std::ostringstream bmp;
        bmp << "BM";
        for (int value : {54 + pixels, 0, 54, 40, side, side, 24 * 65536 + 1, 0, pixels, 0, 0, 0, 0})
            little(bmp, value);
        bmp << panels(i);
        member(std::to_string(i + 1) + ".bmp", bmp.str());
    }
    if (boundary) {
        std::string name = "notes.txt";
        member(name, std::string(limit - long(s.tellp()) - long(index.tellp()) -
                                 30 - 46 - 2 * name.size() - 22, ' '));
        ++count;
    }
    auto offset = s.tellp();
    s << index.str();
    little(s, 0x06054b50); little(s, 0); little(s, count, 2); little(s, count, 2);
    little(s, uint32_t(index.tellp())); little(s, uint32_t(offset)); little(s, 0, 2);
}

int main(int argc, char **argv) {
    if (argc != 2 && (argc != 3 || std::string(argv[2]) != "--boundary")) return 2;
    bool boundary = argc == 3;
    fs::create_directories(argv[1]);
    for (auto type : {"pdf", "cbz"}) {
        auto path = fs::path(argv[1]) / (std::string("panels.") + type);
        std::ofstream out(path, std::ios::binary);
        out.exceptions(std::ios::badbit | std::ios::failbit);
        (type[0] == 'p' ? pdf : comic)(out, boundary ? 42 : 12, boundary);
        out.close();
        std::cout << path.filename().string() << " " << fs::file_size(path) << " bytes\n";
        if (boundary && fs::file_size(path) != limit) return 1;
    }
}
