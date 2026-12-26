// SPDX-License-Identifier: MIT
#include "exreader2/clients2_sync_adapter.h"
#include "exreader2/portable_sync.h"
#include "../src/sync_json.hpp"
#include <atomic>
#include <chrono>
#include <cmath>
#include <filesystem>
#include <fstream>
#include <iostream>
#include <locale>
#include <map>
#include <set>
#include <stdexcept>
#include <string>
#include <vector>

namespace fs = std::filesystem;
using namespace exreader2;
using namespace exreader2::sync;

namespace {

int gChecks = 0;

void expect(bool cond, const std::string &msg) {
  ++gChecks;
  if (!cond) {
    throw std::runtime_error("FAILED: " + msg);
  }
}

fs::path pathFromUtf8(const std::string &s) {
  return fs::path(std::u8string(reinterpret_cast<const char8_t *>(s.data()),
                                reinterpret_cast<const char8_t *>(s.data() + s.size())));
}

std::string readFileBytes(const fs::path &p) {
  std::ifstream in(p, std::ios::binary);
  if (!in) throw std::runtime_error("cannot read file: " + p.string());
  return std::string((std::istreambuf_iterator<char>(in)), std::istreambuf_iterator<char>());
}

void writeFileBytes(const fs::path &p, const std::string &data) {
  std::error_code ec;
  if (p.has_parent_path()) fs::create_directories(p.parent_path(), ec);
  std::ofstream out(p, std::ios::binary | std::ios::trunc);
  if (!out) throw std::runtime_error("cannot write file: " + p.string());
  out.write(data.data(), static_cast<std::streamsize>(data.size()));
  out.close();
  if (!out) throw std::runtime_error("failed flushing file: " + p.string());
}

struct TempDir {
  fs::path path;
  explicit TempDir(const std::string &tag) {
    auto stamp = std::chrono::steady_clock::now().time_since_epoch().count();
    path = fs::temp_directory_path() / ("exr-psync-" + tag + "-" + std::to_string(stamp));
    std::error_code ec;
    fs::create_directories(path, ec);
  }
  ~TempDir() {
    std::error_code ec;
    fs::remove_all(path, ec);
  }
};

const std::string kShaPdf = "e1924d24530be82754e5b00f75b96d150a10b114e463950fce1d11f6ec764128";
const std::string kShaEpub = "0f871f4448ad9afe70c8c47c355310c43260d2d5d792c5aac43ea3285e9473ee";
const std::string kDevA = "bc60cecf82a208f54a6c1edb2773a033";
const std::string kDevB = "06c2574ea45a9e546d4466c7a22ab106";
const std::string kDevC = "7e0c205594465ed25735240395a80bc7";

void testValidationAndUrls() {
  expect(isValidBookId("sha256:" + kShaPdf), "valid bookId");
  expect(formatBookId(kShaPdf) == "sha256:" + kShaPdf, "formatBookId raw hex");
  expect(formatBookId("SHA256:" + std::string(64, 'A')).empty(), "formatBookId rejects uppercase prefix");
  expect(formatBookId(std::string(64, 'A')) == "sha256:" + std::string(64, 'a'), "formatBookId lowercases hex");
  expect(extractSha256Hex("sha256:" + kShaPdf) == kShaPdf, "extractSha256Hex");
  expect(!isValidBookId("pdf:" + kShaPdf), "rejects non-sha256 bookId");
  expect(!isValidBookId("sha256:short"), "rejects short hash");

  expect(isValidDeviceId(kDevA), "valid deviceId");
  expect(!isValidDeviceId("CON"), "reserved Windows name rejected as deviceId");
  expect(!isValidDeviceId("short"), "short deviceId rejected");
  expect(!isValidDeviceId("BC60CECF82A208F54A6C1EDB2773A033"), "uppercase deviceId rejected");
  expect(isReservedWindowsName("nul.txt") && isReservedWindowsName("COM1") && !isReservedWindowsName(kDevA),
         "reserved Windows name checks");

  expect(isValidSyncNoteId("note-cross-001"), "valid note id");
  expect(isValidSyncNoteId("n-1a2b-3c4d"), "clients2 note id accepted");
  expect(!isValidSyncNoteId("..") && !isValidSyncNoteId("a/b") && !isValidSyncNoteId("a:b") &&
             !isValidSyncNoteId("has space") && !isValidSyncNoteId(""),
         "invalid note ids rejected");

  std::string h1 = randomHexId(16), h2 = randomHexId(16), u1 = randomUuidLower();
  expect(isValidDeviceId(h1) && isValidDeviceId(h2) && h1 != h2, "randomHexId unique valid");
  expect(isValidUuidLower(u1), "randomUuidLower valid");

  expect(isValidUtf8Strict("Hello 中文 😀"), "valid utf8");
  expect(!isValidUtf8Strict(std::string("a\0b", 3)), "NUL rejected");
  expect(!isValidUtf8Strict(std::string("\xc0\xaf", 2)), "overlong rejected");
  expect(!isValidUtf8Strict(std::string("\xed\xa0\x80", 3)), "surrogate rejected");

  expect(clampUtf16Units("中文测试", 2) == "中文", "clampUtf16Units BMP");
  expect(clampUtf16Units("a😀b", 3) == "a😀" && clampUtf16Units("a😀b", 2) == "a",
         "clampUtf16Units never splits emoji surrogate pair");

  std::string norm, err;
  expect(validateWebDavUrl("https://nas.example.com/dav/EXReader", false, norm, err) &&
             norm == "https://nas.example.com/dav/EXReader/",
         "valid HTTPS WebDAV URL normalized");
  expect(!validateWebDavUrl("http://nas.example.com/dav/", false, norm, err),
         "non-loopback HTTP rejected");
  expect(!validateWebDavUrl("http://127.0.0.1:8080/dav/", false, norm, err) &&
             validateWebDavUrl("http://127.0.0.1:8080/dav/", true, norm, err),
         "loopback HTTP allowed only with opt-in flag");
  expect(!validateWebDavUrl("https://user:pass@nas.example.com/dav/", true, norm, err),
         "embedded creds rejected");
  expect(!validateWebDavUrl("https://nas.example.com/dav/?token=1", true, norm, err) &&
             !validateWebDavUrl("https://nas.example.com/dav/#frag", true, norm, err) &&
             !validateWebDavUrl("https://nas.example.com/dav/../secret/", true, norm, err) &&
             !validateWebDavUrl("https://nas.example.com/dav/%252f/", true, norm, err) &&
             !validateWebDavUrl("https://nas.example.com/dav//double/", true, norm, err),
         "unsafe URLs rejected");
  expect(redactUrlForDisplay("https://alice:secret@nas.example.com/dav/") ==
             "https://***@nas.example.com/dav/",
         "URL credential redaction");
}

void testJsonAndMalformedSnapshots() {
  // Synthesized realistic Windows-v2 snapshot with floats, flow+fixed, spans, redacted note, conflict
  std::string winJson =
      "\xef\xbb\xbf"
      R"({"schema":2,"deviceId":"bc60cecf82a208f54a6c1edb2773a033","updatedAt":1798142858444,"seq":5,)"
      R"("books":{)"
      R"("sha256:0f871f4448ad9afe70c8c47c355310c43260d2d5d792c5aac43ea3285e9473ee":{"reading":)"
      R"({"isFlow":true,"page":0,"pages":0,"rotation":0,"fraction":0.375,"ratio":1.25,"pan":0.5,"zoom":1,)"
      R"("flowPart":2,"flowOffset":512,"updatedAt":10000,"deviceId":"bc60cecf82a208f54a6c1edb2773a033",)"
      R"("fixedMarks":[],"flowMarks":[{"part":2,"offset":512,"label":"流式书签","deleted":false,)"
      R"("updatedAt":10000,"deviceId":"bc60cecf82a208f54a6c1edb2773a033"}]}},)"
      R"("sha256:e1924d24530be82754e5b00f75b96d150a10b114e463950fce1d11f6ec764128":{)"
      R"("reading":{"isFlow":false,"page":3,"pages":12,"rotation":1,"fraction":0.5,"ratio":1.5,"pan":0.25,"zoom":2,)"
      R"("flowPart":-1,"flowOffset":0,"updatedAt":10000,"deviceId":"bc60cecf82a208f54a6c1edb2773a033",)"
      R"("fixedMarks":[{"page":2,"deleted":false,"updatedAt":10000,"deviceId":"bc60cecf82a208f54a6c1edb2773a033"},)"
      R"({"page":2,"deleted":false,"updatedAt":12000,"deviceId":"06c2574ea45a9e546d4466c7a22ab106"}],)"
      R"("flowMarks":[]},)"
      R"("meta":{"title":"跨设备测试书名","author":"Yinuo Xu","series":"EXReader 丛书","seriesIndex":2,)"
      R"("favorite":true,"metaEdited":true,"updatedAt":10000,"deviceId":"bc60cecf82a208f54a6c1edb2773a033",)"
      R"("tags":["同步","技术","中文"]},)"
      R"("notes":[)"
      R"({"id":"note-cross-001","revision":2,"createdAt":10000,"updatedAt":20500,"deviceId":"06c2574ea45a9e546d4466c7a22ab106",)"
      R"("deleted":false,"kind":"highlight","color":"blue","isFlow":true,"quoteRedacted":false,)"
      R"("page":0,"endPage":1,"pageLabel":"i","chapter":"第一章","part":0,"byteStart":12,"byteEnd":48,)"
      R"("charStart":0,"charEnd":0,"quote":"第一章结尾……第二章开头","prefix":"前文","suffix":"后文",)"
      R"("note":"跨章节批注 αβγ 😀","spans":[{"page":0,"part":0,"byteStart":12,"byteEnd":30,"charStart":12,"charEnd":30,)"
      R"("rects":[[10.25,20.5,100.75,40.125]]},{"page":1,"part":1,"byteStart":0,"byteEnd":18,"charStart":0,"charEnd":18,)"
      R"("rects":[[10,20,90,40]]}]},)"
      R"({"id":"note-cross-001","revision":1,"createdAt":10000,"updatedAt":15000,"deviceId":"bc60cecf82a208f54a6c1edb2773a033",)"
      R"("deleted":false,"kind":"highlight","color":"yellow","isFlow":true,"quoteRedacted":false,)"
      R"("page":0,"endPage":0,"pageLabel":"","chapter":"","part":0,"byteStart":12,"byteEnd":48,)"
      R"("charStart":0,"charEnd":0,"quote":"old","prefix":"","suffix":"","note":"older dup","spans":[]},)"
      R"({"id":"note-restrict-002","revision":2,"createdAt":10000,"updatedAt":12000,"deviceId":"bc60cecf82a208f54a6c1edb2773a033",)"
      R"("deleted":false,"kind":"page","color":"pink","isFlow":false,"quoteRedacted":true,)"
      R"("page":4,"endPage":4,"pageLabel":"5","chapter":"第二章","part":-1,"byteStart":0,"byteEnd":0,)"
      R"("charStart":0,"charEnd":0,"quote":"MUST_BE_STRIPPED","prefix":"PRE","suffix":"SUF",)"
      R"("note":"读后感","spans":[]}]}},)"
      R"("conflicts":[{"bookId":"sha256:e1924d24530be82754e5b00f75b96d150a10b114e463950fce1d11f6ec764128",)"
      R"("itemId":"note-cross-001","kind":"note","winnerUpdatedAt":20500,"winnerDeviceId":"06c2574ea45a9e546d4466c7a22ab106",)"
      R"("loserUpdatedAt":20000,"loserDeviceId":"bc60cecf82a208f54a6c1edb2773a033","loserColor":"blue",)"
      R"("loserText":"A 设备并发修改","detectedAt":1798142858394}]})";

  SyncSnapshot snap;
  std::string err;
  expect(parseSyncSnapshot(winJson, snap, err), "parse synthesized Windows v2 snapshot with BOM & floats: " + err);
  expect(snap.schema == 2 && snap.deviceId == kDevA && snap.seq == 5, "header fields parsed");
  expect(snap.books.size() == 2, "two books parsed");

  const auto &epub = snap.books.at("sha256:" + kShaEpub);
  expect(epub.reading.isFlow && std::fabs(epub.reading.fraction - 0.375f) < 1e-5f &&
             std::fabs(epub.reading.ratio - 1.25f) < 1e-5f && epub.reading.flowPart == 2 &&
             epub.reading.flowOffset == 512 && epub.reading.flowMarks.contains("2:512"),
         "flow reading float fields and flow bookmarks preserved");

  const auto &pdf = snap.books.at("sha256:" + kShaPdf);
  expect(pdf.reading.page == 3 && pdf.reading.pages == 12 && pdf.reading.rotation == 1 &&
             pdf.reading.zoom == 2 && pdf.reading.fixedMarks.at(2).updatedAt == 12000,
         "duplicate fixedMark array entry resolves to newer timestamp");
  expect(pdf.meta.series == "EXReader 丛书" && pdf.meta.seriesIndex == 2 && pdf.meta.tags.size() == 3 &&
             pdf.meta.favorite && pdf.meta.metaEdited,
         "metadata/series/tags/favorite preserved");
  expect(pdf.notes.at("note-cross-001").note == "跨章节批注 αβγ 😀" &&
             pdf.notes.at("note-cross-001").spans.size() == 2 &&
             std::fabs(pdf.notes.at("note-cross-001").spans[0].rects[0].l - 10.25f) < 1e-4f,
         "duplicate note array entry keeps newer note with float rects");
  expect(pdf.notes.at("note-restrict-002").quoteRedacted &&
             pdf.notes.at("note-restrict-002").quote.empty() &&
             pdf.notes.at("note-restrict-002").prefix.empty() &&
             pdf.notes.at("note-restrict-002").suffix.empty(),
         "restricted quote stripped on parse");
  expect(snap.conflicts.size() == 1 && snap.conflicts[0].loserText == "A 设备并发修改", "conflicts parsed");

  std::string roundTrip = serializeSyncSnapshot(snap, true);
  expect(roundTrip.find("MUST_BE_STRIPPED") == std::string::npos, "restricted quote never re-serialized");
  SyncSnapshot snap2;
  expect(parseSyncSnapshot(roundTrip, snap2, err), "round-trip re-parse succeeds: " + err);
  expect(snap2.books.at("sha256:" + kShaPdf).notes.at("note-cross-001").note == "跨章节批注 αβγ 😀",
         "emoji & CJK survive round-trip");

  // Malformed / adversarial JSON inputs
  expect(!parseSyncSnapshot("", snap, err), "empty rejected");
  expect(!parseSyncSnapshot("{bad", snap, err), "corrupt json rejected");
  expect(!parseSyncSnapshot(R"({"schema":1,"deviceId":"bc60cecf82a208f54a6c1edb2773a033","books":{}})", snap, err),
         "wrong schema rejected");
  expect(!parseSyncSnapshot(R"({"schema":2,"schema":2,"deviceId":"bc60cecf82a208f54a6c1edb2773a033","books":{}})", snap, err),
         "duplicate JSON object key rejected");
  expect(!parseSyncSnapshot(R"({"schema":2,"deviceId":"CON","books":{}})", snap, err),
         "reserved deviceId rejected");
  expect(!parseSyncSnapshot(R"({"schema":2,"deviceId":"bc60cecf82a208f54a6c1edb2773a033","books":{"not-a-hash":{}}})", snap, err),
         "invalid bookId rejected");
  expect(!parseSyncSnapshot(R"({"schema":2,"deviceId":"bc60cecf82a208f54a6c1edb2773a033","books":{}} trailing)", snap, err),
         "trailing garbage rejected");
  expect(!parseSyncSnapshot(R"({"schema":2,"deviceId":"bc60cecf82a208f54a6c1edb2773a033","books":{},"x":"\uD800"})", snap, err),
         "unpaired surrogate rejected");
  expect(!parseSyncSnapshot(R"({"schema":2,"deviceId":"bc60cecf82a208f54a6c1edb2773a033","books":{},"x":"\u0000"})", snap, err),
         "NUL unicode escape rejected");
  std::string deep(40, '[');
  deep += std::string(40, ']');
  expect(!parseSyncSnapshot(deep, snap, err), "excessive JSON nesting rejected");
  std::string oversized(kMaxSyncSnapshotBytes + 64, ' ');
  expect(!parseSyncSnapshot(oversized, snap, err), "oversized JSON rejected");
  expect(!parseSyncSnapshot(R"({"schema":2,"deviceId":"bc60cecf82a208f54a6c1edb2773a033","books":{"sha256:)" +
                                kShaPdf + R"(":{"reading":{"fraction":1e999}}}})", snap, err),
         "overflow/Inf float rejected");
}

