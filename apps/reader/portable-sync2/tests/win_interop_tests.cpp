// SPDX-License-Identifier: MIT
// Bidirectional interoperability test between Windows desktop2 sync.cpp/notes.cpp
// and portable-sync2 + clients2::DataStore. Compiled only when Windows desktop2
// sources and SDK headers are present alongside this directory.
#ifndef NOMINMAX
#define NOMINMAX
#endif
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#include "exreader2/clients2_sync_adapter.h"
#include "exreader2/portable_sync.h"
#include "sync.h"
#include <chrono>
#include <cmath>
#include <cstring>
#include <iostream>
#include <stdexcept>
#include <string>

// Minimal definitions for unrelated desktop2 utility symbols referenced by sync.cpp/notes.cpp.
namespace desk {
wstring fromUTF8(const char *s, size_t count) {
  if (!s || count == 0) return {};
  int n = MultiByteToWideChar(CP_UTF8, 0, s, int(count), nullptr, 0);
  if (n <= 0) return {};
  wstring out(size_t(n), L'\0');
  MultiByteToWideChar(CP_UTF8, 0, s, int(count), out.data(), n);
  return out;
}
wstring fromUTF8(const char *s) {
  return s ? fromUTF8(s, std::strlen(s)) : wstring{};
}
string utf8(const wstring &s) {
  if (s.empty()) return {};
  int n = WideCharToMultiByte(CP_UTF8, 0, s.data(), int(s.size()), nullptr, 0, nullptr, nullptr);
  if (n <= 0) return {};
  string out(size_t(n), '\0');
  WideCharToMultiByte(CP_UTF8, 0, s.data(), int(s.size()), out.data(), n, nullptr, nullptr);
  return out;
}
wstring folded(wstring s) {
  if (!s.empty()) CharLowerBuffW(s.data(), DWORD(s.size()));
  return s;
}
wstring trimSpace(wstring s) {
  size_t a = s.find_first_not_of(L" \t\r\n");
  if (a == wstring::npos) return {};
  return s.substr(a, s.find_last_not_of(L" \t\r\n") - a + 1);
}
wstring sizeString(u64 bytes) { return to_wstring(bytes) + L" B"; }

// WinHTTP WebDAV transport is not linked in this local folder/protocol test.
bool syncDavTest(const DavOptions &, wstring &, int *) { return false; }
bool syncDavListDevices(const DavOptions &, vector<string> &, int &, wstring &) { return false; }
bool syncDavReadSnapshot(const DavOptions &, const string &, string &, wstring &) { return false; }
bool syncDavWriteSnapshot(const DavOptions &, const string &, const string &, wstring &) { return false; }
} // namespace desk

namespace {

int gChecks = 0;

void expect(bool ok, const std::string &msg) {
  ++gChecks;
  if (!ok) throw std::runtime_error("INTEROP FAILED: " + msg);
}

std::string toUtf8Path(const std::filesystem::path &p) {
  auto u8 = p.u8string();
  return std::string(reinterpret_cast<const char *>(u8.data()), u8.size());
}

struct TempDir {
  std::filesystem::path path;
  TempDir() {
    auto stamp = std::chrono::steady_clock::now().time_since_epoch().count();
    path = std::filesystem::temp_directory_path() /
           ("exr-win-interop-" + std::to_string(GetCurrentProcessId()) + "-" +
            std::to_string(stamp));
    std::error_code ec;
    std::filesystem::create_directories(path, ec);
  }
  ~TempDir() {
    std::error_code ec;
    std::filesystem::remove_all(path, ec);
  }
};

} // namespace

