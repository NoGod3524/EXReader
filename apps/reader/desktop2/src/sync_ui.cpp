// SPDX-License-Identifier: MIT
#include "app.h"
#include <shobjidl.h>
#include <cmath>

namespace desk {
namespace {
constexpr Color white = 0xffffff;

wstring syncModeLabel(SyncBackend b) {
    switch (b) {
    case SyncBackend::Folder: return L"本地 / NAS 文件夹";
    case SyncBackend::WebDAV: return L"WebDAV (HTTPS)";
    default: return L"未配置";
    }
}

wstring shortDevId(const string &id) {
    if (id.size() <= 8) return fromUTF8(id.c_str());
    return fromUTF8(id.substr(0, 8).c_str());
}

Annotation syncNoteToAnnotation(const SyncNote &n, const fs::path &localPath, const wstring &docTitle, u64 docSize) {
    Annotation a;
    a.id = fromUTF8(n.id.c_str());
    a.revision = n.revision;
    a.createdAt = n.createdAt;
    a.updatedAt = n.updatedAt;
    a.bookKey = AnnotationStore::bookKeyFor(localPath);
    a.fileName = localPath.filename().wstring();
    a.docTitle = docTitle.empty() ? shortTitle(localPath) : docTitle;
    a.docSize = docSize;
    a.kind = n.kind;
    a.color = n.color;
    a.isFlow = n.isFlow;
    a.quoteRedacted = n.quoteRedacted;
    a.page = n.page;
    a.endPage = n.endPage;
    a.pageLabel = n.pageLabel;
    a.chapter = n.chapter;
    a.part = n.part;
    a.byteStart = n.byteStart;
    a.byteEnd = n.byteEnd;
    a.charStart = n.charStart;
    a.charEnd = n.charEnd;
    a.spans = n.spans;
    if (!n.quoteRedacted) {
        a.quote = n.quote;
        a.prefix = n.prefix;
        a.suffix = n.suffix;
    }
    a.note = n.note;
    return a;
}

bool sameDraftMeta(const LibraryItem &it, const SyncDraftLibraryItem &d) {
    return it.title == d.title && it.author == d.author && it.series == d.series &&
           it.seriesIndex == d.seriesIndex && it.tags == d.tags &&
           it.favorite == d.favorite && it.metaEdited == d.metaEdited;
}

bool sameDraftNote(const Annotation &cur, const Annotation &d) {
    return cur.note == d.note && cur.color == d.color &&
           cur.revision == d.revision && cur.updatedAt == d.updatedAt &&
           cur.quoteRedacted == d.quoteRedacted;
}

} // namespace

void App::clearSyncSessionSecret() {
    syncWipeString(syncSessionPass);
    syncWipeString(syncSessionUser);
    syncWipeString(syncSessionEndpoint);
}

void App::openSyncDialog() {
    sync.ensureIdentity();
    if (syncDraftBackend == SyncBackend::None) {
        syncDraftBackend = (sync.config.backend == SyncBackend::WebDAV)
            ? SyncBackend::WebDAV : SyncBackend::Folder;
    }
    syncDraftEnabled = sync.config.enabled;
    syncRevealPass = false;
    setEntry(Edit::SyncPath, sync.config.folderPath);
    setEntry(Edit::SyncUrl, sync.config.webdavUrl);
    setEntry(Edit::SyncUser, sync.config.username);
    setEntry(Edit::SyncPass, L""); // Never populate plaintext password back into UI.
    if (hwnd) SendMessageW(edits[int(Edit::SyncPass)], EM_SETPASSWORDCHAR, 0x25cf, 0);
    setPopup(Popup::Sync);
}

void App::browseSyncFolder() {
    if (testing || !hwnd) {
        if (!testSyncFolderChoice.empty()) {
            setEntry(Edit::SyncPath, testSyncFolderChoice.wstring());
            testSyncFolderChoice.clear();
            redraw();
        }
        return;
    }
    ComPtr<IFileOpenDialog> dialog;
    if (FAILED(CoCreateInstance(CLSID_FileOpenDialog, nullptr, CLSCTX_INPROC_SERVER,
                                IID_PPV_ARGS(dialog.GetAddressOf())))) {
        notice(L"无法打开文件夹选择器，请手动输入路径。");
        return;
    }
    FILEOPENDIALOGOPTIONS opts{};
    dialog->GetOptions(&opts);
    dialog->SetOptions(opts | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST | FOS_DONTADDTORECENT);
    dialog->SetTitle(L"选择本地或 NAS 同步文件夹");
    if (FAILED(dialog->Show(hwnd))) return;
    ComPtr<IShellItem> item;
    if (FAILED(dialog->GetResult(item.GetAddressOf()))) return;
    PWSTR path = nullptr;
    if (SUCCEEDED(item->GetDisplayName(SIGDN_FILESYSPATH, &path))) {
        setEntry(Edit::SyncPath, wstring(path));
        CoTaskMemFree(path);
    }
    redraw();
}

bool App::gatherSyncCredentials(const string &normalizedUrl, const string &username,
                                string &passOut, bool persistOnEnter, bool &usedMemoryOnly,
                                wstring &errOut) {
    syncWipeString(passOut);
    usedMemoryOnly = false;
    errOut.clear();
    if (syncDraftBackend != SyncBackend::WebDAV) return true;

    wstring pW = getEntry(Edit::SyncPass);
    if (!pW.empty()) {
        passOut = utf8(pW);
        syncWipeWString(pW);
        if (persistOnEnter) {
            sync.ensureIdentity();
            DWORD credErr = 0;
            CredStatus st = syncCredPutBound(sync.config.accountId, normalizedUrl, username, passOut, &credErr);
            if (st == CredStatus::Ok) {
                sync.config.hasStoredCredential = true;
                clearSyncSessionSecret();
                setEntry(Edit::SyncPass, L"");
            } else if (st == CredStatus::Unavailable) {
                // Keep password strictly in memory for this session only; NEVER write plaintext to disk.
                sync.config.hasStoredCredential = false;
                syncSessionEndpoint = normalizedUrl;
                syncSessionUser = username;
                syncSessionPass = passOut;
                usedMemoryOnly = true;
                setEntry(Edit::SyncPass, L"");
            } else {
                syncWipeString(passOut);
                errOut = L"无法保存凭据至 Windows 凭据管理器（错误码 " + to_wstring(credErr) + L"），未写入明文密码。";
                return false;
            }
        }
        return true;
    }

    // No password typed: check in-memory session secret bound to this EXACT (url, user).
    if (!syncSessionPass.empty()) {
        if (syncSessionEndpoint == normalizedUrl && syncSessionUser == username) {
            passOut = syncSessionPass;
            usedMemoryOnly = true;
            return true;
        }
        errOut = L"服务器地址或用户名已变更，请重新输入密码；出于安全原因不会复用原有凭据。";
        return false;
    }

    // Check Windows Credential Manager ONLY when target (normalizedUrl, username) matches.
    if (sync.config.hasStoredCredential) {
        string storedNorm;
        wstring ignore;
        bool savedUrlMatches = !sync.config.webdavUrl.empty() &&
                               validateWebDavUrl(sync.config.webdavUrl, syncAllowLoopbackHttp, storedNorm, ignore) &&
                               storedNorm == normalizedUrl &&
                               utf8(trimSpace(sync.config.username)) == username;
        if (!savedUrlMatches) {
            errOut = L"服务器地址、端口、目录或用户名已变更，请重新输入密码；出于安全原因不会复用原有凭据。";
            return false;
        }
        DWORD credErr = 0;
        CredStatus st = syncCredGetBound(sync.config.accountId, normalizedUrl, username, passOut, &credErr);
        if (st == CredStatus::Ok) return true;
        if (st == CredStatus::Mismatch) {
            errOut = L"已保存的凭据与当前服务器地址或用户名不匹配，请重新输入密码。";
            return false;
        }
        if (st == CredStatus::NotFound) {
            sync.config.hasStoredCredential = false;
            errOut = L"Windows 凭据管理器中未找到已保存的密码，请重新输入。";
            return false;
        }
        if (st == CredStatus::Unavailable) {
            errOut = L"Windows 凭据管理器当前不可用，请重新输入密码以在本次会话内存中使用。";
            return false;
        }
        errOut = L"读取 Windows 凭据管理器失败（错误码 " + to_wstring(credErr) + L"），请重新输入密码。";
        return false;
    }

    return true; // Anonymous WebDAV allowed only if server accepts it.
}

std::shared_ptr<SyncLocalDraft> App::captureSyncLocalDraft() const {
    auto d = std::make_shared<SyncLocalDraft>();
    d->includeHistory = settings.remember;
    d->deviceId = sync.config.deviceId;
    d->capturedAt = nowEpochMs();
    d->seq = sync.seq;
    d->idCacheSnapshot = sync.idCache;

    d->libraryItems.reserve(library.items.size());
    for (const auto &it : library.items) {
        d->libraryItems.push_back({it.id, it.path, it.title, it.author, it.series,
                                   it.seriesIndex, it.tags, it.favorite, it.metaEdited,
                                   it.addedAt, it.lastOpened});
    }
    if (settings.remember) {
        d->fixedRecords.reserve(settings.items.size());
        for (const auto &r : settings.items) {
            d->fixedRecords.push_back({r.path, r.page, r.pages, r.rotation,
                                       r.fraction, r.ratio, r.pan, int(r.zoom), r.marks});
        }
        for (const auto &[fkey, st] : settings.flowStates) {
            if (!st.pos.valid() && st.marks.empty()) continue;
            fs::path matched;
            if (doc && settings.flowKey(doc->path) == fkey) matched = doc->path;
            if (matched.empty()) {
                for (const auto &r : settings.items)
                    if (settings.flowKey(r.path) == fkey) { matched = r.path; break; }
            }
            if (matched.empty()) {
                for (const auto &it : library.items)
                    if (settings.flowKey(it.path) == fkey) { matched = it.path; break; }
            }
            if (matched.empty()) continue;
            d->flowStates.push_back({fkey, matched, st.pos, st.marks});
        }
    }
    d->notes.reserve(notes.all().size());
    for (const auto &a : notes.all()) {
        d->notes.push_back({a});
    }
    return d;
}

void App::applySyncResult(const SyncResult &res) {
    // Always merge newly computed SHA-256 cache entries (local-only, never uploaded).
    if (!res.idCacheUpdates.empty()) {
        for (const auto &[k, v] : res.idCacheUpdates) sync.idCache[k] = v;
        sync.saveIdCache();
    }

    if (res.report.isTest) {
        if (res.report.ok) {
            sync.lastError.clear();
            syncStatusText = res.report.summary;
            notice(L"连接测试成功。", 2200);
        } else {
            sync.lastError = res.report.error;
            syncStatusText = res.report.error;
            notice(res.report.error, 3500);
        }
        redraw();
        return;
    }

    if (!res.report.ok) {
        sync.lastError = res.report.error;
        syncStatusText = res.report.error;
        notice(res.report.error, 3800);
        redraw();
        return;
    }

    sync.baseline = res.merged;
    sync.conflicts = res.newConflicts;
    sync.seq = res.nextSeq;
    sync.lastSyncAt = res.report.completedAt;
    sync.lastSummary = res.report.summary;
    sync.lastError.clear();
    syncStatusText = res.report.summary;

    // Build fast lookup maps of pre-sync draft state to protect concurrent local edits.
    std::map<u64, const SyncDraftLibraryItem *> draftLibById;
    std::map<wstring, const SyncDraftFixedRecord *> draftFixedByPath;
    std::map<wstring, const SyncDraftFlowState *> draftFlowByKey;
    std::map<wstring, const Annotation *> draftNotesById;
    if (res.draft) {
        for (const auto &it : res.draft->libraryItems) draftLibById[it.id] = &it;
        for (const auto &r : res.draft->fixedRecords) draftFixedByPath[pathKey(r.path.wstring())] = &r;
        for (const auto &st : res.draft->flowStates) draftFlowByKey[st.flowKey] = &st;
        for (const auto &dn : res.draft->notes) draftNotesById[dn.ann.id] = &dn.ann;
    }

    bool dirtySettings = false, dirtyLib = false, dirtyNotes = false;
    int keptConcurrent = 0;
    wstring activeBookKey = doc ? pathKey(doc->path.wstring()) : wstring{};

    for (const auto &[bid, localPath] : res.bookIdToLocalPath) {
        auto bit = res.merged.books.find(bid);
        if (bit == res.merged.books.end()) continue;
        const auto &bstate = bit->second;
        wstring lpKey = pathKey(localPath.wstring());
        bool isCurrentDoc = doc && (lpKey == activeBookKey);

        // 1. Reading location & bookmarks (ONLY when history is enabled & not concurrently edited).
        if (settings.remember && res.includeHistory && bstate.reading.valid) {
            const auto &sr = bstate.reading;
            if (sr.isFlow) {
                wstring fk = settings.flowKey(localPath);
                auto &fst = settings.flowStates[fk];
                bool flowPosChangedLocally = false;
                if (auto dit = draftFlowByKey.find(fk); dit != draftFlowByKey.end()) {
                    flowPosChangedLocally = (fst.pos != dit->second->pos);
                }
                if (!flowPosChangedLocally && sr.flowPart >= 0 &&
                    (fst.pos.part != sr.flowPart || fst.pos.offset != sr.flowOffset)) {
                    fst.pos = {sr.flowPart, sr.flowOffset};
                    dirtySettings = true;
                } else if (flowPosChangedLocally) {
                    ++keptConcurrent;
                }
                bool marksChangedLocally = false;
                if (auto dit = draftFlowByKey.find(fk); dit != draftFlowByKey.end()) {
                    if (fst.marks.size() != dit->second->marks.size()) marksChangedLocally = true;
                    else {
                        for (size_t i = 0; i < fst.marks.size(); ++i) {
                            if (fst.marks[i].pos != dit->second->marks[i].pos ||
                                fst.marks[i].label != dit->second->marks[i].label) {
                                marksChangedLocally = true;
                                break;
                            }
                        }
                    }
                }
                if (!marksChangedLocally) {
                    vector<FlowBookmark> mergedMarks;
                    for (const auto &[k, fm] : sr.flowMarks) {
                        if (!fm.deleted && fm.part >= 0) mergedMarks.push_back({{fm.part, fm.offset}, 0, fm.label});
                    }
                    bool diff = mergedMarks.size() != fst.marks.size();
                    if (!diff) {
                        for (size_t i = 0; i < mergedMarks.size(); ++i) {
                            if (mergedMarks[i].pos != fst.marks[i].pos || mergedMarks[i].label != fst.marks[i].label) {
                                diff = true;
                                break;
                            }
                        }
                    }
                    if (diff) {
                        fst.marks = mergedMarks;
                        dirtySettings = true;
                        if (isCurrentDoc) { flowMarks = mergedMarks; syncFlowMarksPages(); }
                    }
                } else {
                    ++keptConcurrent;
                }
            } else {
                int idx = settings.index(localPath);
                Record rec;
                if (idx >= 0) rec = settings.items[idx];
                else {
                    rec.path = localPath;
                    std::error_code ec;
                    if (fs::exists(localPath, ec)) rec.size = fs::file_size(localPath, ec);
                }
                bool fixedChangedLocally = false;
                if (auto dit = draftFixedByPath.find(lpKey); dit != draftFixedByPath.end() && idx >= 0) {
                    const auto &dr = *dit->second;
                    if (rec.page != dr.page || rec.rotation != dr.rotation ||
                        int(rec.zoom) != dr.zoom || rec.marks != dr.marks) {
                        fixedChangedLocally = true;
                    }
                }
                if (!fixedChangedLocally) {
                    std::set<int> newMarks;
                    for (const auto &[pg, fm] : sr.fixedMarks) {
                        if (!fm.deleted && pg >= 0) newMarks.insert(pg);
                    }
                    if (rec.page != sr.page || rec.pages != sr.pages || rec.rotation != sr.rotation ||
                        rec.zoom != Zoom(clamp(sr.zoom, 0, 2)) || rec.marks != newMarks || idx < 0) {
                        rec.page = sr.page;
                        if (sr.pages > 0) rec.pages = sr.pages;
                        rec.rotation = clamp(sr.rotation, 0, 3);
                        rec.fraction = clamp(sr.fraction, 0.f, 1.f);
                        rec.ratio = clamp(sr.ratio, 0.1f, 8.f);
                        rec.pan = clamp(sr.pan, 0.f, 1.f);
                        rec.zoom = Zoom(clamp(sr.zoom, 0, 2));
                        rec.marks = std::move(newMarks);
                        settings.update(rec);
                        dirtySettings = true;
                        if (isCurrentDoc) record.marks = rec.marks;
                        if (rec.pages > 0 && library.recordProgress(localPath, rec.page, rec.pages, true))
                            dirtyLib = true;
                    }
                } else {
                    ++keptConcurrent;
                }
            }
        }

        // 2. User-created library metadata (protect concurrent local edits).
        if (bstate.meta.valid) {
            int lidx = library.indexByPath(localPath);
            if (lidx >= 0) {
                auto &it = library.items[lidx];
                bool metaChangedLocally = false;
                if (auto dit = draftLibById.find(it.id); dit != draftLibById.end()) {
                    metaChangedLocally = !sameDraftMeta(it, *dit->second);
                }
                if (!metaChangedLocally) {
                    const auto &m = bstate.meta;
                    wstring tagsText = formatTags(m.tags);
                    if (it.title != m.title || it.author != m.author || it.series != m.series ||
                        it.seriesIndex != m.seriesIndex || it.tags != m.tags || it.favorite != m.favorite) {
                        library.updateMetadata(it.id, m.title.empty() ? it.title : m.title,
                                               m.author, m.series, m.seriesIndex, tagsText, m.favorite);
                        it.metaEdited = m.metaEdited;
                        dirtyLib = true;
                    }
                } else {
                    ++keptConcurrent;
                }
            }
        }

        // 3. Notes (protect concurrent local edits & additions made while sync was in flight).
        int lidx = library.indexByPath(localPath);
        wstring docTitle = lidx >= 0 ? library.items[lidx].title : shortTitle(localPath);
        u64 docSize = lidx >= 0 ? library.items[lidx].size : 0;
        for (const auto &[nid, sn] : bstate.notes) {
            wstring wId = fromUTF8(nid.c_str());
            int existing = notes.indexById(wId);
            auto dit = draftNotesById.find(wId);
            bool existedInDraft = (dit != draftNotesById.end());

            if (sn.deleted) {
                if (existing >= 0) {
                    if (existedInDraft && !sameDraftNote(*notes.find(wId), *dit->second)) {
                        // Local user edited this note during sync — preserve it for next sync.
                        ++keptConcurrent;
                        continue;
                    }
                    notes.remove(wId, false);
                    dirtyNotes = true;
                }
                continue;
            }
            if (existing >= 0) {
                auto *cur = notes.find(wId);
                if (!cur) continue;
                if (existedInDraft && !sameDraftNote(*cur, *dit->second)) {
                    // Concurrent local edit during network transfer — never overwrite it.
                    ++keptConcurrent;
                    continue;
                }
                if (cur->note != sn.note || cur->color != sn.color ||
                    cur->quoteRedacted != sn.quoteRedacted || sn.updatedAt > cur->updatedAt) {
                    cur->note = sn.note;
                    cur->color = sn.color;
                    cur->revision = max(cur->revision, sn.revision);
                    cur->updatedAt = max(cur->updatedAt, sn.updatedAt);
                    if (sn.quoteRedacted || cur->quoteRedacted) {
                        cur->quoteRedacted = true;
                        cur->quote.clear();
                        cur->prefix.clear();
                        cur->suffix.clear();
                    }
                    dirtyNotes = true;
                }
            } else {
                // If note existed when sync started but user deleted it locally during sync, keep deletion.
                if (existedInDraft) {
                    ++keptConcurrent;
                    continue;
                }
                notes.add(syncNoteToAnnotation(sn, localPath, docTitle, docSize));
                dirtyNotes = true;
            }
        }
        if (isCurrentDoc && dirtyNotes) {
            syncNotesPages();
            refreshNotesView();
        }
    }

    if (keptConcurrent > 0) {
        sync.lastSummary += L"（已保留同步期间的 " + to_wstring(keptConcurrent) + L" 项本地并发修改）";
        syncStatusText = sync.lastSummary;
    }

    if (dirtySettings) queueSave();
    if (dirtyLib) { refreshLibraryView(false); queueLibSave(); }
    if (dirtyNotes) { noteSavePending = true; saveNotes(); }
    sync.saveConfig();
    // A stored baseline listing notes that never reached disk would delete them on the next sync.
    if (notes.saveTooLarge()) {
        notice(annotationsTooLargeText, 6000);
    } else {
        sync.saveState();
        notice(sync.lastSummary, 3200);
    }
    redraw();
}

void App::collectSync() {
    if (!syncWorker) return;
    std::deque<SyncProgress> progs;
    std::deque<SyncResult> results;
    syncWorker->take(progs, results);
    if (!progs.empty()) {
        bool updated = false;
        for (const auto &p : progs) {
            if (p.generation != syncActiveGen) continue;
            syncStatusText = p.message;
            updated = true;
        }
        if (updated) redraw();
    }
    for (auto &res : results) {
        if (res.generation != syncActiveGen) continue;
        applySyncResult(res);
    }
}

void App::startSyncAction(bool isTest) {
    if (!syncWorker || syncWorker->isBusy()) return;
    sync.ensureIdentity();

    // Notes missing from the draft are uploaded as deletions, so never sync a blocked store
    // or one holding notes that cannot be saved and would be missing after a restart.
    if (!isTest && (notes.loadBlocked() || notes.isDirty())) {
        noteSavePending = true;
        saveNotes();
        if (notes.loadBlocked() || notes.saveTooLarge()) {
            sync.lastError = L"已暂停同步：" +
                (notes.loadBlocked() ? notes.blockedMessage() : wstring(annotationsTooLargeText));
            syncStatusText = sync.lastError;
            redraw();
            return;
        }
    }

    // Build a candidate config WITHOUT mutating persisted sync.config during a test.
    SyncConfig cfg = sync.config;
    cfg.backend = syncDraftBackend;
    cfg.folderPath = trimSpace(getEntry(Edit::SyncPath));
    cfg.webdavUrl = trimSpace(getEntry(Edit::SyncUrl));
    cfg.username = trimSpace(getEntry(Edit::SyncUser));

    string normUrl;
    wstring err;
    if (cfg.backend == SyncBackend::Folder) {
        if (cfg.folderPath.empty()) {
            sync.lastError = L"请选择或输入本地 / NAS 同步文件夹路径。";
            syncStatusText = sync.lastError;
            redraw();
            return;
        }
    } else if (cfg.backend == SyncBackend::WebDAV) {
        // Always validate & normalize URL BEFORE reading/saving credentials or connecting.
        if (!validateWebDavUrl(cfg.webdavUrl, syncAllowLoopbackHttp, normUrl, err)) {
            sync.lastError = err;
            syncStatusText = err;
            redraw();
            return;
        }
        cfg.webdavUrl = fromUTF8(normUrl.c_str());
    } else {
        sync.lastError = L"请先选择同步方式。";
        syncStatusText = sync.lastError;
        redraw();
        return;
    }

    string userUtf8 = utf8(cfg.username);
    string passUtf8;
    bool usedMemoryOnly = false;
    // Never persist credentials or overwrite sync.config on a connection test!
    if (!gatherSyncCredentials(normUrl, userUtf8, passUtf8, !isTest, usedMemoryOnly, err)) {
        syncWipeString(passUtf8);
        sync.lastError = err;
        syncStatusText = err;
        notice(err, 3400);
        redraw();
        return;
    }

    if (!isTest) {
        cfg.enabled = true;
        sync.config.backend = cfg.backend;
        sync.config.folderPath = cfg.folderPath;
        sync.config.webdavUrl = cfg.webdavUrl;
        sync.config.username = cfg.username;
        sync.config.enabled = true;
        syncDraftEnabled = true;
        sync.saveConfig();
    }

    sync.lastError.clear();
    syncStatusText = isTest ? L"正在测试连接…" : L"正在准备同步…";
    if (usedMemoryOnly) {
        syncStatusText += L"（凭据管理器不可用，仅使用本次会话内存密码）";
    }
    if (isTest) {
        syncActiveGen = syncWorker->startTest(cfg, userUtf8, passUtf8, syncAllowLoopbackHttp);
    } else {
        auto draft = captureSyncLocalDraft();
        syncActiveGen = syncWorker->startSyncDraft(cfg, std::move(draft), sync.baseline, sync.conflicts,
                                                   sync.seq, userUtf8, passUtf8, syncAllowLoopbackHttp);
    }
    syncWipeString(passUtf8);
    redraw();
}

bool App::handleSyncAction(Action act, int arg) {
    switch (act) {
    case Action::SyncOpen:
        openSyncDialog();
        return true;
    case Action::SyncModeSet:
        syncDraftBackend = (arg == 1) ? SyncBackend::WebDAV : SyncBackend::Folder;
        sync.lastError.clear();
        syncStatusText.clear();
        redraw();
        return true;
    case Action::SyncBrowseFolder:
        browseSyncFolder();
        return true;
    case Action::SyncPathInput:
        requestEdit(Edit::SyncPath);
        return true;
    case Action::SyncUrlInput:
        requestEdit(Edit::SyncUrl);
        return true;
    case Action::SyncUserInput:
        requestEdit(Edit::SyncUser);
        return true;
    case Action::SyncPassInput:
        requestEdit(Edit::SyncPass);
        return true;
    case Action::SyncRevealPass:
        syncRevealPass = !syncRevealPass;
        if (interactive()) {
            SendMessageW(edits[int(Edit::SyncPass)], EM_SETPASSWORDCHAR, syncRevealPass ? 0 : 0x25cf, 0);
            InvalidateRect(edits[int(Edit::SyncPass)], nullptr, TRUE);
            SetFocus(edits[int(Edit::SyncPass)]);
        }
        return true;
    case Action::SyncTest:
        startSyncAction(true);
        return true;
    case Action::SyncNow:
        startSyncAction(false);
        return true;
    case Action::SyncCancelOp:
        if (syncWorker && syncWorker->isBusy()) {
            syncWorker->requestCancel();
            syncStatusText = L"正在取消同步…";
        }
        return true;
    case Action::SyncDisconnectAsk:
        setPopup(Popup::SyncDisconnect);
        return true;
    case Action::SyncDisconnectConfirm: {
        if (syncWorker && syncWorker->isBusy()) syncWorker->requestCancel();
        syncActiveGen = 0;
        clearSyncSessionSecret();
        auto dr = sync.disconnectAndForget();
        syncDraftBackend = SyncBackend::Folder;
        syncDraftEnabled = false;
        syncStatusText = dr.message;
        sync.lastError.clear();
        if (!dr.credDeleted) sync.lastError = dr.message;
        setEntry(Edit::SyncPath, L"");
        setEntry(Edit::SyncUrl, L"");
        setEntry(Edit::SyncUser, L"");
        setEntry(Edit::SyncPass, L"");
        setPopup(Popup::Sync);
        notice(dr.message, dr.credDeleted ? 2800 : 4800);
        return true;
    }
    default:
        return false;
    }
}

bool App::syncKey(UINT vk, bool ctrl, bool shift, bool /*alt*/, int edit) {
    if (ctrl && shift && vk == 'Y') {
        if (popup == Popup::Sync) setPopup(Popup::None);
        else openSyncDialog();
        return true;
    }
    if (popup == Popup::SyncDisconnect) {
        if (vk == VK_RETURN) { handleSyncAction(Action::SyncDisconnectConfirm, 0); return true; }
        if (vk == VK_ESCAPE) { setPopup(Popup::Sync); return true; }
        return true;
    }
    if (popup != Popup::Sync) return false;
    if (vk == VK_ESCAPE) {
        setPopup(Popup::None);
        return true;
    }
    if (vk == VK_TAB && syncDraftBackend == SyncBackend::WebDAV) {
        if (edit == int(Edit::SyncUrl)) { requestEdit(shift ? Edit::SyncPass : Edit::SyncUser); return true; }
        if (edit == int(Edit::SyncUser)) { requestEdit(shift ? Edit::SyncUrl : Edit::SyncPass); return true; }
        if (edit == int(Edit::SyncPass)) { requestEdit(shift ? Edit::SyncUser : Edit::SyncUrl); return true; }
    }
    return false;
}

void App::paintSyncPopup() {
    const auto &c = colors;
    hits.clear();
    syncPathEdit = {};
    syncUrlEdit = {};
    syncUserEdit = {};
    syncPassEdit = {};
    d.fill(box(0, 0, W, H), 0x172329, 0, settings.dark ? .62f : .34f);

    bool busySync = syncWorker && syncWorker->isBusy();
    bool isDav = (syncDraftBackend == SyncBackend::WebDAV);
    float histExtra = settings.remember ? 0.f : 20.f;
    float pw = min(636.f, W - 28.f);
    float ph = isDav ? min(596.f + histExtra, H - 28.f) : min(496.f + histExtra, H - 28.f);
    Rect panel = box((W - pw) * .5f, (H - ph) * .5f, pw, ph);
    popupRect = panel;
    d.shadow(panel, 16, 2.2f);
    d.fill(panel, c.panel, 16);
    d.border(panel, c.border, 16);

    float x = panel.l + 26, y = panel.t + 22, innerW = pw - 52;
    d.symbol(Icon::Sync, x + 11, y + 15, 21, c.accent);
    d.text(L"跨设备同步（WebDAV / NAS）", box(x + 30, y, innerW - 140, 30), 18.5f, c.ink, 650);

    // Status pill
    wstring pillText = busySync ? L"同步中…" :
                       !sync.lastError.empty() ? L"连接异常" :
                       sync.config.enabled ? L"已就绪" : L"未启用";
    Color pillBg = busySync ? c.focus :
                   !sync.lastError.empty() ? (settings.dark ? 0x4b2626 : 0xfde8e8) :
                   sync.config.enabled ? (settings.dark ? 0x203a2f : 0xe7f5ee) : c.hover;
    Color pillFg = busySync ? c.accent :
                   !sync.lastError.empty() ? (settings.dark ? 0xff9e9e : 0xb42318) :
                   sync.config.enabled ? (settings.dark ? 0x7fdca8 : 0x1e6b46) : c.muted;
    float pillW = max(66.f, d.measure(pillText, 12, 600) + 20);
    Rect pill = box(panel.r - 58 - pillW, y + 3, pillW, 24);
    d.fill(pill, pillBg, 12);
    d.text(pillText, pill, 12, pillFg, 600, Align::Center);
    control(box(panel.r - 48, y - 2, 33, 33), Icon::Close, Action::Cancel, L"关闭  Esc", false, true, 0, 19);

    y += 38;
    d.text(L"手动触发、按需同步；启动与阅读时不会自动联网。", box(x, y, innerW, 22), 12.2f, c.muted);
    y += 30;

    // Mode segmented control
    Rect seg = box(x, y, innerW, 38);
    d.fill(seg, c.hover, 9);
    float half = (innerW - 6) * .5f;
    Rect tabFolder = box(seg.l + 3, seg.t + 3, half, 32);
    Rect tabDav = box(seg.l + 3 + half, seg.t + 3, half, 32);
    if (!isDav) { d.fill(tabFolder, c.panel, 7); d.border(tabFolder, c.border, 7); }
    if (isDav) { d.fill(tabDav, c.panel, 7); d.border(tabDav, c.border, 7); }
    d.text(L"本地 / NAS 文件夹", tabFolder, 13, !isDav ? c.accent : c.muted, !isDav ? 650 : 500, Align::Center);
    d.text(L"WebDAV (HTTPS)", tabDav, 13, isDav ? c.accent : c.muted, isDav ? 650 : 500, Align::Center);
    addHit(tabFolder, Action::SyncModeSet, L"使用本地磁盘、映射盘符或 UNC 共享目录", 0);
    addHit(tabDav, Action::SyncModeSet, L"使用支持 HTTPS 的 WebDAV 服务器子目录", 1);
    y += 52;

    auto drawField = [&](const wstring &label, Rect &outRect, Edit which, Action act,
                         const wstring &fallbackText, bool isPass = false, float rightBtnW = 0) {
        d.text(label, box(x, y, innerW, 22), 12.5f, c.ink, 600);
        y += 24;
        Rect f = box(x, y, innerW - rightBtnW, 38);
        d.fill(f, c.side, 7);
        d.border(f, editSelection == int(which) ? c.accent : c.border, 7, 1.2f);
        float rightPad = isPass ? 40.f : 10.f;
        outRect = {f.l + 10, f.t + 7, f.r - rightPad, f.b - 7};
        if (testing || !interactive()) {
            wstring shown = fallbackText;
            if (isPass && !shown.empty() && !syncRevealPass) shown.assign(shown.size(), L'•');
            wstring placeholder = isPass
                ? (sync.config.hasStoredCredential ? L"已安全保存（更改地址或用户名时需重输）"
                   : !syncSessionPass.empty() ? L"已在本次会话内存中保留" : L"")
                : L"";
            d.text(shown.empty() ? placeholder : shown,
                   outRect, 12.5f, shown.empty() ? c.hint : c.ink);
        }
        addHit(outRect, act);
        if (isPass) {
            control(box(f.r - 35, f.t + 3, 32, 32), syncRevealPass ? Icon::EyeOff : Icon::Eye,
                    Action::SyncRevealPass, syncRevealPass ? L"隐藏密码" : L"显示密码", false, true, 0, 17);
        }
        return f;
    };

    if (!isDav) {
        Rect f = drawField(L"同步文件夹（支持本地、映射盘符如 Z:\\ 或 UNC \\\\server\\share\\dir）",
                           syncPathEdit, Edit::SyncPath, Action::SyncPathInput,
                           sync.config.folderPath, false, 102);
        action(box(f.r + 8, y, 94, 38), L"浏览…", Icon::Folder, Action::SyncBrowseFolder);
        y += 50;
    } else {
        drawField(L"服务器子目录 URL（必须使用 https://，不含密码或查询参数）",
                  syncUrlEdit, Edit::SyncUrl, Action::SyncUrlInput, sync.config.webdavUrl);
        y += 48;
        drawField(L"用户名（可选）", syncUserEdit, Edit::SyncUser, Action::SyncUserInput, sync.config.username);
        y += 48;
        wstring passLabel = sync.config.hasStoredCredential
            ? L"密码 / 应用专用密码（绑定当前地址与用户名，留空保留）"
            : !syncSessionPass.empty()
              ? L"密码 / 应用专用密码（仅本次会话内存有效）"
              : L"密码 / 应用专用密码（仅存于 Windows 凭据管理器）";
        drawField(passLabel, syncPassEdit, Edit::SyncPass, Action::SyncPassInput, L"", true);
        y += 50;
    }

    // Security & privacy scope banner
    Rect scopeBox = box(x, y, innerW, settings.remember ? 44.f : 62.f);
    d.fill(scopeBox, settings.dark ? 0x262b33 : 0xf4f3ef, 8);
    d.border(scopeBox, c.border, 8);
    d.symbol(Icon::Lock, scopeBox.l + 18, scopeBox.t + 22, 15, c.muted);
    d.text(L"凭据绑定服务器与用户名 · 不上传书籍原文件、本机路径或受限引文",
           box(scopeBox.l + 34, scopeBox.t + 7, scopeBox.width() - 44, 28), 11.8f, c.ink, 500);
    if (!settings.remember) {
        d.text(L"已关闭“保存阅读记录”：本次同步跳过阅读进度与书签，仅同步批注与书库元数据。",
               box(scopeBox.l + 34, scopeBox.t + 32, scopeBox.width() - 44, 22), 11.3f, c.accent, 500);
    }
    y += scopeBox.height() + 14;

    // Status / result / error card
    Rect resBox = box(x, y, innerW, 88);
    bool hasErr = !sync.lastError.empty();
    d.fill(resBox, hasErr ? (settings.dark ? 0x3b2323 : 0xfef2f2) : c.side, 9);
    d.border(resBox, hasErr ? (settings.dark ? 0x7c3b3b : 0xf5c2c2) : c.border, 9);
    wstring metaLine = L"设备 " + shortDevId(sync.config.deviceId) +
                       L"  ·  " + syncModeLabel(sync.config.backend);
    if (sync.lastSyncAt > 0) metaLine += L"  ·  上次同步 " + formatLocalTime(sync.lastSyncAt);
    if (!sync.conflicts.empty()) metaLine += L"  ·  已保留冲突 " + to_wstring(sync.conflicts.size()) + L" 项";
    d.text(metaLine, box(resBox.l + 14, resBox.t + 9, resBox.width() - 28, 22), 11.5f, c.muted, 500);
    wstring bodyMsg = !syncStatusText.empty() ? syncStatusText :
                      hasErr ? sync.lastError :
                      !sync.lastSummary.empty() ? sync.lastSummary :
                      L"尚未执行同步。先点击“测试连接”，确认无误后再点击“立即同步”。";
    d.textWrap(bodyMsg, box(resBox.l + 14, resBox.t + 33, resBox.width() - 28, 48), 12.2f,
               hasErr ? (settings.dark ? 0xffa6a6 : 0xb42318) : c.ink, 500, Align::Left, false, true);

    // Bottom action bar
    float by = panel.b - 56;
    bool canDisconnect = sync.config.enabled || sync.config.hasStoredCredential ||
                         !syncSessionPass.empty() ||
                         !sync.config.folderPath.empty() || !sync.config.webdavUrl.empty();
    if (canDisconnect) {
        Rect disc = box(x, by, 108, 36);
        d.fill(disc, highlight(disc) ? (settings.dark ? 0x422626 : 0xfee4e2) : c.panel, 8);
        d.border(disc, settings.dark ? 0x6f3939 : 0xf0c2c2, 8);
        d.text(L"断开并忘记", disc, 12.5f, settings.dark ? 0xff9e9e : 0xb42318, 600, Align::Center);
        addHit(disc, Action::SyncDisconnectAsk, L"清除凭据与同步设置（保留本机书籍与批注）");
    }
    if (busySync) {
        action(box(panel.r - 26 - 110, by, 110, 36), L"取消操作", Icon::Close, Action::SyncCancelOp);
    } else {
        action(box(panel.r - 26 - 236, by, 112, 36), L"测试连接", Icon::Globe, Action::SyncTest);
        action(box(panel.r - 26 - 112, by, 112, 36), L"立即同步", Icon::Sync, Action::SyncNow, true);
    }
}

void App::paintSyncDisconnectPopup() {
    const auto &c = colors;
    hits.clear();
    d.fill(box(0, 0, W, H), 0x172329, 0, settings.dark ? .65f : .38f);
    float pw = min(440.f, W - 32.f), ph = 212.f;
    Rect r = popupRect = box((W - pw) * .5f, (H - ph) * .5f, pw, ph);
    d.shadow(r, 16, 2);
    d.fill(r, c.panel, 16);
    d.border(r, c.border, 16);
    float x = r.l + 26, y = r.t + 22;
    d.symbol(Icon::Warning, x + 10, y + 14, 20, c.accent);
    d.text(L"断开同步并清除凭据？", box(x + 28, y, pw - 96, 30), 17.5f, c.ink, 650);
    d.textWrap(L"将尝试从 Windows 凭据管理器删除已保存的密码，清空内存密码、同步地址与合并游标。本机书籍、阅读记录、书库元数据与批注均完整保留。",
               box(x, y + 42, pw - 52, 68), 13, c.muted, 400, Align::Left, false, true);
    action(box(r.r - 230, r.b - 58, 86, 36), L"取消", Icon::None, Action::SyncOpen);
    action(box(r.r - 132, r.b - 58, 106, 36), L"确认断开", Icon::Trash, Action::SyncDisconnectConfirm, true);
    control(box(r.r - 48, r.t + 14, 33, 33), Icon::Close, Action::SyncOpen, L"返回", false, true, 0, 19);
}

} // namespace desk