void testFolderSyncAndConflictsAndAdversarial() {
  TempDir temp("folder");
  fs::path share = temp.path / pathFromUtf8("共享目录-NAS");
  fs::path profA = temp.path / "profile-a";
  fs::path profB = temp.path / "profile-b";
  fs::create_directories(share);
  fs::create_directories(profA);
  fs::create_directories(profB);

  std::string pdfId = formatBookId(kShaPdf);
  std::string epubId = formatBookId(kShaEpub);

  PortableSyncStore storeA(profA), storeB(profB);
  storeA.load();
  storeB.load();
  storeA.config.enabled = true;
  storeA.config.backend = SyncBackend::Folder;
  storeA.config.folderPath = reinterpret_cast<const char *>(share.u8string().c_str());
  storeB.config.enabled = true;
  storeB.config.backend = SyncBackend::Folder;
  storeB.config.folderPath = storeA.config.folderPath;

  SyncSnapshot localA;
  localA.schema = kSyncSchemaVersion;
  localA.deviceId = storeA.config.deviceId;
  localA.updatedAt = 10000;
  auto &bA = localA.books[pdfId];
  bA.bookId = pdfId;
  bA.reading.valid = true;
  bA.reading.page = 4;
  bA.reading.pages = 10;
  bA.reading.rotation = 1;
  bA.reading.zoom = 2;
  bA.reading.updatedAt = 10000;
  bA.reading.deviceId = storeA.config.deviceId;
  bA.reading.fixedMarks[2] = {2, false, 10000, storeA.config.deviceId};
  bA.meta.valid = true;
  bA.meta.title = "中文测试书";
  bA.meta.author = "Yinuo Xu";
  bA.meta.series = "测试系列";
  bA.meta.seriesIndex = 1;
  bA.meta.tags = {"历史", "同步"};
  bA.meta.favorite = true;
  bA.meta.metaEdited = true;
  bA.meta.updatedAt = 10000;
  bA.meta.deviceId = storeA.config.deviceId;

  SyncNote n1;
  n1.id = "note-001";
  n1.revision = 1;
  n1.createdAt = 10000;
  n1.updatedAt = 10000;
  n1.deviceId = storeA.config.deviceId;
  n1.note = "初始笔记";
  n1.quote = "原文片段";
  bA.notes[n1.id] = n1;

  SyncNote nSecret;
  nSecret.id = "note-secret";
  nSecret.revision = 1;
  nSecret.createdAt = 10000;
  nSecret.updatedAt = 10000;
  nSecret.deviceId = storeA.config.deviceId;
  nSecret.quoteRedacted = true;
  nSecret.quote = "RESTRICTED_SECRET_QUOTE";
  nSecret.prefix = "RESTRICTED_PREFIX";
  nSecret.suffix = "RESTRICTED_SUFFIX";
  nSecret.note = "我的私人笔记";
  bA.notes[nSecret.id] = nSecret;

  auto resA1 = storeA.runFolderSync(storeA.config, localA, true, 10001);
  expect(resA1.report.ok && resA1.report.remoteDevices == 0, "A initial push: " + resA1.report.error);
  storeA.baseline = resA1.merged;
  storeA.seq = resA1.nextSeq;
  expect(storeA.saveConfig() && storeA.saveState(), "A saved config & state");

  // Privacy check on persisted snapshot JSON
  fs::path snapAPath = share / kSyncRootDir / kSyncDevicesDir / storeA.config.deviceId / kSyncSnapshotFile;
  std::string rawA = readFileBytes(snapAPath);
  expect(rawA.find("RESTRICTED_SECRET_QUOTE") == std::string::npos &&
             rawA.find("RESTRICTED_PREFIX") == std::string::npos &&
             rawA.find("RESTRICTED_SUFFIX") == std::string::npos,
         "restricted quote/context never leaked");
  expect(rawA.find("profile-a") == std::string::npos &&
             rawA.find("共享目录-NAS") == std::string::npos,
         "local paths never leaked in snapshot");

  // B pulls A
  SyncSnapshot localB;
  localB.schema = kSyncSchemaVersion;
  localB.deviceId = storeB.config.deviceId;
  auto resB1 = storeB.runFolderSync(storeB.config, localB, true, 10002);
  expect(resB1.report.ok && resB1.report.remoteDevices == 1, "B pulls A");
  expect(resB1.merged.books.at(pdfId).meta.series == "测试系列" &&
             resB1.merged.books.at(pdfId).reading.page == 4 &&
             resB1.merged.books.at(pdfId).notes.size() == 2,
         "B receives reading, meta, and notes");
  storeB.baseline = resB1.merged;
  storeB.seq = resB1.nextSeq;
  storeB.conflicts = resB1.newConflicts;

  // Concurrent conflicting edits on note-001
  SyncSnapshot localA2 = storeA.baseline;
  localA2.books[pdfId].notes["note-001"].note = "A 并发修改";
  localA2.books[pdfId].notes["note-001"].revision = 2;
  localA2.books[pdfId].notes["note-001"].updatedAt = 20000;
  localA2.books[pdfId].notes["note-001"].deviceId = storeA.config.deviceId;
  auto resA2 = storeA.runFolderSync(storeA.config, localA2, true, 20001);
  storeA.baseline = resA2.merged;
  storeA.seq = resA2.nextSeq;

  SyncSnapshot localB2 = storeB.baseline;
  localB2.books[pdfId].notes["note-001"].note = "B 较新并发修改";
  localB2.books[pdfId].notes["note-001"].revision = 2;
  localB2.books[pdfId].notes["note-001"].updatedAt = 20500;
  localB2.books[pdfId].notes["note-001"].deviceId = storeB.config.deviceId;
  auto resB2 = storeB.runFolderSync(storeB.config, localB2, true, 20501);
  expect(resB2.report.ok && !resB2.newConflicts.empty() &&
             resB2.newConflicts[0].loserText == "A 并发修改" &&
             resB2.merged.books.at(pdfId).notes.at("note-001").note == "B 较新并发修改",
         "B detects conflict deterministically and preserves loser text");
  storeB.baseline = resB2.merged;
  storeB.conflicts = resB2.newConflicts;
  storeB.seq = resB2.nextSeq;

  // A syncs again -> converges; repeating is idempotent
  auto resA3 = storeA.runFolderSync(storeA.config, storeA.baseline, true, 20600);
  expect(resA3.report.ok &&
             resA3.merged.books.at(pdfId).notes.at("note-001").note == "B 较新并发修改" &&
             resA3.newConflicts.size() == 1,
         "A converges with exact same conflict record");
  storeA.baseline = resA3.merged;
  storeA.conflicts = resA3.newConflicts;
  storeA.seq = resA3.nextSeq;
  auto resAIdem = storeA.runFolderSync(storeA.config, storeA.baseline, true, 20700);
  expect(resAIdem.report.ok && resAIdem.newConflicts.size() == 1 &&
             resAIdem.merged.books.at(pdfId).notes.size() == 2,
         "repeated sync is idempotent");

  // Delete tombstone prevents resurrection even when stale peer re-pushes old snapshot
  SyncSnapshot localADel = storeA.baseline;
  auto &dn = localADel.books[pdfId].notes["note-secret"];
  dn.deleted = true;
  dn.note.clear();
  dn.revision = 5;
  dn.updatedAt = 30000;
  dn.deviceId = storeA.config.deviceId;
  auto resADel = storeA.runFolderSync(storeA.config, localADel, true, 30001);
  storeA.baseline = resADel.merged;
  storeA.seq = resADel.nextSeq;

  auto resBDel = storeB.runFolderSync(storeB.config, storeB.baseline, true, 30002);
  expect(resBDel.report.ok && resBDel.merged.books.at(pdfId).notes.at("note-secret").deleted,
         "tombstone propagates and blocks resurrection");

  // History opt-out omits reading section
  std::string noHist = serializeSyncSnapshot(resA3.merged, false);
  expect(noHist.find("\"reading\"") == std::string::npos, "includeHistory=false omits reading/bookmarks");
  SyncSnapshot histTarget;
  std::vector<SyncConflict> cs;
  SyncSnapshot emptyBase;
  mergeSyncSnapshot(histTarget, resA3.merged, emptyBase, cs, false, 40000);
  expect(!histTarget.books.at(pdfId).reading.valid && histTarget.books.at(pdfId).meta.valid,
         "includeHistory=false ignores incoming reading while keeping meta/notes");

  // Adversarial remote directories safely skipped
  fs::path devRoot = share / kSyncRootDir / kSyncDevicesDir;
  writeFileBytes(devRoot / "11111111111111111111111111111111" / "snapshot.json", "{corrupt");
  writeFileBytes(devRoot / "22222222222222222222222222222222" / "snapshot.json",
                 R"({"schema":99,"deviceId":"22222222222222222222222222222222","books":{}})");
  writeFileBytes(devRoot / "33333333333333333333333333333333" / "snapshot.json",
                 std::string(kMaxSyncSnapshotBytes + 128, 'x'));
  writeFileBytes(devRoot / "44444444444444444444444444444444" / "snapshot.json",
                 R"({"schema":2,"deviceId":"55555555555555555555555555555555","books":{}})");
  fs::create_directories(devRoot / "bad name with spaces");
  auto resAdv = storeA.runFolderSync(storeA.config, storeA.baseline, true, 40001);
  expect(resAdv.report.ok && resAdv.report.remoteSkipped >= 5,
         "adversarial/corrupt/oversized/spoofed remotes safely skipped");

  // Commutativity test (order independence of merge)
  SyncSnapshot base, x, y, xy, yx;
  x.books[epubId].bookId = epubId;
  x.books[epubId].notes["n1"] = {"n1", 2, 10, 100, kDevA, false, NoteKind::Highlight, NoteColor::Green,
                                 false, false, 1, 1, "", "", -1, 0, 0, 0, 0, {}, "q", "from A", "", ""};
  y.books[epubId].bookId = epubId;
  y.books[epubId].notes["n1"] = {"n1", 2, 10, 100, kDevB, false, NoteKind::Highlight, NoteColor::Blue,
                                 false, false, 1, 1, "", "", -1, 0, 0, 0, 0, {}, "q", "from B", "", ""};
  base.books[epubId].bookId = epubId;
  base.books[epubId].notes["n1"] = {"n1", 1, 10, 50, kDevC, false, NoteKind::Highlight, NoteColor::Yellow,
                                    false, false, 1, 1, "", "", -1, 0, 0, 0, 0, {}, "q", "orig", "", ""};
  std::vector<SyncConflict> cxy, cyx;
  xy = x;
  mergeSyncSnapshot(xy, y, base, cxy, true, 500);
  yx = y;
  mergeSyncSnapshot(yx, x, base, cyx, true, 500);
  expect(xy.books[epubId].notes["n1"].note == yx.books[epubId].notes["n1"].note &&
             xy.books[epubId].notes["n1"].deviceId == yx.books[epubId].notes["n1"].deviceId &&
             cxy.size() == 1 && cyx.size() == 1 && cxy[0].loserText == cyx[0].loserText,
         "merge is commutative on ties");

  // Cancellation leaves state untouched
  std::atomic<bool> cancel{true};
  auto resCancel = storeA.runFolderSync(storeA.config, storeA.baseline, true, 50000, &cancel);
  expect(!resCancel.report.ok && resCancel.report.cancelled, "cancelled sync exits cleanly");

  // Disconnect clears config/baseline/conflicts without touching external folders
  storeA.disconnectAndForget();
  expect(!storeA.config.enabled && storeA.config.backend == SyncBackend::None &&
             storeA.baseline.books.empty() && storeA.conflicts.empty() && fs::exists(snapAPath),
         "disconnect wipes local sync state only");

  // Verify config reload does not retain any secret fields
  PortableSyncStore reloaded(profA);
  reloaded.load();
  expect(!reloaded.config.enabled && reloaded.config.deviceId == storeA.config.deviceId,
         "disconnected config persists safely");
}