int main() {
  using namespace std::filesystem;
  TempDir temp;
  const path share = temp.path / L"shared-sync";
  const path winProf = temp.path / L"win-profile";
  const path mobSyncProf = temp.path / L"mobile-sync";
  const path mobDataDir = temp.path / L"mobile-data";
  std::error_code ec;
  create_directories(share, ec);
  create_directories(winProf, ec);
  create_directories(mobSyncProf, ec);
  create_directories(mobDataDir, ec);

  const std::string shaPdf = "e1924d24530be82754e5b00f75b96d150a10b114e463950fce1d11f6ec764128";
  const std::string shaEpub = "0f871f4448ad9afe70c8c47c355310c43260d2d5d792c5aac43ea3285e9473ee";
  const std::string bookIdPdf = "sha256:" + shaPdf;
  const std::string bookIdEpub = "sha256:" + shaEpub;
  const std::string pdfKey = "pdf:" + shaPdf;

  try {
    // 1. Windows desk::SyncStore creates & pushes snapshot (fixed + flow + meta + cross-span + redacted).
    desk::SyncStore winStore(winProf);
    winStore.load();
    winStore.config.enabled = true;
    winStore.config.backend = desk::SyncBackend::Folder;
    winStore.config.folderPath = share.wstring();

    desk::SyncLocalInput winIn;
    winIn.includeHistory = true;
    winIn.snapshot.schema = desk::syncSchemaVersion;
    winIn.snapshot.deviceId = winStore.config.deviceId;
    winIn.snapshot.updatedAt = 10000;

    auto &wb = winIn.snapshot.books[bookIdPdf];
    wb.bookId = bookIdPdf;
    wb.reading.valid = true;
    wb.reading.isFlow = false;
    wb.reading.page = 4;
    wb.reading.pages = 20;
    wb.reading.rotation = 1;
    wb.reading.fraction = 0.375f;
    wb.reading.ratio = 1.5f;
    wb.reading.pan = 0.25f;
    wb.reading.zoom = 2;
    wb.reading.updatedAt = 10000;
    wb.reading.deviceId = winStore.config.deviceId;
    wb.reading.fixedMarks[2] = {2, false, 10000, winStore.config.deviceId};

    wb.meta.valid = true;
    wb.meta.title = L"Windows 原生书名";
    wb.meta.author = L"Test Author";
    wb.meta.series = L"EXReader 系列";
    wb.meta.seriesIndex = 3;
    wb.meta.tags = {L"同步", L"跨平台", L"测试"};
    wb.meta.favorite = true;
    wb.meta.metaEdited = true;
    wb.meta.updatedAt = 10000;
    wb.meta.deviceId = winStore.config.deviceId;

    desk::SyncNote wn;
    wn.id = "win-cross-note";
    wn.revision = 1;
    wn.createdAt = 10000;
    wn.updatedAt = 10000;
    wn.deviceId = winStore.config.deviceId;
    wn.color = desk::NoteColor::Blue;
    wn.page = 4;
    wn.endPage = 5;
    wn.pageLabel = L"5";
    wn.chapter = L"第一章";
    wn.charStart = 10;
    wn.charEnd = 36;
    wn.quote = L"Windows 高亮原文";
    wn.prefix = L"前文";
    wn.suffix = L"后文";
    wn.note = L"Windows 批注 😀";
    wn.spans = {{4, -1, 0, 0, 10, 24, {{10.5f, 20.25f, 100.75f, 40.5f}}},
                {5, -1, 0, 0, 0, 12, {{12.0f, 18.0f, 88.0f, 36.0f}}}};
    wb.notes[wn.id] = wn;

    desk::SyncNote wr;
    wr.id = "win-redacted-note";
    wr.revision = 1;
    wr.createdAt = 10000;
    wr.updatedAt = 10000;
    wr.deviceId = winStore.config.deviceId;
    wr.quoteRedacted = true;
    wr.quote = L"WIN_RESTRICTED_SECRET";
    wr.note = L"受限文档的用户笔记";
    wb.notes[wr.id] = wr;

    auto &we = winIn.snapshot.books[bookIdEpub];
    we.bookId = bookIdEpub;
    we.reading.valid = true;
    we.reading.isFlow = true;
    we.reading.flowPart = 2;
    we.reading.flowOffset = 1024;
    we.reading.updatedAt = 10000;
    we.reading.deviceId = winStore.config.deviceId;
    we.reading.flowMarks["2:1024"] = {2, 1024, L"流式书签", false, 10000, winStore.config.deviceId};

    auto wRes1 = winStore.runSync(winStore.config, winIn, "", "", false);
    expect(wRes1.report.ok, "Windows initial folder push ok");
    winStore.baseline = wRes1.merged;
    winStore.seq = wRes1.nextSeq;
    winStore.saveConfig();
    winStore.saveState();
    // Reload from disk to mirror a real restart (sync_snapshot.json omits restricted quote).
    winStore.load();

    // 2. Portable core + clients2::DataStore pulls the Windows snapshot.
    exreader2::DataStore mobData(mobDataDir);
    mobData.load();
    mobData.upsertBook(shaPdf, "Local Mobile Name", "", "pdf", 2048, 1, 5000);

    exreader2::sync::PortableSyncStore mobSync(mobSyncProf);
    mobSync.load();
    mobSync.config.enabled = true;
    mobSync.config.backend = exreader2::sync::SyncBackend::Folder;
    mobSync.config.folderPath = toUtf8Path(share);

    auto preDraft1 = exreader2::sync::captureDataStoreDraft(mobData, 15000);
    auto localSnap1 = exreader2::sync::buildSnapshotFromDataStoreDraft(
        preDraft1, mobSync.baseline, mobSync.config.deviceId);
    auto mRes1 = mobSync.runFolderSync(mobSync.config, localSnap1, true, 15001);
    expect(mRes1.report.ok && mRes1.report.remoteDevices == 1,
           "Portable pulls Windows snapshot: " + mRes1.report.error);

    mobSync.baseline = mRes1.merged;
    mobSync.conflicts = mRes1.newConflicts;
    mobSync.seq = mRes1.nextSeq;
    exreader2::sync::applySnapshotToDataStore(mobData, mobSync.baseline, preDraft1, true, 15002);

    expect(mobData.findBook(pdfKey)->title == "Windows 原生书名", "Mobile got Windows title");
    expect(mobData.findBook(pdfKey)->favorite, "Mobile got Windows favorite");
    expect(mobData.findBook(pdfKey)->series == "EXReader 系列" &&
               mobData.findBook(pdfKey)->seriesIndex == 3 &&
               mobData.findBook(pdfKey)->tags.size() == 3,
           "Mobile DataStore applied Windows series/seriesIndex/tags");
    expect(mobData.findBook(pdfKey)->page == 4 && mobData.findBook(pdfKey)->totalPages == 20 &&
               mobData.findBook(pdfKey)->rotation == 1 &&
               std::fabs(mobData.findBook(pdfKey)->fraction - 0.375f) < 1e-4f &&
               std::fabs(mobData.findBook(pdfKey)->ratio - 1.5f) < 1e-4f &&
               std::fabs(mobData.findBook(pdfKey)->pan - 0.25f) < 1e-4f &&
               mobData.findBook(pdfKey)->zoomMode == 2,
           "Mobile DataStore applied Windows progress and fixed view fields");
    expect(mobData.findAnnotation("win-cross-note") != nullptr &&
               mobData.findAnnotation("win-cross-note")->note == "Windows 批注 😀" &&
               mobData.findAnnotation("win-cross-note")->spans.size() == 2 &&
               mobData.findAnnotation("win-cross-note")->pageLabel == "5" &&
               mobData.findAnnotation("win-cross-note")->chapter == "第一章" &&
               mobData.findAnnotation("win-cross-note")->prefix == "前文" &&
               mobData.findAnnotation("win-cross-note")->suffix == "后文",
           "Mobile DataStore applied Windows emoji note, spans, pageLabel, chapter, context");
    expect(mobData.findAnnotation("win-redacted-note") != nullptr &&
               mobData.findAnnotation("win-redacted-note")->quoteRedacted &&
               mobData.findAnnotation("win-redacted-note")->quote.empty(),
           "Mobile respected and persisted Windows quoteRedacted flag");
    expect(mobData.books().size() == 1, "Mobile did not create phantom EPUB book");
    expect(mobData.save(), "Mobile DataStore saved");
    exreader2::DataStore mobReload(mobDataDir);
    expect(mobReload.load() &&
               mobReload.findBook(pdfKey)->series == "EXReader 系列" &&
               mobReload.findBook(pdfKey)->rotation == 1 &&
               mobReload.findAnnotation("win-cross-note")->spans.size() == 2 &&
               mobReload.findAnnotation("win-redacted-note")->quoteRedacted,
           "Windows fields persist across Mobile DataStore reload");

    // 3. Mobile edits progress, adds note + bookmark, makes conflicting edit, pushes back.
    mobData.updateProgress(pdfKey, 8, 20, 450, false, 20000);
    exreader2::Annotation mn;
    mn.bookKey = pdfKey;
    mn.kind = exreader2::AnnotationKind::Note;
    mn.color = 1;
    mn.page = 8;
    mn.quote = "Mobile highlight";
    mn.note = "来自移动端的新笔记 🎉";
    std::string mobNoteId = mobData.addAnnotation(mn, 20001);
    exreader2::Annotation mbm;
    mbm.bookKey = pdfKey;
    mbm.kind = exreader2::AnnotationKind::Bookmark;
    mbm.page = 9;
    mobData.addAnnotation(mbm, 20002);
    mobData.updateAnnotation("win-cross-note", 3, "Mobile 并发修改", 25000);

    auto preDraft2 = exreader2::sync::captureDataStoreDraft(mobData, 25005);
    auto localSnap2 = exreader2::sync::buildSnapshotFromDataStoreDraft(
        preDraft2, mobSync.baseline, mobSync.config.deviceId);
    auto mRes2 = mobSync.runFolderSync(mobSync.config, localSnap2, true, 25006);
    expect(mRes2.report.ok, "Portable pushes mobile updates back: " + mRes2.report.error);
    mobSync.baseline = mRes2.merged;
    mobSync.seq = mRes2.nextSeq;

    // 4. Windows desk::SyncStore pulls, parses, and merges the portable snapshot.
    desk::SyncLocalInput winIn2 = winIn;
    winIn2.snapshot = winStore.baseline;
    winIn2.snapshot.books[bookIdPdf].notes["win-cross-note"].note = L"Windows 较旧并发修改";
    winIn2.snapshot.books[bookIdPdf].notes["win-cross-note"].updatedAt = 24000;
    winIn2.snapshot.books[bookIdPdf].notes["win-cross-note"].revision = 2;
    winIn2.snapshot.books[bookIdPdf].notes["win-cross-note"].deviceId = winStore.config.deviceId;

    auto wRes2 = winStore.runSync(winStore.config, winIn2, "", "", false);
    expect(wRes2.report.ok && wRes2.report.remoteDevices == 1 && wRes2.report.remoteSkipped == 0,
           "Windows consumes portable snapshot with 0 skipped remotes");

    const auto &wPdf = wRes2.merged.books.at(bookIdPdf);
    expect(wPdf.reading.page == 8 && wPdf.reading.pages == 20,
           "Windows got mobile progress (page 8/20)");
    expect(wPdf.reading.rotation == 1 && std::fabs(wPdf.reading.fraction - 0.375f) < 1e-4f &&
               std::fabs(wPdf.reading.ratio - 1.5f) < 1e-4f && wPdf.reading.zoom == 2,
           "Windows view fields preserved after mobile round-trip");
    expect(wPdf.reading.fixedMarks.contains(2) && wPdf.reading.fixedMarks.contains(9),
           "Windows kept bookmark 2 and received mobile bookmark 9");
    expect(wPdf.meta.series == L"EXReader 系列" && wPdf.meta.seriesIndex == 3 &&
               wPdf.meta.tags.size() == 3,
           "Windows series/index/tags preserved after mobile round-trip");
    expect(wPdf.notes.contains(mobNoteId) &&
               wPdf.notes.at(mobNoteId).note == L"来自移动端的新笔记 🎉" &&
               wPdf.notes.at(mobNoteId).color == desk::NoteColor::Green,
           "Windows received mobile note with CJK, emoji, and color");
    expect(wPdf.notes.at("win-cross-note").note == L"Mobile 并发修改" &&
               wPdf.notes.at("win-cross-note").spans.size() == 2 &&
               !wRes2.newConflicts.empty() &&
               wRes2.newConflicts.front().loserText == L"Windows 较旧并发修改",
           "Windows converged conflict deterministically while preserving spans and loser text");
    expect(wPdf.notes.at("win-redacted-note").quoteRedacted &&
               wPdf.notes.at("win-redacted-note").quote.empty(),
           "Windows redaction preserved across bidirectional exchange");

    const auto &wEpub = wRes2.merged.books.at(bookIdEpub);
    expect(wEpub.reading.isFlow && wEpub.reading.flowPart == 2 &&
               wEpub.reading.flowOffset == 1024 && wEpub.reading.flowMarks.contains("2:1024"),
           "Windows flow reading & flow bookmark preserved after bookless mobile sync");

    // 5. Raw portable snapshot JSON parses verbatim via Windows desk::parseSyncSnapshot.
    std::string mobRaw;
    desk::SyncSnapshot mobParsedByWin;
    desk::wstring wErr;
    expect(desk::syncFolderReadSnapshot(share, mobSync.config.deviceId, mobRaw, wErr),
           "Windows read raw portable snapshot file");
    expect(desk::parseSyncSnapshot(mobRaw, mobParsedByWin, wErr),
           "Windows parseSyncSnapshot accepted portable snapshot verbatim");
    expect(mobRaw.find("WIN_RESTRICTED_SECRET") == std::string::npos,
           "Restricted quote never appeared in portable snapshot");

    std::cout << "Windows <-> portable-sync2 bidirectional interop passed (" << gChecks
              << " checks)\n";
    return 0;
  } catch (const std::exception &ex) {
    std::cerr << ex.what() << "\n";
    return 1;
  }
}
