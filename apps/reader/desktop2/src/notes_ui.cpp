// SPDX-License-Identifier: MIT
#include "app.h"
#include <shobjidl.h>
#include <cstdio>

namespace desk {
namespace {
constexpr float noteCardH = 88.f;
constexpr float noteCardGap = 6.f;
constexpr float noteRowStep = noteCardH + noteCardGap;

wstring chapterForPage(const Book &book, int page) {
    wstring best;
    int bestPage = -1;
    for (const auto &c : book.chapters) {
        if (c.page >= 0 && c.page <= page && c.page >= bestPage) {
            bestPage = c.page;
            best = c.title;
        }
    }
    return best;
}

wstring noteWhereLabel(const Annotation &a) {
    wstring s = L"第 " + to_wstring(a.page + 1) + L" 页";
    if (a.endPage > a.page) s += L"–" + to_wstring(a.endPage + 1);
    if (!a.chapter.empty()) s += L" · " + a.chapter;
    return s;
}

wstring trimContextLeft(const wstring &plain, size_t start, size_t maxChars = 24) {
    if (start == 0) return {};
    size_t begin = start > maxChars ? start - maxChars : 0;
    if (begin > 0 && IS_LOW_SURROGATE(plain[begin])) --begin;
    return plain.substr(begin, start - begin);
}

wstring trimContextRight(const wstring &plain, size_t end, size_t maxChars = 24) {
    if (end >= plain.size()) return {};
    size_t stop = min(plain.size(), end + maxChars);
    if (stop < plain.size() && IS_LOW_SURROGATE(plain[stop])) ++stop;
    return plain.substr(end, stop - end);
}

} // namespace

wstring App::currentBookKey() const {
    return doc ? AnnotationStore::bookKeyFor(doc->path) : wstring{};
}

void App::queueNotesSave() {
    noteSavePending = true;
    if (hwnd) SetTimer(hwnd, 10, 420, nullptr);
}

void App::saveNotes() {
    if (hwnd) KillTimer(hwnd, 10);
    const auto before = notes.loadStatus();
    if (noteSavePending || notes.isDirty() || before == NotesLoad::Unreadable) {
        const bool ok = notes.save();
        if (notes.loadBlocked()) {
            // Background retries stay quiet unless the reason changed.
            if (noteSavePending || notes.loadStatus() != before) notice(notes.blockedMessage(), 6000);
            if (hwnd && notes.loadStatus() == NotesLoad::Unreadable) SetTimer(hwnd, 10, 3000, nullptr);
        } else {
            if (notesLoadBlocked(before)) syncNotesPages();
            if (notes.saveTooLarge()) notice(annotationsTooLargeText, 6000);
            else if (!ok) notice(L"批注未保存，请检查本地数据目录写入权限。", 3600);
            else if (notesLoadBlocked(before)) notice(L"批注文件已恢复读取，原有批注与新修改均已保留。", 3200);
        }
    }
    noteSavePending = false;
}

void App::syncNotesPages() {
    if (!doc) { noteResults.clear(); return; }
    vector<std::pair<fs::path, u64>> known;
    for (const auto &it : library.items) known.emplace_back(it.path, it.size);
    for (const auto &r : settings.items) known.emplace_back(r.path, r.size);
    notes.adoptLegacyNotes(doc->path, doc->bytes, known);
    notes.syncForBook(currentBookKey(), *doc);
    refreshNotesView();
}

void App::refreshNotesView() {
    if (!doc) { noteResults.clear(); return; }
    noteResults = notes.queryBook(currentBookKey(), noteFilter);
}

bool App::hasNotesOnPage(int i) const {
    if (!doc || i < 0) return false;
    const auto key = currentBookKey();
    for (const auto &a : notes.all()) {
        if (a.bookKey == key && !a.anchorInvalid && a.touchesPage(i)) return true;
    }
    return false;
}

wstring App::findNoteAt(Point screenPt) const {
    if (!doc || !viewport.has(screenPt)) return {};
    // 1. Check clickable page-note corner badges first.
    for (auto it = pageNoteBadges.rbegin(); it != pageNoteBadges.rend(); ++it) {
        if (it->second.has(screenPt)) return it->first;
    }
    // 2. Check highlight bounds on the page under screenPt.
    int page = pageAtPoint(screenPt);
    if (page < 0 || page >= doc->total()) return {};
    if (!paperRect(page).has(screenPt)) return {};
    Point native = paperPoint(page, screenPt);
    const auto key = currentBookKey();
    const auto &paper = doc->pages[page];
    auto txIt = texts.find(page);
    const PageText *tx = (txIt != texts.end() && txIt->second.text) ? txIt->second.text.get() : nullptr;

    for (auto it = notes.all().rbegin(); it != notes.all().rend(); ++it) {
        const auto &a = *it;
        if (a.bookKey != key || a.anchorInvalid || a.kind != NoteKind::Highlight) continue;
        if (!a.touchesPage(page)) continue;
        if (a.isFlow && flowDoc() && tx) {
            for (const auto &sp : a.flowSpans()) {
                if (sp.part != paper.part) continue;
                if (sp.byteEnd <= paper.textStart || sp.byteStart >= paper.textEnd) continue;
                size_t ls = utf16OffsetOfUtf8Byte(tx->plain, sp.byteStart > paper.textStart ? sp.byteStart - paper.textStart : 0);
                size_t le = utf16OffsetOfUtf8Byte(tx->plain, min(sp.byteEnd, paper.textEnd) - paper.textStart);
                if (le <= ls) continue;
                Range r{int(ls), int(le)};
                for (const auto &g : tx->glyphs) {
                    if (r.overlaps(g) && g.area.pad(-1.5f, -1.5f).has(native)) return a.id;
                }
            }
        } else {
            for (const auto &sp : a.spans) {
                if (sp.page != page) continue;
                if (tx && sp.charEnd > sp.charStart) {
                    Range r{sp.charStart, sp.charEnd};
                    for (const auto &g : tx->glyphs) {
                        if (r.overlaps(g) && g.area.pad(-1.5f, -1.5f).has(native)) return a.id;
                    }
                }
                for (const auto &rc : sp.rects) {
                    if (rc.pad(-1.5f, -1.5f).has(native)) return a.id;
                }
            }
        }
    }
    return {};
}

wstring App::createHighlightFromSelection(NoteColor color, bool openEditor) {
    if (!doc) return {};
    if (!doc->canAnnotate) {
        notice(L"这份文档限制添加批注。", 2800);
        return {};
    }
    if (!selection.active || !selection.start.valid() || !selection.end.valid()) {
        return {};
    }
    int firstPage = min(selection.start.page, selection.end.page);
    int lastPage = max(selection.start.page, selection.end.page);
    if (firstPage < 0 || lastPage >= doc->total()) return {};

    Annotation ann;
    ann.id = generateNoteId();
    ann.revision = 1;
    ann.bookKey = currentBookKey();
    ann.fileName = doc->path.filename().wstring();
    ann.docTitle = doc->title;
    ann.docSize = doc->bytes;
    ann.kind = NoteKind::Highlight;
    ann.color = color;
    ann.isFlow = flowDoc();
    ann.quoteRedacted = !doc->canCopy;
    ann.page = firstPage;
    ann.endPage = lastPage;
    ann.pageLabel = doc->pages[firstPage].label;
    ann.chapter = chapterForPage(*doc, firstPage);

    if (ann.isFlow) {
        auto firstIt = texts.find(firstPage);
        auto firstRange = selected(firstPage);
        if (firstIt == texts.end() || !firstIt->second.text || !firstRange || firstRange->end <= firstRange->start) {
            notice(L"请等待当前页文字加载后再添加高亮。", 2200);
            return {};
        }
        auto lastIt = texts.find(lastPage);
        auto lastRange = selected(lastPage);
        if (lastPage != firstPage && (lastIt == texts.end() || !lastIt->second.text || !lastRange || lastRange->end <= lastRange->start)) {
            notice(L"请等待选区末页文字加载后再添加高亮。", 2200);
            return {};
        }
        const auto &fp = doc->pages[firstPage];
        const auto &ft = *firstIt->second.text;
        wstring quoteBuf;
        int prevPart = -1;
        bool missingMidText = false;

        for (int p = firstPage; p <= lastPage; ++p) {
            const auto &pp = doc->pages[p];
            if (pp.part < 0) continue;
            auto it = texts.find(p);
            const PageText *pt = (it != texts.end() && it->second.text) ? it->second.text.get() : nullptr;
            size_t spanStart = pp.textStart;
            size_t spanEnd = pp.textEnd;
            int localStartChar = 0;
            int localEndChar = pt ? int(pt->plain.size()) : 0;

            if (p == firstPage) {
                localStartChar = firstRange->start;
                spanStart = pp.textStart + utf8ByteOffsetOfUtf16(ft.plain, size_t(firstRange->start));
            }
            if (p == lastPage) {
                const PageText &lt = *lastIt->second.text;
                localEndChar = lastRange->end;
                spanEnd = pp.textStart + utf8ByteOffsetOfUtf16(lt.plain, size_t(lastRange->end));
            }
            spanEnd = min(spanEnd, pp.textEnd);
            if (auto pbIt = doc->partBytes.find(pp.part); pbIt != doc->partBytes.end()) {
                spanEnd = min(spanEnd, pbIt->second);
            }
            if (spanEnd <= spanStart && pp.part == fp.part && p == firstPage) continue;
            if (spanEnd > spanStart) {
                if (!ann.spans.empty() && ann.spans.back().part == pp.part) {
                    ann.spans.back().byteEnd = max(ann.spans.back().byteEnd, spanEnd);
                    if (p == lastPage) ann.spans.back().charEnd = localEndChar;
                } else {
                    AnnotationSpan sp;
                    sp.page = p;
                    sp.part = pp.part;
                    sp.byteStart = spanStart;
                    sp.byteEnd = spanEnd;
                    sp.charStart = localStartChar;
                    sp.charEnd = localEndChar;
                    ann.spans.push_back(sp);
                }
            }
            if (doc->canCopy) {
                if (pt && localEndChar > localStartChar) {
                    if (prevPart >= 0 && pp.part != prevPart && !quoteBuf.empty()) {
                        quoteBuf += L"\n\n";
                    }
                    quoteBuf += pt->plain.substr(size_t(localStartChar), size_t(localEndChar - localStartChar));
                } else if (!pt && pp.textEnd > pp.textStart) {
                    missingMidText = true;
                    if (!quoteBuf.empty() && !quoteBuf.ends_with(L"…\n")) {
                        quoteBuf += L"\n…\n";
                    }
                }
            }
            prevPart = pp.part;
        }
        if (ann.spans.empty()) {
            notice(L"未能确定高亮文本范围。", 2200);
            return {};
        }
        ann.part = ann.spans.front().part;
        ann.byteStart = ann.spans.front().byteStart;
        ann.byteEnd = ann.spans.front().byteEnd;
        ann.charStart = size_t(firstRange->start);
        ann.charEnd = size_t(lastPage == firstPage ? firstRange->end : lastRange->end);
        ann.page = firstPage;
        ann.endPage = lastPage;
        if (ann.spans.size() > 1) {
            wstring endCh = chapterForPage(*doc, lastPage);
            if (!endCh.empty() && endCh != ann.chapter) {
                ann.chapter = (ann.chapter.empty() ? L"" : ann.chapter + L" → ") + endCh;
            }
        }
        if (doc->canCopy) {
            ann.quote = std::move(quoteBuf);
            ann.prefix = trimContextLeft(ft.plain, size_t(firstRange->start));
            if (lastIt != texts.end() && lastIt->second.text && lastRange) {
                ann.suffix = trimContextRight(lastIt->second.text->plain, size_t(lastRange->end));
            }
            if (missingMidText) {
                notice(L"已保存完整跨章高亮范围（中间未加载页以省略号占位）。", 2800);
            }
        }
    } else {
        wstring quoteBuf;
        for (int p = firstPage; p <= lastPage; ++p) {
            auto it = texts.find(p);
            auto rg = selected(p);
            if (it == texts.end() || !it->second.text || !rg || rg->end <= rg->start) continue;
            const auto &pt = *it->second.text;
            vector<Rect> rawRects;
            for (const auto &g : pt.glyphs) {
                if (rg->overlaps(g)) rawRects.push_back(g.area);
            }
            if (rawRects.empty()) continue;
            AnnotationSpan sp;
            sp.page = p;
            sp.charStart = rg->start;
            sp.charEnd = rg->end;
            sp.rects = mergeLineRects(rawRects);
            ann.spans.push_back(std::move(sp));
            if (doc->canCopy) {
                if (!quoteBuf.empty()) quoteBuf += L"\n";
                quoteBuf += pt.plain.substr(size_t(rg->start), size_t(rg->end - rg->start));
            }
        }
        if (ann.spans.empty()) {
            notice(L"当前选区没有可高亮的文字边界。", 2200);
            return {};
        }
        ann.page = ann.spans.front().page;
        ann.endPage = ann.spans.back().page;
        ann.charStart = size_t(ann.spans.front().charStart);
        ann.charEnd = size_t(ann.spans.back().charEnd);
        ann.pageLabel = doc->pages[ann.page].label;
        ann.chapter = chapterForPage(*doc, ann.page);
        if (doc->canCopy) {
            ann.quote = std::move(quoteBuf);
            auto firstIt = texts.find(ann.spans.front().page);
            if (firstIt != texts.end() && firstIt->second.text)
                ann.prefix = trimContextLeft(firstIt->second.text->plain, size_t(ann.spans.front().charStart));
            auto lastIt = texts.find(ann.spans.back().page);
            if (lastIt != texts.end() && lastIt->second.text)
                ann.suffix = trimContextRight(lastIt->second.text->plain, size_t(ann.spans.back().charEnd));
        }
    }

    lastNoteColor = color;
    Annotation *stored = notes.add(std::move(ann));
    if (!stored) {
        notice(L"本书批注数量已达上限。", 2800);
        return {};
    }
    wstring id = stored->id;
    activeNoteId = id;
    clearSelection();
    syncNotesPages();
    queueNotesSave();
    if (openEditor) {
        openNoteEditor(id);
    } else if (!doc->canCopy) {
        notice(L"文档限制复制，已仅保存高亮位置。", 2600);
    } else {
        notice(L"已添加" + wstring(noteColorInfo(color).name) + L"高亮", 1600);
    }
    redraw();
    return id;
}

wstring App::createPageNote(int page, bool openEditor) {
    if (!doc) return {};
    if (!doc->canAnnotate) {
        notice(L"这份文档限制添加批注。", 2800);
        return {};
    }
    if (page < 0 || page >= doc->total()) return {};
    Annotation ann;
    ann.id = generateNoteId();
    ann.revision = 1;
    ann.bookKey = currentBookKey();
    ann.fileName = doc->path.filename().wstring();
    ann.docTitle = doc->title;
    ann.docSize = doc->bytes;
    ann.kind = NoteKind::PageNote;
    ann.color = lastNoteColor;
    ann.isFlow = flowDoc();
    ann.page = page;
    ann.endPage = page;
    ann.pageLabel = doc->pages[page].label;
    ann.chapter = chapterForPage(*doc, page);
    if (ann.isFlow) {
        ann.part = doc->pages[page].part;
        ann.byteStart = doc->pages[page].textStart;
        ann.byteEnd = ann.byteStart;
    }
    Annotation *stored = notes.add(std::move(ann));
    if (!stored) {
        notice(L"本书批注数量已达上限。", 2800);
        return {};
    }
    wstring id = stored->id;
    activeNoteId = id;
    syncNotesPages();
    queueNotesSave();
    if (openEditor) {
        editingNoteIsNew = true;
        openNoteEditor(id);
    }
    redraw();
    return id;
}

void App::openNoteEditor(const wstring &id) {
    if (!doc) return;
    const auto *a = notes.find(id);
    if (!a) return;
    if (!doc->canAnnotate) {
        notice(L"这份文档限制修改批注。", 2600);
        return;
    }
    editingNoteId = id;
    activeNoteId = id;
    editingNoteDraft = a->note;
    editingNoteColor = a->color;
    setPopup(Popup::EditNote);
    setEntry(Edit::NoteText, a->note);
    requestEdit(Edit::NoteText);
    redraw();
}

void App::commitNoteEditor() {
    if (editingNoteId.empty()) { setPopup(Popup::None); return; }
    if (!doc || !doc->canAnnotate) {
        notice(L"这份文档限制修改批注。", 2600);
        setPopup(Popup::None);
        return;
    }
    wstring text = hwnd ? getEntry(Edit::NoteText) : editingNoteDraft;
    editingNoteDraft = text;
    if (notes.updateNote(editingNoteId, text, editingNoteColor)) {
        lastNoteColor = editingNoteColor;
        syncNotesPages();
        queueNotesSave();
        notice(L"批注已保存", 1400);
    }
    editingNoteId.clear();
    editingNoteIsNew = false;
    setPopup(Popup::None);
    redraw();
}

void App::askDeleteNote(const wstring &id) {
    if (!doc) return;
    if (!doc->canAnnotate) {
        notice(L"这份文档限制删除批注。", 2600);
        return;
    }
    if (!notes.find(id)) return;
    deleteNoteId = id;
    setPopup(Popup::DeleteNote);
    redraw();
}

void App::confirmDeleteNote() {
    if (deleteNoteId.empty()) { setPopup(Popup::None); return; }
    if (notes.remove(deleteNoteId, true)) {
        if (activeNoteId == deleteNoteId) activeNoteId.clear();
        if (editingNoteId == deleteNoteId) editingNoteId.clear();
        syncNotesPages();
        queueNotesSave();
        notice(L"已删除批注（可按 Ctrl + Z 撤销）", 2600);
    }
    deleteNoteId.clear();
    setPopup(Popup::None);
    redraw();
}

void App::undoDeleteNote() {
    if (!doc || !notes.canUndo()) return;
    if (!doc->canAnnotate) {
        notice(L"这份文档限制修改批注。", 2600);
        return;
    }
    wstring id = notes.undoLastDelete();
    if (!id.empty()) {
        activeNoteId = id;
        syncNotesPages();
        queueNotesSave();
        notice(L"已恢复删除的批注", 1800);
        redraw();
    }
}

void App::jumpToAnnotation(const wstring &id) {
    if (!doc) return;
    notes.syncForBook(currentBookKey(), *doc);
    const auto *a = notes.find(id);
    if (!a) return;
    activeNoteId = id;
    if (a->anchorInvalid) {
        notice(L"此批注的原位置已失效，无法精确跳转。", 2800);
        redraw();
        return;
    }
    int targetPage = clamp(a->page, 0, doc->total() - 1);
    if (targetPage != current) jump(targetPage, true);
    noteJumpPending = (a->kind == NoteKind::Highlight);
    focusAnnotation();
    redraw();
}

void App::focusAnnotation() {
    if (!doc || activeNoteId.empty()) return;
    const auto *a = notes.find(activeNoteId);
    if (!a || a->anchorInvalid || a->kind != NoteKind::Highlight) {
        noteJumpPending = false;
        return;
    }
    int page = clamp(a->page, 0, doc->total() - 1);
    if (page != current) return;
    Point native{};
    bool found = false;
    auto txIt = texts.find(page);
    const auto &paper = doc->pages[page];
    if (a->isFlow && flowDoc()) {
        if (txIt == texts.end() || !txIt->second.text) return; // wait for Work::Text
        const auto &tx = *txIt->second.text;
        for (const auto &sp : a->flowSpans()) {
            if (sp.part != paper.part || sp.byteEnd <= paper.textStart || sp.byteStart >= paper.textEnd) continue;
            size_t ls = utf16OffsetOfUtf8Byte(tx.plain, sp.byteStart > paper.textStart ? sp.byteStart - paper.textStart : 0);
            size_t le = utf16OffsetOfUtf8Byte(tx.plain, min(sp.byteEnd, paper.textEnd) - paper.textStart);
            Range rg{int(ls), int(le)};
            for (const auto &g : tx.glyphs) {
                if (rg.overlaps(g)) { native = {g.area.cx(), g.area.cy()}; found = true; break; }
            }
            if (found) break;
        }
    } else {
        for (const auto &sp : a->spans) {
            if (sp.page == page && !sp.rects.empty()) {
                native = {sp.rects.front().cx(), sp.rects.front().cy()};
                found = true;
                break;
            }
        }
        if (!found && txIt != texts.end() && txIt->second.text && a->charEnd > a->charStart) {
            Range rg{int(a->charStart), int(a->charEnd)};
            for (const auto &g : txIt->second.text->glyphs) {
                if (rg.overlaps(g)) { native = {g.area.cx(), g.area.cy()}; found = true; break; }
            }
        }
    }
    noteJumpPending = false;
    if (!found) return;
    auto p = screenPoint(page, native);
    double y = offsetY;
    float x = offsetX;
    if (p.y < viewport.t + 44 || p.y > viewport.b - 44) y += p.y - viewport.cy();
    if (p.x < viewport.l + 40 || p.x > viewport.r - 40) x += p.x - viewport.cx();
    setOffsets(y, x, true);
}

void App::annotationsOverlay(int i, Rect r, float scale) {
    if (!doc) return;
    const auto key = currentBookKey();
    const auto &paper = doc->pages[i];
    const bool darkPage = flowDoc() && activeFlow.colors().isDark;
    auto txIt = texts.find(i);
    const PageText *tx = (txIt != texts.end() && txIt->second.text) ? txIt->second.text.get() : nullptr;

    vector<const Annotation *> pageNotesList;
    bool transformed = false;
    auto ensureTransform = [&]() {
        if (!transformed) {
            auto crop = effectiveCrop(i);
            float ox = crop.l * float(paper.width) * scale;
            float oy = crop.t * float(paper.height) * scale;
            d.paperTransformCropped(r, record.rotation, ox, oy);
            transformed = true;
        }
    };

    for (const auto &a : notes.all()) {
        if (a.bookKey != key || a.anchorInvalid || !a.touchesPage(i)) continue;
        if (a.kind == NoteKind::PageNote) {
            if (a.page == i) pageNotesList.push_back(&a);
            continue;
        }
        const auto &ci = noteColorInfo(a.color);
        const Color fillCol = darkPage ? ci.fillDark : ci.fillLight;
        const float alpha = (a.id == activeNoteId) ? (darkPage ? 0.44f : 0.50f)
                                                   : (darkPage ? ci.alphaDark : ci.alphaLight);
        bool drewAny = false;
        Rect lastRect{};

        auto drawGlyphRange = [&](const PageText &pt, int start, int end) {
            if (end <= start) return false;
            Range rg{start, end};
            bool any = false;
            for (const auto &g : pt.glyphs) {
                if (!rg.overlaps(g)) continue;
                ensureTransform();
                const auto &q = g.points;
                auto p = [&](int n) { return Point{q[n].x * scale, q[n].y * scale}; };
                if (fabsf(q[0].y - q[1].y) < .02f && fabsf(q[1].x - q[2].x) < .02f) {
                    auto b = g.area;
                    bool vertical = (g.flowFlags & EXR_GLYPH_VERTICAL) != 0;
                    float padY = a.isFlow && !vertical ? 1.f : 0.f;
                    Rect sr{b.l * scale, b.t * scale - padY, b.r * scale, b.b * scale + padY};
                    d.fill(sr, fillCol, 0, alpha);
                    if (a.id == activeNoteId) {
                        if (vertical) d.line(sr.r, sr.t, sr.r, sr.b, ci.stroke, 1.8f);
                        else d.line(sr.l, sr.b, sr.r, sr.b, ci.stroke, 1.8f);
                    }
                    lastRect = sr;
                } else {
                    d.poly({p(0), p(1), p(2), p(3)}, fillCol, alpha);
                    if (a.id == activeNoteId)
                        d.line(p(3).x, p(3).y, p(2).x, p(2).y, ci.stroke, max(1.5f, 1.8f));
                    lastRect = {min({p(0).x, p(1).x, p(2).x, p(3).x}),
                                min({p(0).y, p(1).y, p(2).y, p(3).y}),
                                max({p(0).x, p(1).x, p(2).x, p(3).x}),
                                max({p(0).y, p(1).y, p(2).y, p(3).y})};
                }
                any = true;
            }
            return any;
        };

        if (a.isFlow && flowDoc()) {
            if (tx) {
                for (const auto &sp : a.flowSpans()) {
                    if (sp.part != paper.part || sp.byteEnd <= paper.textStart || sp.byteStart >= paper.textEnd) continue;
                    size_t b0 = sp.byteStart > paper.textStart ? sp.byteStart - paper.textStart : 0;
                    size_t b1 = min(sp.byteEnd, paper.textEnd) - paper.textStart;
                    size_t ls = utf16OffsetOfUtf8Byte(tx->plain, b0);
                    size_t le = utf16OffsetOfUtf8Byte(tx->plain, b1);
                    if (drawGlyphRange(*tx, int(ls), int(le))) drewAny = true;
                }
            }
        } else {
            for (const auto &sp : a.spans) {
                if (sp.page != i) continue;
                bool spanDrawn = false;
                if (tx && sp.charEnd > sp.charStart) {
                    spanDrawn = drawGlyphRange(*tx, sp.charStart, sp.charEnd);
                }
                if (!spanDrawn) {
                    for (const auto &rc : sp.rects) {
                        ensureTransform();
                        Rect sr{rc.l * scale, rc.t * scale, rc.r * scale, rc.b * scale};
                        d.fill(sr, fillCol, 1.5f, alpha);
                        if (a.id == activeNoteId) d.border(sr, ci.stroke, 1.5f, 1.3f, 0.9f);
                        lastRect = sr;
                        spanDrawn = true;
                    }
                }
                drewAny = drewAny || spanDrawn;
            }
        }

        if (drewAny && a.hasNote() && i == a.endPage) {
            ensureTransform();
            float bx = lastRect.r + 3.5f;
            float by = lastRect.t + 2.5f;
            d.dot(bx, by, 2.8f, ci.stroke, 0.92f);
        }
    }
    if (transformed) d.reset();

    // Non-destructive page-note corner badges in screen coordinates (always upright).
    if (!pageNotesList.empty()) {
        float bx = r.r - 32.f;
        float by = r.t + 10.f;
        for (size_t k = 0; k < min<size_t>(pageNotesList.size(), 4); ++k) {
            const auto *a = pageNotesList[k];
            const auto &ci = noteColorInfo(a->color);
            Rect badge = box(bx, by + float(k) * 28.f, 24.f, 24.f);
            if (!badge.intersects(viewport)) continue;
            bool selected = (a->id == activeNoteId);
            d.shadow(badge, 6, 0.9f);
            d.fill(badge, darkPage ? ci.fillDark : ci.fillLight, 6, 0.96f);
            d.border(badge, selected ? colors.accent : ci.stroke, 6, selected ? 1.8f : 1.f);
            d.symbol(Icon::Note, badge.cx(), badge.cy(), 13.5f, darkPage ? 0x1a1d22u : 0x2b2416u);
            pageNoteBadges.emplace_back(a->id, badge);
            addHit({max(badge.l, viewport.l), max(badge.t, viewport.t),
                    min(badge.r, viewport.r), min(badge.b, viewport.b)},
                   Action::NoteEditOpen,
                   a->note.empty() ? L"页面笔记（点击编辑）" : oneLine(a->note, 48),
                   int(notes.indexById(a->id)));
        }
    }
}

void App::notesSidebar(float top) {
    auto &c = colors;
    // Search box (edits[Edit::NoteSearch])
    Rect field = box(10, top + 6, sidebarW - 22, 32);
    d.fill(field, c.panel, 7);
    d.border(field, editSelection == int(Edit::NoteSearch) ? c.accent : c.border, 7);
    d.symbol(Icon::Search, field.l + 14, field.cy(), 14.5f, c.muted);
    noteSearchEdit = field.pad(26, 3);
    if (testing) {
        d.text(noteFilter.search.empty() ? L"搜索批注与摘录" : noteFilter.search,
               noteSearchEdit, 12, noteFilter.search.empty() ? c.hint : c.ink);
    }
    addHit(noteSearchEdit, Action::NoteSearchInput, L"搜索批注与摘录");
    if (!noteFilter.search.empty()) {
        control(box(field.r - 24, field.cy() - 11, 22, 22), Icon::Close,
                Action::NoteSearchClear, L"清除筛选", false, true, 0, 12);
    }

    // Color filter row: 全部 | 5 color dots | 页注
    float fy = top + 44.f;
    float chipX = 10.f;
    auto allChip = box(chipX, fy, 36.f, 22.f);
    bool allOn = noteFilter.colorFilter == -1;
    d.fill(allChip, allOn ? c.focus : (highlight(allChip) ? c.hover : c.panel), 6);
    d.border(allChip, allOn ? c.accent : c.border, 6);
    d.text(L"全部", allChip, 10.5f, allOn ? c.accent : c.muted, allOn ? 650 : 500, Align::Center);
    addHit(allChip, Action::NoteFilterColor, L"显示全部批注", -1);
    chipX += 40.f;

    float dotStep = clamp((sidebarW - chipX - 48.f) / 5.f, 18.f, 28.f);
    for (int i = 0; i < 5; ++i) {
        const auto &ci = noteColorInfo(NoteColor(i));
        Rect dr = box(chipX + i * dotStep, fy, dotStep - 2.f, 22.f);
        bool on = noteFilter.colorFilter == i;
        if (on) d.border(dr, ci.stroke, 11, 1.8f);
        else if (highlight(dr)) d.fill(dr, c.hover, 11);
        d.dot(dr.cx(), dr.cy(), on ? 6.f : 5.5f, ci.fillLight, 1.f);
        d.circle(dr.cx(), dr.cy(), on ? 6.f : 5.5f, ci.stroke, 1.f);
        addHit(dr, Action::NoteFilterColor, wstring(L"筛选：") + ci.name, i);
    }
    Rect pnChip = box(sidebarW - 44.f, fy, 34.f, 22.f);
    bool pnOn = noteFilter.colorFilter == 5;
    d.fill(pnChip, pnOn ? c.focus : (highlight(pnChip) ? c.hover : c.panel), 6);
    d.border(pnChip, pnOn ? c.accent : c.border, 6);
    d.text(L"页注", pnChip, 10.f, pnOn ? c.accent : c.muted, pnOn ? 650 : 500, Align::Center);
    addHit(pnChip, Action::NoteFilterColor, L"仅显示页面笔记", 5);

    // Action bar: count + +页注 + 撤销 (if available) + 导出
    float ay = top + 72.f;
    auto allForBook = notes.indicesForBook(currentBookKey());
    wstring countLabel = to_wstring(noteResults.size()) +
        (noteResults.size() != allForBook.size() ? (L"/" + to_wstring(allForBook.size())) : L"") + L" 条";
    d.text(countLabel, box(12, ay, 56, 24), 11.f, c.muted, 500);

    float rx = sidebarW - 12.f;
    auto miniBtn = [&](const wstring &label, Action act, const wstring &tip, bool enabled = true) {
        float bw = max(36.f, d.measure(label, 11.f, 500) + 14.f);
        rx -= bw;
        Rect br = box(rx, ay + 1.f, bw, 22.f);
        d.fill(br, enabled && highlight(br) ? c.hover : c.panel, 5);
        d.border(br, c.border, 5);
        d.text(label, br, 10.5f, enabled ? c.ink : c.hint, 500, Align::Center);
        addHit(br, act, tip, 0, enabled);
        rx -= 4.f;
    };
    miniBtn(L"导出", Action::NoteExportMenu, L"导出为 Markdown 或 JSON", !allForBook.empty());
    if (notes.canUndo()) {
        miniBtn(L"撤销", Action::NoteUndo, L"撤销上次删除  Ctrl + Z", doc && doc->canAnnotate);
    }
    miniBtn(L"+ 页注", Action::NotePageNote, L"添加当前页笔记  Ctrl + N", doc && doc->canAnnotate);

    float listTop = top + 101.f;
    d.fill(box(0, listTop - 1, sidebarW, 1), c.border);
    sideBody = {0, listTop, sidebarW - 1, viewport.b};
    sidebarHeight = noteResults.size() * noteRowStep + 14.f;
    sidebarY = clamp(sidebarY, 0., max(0., double(sidebarHeight - sideBody.height())));

    d.clip(sideBody);
    if (noteResults.empty()) {
        float mid = min(sideBody.t + 108.f, sideBody.cy() - 24.f);
        d.dot(sideBody.cx(), mid, 26, c.hover);
        d.symbol(Icon::Note, sideBody.cx(), mid, 22, c.muted);
        bool filtering = !noteFilter.search.empty() || noteFilter.colorFilter >= 0;
        bool blocked = notes.loadBlocked();
        d.text(blocked ? L"原有批注暂未载入" : filtering ? L"没有匹配的批注" : L"还没有高亮或笔记",
               box(12, mid + 34, sidebarW - 24, 26), 13, c.ink, 600, Align::Center);
        d.text(blocked ? (notes.wasCorruptOnLoad() ? L"批注文件已损坏，请从备份恢复" : L"批注文件被占用，将自动重试") :
               filtering ? L"尝试清除筛选关键词" : (doc && !doc->canAnnotate ? L"此文档限制添加批注" : L"选字按 Ctrl + H 高亮，Ctrl + N 笔记"),
               box(10, mid + 62, sidebarW - 20, 22), 11.f, c.muted, 400, Align::Center);
        d.releaseClip();
        return;
    }

    int firstIdx = max(0, int(sidebarY / noteRowStep) - 1);
    for (int i = firstIdx; i < int(noteResults.size()); ++i) {
        size_t storeIdx = noteResults[i];
        const auto &a = notes.all()[storeIdx];
        const auto &ci = noteColorInfo(a.color);
        Rect card = box(9, listTop + 6.f + float(i * noteRowStep - sidebarY), sidebarW - 23.f, noteCardH);
        if (card.t >= sideBody.b) break;
        if (card.b < sideBody.t) continue;
        bool active = (a.id == activeNoteId);
        bool over = highlight(card);
        d.fill(card, active ? c.focus : (over ? c.hover : c.panel), 8);
        d.border(card, active ? c.accent : c.border, 8, active ? 1.2f : 0.8f);
        // Color stripe
        d.fill(box(card.l + 1, card.t + 8, 4, card.height() - 16), ci.stroke, 2);

        // Header line: page/chapter + kind/invalid badge
        wstring where = noteWhereLabel(a);
        if (a.anchorInvalid) where = L"失效 · " + where;
        else if (a.kind == NoteKind::PageNote) where = L"页注 · " + where;
        d.text(where, box(card.l + 11, card.t + 6, card.width() - 62, 18), 11.f,
               a.anchorInvalid ? c.accent : (active ? c.accent : c.muted), 600);

        Rect hitCard{card.l, max(card.t, listTop), card.r, min(card.b, sideBody.b)};
        addHit(hitCard, Action::NotePick, a.anchorInvalid ? L"原位置已失效" : L"跳转到此批注", int(storeIdx));

        // Quote snippet
        float textY = card.t + 26.f;
        if (a.kind == NoteKind::Highlight) {
            wstring qtext = a.quoteRedacted ? L"（限制复制，已保存高亮位置）"
                                            : (a.quote.empty() ? L"（高亮选区）" : oneLine(a.quote, 46));
            d.text(qtext, box(card.l + 11, textY, card.width() - 18, 19), 11.8f,
                   a.quoteRedacted ? c.hint : c.ink, 500);
            textY += 20.f;
        }
        // Note preview
        if (!a.note.empty()) {
            d.text(oneLine(a.note, 52), box(card.l + 11, textY, card.width() - 18, 19), 11.5f, c.muted, 400);
        } else if (a.kind == NoteKind::PageNote) {
            d.text(L"（无文字内容，点击编辑）", box(card.l + 11, textY, card.width() - 18, 19), 11.5f, c.hint, 400);
        }

        // Bottom row: color swatches + edit + delete
        float by = card.b - 22.f;
        if (over || active) {
            for (int ciIdx = 0; ciIdx < 5; ++ciIdx) {
                const auto &sw = noteColorInfo(NoteColor(ciIdx));
                Rect sr = box(card.l + 10.f + ciIdx * 17.f, by + 1.f, 15.f, 15.f);
                bool cur = (int(a.color) == ciIdx);
                d.dot(sr.cx(), sr.cy(), cur ? 5.2f : 4.2f, sw.fillLight);
                d.circle(sr.cx(), sr.cy(), cur ? 5.2f : 4.2f, cur ? c.ink : sw.stroke, cur ? 1.4f : 0.9f);
                if (sr.intersects(sideBody)) {
                    addHit({sr.l, max(sr.t, listTop), sr.r, min(sr.b, sideBody.b)},
                           Action::NoteRecolor, wstring(L"改为") + sw.name,
                           int(storeIdx) * 8 + ciIdx, doc && doc->canAnnotate);
                }
            }
            Rect editBtn = box(card.r - 48.f, card.t + 5.f, 20.f, 20.f);
            Rect delBtn = box(card.r - 25.f, card.t + 5.f, 20.f, 20.f);
            if (editBtn.intersects(sideBody)) {
                control({editBtn.l, max(editBtn.t, listTop), editBtn.r, min(editBtn.b, sideBody.b)},
                        Icon::Edit, Action::NoteEditOpen, L"编辑批注", false, doc && doc->canAnnotate, int(storeIdx), 13.f);
            }
            if (delBtn.intersects(sideBody)) {
                control({delBtn.l, max(delBtn.t, listTop), delBtn.r, min(delBtn.b, sideBody.b)},
                        Icon::Trash, Action::NoteDeleteAsk, L"删除批注", false, doc && doc->canAnnotate, int(storeIdx), 13.f);
            }
        } else {
            wstring meta = L"r" + to_wstring(a.revision);
            if (a.updatedAt) meta += L" · " + formatLocalTime(a.updatedAt);
            d.text(meta, box(card.l + 11, by, card.width() - 20, 17), 10.f, c.hint, 400);
        }
    }
    d.releaseClip();
    scrollBar(1, {sidebarW - 12, listTop + 3, sidebarW - 1, sideBody.b - 3},
              sidebarY, sidebarHeight, sideBody.height());
}

void App::paintNoteEditorPopup() {
    auto &c = colors;
    hits.clear();
    const auto *a = notes.find(editingNoteId);
    if (!a) { popup = Popup::None; popupRect = {}; return; }

    d.fill(box(0, 0, W, H), 0x172329, 0, settings.dark ? .6f : .32f);
    float width = min(500.f, W - 32.f);
    bool hasQuote = a->kind == NoteKind::Highlight && (!a->quote.empty() || a->quoteRedacted);
    float height = min(H - 40.f, hasQuote ? 392.f : 326.f);
    auto r = popupRect = box((W - width) / 2.f, (H - height) / 2.f, width, height);
    d.shadow(r, 15, 2.f);
    d.fill(r, c.panel, 15);
    d.border(r, c.border, 15);

    float x = r.l + 22.f;
    float cw = width - 44.f;
    float y = r.t + 16.f;
    wstring title = a->kind == NoteKind::PageNote ? L"页面笔记" : L"高亮与批注";
    d.text(title, box(x, y, cw - 60, 28), 17.5f, c.ink, 650);
    control(box(r.r - 44, r.t + 12, 30, 30), Icon::Close, Action::Cancel, L"取消  Esc", false, true, 0, 17);
    y += 30.f;
    d.text(noteWhereLabel(*a), box(x, y, cw, 20), 11.8f, c.muted, 500);
    y += 24.f;

    if (hasQuote) {
        const auto &ci = noteColorInfo(editingNoteColor);
        Rect qbox = box(x, y, cw, 58.f);
        d.fill(qbox, settings.dark ? 0x2c3038u : 0xf7f4ec, 8);
        d.fill(box(qbox.l + 1, qbox.t + 6, 4, qbox.height() - 12), ci.stroke, 2);
        wstring qt = a->quoteRedacted ? L"（原文档限制复制，未记录原文摘录）" : oneLine(a->quote, 130);
        d.textWrap(qt, box(qbox.l + 12, qbox.t + 6, qbox.width() - 20, qbox.height() - 12),
                   12.f, a->quoteRedacted ? c.hint : c.ink, 400, Align::Left, false, true);
        y += 66.f;
    }

    // Color picker row
    d.text(L"颜色", box(x, y, 40, 28), 12.f, c.muted, 500);
    for (int i = 0; i < 5; ++i) {
        const auto &ci = noteColorInfo(NoteColor(i));
        Rect sw = box(x + 42.f + i * 36.f, y, 28.f, 28.f);
        bool on = (int(editingNoteColor) == i);
        if (on) d.fill(sw, c.focus, 14);
        d.dot(sw.cx(), sw.cy(), on ? 9.5f : 8.5f, ci.fillLight);
        d.circle(sw.cx(), sw.cy(), on ? 9.5f : 8.5f, on ? c.ink : ci.stroke, on ? 2.f : 1.1f);
        addHit(sw, Action::NoteRecolor, ci.name, -100 - i);
    }
    wstring selName = noteColorInfo(editingNoteColor).name;
    d.text(selName, box(x + 230.f, y, 80, 28), 12.f, c.muted, 500);
    y += 36.f;

    // Multi-line Unicode note box
    d.text(L"批注内容（支持多行中文、Emoji，Ctrl + Enter 保存）", box(x, y, cw, 19), 11.5f, c.muted, 500);
    y += 22.f;
    float editH = max(90.f, r.b - 68.f - y);
    Rect field = box(x, y, cw, editH);
    d.fill(field, c.side, 8);
    d.border(field, editSelection == int(Edit::NoteText) ? c.accent : c.border, 8, 1.2f);
    noteTextEdit = field.pad(8, 8);
    if (testing) {
        d.textWrap(editingNoteDraft.empty() ? L"输入你的想法或摘录笔记…" : editingNoteDraft,
                   noteTextEdit, 12.5f, editingNoteDraft.empty() ? c.hint : c.ink, 400, Align::Left, false, true);
    }
    addHit(noteTextEdit, Action::NoteEditOpen, L"", -1);

    // Footer metadata + buttons
    wstring meta = L"r" + to_wstring(a->revision);
    if (a->updatedAt) meta += L" · " + formatLocalTime(a->updatedAt);
    d.text(meta, box(x, r.b - 48, 170, 26), 11.f, c.hint, 400);

    Rect delBtn = box(r.r - 292.f, r.b - 52.f, 74.f, 34.f);
    d.fill(delBtn, highlight(delBtn) ? c.hover : c.panel, 8);
    d.border(delBtn, c.border, 8);
    d.text(L"删除", delBtn, 12.5f, c.accent, 600, Align::Center);
    addHit(delBtn, Action::NoteDeleteAsk, L"删除这条批注", notes.indexById(editingNoteId));

    action(box(r.r - 208.f, r.b - 52.f, 82.f, 34.f), L"取消", Icon::None, Action::Cancel);
    action(box(r.r - 116.f, r.b - 52.f, 94.f, 34.f), L"保存", Icon::Check, Action::NoteSave, true);
}

void App::paintDeleteNotePopup() {
    auto &c = colors;
    hits.clear();
    const auto *a = notes.find(deleteNoteId);
    if (!a) { popup = Popup::None; popupRect = {}; return; }

    d.fill(box(0, 0, W, H), 0x172329, 0, settings.dark ? .6f : .32f);
    float width = 420.f, height = 212.f;
    auto r = popupRect = box((W - width) / 2.f, (H - height) / 2.f, width, height);
    d.shadow(r, 15, 2.f);
    d.fill(r, c.panel, 15);
    d.border(r, c.border, 15);
    float x = r.l + 24.f, y = r.t + 20.f;
    d.text(L"删除这条批注？", box(x, y, width - 74, 30), 18.f, c.ink, 650);
    control(box(r.r - 46, r.t + 14, 32, 32), Icon::Close, Action::Cancel, L"取消  Esc", false, true, 0, 18);
    wstring preview = !a->quote.empty() ? oneLine(a->quote, 44) : (!a->note.empty() ? oneLine(a->note, 44) : noteWhereLabel(*a));
    d.text(preview, box(x, y + 40, width - 48, 26), 13.f, c.ink, 500);
    d.text(L"删除后可通过 Ctrl + Z 或「撤销」恢复，原始文档不受影响。",
           box(x, y + 72, width - 48, 26), 12.f, c.muted);
    action(box(r.r - 216.f, r.b - 58.f, 84.f, 36.f), L"取消", Icon::None, Action::Cancel);
    action(box(r.r - 122.f, r.b - 58.f, 98.f, 36.f), L"确认删除", Icon::Trash, Action::NoteDeleteConfirm, true);
}

void App::paintExportNotesPopup() {
    auto &c = colors;
    hits.clear();
    d.fill(box(0, 0, W, H), 0x172329, 0, settings.dark ? .6f : .32f);
    float width = 440.f, height = 258.f;
    auto r = popupRect = box((W - width) / 2.f, (H - height) / 2.f, width, height);
    d.shadow(r, 15, 2.f);
    d.fill(r, c.panel, 15);
    d.border(r, c.border, 15);
    float x = r.l + 24.f, y = r.t + 18.f;
    size_t count = notes.indicesForBook(currentBookKey()).size();
    d.text(L"导出本书批注", box(x, y, width - 74, 30), 18.f, c.ink, 650);
    control(box(r.r - 46, r.t + 14, 32, 32), Icon::Close, Action::Cancel, L"关闭  Esc", false, true, 0, 18);
    d.text(L"共 " + to_wstring(count) + L" 条批注，保存为 UTF-8 文件且不会覆盖原文档。",
           box(x, y + 34, width - 48, 24), 12.2f, c.muted);

    auto optCard = [&](float cy, const wstring &title, const wstring &desc, int fmt) {
        Rect card = box(x, cy, width - 48, 58.f);
        d.fill(card, highlight(card) ? c.focus : c.side, 10);
        d.border(card, highlight(card) ? c.accent : c.border, 10);
        d.symbol(Icon::Export, card.l + 24, card.cy(), 20, c.accent);
        d.text(title, box(card.l + 46, card.t + 9, card.width() - 60, 22), 13.5f, c.ink, 650);
        d.text(desc, box(card.l + 46, card.t + 31, card.width() - 60, 19), 11.5f, c.muted);
        addHit(card, Action::NoteExportFormat, title, fmt);
    };
    optCard(y + 72.f, L"Markdown 文档 (.md)", L"适合阅读、整理与笔记软件导入（含引用块与多行笔记）", int(ExportFormat::Markdown));
    optCard(y + 140.f, L"JSON 数据 (.json)", L"结构化完整锚点、修订号与时间戳，便于备份与同步", int(ExportFormat::Json));
}

void App::exportNotesDialog(ExportFormat fmt) {
    if (!doc) return;
    setPopup(Popup::None);
    fs::path dest;
    if (testing || quietNative) {
        dest.swap(testSaveChoice);
        if (dest.empty()) return;
    } else if (hwnd) {
        ComPtr<IFileSaveDialog> dialog;
        if (FAILED(CoCreateInstance(CLSID_FileSaveDialog, nullptr, CLSCTX_INPROC_SERVER,
                                    IID_PPV_ARGS(dialog.GetAddressOf())))) {
            notice(L"无法打开保存对话框。", 2600);
            return;
        }
        bool isMd = (fmt == ExportFormat::Markdown);
        COMDLG_FILTERSPEC spec[] = {
            isMd ? COMDLG_FILTERSPEC{L"Markdown 文档", L"*.md"}
                 : COMDLG_FILTERSPEC{L"JSON 数据", L"*.json"}
        };
        dialog->SetTitle(isMd ? L"导出批注为 Markdown" : L"导出批注为 JSON");
        dialog->SetFileTypes(1, spec);
        dialog->SetDefaultExtension(isMd ? L"md" : L"json");
        wstring suggested = sanitizeFileStem(doc->title.empty() ? doc->path.stem().wstring() : doc->title)
            + L"-批注" + (isMd ? L".md" : L".json");
        dialog->SetFileName(suggested.c_str());
        FILEOPENDIALOGOPTIONS opts{};
        dialog->GetOptions(&opts);
        dialog->SetOptions(opts | FOS_OVERWRITEPROMPT | FOS_FORCEFILESYSTEM |
                           FOS_DONTADDTORECENT | FOS_PATHMUSTEXIST);
        if (FAILED(dialog->Show(hwnd))) return;
        ComPtr<IShellItem> item;
        if (FAILED(dialog->GetResult(item.GetAddressOf()))) return;
        PWSTR path = nullptr;
        if (SUCCEEDED(item->GetDisplayName(SIGDN_FILESYSPATH, &path))) {
            dest = fs::path(path);
            CoTaskMemFree(path);
        }
    }
    if (dest.empty()) return;
    string content = (fmt == ExportFormat::Markdown)
        ? notes.exportMarkdown(currentBookKey(), doc->title, doc->path.filename().wstring(),
                               doc->bytes, doc->total(), doc->canCopy)
        : notes.exportJson(currentBookKey(), doc->title, doc->path.filename().wstring(),
                           doc->bytes, doc->total(), doc->canCopy);
    wstring err;
    if (notes.writeExportFile(dest, doc->path, content, err)) {
        notice(L"已导出至 " + dest.filename().wstring(), 3200);
    } else {
        notice(L"导出失败：" + err, 3600);
    }
    redraw();
}

bool App::handleNoteAction(Action act, int arg) {
    switch (act) {
    case Action::NotePanel:
        chooseTab(Tab::Notes);
        refreshNotesView();
        return true;
    case Action::NoteHighlight:
        createHighlightFromSelection(NoteColor(clamp(arg, 0, 4)), false);
        return true;
    case Action::NoteAddOrEdit:
        if (!contextNoteId.empty()) {
            wstring id = contextNoteId;
            contextNoteId.clear();
            openNoteEditor(id);
        } else if (selection.active) {
            createHighlightFromSelection(lastNoteColor, true);
        } else {
            createPageNote(current, true);
        }
        return true;
    case Action::NotePageNote:
        createPageNote(current, true);
        return true;
    case Action::NoteSearchInput:
        requestEdit(Edit::NoteSearch);
        return true;
    case Action::NoteSearchClear:
        noteFilter.search.clear();
        setEntry(Edit::NoteSearch, L"");
        refreshNotesView();
        requestEdit(Edit::NoteSearch);
        return true;
    case Action::NoteFilterColor:
        noteFilter.colorFilter = arg;
        sidebarY = 0;
        refreshNotesView();
        return true;
    case Action::NotePick:
        if (arg >= 0 && size_t(arg) < notes.all().size()) {
            jumpToAnnotation(notes.all()[arg].id);
        }
        return true;
    case Action::NoteEditOpen:
        if (arg >= 0 && size_t(arg) < notes.all().size()) {
            openNoteEditor(notes.all()[arg].id);
        } else if (arg == -1) {
            requestEdit(Edit::NoteText);
        }
        return true;
    case Action::NoteRecolor:
        if (arg <= -100 && arg >= -104) {
            editingNoteColor = NoteColor(-arg - 100);
            redraw();
            return true;
        }
        if (arg >= 0) {
            size_t storeIdx = size_t(arg / 8);
            int cIdx = clamp(arg % 8, 0, 4);
            if (storeIdx < notes.all().size()) {
                if (!doc || !doc->canAnnotate) {
                    notice(L"这份文档限制修改批注。", 2600);
                    return true;
                }
                wstring id = notes.all()[storeIdx].id;
                if (notes.recolor(id, NoteColor(cIdx))) {
                    lastNoteColor = NoteColor(cIdx);
                    queueNotesSave();
                }
            }
        }
        return true;
    case Action::NoteSave:
        commitNoteEditor();
        return true;
    case Action::NoteDeleteAsk:
        if (arg >= 0 && size_t(arg) < notes.all().size()) {
            askDeleteNote(notes.all()[arg].id);
        }
        return true;
    case Action::NoteDeleteConfirm:
        confirmDeleteNote();
        return true;
    case Action::NoteUndo:
        undoDeleteNote();
        return true;
    case Action::NoteExportMenu:
        setPopup(Popup::ExportNotes);
        return true;
    case Action::NoteExportFormat:
        exportNotesDialog(ExportFormat(clamp(arg, 0, 1)));
        return true;
    default:
        return false;
    }
}

bool App::noteKey(UINT vk, bool ctrl, bool shift, bool alt, int edit) {
    (void)alt;
    if (popup == Popup::EditNote) {
        if (vk == VK_ESCAPE) {
            editingNoteId.clear();
            editingNoteIsNew = false;
            setPopup(Popup::None);
            return true;
        }
        if (ctrl && vk == VK_RETURN) {
            commitNoteEditor();
            return true;
        }
        return false;
    }
    if (popup == Popup::DeleteNote) {
        if (vk == VK_ESCAPE) { deleteNoteId.clear(); setPopup(Popup::None); return true; }
        if (vk == VK_RETURN) { confirmDeleteNote(); return true; }
        return true;
    }
    if (popup == Popup::ExportNotes) {
        if (vk == VK_ESCAPE) { setPopup(Popup::None); return true; }
        return true;
    }
    if (edit == int(Edit::NoteSearch)) {
        if (vk == VK_ESCAPE) {
            if (!noteFilter.search.empty()) {
                noteFilter.search.clear();
                setEntry(Edit::NoteSearch, L"");
                refreshNotesView();
            } else {
                clearFocus();
            }
            redraw();
            return true;
        }
        if (vk == VK_RETURN) {
            noteFilter.search = getEntry(Edit::NoteSearch);
            refreshNotesView();
            redraw();
            return true;
        }
        return false;
    }
    if (edit != -1) return false;
    if (!doc) return false;
    if (ctrl && !shift && vk == 'H') {
        if (selection.active) createHighlightFromSelection(lastNoteColor, false);
        else notice(L"请先选择要高亮的文字，或按 Ctrl + N 添加页面笔记。", 2200);
        return true;
    }
    if (ctrl && !shift && vk == 'N') {
        if (selection.active) createHighlightFromSelection(lastNoteColor, true);
        else createPageNote(current, true);
        return true;
    }
    if (ctrl && shift && vk == 'N') {
        chooseTab(Tab::Notes);
        refreshNotesView();
        return true;
    }
    if (ctrl && !shift && vk == 'Z' && notes.canUndo()) {
        undoDeleteNote();
        return true;
    }
    return false;
}

} // namespace desk