void testDavXmlAndMockTransport() {
  const std::string root = "https://nas.example.com/dav/exr/";
  std::string validXml =
      R"(<?xml version="1.0" encoding="utf-8"?>)"
      R"(<d:multistatus xmlns:d="DAV:">)"
      R"(<d:response><d:href>/dav/exr/exreader-sync-v2/devices/</d:href></d:response>)"
      R"(<d:response><d:href>/d%61v/exr/exreader-sync-v2/devices/)" + kDevA + R"(/</d:href></d:response>)"
      R"(<d:response><d:href>https://nas.example.com/dav/exr/exreader-sync-v2/devices/)" + kDevB + R"(/</d:href></d:response>)"
      R"(<d:response><d:href>https://evil.example.invalid/dav/exr/exreader-sync-v2/devices/)" + kDevC + R"(/</d:href></d:response>)"
      R"(<d:response><d:href>/dav/exr/exreader-sync-v2/devices/%2e%2e/</d:href></d:response>)"
      R"(<d:response><d:href>/dav/exr/exreader-sync-v2/devices/CON/</d:href></d:response>)"
      R"(</d:multistatus>)";
  std::vector<std::string> ids;
  int skipped = 0;
  std::string err;
  expect(parseDavMultiStatusDeviceIds(validXml, root, false, ids, skipped, err),
         "valid multistatus XML parsed: " + err);
  expect(ids.size() == 2 && ids[0] == kDevB && ids[1] == kDevA && skipped == 3,
         "filters cross-origin, encoded traversal, and CON while accepting percent-encoded unreserved href");

  // Default namespace without prefix
  std::string defaultNsXml =
      R"(<multistatus xmlns="DAV:"><response><href>/dav/exr/exreader-sync-v2/devices/)" + kDevC +
      R"(/</href></response></multistatus>)";
  expect(parseDavMultiStatusDeviceIds(defaultNsXml, root, false, ids, skipped, err) &&
             ids.size() == 1 && ids[0] == kDevC,
         "default DAV namespace supported");

  // Reject DTD / XXE / unknown entity
  std::string dtdXml = R"(<?xml version="1.0"?><!DOCTYPE foo [<!ENTITY x "boom">]><d:multistatus xmlns:d="DAV:"></d:multistatus>)";
  expect(!parseDavMultiStatusDeviceIds(dtdXml, root, false, ids, skipped, err), "DTD XML rejected");
  std::string entXml = R"(<d:multistatus xmlns:d="DAV:"><d:response><d:href>&xxe;</d:href></d:response></d:multistatus>)";
  expect(!parseDavMultiStatusDeviceIds(entXml, root, false, ids, skipped, err), "unknown XML entity rejected");

  // In-memory mock DavTransport (zero external network traffic)
  struct MockDav : DavTransport {
    std::map<std::string, std::string> snaps;
    bool listDevices(std::vector<std::string> &deviceIds, int &skippedOut, std::string &) override {
      deviceIds.clear();
      skippedOut = 0;
      for (const auto &[k, v] : snaps) deviceIds.push_back(k);
      return true;
    }
    bool readSnapshot(const std::string &dev, std::string &jsonOut, std::string &errOut) override {
      auto it = snaps.find(dev);
      if (it == snaps.end()) { errOut = "404"; return false; }
      jsonOut = it->second;
      return true;
    }
    bool writeSnapshot(const std::string &dev, const std::string &jsonIn, std::string &) override {
      snaps[dev] = jsonIn;
      return true;
    }
  } mock;

  TempDir temp("dav-mock");
  PortableSyncStore mobileA(temp.path / "m-a"), mobileB(temp.path / "m-b");
  mobileA.load();
  mobileB.load();
  mobileA.config.enabled = true;
  mobileA.config.backend = SyncBackend::WebDAV;
  mobileA.config.webdavUrl = "https://mock.example.com/dav/";
  mobileB.config = mobileA.config;
  mobileB.config.deviceId = randomHexId(16);

  SyncSnapshot sA;
  sA.deviceId = mobileA.config.deviceId;
  std::string pdfId = formatBookId(kShaPdf);
  sA.books[pdfId].bookId = pdfId;
  sA.books[pdfId].meta = {true, "Mock WebDAV Book", "Author", "Series", 3, {"dav"}, true, true, 1000, mobileA.config.deviceId};
  auto rA = mobileA.runDavSync(mobileA.config, mock, sA, true, 1001);
  expect(rA.report.ok && mock.snaps.size() == 1, "mock DavTransport push succeeds");

  SyncSnapshot sB;
  sB.deviceId = mobileB.config.deviceId;
  auto rB = mobileB.runDavSync(mobileB.config, mock, sB, true, 1002);
  expect(rB.report.ok && rB.report.remoteDevices == 1 &&
             rB.merged.books.at(pdfId).meta.title == "Mock WebDAV Book" &&
             rB.merged.books.at(pdfId).meta.seriesIndex == 3,
         "mock DavTransport pull succeeds");

  // Reject insecure HTTP URL on non-loopback host
  SyncConfig badCfg = mobileA.config;
  badCfg.webdavUrl = "http://mock.example.com/dav/";
  auto rBad = mobileA.runDavSync(badCfg, mock, sA, true, 1003);
  expect(!rBad.report.ok, "runDavSync rejects non-loopback HTTP");
}

void testClients2DataStoreAdapter() {
  TempDir temp("adapter");
  DataStore store(temp.path / "client-data");
  store.load();
  store.upsertBook(kShaPdf, "Original PDF", "Auth", "pdf", 1024, 1, 1000);
  const std::string pdfKey = "pdf:" + kShaPdf;
  const std::string pdfId = formatBookId(kShaPdf);
  const std::string epubId = formatBookId(kShaEpub);

  // Incoming Windows snapshot with rich Windows-only fields AND a remote-only book (epubId)
  SyncSnapshot winSnap;
  winSnap.schema = kSyncSchemaVersion;
  winSnap.deviceId = kDevA;
  winSnap.updatedAt = 2000;
  auto &wb = winSnap.books[pdfId];
  wb.bookId = pdfId;
  wb.reading = {true, false, 5, 20, 2, 0.3f, 1.75f, 0.6f, 2, -1, 0, 2000, kDevA,
                {{3, {3, false, 2000, kDevA}}}, {}};
  wb.meta = {true, "Windows Edited Title", "Windows Author", "Windows Series", 4,
             {"t1", "t2"}, true, true, 2000, kDevA};
  wb.notes["win-note-1"] = {
      "win-note-1", 3, 1500, 2000, kDevA, false, NoteKind::Highlight, NoteColor::Blue,
      false, false, 5, 6, "6", "Chapter 2", -1, 0, 0, 10, 40,
      {{5, -1, 0, 0, 10, 40, {{1.5f, 2.5f, 3.5f, 4.5f}}}},
      "highlighted text", "note from windows", "pre", "suf"};
  wb.notes["win-redacted"] = {
      "win-redacted", 1, 1500, 2000, kDevA, false, NoteKind::PageNote, NoteColor::Pink,
      false, true, 7, 7, "8", "", -1, 0, 0, 0, 0, {},
      "", "user commentary on restricted doc", "", ""};

  // Remote-only EPUB that this mobile device does NOT own locally
  winSnap.books[epubId].bookId = epubId;
  winSnap.books[epubId].notes["remote-only-note"] = {
      "remote-only-note", 1, 1000, 1000, kDevA, false, NoteKind::Highlight, NoteColor::Yellow,
      true, false, 0, 0, "", "", 1, 10, 20, 0, 0, {}, "q", "must survive bookless mobile sync", "", ""};

  DataStoreDraft preDraft = captureDataStoreDraft(store, 2001);
  // Fresh unedited import with newer clock must NOT clobber remote Windows-edited metadata
  SyncSnapshot freshLocal = buildSnapshotFromDataStoreDraft(preDraft, {}, kDevB);
  expect(!freshLocal.books.contains(pdfId) || !freshLocal.books.at(pdfId).meta.valid,
         "unedited fresh import omits meta so remote edited metadata is preserved");
  // Explicitly marking editedMetaBookKeys emits metaEdited=true
  DataStoreDraft editedDraft = captureDataStoreDraft(store, 2001, {}, {pdfKey});
  SyncSnapshot editedLocal = buildSnapshotFromDataStoreDraft(editedDraft, {}, kDevB);
  expect(editedLocal.books.at(pdfId).meta.valid && editedLocal.books.at(pdfId).meta.metaEdited,
         "editedMetaBookKeys marks outgoing meta as user-edited");
  auto applyRep = applySnapshotToDataStore(store, winSnap, preDraft, true, 2001);
  expect(applyRep.booksUpdated >= 2 && applyRep.annotationsAdded == 2 && applyRep.bookmarksAdded == 1,
         "adapter applied Windows meta, progress, notes, and fixed bookmark");
  expect(store.books().size() == 1, "remote-only book does NOT create phantom DataStore book");
  expect(store.findBook(pdfKey)->title == "Windows Edited Title" &&
             store.findBook(pdfKey)->favorite &&
             store.findBook(pdfKey)->page == 5 &&
             store.findBook(pdfKey)->totalPages == 20,
         "DataStore updated with Windows meta & progress");
  expect(store.findAnnotation("win-note-1") != nullptr &&
             store.findAnnotation("win-note-1")->color == 2 &&
             store.findAnnotation("win-note-1")->note == "note from windows",
         "DataStore received Windows highlight note");
  expect(store.findAnnotation("win-redacted") != nullptr &&
             store.findAnnotation("win-redacted")->quote.empty() &&
             store.findAnnotation("win-redacted")->note == "user commentary on restricted doc",
         "DataStore received redacted note without quote");

  // Round-trip back from DataStore with a mobile-side edit + new mobile AnnotationKind::Note + new bookmark
  Annotation mobileNote;
  mobileNote.bookKey = pdfKey;
  mobileNote.kind = AnnotationKind::Note;
  mobileNote.color = 4;
  mobileNote.page = 8;
  mobileNote.quote = "LOCAL_SECRET_QUOTE";
  mobileNote.note = "移动端新增笔记";
  std::string mobileNoteId = store.addAnnotation(mobileNote, 3000);

  Annotation mobileBm;
  mobileBm.bookKey = pdfKey;
  mobileBm.kind = AnnotationKind::Bookmark;
  mobileBm.page = 9;
  store.addAnnotation(mobileBm, 3001);

  std::set<std::string> redactedLocal{mobileNoteId};
  DataStoreDraft draft2 = captureDataStoreDraft(store, 3005, redactedLocal);
  SyncSnapshot outSnap = buildSnapshotFromDataStoreDraft(draft2, winSnap, kDevB);

  const auto &outPdf = outSnap.books.at(pdfId);
  expect(outPdf.reading.rotation == 2 && std::fabs(outPdf.reading.fraction - 0.3f) < 1e-5f &&
             std::fabs(outPdf.reading.ratio - 1.75f) < 1e-5f && outPdf.reading.zoom == 2,
         "Windows-only reading fields preserved on mobile round-trip");
  expect(outPdf.meta.series == "Windows Series" && outPdf.meta.seriesIndex == 4 &&
             outPdf.meta.tags.size() == 2 && outPdf.meta.metaEdited,
         "Windows-only metadata fields preserved on mobile round-trip");
  expect(outPdf.notes.at("win-note-1").spans.size() == 1 &&
             outPdf.notes.at("win-note-1").prefix == "pre" &&
             outPdf.notes.at("win-note-1").chapter == "Chapter 2",
         "Windows-only note spans/prefix/chapter preserved on mobile round-trip");
  expect(outPdf.notes.at(mobileNoteId).quoteRedacted &&
             outPdf.notes.at(mobileNoteId).quote.empty() &&
             outPdf.notes.at(mobileNoteId).note == "移动端新增笔记",
         "mobile local redacted note strips quote");
  expect(outPdf.reading.fixedMarks.contains(3) && outPdf.reading.fixedMarks.contains(9) &&
             !outPdf.reading.fixedMarks.at(9).deleted,
         "both Windows and new mobile bookmarks exported");

  // Remote-only book MUST NOT have a tombstone generated
  expect(!outSnap.books.contains(epubId), "remote-only book omitted from local outgoing snapshot");
  SyncSnapshot merged = winSnap;
  std::vector<SyncConflict> conflicts;
  mergeSyncSnapshot(merged, outSnap, winSnap, conflicts, true, 3010);
  expect(merged.books.at(epubId).notes.contains("remote-only-note") &&
             !merged.books.at(epubId).notes.at("remote-only-note").deleted,
         "remote-only note survives mobile round-trip without false tombstone");

  // Delete mobile bookmark -> tombstone emitted
  for (const auto &a : store.annotationsFor(pdfKey)) {
    if (a.kind == AnnotationKind::Bookmark && a.page == 3) {
      store.removeAnnotation(a.id);
    }
  }
  DataStoreDraft draft3 = captureDataStoreDraft(store, 4000, redactedLocal);
  SyncSnapshot outSnap3 = buildSnapshotFromDataStoreDraft(draft3, merged, kDevB);
  expect(outSnap3.books.at(pdfId).reading.fixedMarks.at(3).deleted,
         "removed bookmark emits deletion tombstone");

  // Concurrent local edit guard during applySnapshotToDataStore
  DataStoreDraft concurrentDraft = captureDataStoreDraft(store, 5000);
  store.updateBookMeta(pdfKey, "Concurrent Local Title", "Local");
  store.updateAnnotation("win-note-1", 1, "concurrent local note edit", 5005);
  SyncSnapshot remoteNewer = merged;
  remoteNewer.books[pdfId].meta.title = "Remote Should Not Clobber";
  remoteNewer.books[pdfId].meta.updatedAt = 9000;
  remoteNewer.books[pdfId].notes["win-note-1"].note = "remote should not overwrite";
  remoteNewer.books[pdfId].notes["win-note-1"].updatedAt = 9000;
  auto guardRep = applySnapshotToDataStore(store, remoteNewer, concurrentDraft, true, 5010);
  expect(guardRep.keptConcurrent >= 2 &&
             store.findBook(pdfKey)->title == "Concurrent Local Title" &&
             store.findAnnotation("win-note-1")->note == "concurrent local note edit",
         "concurrent local edits protected during applySnapshotToDataStore");

  // History opt-out: do not emit reading/bookmarks or apply incoming progress
  ReaderSettings st = store.settings();
  st.saveHistory = false;
  store.setSettings(st);
  DataStoreDraft noHistDraft = captureDataStoreDraft(store, 6000);
  SyncSnapshot noHistOut = buildSnapshotFromDataStoreDraft(noHistDraft, merged, kDevB);
  expect(!noHistOut.books.at(pdfId).reading.valid,
         "saveHistory=false omits reading and bookmarks from outgoing snapshot");
  std::string noHistJson = serializeSyncSnapshot(noHistOut, false);
  expect(noHistJson.find("\"reading\"") == std::string::npos, "no reading JSON emitted when history disabled");
  remoteNewer.books[pdfId].reading.page = 19;
  applySnapshotToDataStore(store, remoteNewer, noHistDraft, false, 6010);
  expect(store.findBook(pdfKey)->page == 5, "saveHistory=false ignores incoming reading progress");
}

void testTwoProfileDataStoreRoundTrip() {
  TempDir temp("two-prof-ds");
  fs::path share = temp.path / "shared";
  fs::path dataA = temp.path / "data-a";
  fs::path syncA = temp.path / "sync-a";
  fs::path dataB = temp.path / "data-b";
  fs::path syncB = temp.path / "sync-b";
  fs::create_directories(share);
  fs::create_directories(dataA);
  fs::create_directories(syncA);
  fs::create_directories(dataB);
  fs::create_directories(syncB);

  const std::string pdfKey = "pdf:" + kShaPdf;
  const std::string epubKey = "epub:" + kShaEpub;

  // Profile A creates rich fixed PDF + flow EPUB state, persists to disk, reloads, and syncs.
  {
    DataStore dsA(dataA);
    dsA.load();
    dsA.upsertBook(kShaPdf, "Original PDF", "Auth A", "pdf", 4096, 1, 1000);
    dsA.updateBookDetails(pdfKey, "Edited PDF", "Author A", "Series X", 2,
                          {"sci-fi", "sync"}, true, 2000);
    dsA.setFavorite(pdfKey, true, 2000);
    dsA.updateProgress(pdfKey, 7, 40, 200, false, 2100);
    dsA.updateFixedViewState(pdfKey, 3, 0.25f, 1.875f, 0.75f, 2, 2200);

    dsA.upsertBook(kShaEpub, "Flow EPUB", "Author E", "epub", 8192, 2, 1000);
    dsA.updateFlowProgress(epubKey, 3, 1536, 9, 420, false, 2300);

    Annotation fbm;
    fbm.id = "bm-flow-3-1536";
    fbm.bookKey = epubKey;
    fbm.kind = AnnotationKind::Bookmark;
    fbm.isFlow = true;
    fbm.part = 3;
    fbm.byteStart = 1536;
    fbm.byteEnd = 1536;
    fbm.start = 1536;
    fbm.end = 1536;
    fbm.note = "第三章关键处";
    dsA.addAnnotation(fbm, 2400);

    // Duplicate chapter quotes distinguished by prefix/suffix/byte offsets.
    Annotation dup1;
    dup1.id = "epub-dup-1";
    dup1.bookKey = epubKey;
    dup1.kind = AnnotationKind::Highlight;
    dup1.color = 0;
    dup1.isFlow = true;
    dup1.part = 3;
    dup1.byteStart = 100;
    dup1.byteEnd = 120;
    dup1.start = 100;
    dup1.end = 120;
    dup1.chapter = "第三章";
    dup1.prefix = "第一次出现的";
    dup1.suffix = "在这里结束";
    dup1.quote = "相同引用句";
    dup1.note = "第一处笔记";
    dup1.spans = {{9, 3, 100, 120, 0, 0, {{0.12f, 0.24f, 0.56f, 0.36f}}}};
    dsA.addAnnotation(dup1, 2500);

    Annotation dup2 = dup1;
    dup2.id = "epub-dup-2";
    dup2.color = 2;
    dup2.byteStart = 420;
    dup2.byteEnd = 440;
    dup2.start = 420;
    dup2.end = 440;
    dup2.prefix = "第二次出现的";
    dup2.suffix = "紧接后文";
    dup2.note = "第二处笔记";
    dup2.spans = {{10, 3, 420, 440, 0, 0, {{0.15f, 0.45f, 0.85f, 0.55f}}}};
    dsA.addAnnotation(dup2, 2600);

    Annotation redacted;
    redacted.id = "pdf-redacted";
    redacted.bookKey = pdfKey;
    redacted.kind = AnnotationKind::PageNote;
    redacted.page = 7;
    redacted.endPage = 7;
    redacted.pageLabel = "viii";
    redacted.chapter = "Preface";
    redacted.quote = "PRIVATE_QUOTE_MUST_DROP";
    redacted.prefix = "PRIVATE_PRE";
    redacted.suffix = "PRIVATE_SUF";
    redacted.quoteRedacted = true;
    redacted.note = "User commentary";
    dsA.addAnnotation(redacted, 2700);
    expect(dsA.save(), "dsA saved");

    PortableSyncStore psA(syncA);
    psA.load();
    psA.config.enabled = true;
    psA.config.backend = SyncBackend::Folder;
    psA.config.folderPath = reinterpret_cast<const char *>(share.u8string().c_str());
    DataStoreDraft dA = captureDataStoreDraft(dsA, 3000);
    SyncSnapshot snapA = buildSnapshotFromDataStoreDraft(dA, psA.baseline, psA.config.deviceId);
    auto rA = psA.runFolderSync(psA.config, snapA, true, 3001);
    expect(rA.report.ok, "A push ok: " + rA.report.error);
    psA.baseline = rA.merged;
    psA.seq = rA.nextSeq;
    expect(psA.saveConfig() && psA.saveState(), "psA persisted");
  }

  // Profile B imports both books fresh, syncs, persists/reloads, verifies ALL fields applied!
  {
    DataStore dsB(dataB);
    dsB.load();
    dsB.upsertBook(kShaPdf, "Fresh PDF", "", "pdf", 4096, 11, 3100);
    dsB.upsertBook(kShaEpub, "Fresh EPUB", "", "epub", 8192, 12, 3100);
    dsB.save();

    PortableSyncStore psB(syncB);
    psB.load();
    psB.config.enabled = true;
    psB.config.backend = SyncBackend::Folder;
    psB.config.folderPath = reinterpret_cast<const char *>(share.u8string().c_str());
    DataStoreDraft dB = captureDataStoreDraft(dsB, 3200);
    SyncSnapshot snapB = buildSnapshotFromDataStoreDraft(dB, psB.baseline, psB.config.deviceId);
    auto rB = psB.runFolderSync(psB.config, snapB, true, 3201);
    expect(rB.report.ok, "B pull ok: " + rB.report.error);
    applySnapshotToDataStore(dsB, rB.merged, dB, true, 3202);
    expect(dsB.save(), "dsB saved");
    psB.baseline = rB.merged;
    psB.seq = rB.nextSeq;
    expect(psB.saveConfig() && psB.saveState(), "psB persisted");
  }

  // Reload Profile B from disk, verify applied fields, modify both directions, and push back.
  {
    DataStore dsB(dataB);
    expect(dsB.load(), "dsB reloaded");
    const Book *bPdf = dsB.findBook(pdfKey);
    expect(bPdf->title == "Edited PDF" && bPdf->series == "Series X" && bPdf->seriesIndex == 2 &&
               bPdf->tags.size() == 2 && bPdf->metaEdited && bPdf->favorite &&
               bPdf->page == 7 && bPdf->totalPages == 40 && bPdf->rotation == 3 &&
               std::fabs(bPdf->fraction - 0.25f) < 1e-5f &&
               std::fabs(bPdf->ratio - 1.875f) < 1e-5f &&
               std::fabs(bPdf->pan - 0.75f) < 1e-5f && bPdf->zoomMode == 2,
           "Profile B DataStore actually applied & persisted PDF meta + fixed view fields");

    const Book *bEpub = dsB.findBook(epubKey);
    expect(bEpub->isFlow && bEpub->flowPart == 3 && bEpub->flowOffset == 1536,
           "Profile B DataStore actually applied & persisted EPUB flowPart/flowOffset");

    const Annotation *bDup1 = dsB.findAnnotation("epub-dup-1");
    const Annotation *bDup2 = dsB.findAnnotation("epub-dup-2");
    expect(bDup1 != nullptr && bDup2 != nullptr &&
               bDup1->prefix == "第一次出现的" && bDup2->prefix == "第二次出现的" &&
               bDup1->byteStart == 100 && bDup2->byteStart == 420 &&
               bDup1->spans.size() == 1 && bDup2->spans.size() == 1,
           "Profile B preserved duplicate chapter quote anchors and spans");

    const Annotation *bRed = dsB.findAnnotation("pdf-redacted");
    expect(bRed != nullptr && bRed->quoteRedacted && bRed->quote.empty() &&
               bRed->prefix.empty() && bRed->suffix.empty() &&
               bRed->pageLabel == "viii" && bRed->chapter == "Preface",
           "Profile B applied sticky quoteRedacted plus pageLabel/chapter");

    bool sawFlowBm = false;
    for (const auto &a : dsB.annotationsFor(epubKey)) {
      if (a.kind == AnnotationKind::Bookmark && a.isFlow && a.part == 3 &&
          a.byteStart == 1536 && a.note == "第三章关键处") {
        sawFlowBm = true;
        dsB.removeAnnotation(a.id); // delete flow bookmark on B to test tombstone roundtrip
      }
    }
    expect(sawFlowBm, "Profile B applied flow bookmark with label");

    // B updates flow progress, adds a new flow bookmark, edits series/tags, and pushes back.
    dsB.updateFlowProgress(epubKey, 5, 2048, 15, 500, false, 4000);
    Annotation bBm2;
    bBm2.id = "bm-flow-5-2048";
    bBm2.bookKey = epubKey;
    bBm2.kind = AnnotationKind::Bookmark;
    bBm2.isFlow = true;
    bBm2.part = 5;
    bBm2.byteStart = 2048;
    bBm2.byteEnd = 2048;
    bBm2.start = 2048;
    bBm2.end = 2048;
    bBm2.note = "第五章书签";
    dsB.addAnnotation(bBm2, 4100);
    dsB.updateBookDetails(pdfKey, "Edited PDF", "Author A", "Series X Revised", 4,
                          {"sci-fi", "mobile"}, true, 4200);
    dsB.save();

    PortableSyncStore psB(syncB);
    psB.load();
    DataStoreDraft dB2 = captureDataStoreDraft(dsB, 4300);
    SyncSnapshot snapB2 = buildSnapshotFromDataStoreDraft(dB2, psB.baseline, psB.config.deviceId);
    auto rB2 = psB.runFolderSync(psB.config, snapB2, true, 4301);
    expect(rB2.report.ok, "B push updates back ok");
    psB.baseline = rB2.merged;
    psB.seq = rB2.nextSeq;
    psB.saveState();
  }

  // Reload Profile A, pull B's updates, verify both directions applied!
  {
    DataStore dsA(dataA);
    expect(dsA.load(), "dsA reloaded");
    PortableSyncStore psA(syncA);
    expect(psA.load(), "psA reloaded");
    DataStoreDraft dA2 = captureDataStoreDraft(dsA, 5000);
    SyncSnapshot snapA2 = buildSnapshotFromDataStoreDraft(dA2, psA.baseline, psA.config.deviceId);
    auto rA2 = psA.runFolderSync(psA.config, snapA2, true, 5001);
    expect(rA2.report.ok, "A pull B updates ok");
    applySnapshotToDataStore(dsA, rA2.merged, dA2, true, 5002);
    dsA.save();

    const Book *aPdf = dsA.findBook(pdfKey);
    expect(aPdf->series == "Series X Revised" && aPdf->seriesIndex == 4 &&
               aPdf->tags.size() == 2 && aPdf->tags[1] == "mobile" &&
               aPdf->rotation == 3 && std::fabs(aPdf->ratio - 1.875f) < 1e-5f,
           "Profile A applied B's updated series/tags while preserving fixed view state");
    const Book *aEpub = dsA.findBook(epubKey);
    expect(aEpub->isFlow && aEpub->flowPart == 5 && aEpub->flowOffset == 2048,
           "Profile A applied B's updated flowPart/flowOffset");

    bool hasOldBm = false, hasNewBm = false;
    for (const auto &a : dsA.annotationsFor(epubKey)) {
      if (a.kind == AnnotationKind::Bookmark && a.isFlow) {
        if (a.part == 3 && a.byteStart == 1536) hasOldBm = true;
        if (a.part == 5 && a.byteStart == 2048 && a.note == "第五章书签") hasNewBm = true;
      }
    }
    expect(!hasOldBm && hasNewBm,
           "Profile A applied flow bookmark deletion tombstone and added new bookmark");

    // History disabled must ignore incoming flow progress and bookmarks.
    ReaderSettings st = dsA.settings();
    st.saveHistory = false;
    dsA.setSettings(st);
    DataStoreDraft noHistDraft = captureDataStoreDraft(dsA, 6000);
    SyncSnapshot remoteNewer = rA2.merged;
    const std::string epubId = formatBookId(kShaEpub);
    remoteNewer.books[epubId].reading.flowPart = 9;
    remoteNewer.books[epubId].reading.flowOffset = 9999;
    remoteNewer.books[epubId].reading.flowMarks["9:9999"] = {9, 9999, "ignored", false, 6000, kDevB};
    applySnapshotToDataStore(dsA, remoteNewer, noHistDraft, false, 6010);
    expect(dsA.findBook(epubKey)->flowPart == 5 && dsA.findBook(epubKey)->flowOffset == 2048,
           "saveHistory=false prevents applying incoming flow progress");
  }

  // True local edit timestamps: earlier edit synced later must NOT beat newer remote edit.
  {
    DataStore dsEarly(temp.path / "early");
    dsEarly.upsertBook(kShaPdf, "Early Edit", "", "pdf", 1024, 1, 1000);
    dsEarly.updateBookDetails(pdfKey, "Early Title", "A", "S", 1, {"t"}, true, 1500);
    DataStoreDraft dEarly = captureDataStoreDraft(dsEarly, 9000); // synced MUCH later at 9000
    SyncSnapshot sEarly = buildSnapshotFromDataStoreDraft(dEarly, {}, kDevA);
    expect(sEarly.books.at(formatBookId(kShaPdf)).meta.updatedAt == 1500,
           "true local metaUpdatedAt (1500) emitted instead of sync capture time (9000)");
  }
}

void testPortableJsonNumbersAndLocale() {
  struct CommaNumpunct : std::numpunct<char> {
    char do_decimal_point() const override { return ','; }
    char do_thousands_sep() const override { return '.'; }
    std::string do_grouping() const override { return "\3"; }
  };
  struct GlobalLocaleGuard {
    std::locale prev;
    explicit GlobalLocaleGuard(const std::locale &next) : prev(std::locale::global(next)) {}
    ~GlobalLocaleGuard() { std::locale::global(prev); }
  };

  // Switch global C++ locale to comma decimal + dot thousands grouping.
  GlobalLocaleGuard guard(std::locale(std::locale::classic(), new CommaNumpunct()));

  json::Value v;
  std::string err;

  // Exact uint64 integers (including UINT64_MAX) and large integer overflow fallback.
  expect(json::parse("18446744073709551615", 64, v, &err), "parse UINT64_MAX");
  uint64_t u = 0;
  expect(v.isInteger && v.toUInt64(u) && u == 18446744073709551615ULL, "exact UINT64_MAX value");
  expect(json::parse("0", 64, v, &err) && v.isInteger && v.u64 == 0, "parse 0");
  expect(json::parse("-0", 64, v, &err) && v.isInteger && v.u64 == 0, "parse -0");
  expect(json::parse("0e999999", 64, v, &err) && v.toFiniteDouble(v.number) && v.number == 0.0,
         "parse 0e999999 as 0");
  expect(json::parse("1e-500", 64, v, &err) && v.number == 0.0, "parse extreme underflow as 0");
  expect(json::parse("18446744073709551616", 64, v, &err) && !v.isInteger && std::isfinite(v.number),
         "uint64 overflow falls back to finite double");

  // Fractional, negative, exponent, and extreme IEEE-754 boundary cases under comma locale.
  struct Case { const char *text; double expected; double relTol; };
  const Case cases[] = {
      {"0.375", 0.375, 0.0},
      {"-0.625", -0.625, 0.0},
      {"1.25", 1.25, 0.0},
      {"12345.6789", 12345.6789, 1e-12},
      {"-42.5e-2", -0.425, 1e-12},
      {"1.5E+3", 1500.0, 0.0},
      {"0.00012345", 0.00012345, 1e-12},
      {"1.2345678901234567890123", 1.2345678901234567, 1e-15},
      {"123000000000000000000000", 1.23e23, 1e-15},
      {"1.7976931348623157e308", 1.7976931348623157e308, 1e-14},
      {"2.2250738585072014e-308", 2.2250738585072014e-308, 1e-14},
      {"5e-324", 5e-324, 0.5},
  };
  for (const auto &c : cases) {
    expect(json::parse(c.text, 128, v, &err), std::string("parse valid number ") + c.text + ": " + err);
    double got = 0.0;
    expect(v.toFiniteDouble(got), std::string("finite double ") + c.text);
    double tol = c.relTol == 0.0 ? 0.0 : std::fabs(c.expected) * c.relTol;
    expect(std::fabs(got - c.expected) <= tol, std::string("accurate value for ") + c.text);
  }

  // Malformed and overflowing tokens MUST be rejected strictly.
  const char *bad[] = {
      "+1", ".5", "1.", "01", "-01", "1e", "1e+", "1e-", "1.2.3",
      "0,5", "1,25", "NaN", "Infinity", "-Infinity", "1e309", "-1e309", "1e999999999999",
  };
  for (const char *b : bad) {
    expect(!json::parse(b, 64, v, &err), std::string("reject malformed/overflow number ") + b);
  }

  // Formatting MUST ignore comma locale and round-trip cleanly.
  expect(json::formatDouble(0.0) == "0", "format 0");
  expect(json::formatDouble(-0.0) == "0", "format -0");
  expect(json::formatDouble(std::numeric_limits<double>::quiet_NaN()) == "0", "format NaN");
  expect(json::formatDouble(std::numeric_limits<double>::infinity()) == "0", "format Inf");
  expect(json::formatDouble(0.375) == "0.375", "format 0.375");
  expect(json::formatDouble(-1.25) == "-1.25", "format -1.25");
  expect(json::formatDouble(10.25) == "10.25", "format 10.25");
  expect(json::formatDouble(1.0) == "1", "format 1");
  expect(json::formatDouble(123456789.0) == "123456789", "format 123456789");
  expect(json::formatDouble(0.0001) == "0.0001", "format 0.0001");
  expect(json::formatDouble(0.00001) == "1e-05", "format 1e-05");
  expect(json::formatDouble(1.5e20) == "1.5e+20", "format 1.5e+20");

  const double roundTripVals[] = {
      0.0, -0.5, 0.375, 1.0, 1.25, 1.75, 10.25, 12345.5,
      -0.000125, 1.5e-8, 2.5e12, 5e-324, 1.7976931e308,
  };
  for (double d : roundTripVals) {
    std::string s = json::formatDouble(d);
    expect(s.find(',') == std::string::npos, "formatDouble contains no locale comma: " + s);
    expect(json::parse(s, 64, v, &err), "re-parse formatted double: " + s);
    double got = 0.0;
    expect(v.toFiniteDouble(got), "finite after round-trip: " + s);
    double tol = std::fabs(d) * 1e-7;
    if (d == 5e-324) tol = 5e-324;
    expect(std::fabs(got - d) <= tol, "round-trip matches: " + s);
  }

  // Full snapshot serialization under comma locale must contain no grouped integers or commas in floats.
  SyncSnapshot snap;
  snap.schema = kSyncSchemaVersion;
  snap.deviceId = kDevA;
  snap.updatedAt = 123456789ULL;
  snap.seq = 12345ULL;
  auto &b = snap.books[formatBookId(kShaPdf)];
  b.bookId = formatBookId(kShaPdf);
  b.reading = {true, false, 1234, 5678, 2, 0.375f, 1.75f, 0.625f, 2, -1, 0, 123456789ULL, kDevA, {}, {}};
  std::string wire = serializeSyncSnapshot(snap, true);
  expect(wire.find("\"seq\":12345,") != std::string::npos, "snapshot seq has no locale grouping");
  expect(wire.find("\"fraction\":0.375,") != std::string::npos, "snapshot fraction uses dot decimal");
  SyncSnapshot parsed;
  expect(parseSyncSnapshot(wire, parsed, err), "snapshot parses under comma locale: " + err);
  expect(parsed.seq == 12345ULL &&
             parsed.books.at(formatBookId(kShaPdf)).reading.page == 1234 &&
             std::fabs(parsed.books.at(formatBookId(kShaPdf)).reading.fraction - 0.375f) < 1e-6f,
         "snapshot round-trips exactly under comma locale");
}

void testExternalWindowsFixture(const fs::path &fixturePath) {
  std::string raw = readFileBytes(fixturePath);
  SyncSnapshot snap;
  std::string err;
  expect(parseSyncSnapshot(raw, snap, err), "parse actual Windows QA snapshot: " + err);
  std::string reencoded = serializeSyncSnapshot(snap, true);
  SyncSnapshot snap2;
  expect(parseSyncSnapshot(reencoded, snap2, err), "re-parse serialized Windows QA snapshot: " + err);
  expect(snap2.deviceId == snap.deviceId && snap2.books.size() == snap.books.size(),
         "actual Windows QA snapshot round-trips cleanly");
  std::cout << "Verified external Windows fixture: " << fixturePath.filename().string()
            << " (" << snap.books.size() << " books, " << snap.conflicts.size() << " conflicts)\n";
}

} // namespace

int main(int argc, char **argv) {
  try {
    testValidationAndUrls();
    testJsonAndMalformedSnapshots();
    testFolderSyncAndConflictsAndAdversarial();
    testDavXmlAndMockTransport();
    testClients2DataStoreAdapter();
    testTwoProfileDataStoreRoundTrip();
    testPortableJsonNumbersAndLocale();
    for (int i = 1; i + 1 < argc; ++i) {
      if (std::string(argv[i]) == "--win-fixture") {
        testExternalWindowsFixture(argv[i + 1]);
        ++i;
      }
    }
  } catch (const std::exception &ex) {
    std::cerr << ex.what() << "\n";
    return 1;
  }
  std::cout << "exreader2 portable-sync2 tests passed (" << gChecks << " checks)\n";
  return 0;
}
