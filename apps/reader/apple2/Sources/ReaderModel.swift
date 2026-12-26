// SPDX-License-Identifier: MIT
import Foundation
import Combine
import CoreGraphics
import CReaderProduct

final class ReaderModel: ObservableObject {
    weak var model: AppModel?
    private var engine: ReaderEngine?
    private var operationToken = 0
    private var activeCancel: HostCancelBox?
    private var viewport = CGSize(width: 720, height: 1040)
    private var viewportWork: DispatchWorkItem?
    private var viewportGeneration = 0
    private var sessionStart: Date?
    private var sessionTurns = 0
    private var pendingSettings: CoreSettings?

    @Published var currentKey: String?
    @Published var frame: ReaderFrame?
    @Published var busy = false
    @Published var statusText = ""
    @Published var errorText = ""

    @Published var searchQuery = ""
    @Published var searchHits: [HostSearchHit] = []
    @Published var searchStatus = "输入文字，在本书中查找"
    @Published var searchRunning = false
    @Published var searchComplete = false
    private var searchCursor: reader_search_cursor?
    private var searchSourceKeyValue: String?
    private var searchGeneration = 0
    private var searchBox: HostCancelBox?

    @Published var navRows: [HostNavigationRow] = []
    @Published var navStatus = "正在读取目录…"
    @Published var navRunning = false
    @Published var navPending: HostNavigationSelection?
    @Published var navHasNext = false
    @Published var navHasPrev = false
    @Published var navIsPageList = false
    private var navParent: UInt64 = UInt64.max
    private var navFirst: UInt64 = 0
    private var navNext: UInt64 = UInt64.max
    private var navParentStack: [(UInt64, UInt64)] = []
    private var navGeneration = 0
    private var navKey: String?
    private var navBox: HostCancelBox?

    func attach(_ model: AppModel) {
        self.model = model
    }

    var canNavigateUp: Bool { !navParentStack.isEmpty }

    private func beginOperation(_ status: String) -> (Int, HostCancelBox)? {
        guard let model, model.runtime != nil, !busy else { return nil }
        activeCancel?.cancel()
        operationToken += 1
        let box = HostCancelBox()
        activeCancel = box
        busy = true
        errorText = ""
        statusText = status
        return (operationToken, box)
    }

    private func runFrameOperation(status: String,
                                   completion: ((Result<Void, Error>) -> Void)? = nil,
                                   _ work: @escaping (ReaderEngine, HostCancelBox) throws -> ReaderFrame) {
        guard let operation = beginOperation(status), let model, let runtime = model.runtime else {
            let error = HostError.invalidInput(busy ? "正在处理上一项操作，请稍候" : "书库尚未就绪")
            completion?(.failure(error))
            return
        }
        let token = operation.0
        let box = operation.1
        let queue = model.engineQueue
        queue.async { [weak self] in
            guard let self else { return }
            do {
                if self.engine == nil { self.engine = ReaderEngine(runtime: runtime) }
                guard let engine = self.engine else { throw HostError.invalidInput("阅读器不可用") }
                let frame = try work(engine, box)
                DispatchQueue.main.async {
                    guard token == self.operationToken else {
                        completion?(.failure(HostError.cancelled))
                        return
                    }
                    self.apply(frame)
                    self.busy = false
                    self.statusText = frame.textNotice ?? "就绪"
                    self.errorText = ""
                    completion?(.success(()))
                    self.consumePendingSettings()
                }
            } catch {
                DispatchQueue.main.async {
                    guard token == self.operationToken else {
                        completion?(.failure(error))
                        return
                    }
                    self.busy = false
                    if let host = error as? HostError, host.isCancelled {
                        self.statusText = "已取消"
                        self.errorText = ""
                    } else {
                        self.errorText = describeError(error)
                        self.statusText = "操作未完成"
                    }
                    completion?(.failure(error))
                }
            }
        }
    }

    private func apply(_ frame: ReaderFrame) {
        self.frame = frame
        self.currentKey = frame.bookKey
        let finished: Bool
        if let total = frame.totalPages {
            finished = total > 0 && frame.pageIndex + 1 >= total
        } else {
            finished = !frame.canNext && frame.progressPermille >= 995
        }
        guard let model, model.settings.saveHistory else { return }
        if frame.usedSyncedPosition {
            let syncedTs = model.book(for: frame.bookKey)?.readingTimestamp ?? 0
            let effectiveTs = max(nowMs(), syncedTs)
            model.recordLocalReadingTimestamp(bookKey: frame.bookKey, timestamp: effectiveTs)
            return
        }
        guard frame.isUserMove else {
            // Ensure uninitialized DataStore rows still capture initial flow/fixed position once
            // without overwriting a newer synced readingUpdatedAt on passive reopen.
            if let existing = model.book(for: frame.bookKey), existing.readingTimestamp == 0 {
                let ts = nowMs()
                if frame.book.isFixed {
                    model.recordProgressSilently(bookKey: frame.bookKey, page: frame.pageIndex,
                                                 totalPages: frame.totalPages ?? 0,
                                                 progressPermille: frame.progressPermille,
                                                 finished: finished, nowMs: ts)
                } else {
                    model.recordFlowProgressSilently(bookKey: frame.bookKey,
                                                     part: max(0, frame.part),
                                                     offset: Int64(max(0, frame.readingOffset)),
                                                     displayPage: frame.pageIndex,
                                                     progressPermille: frame.progressPermille,
                                                     finished: finished, nowMs: ts)
                }
                model.recordLocalReadingTimestamp(bookKey: frame.bookKey, timestamp: ts)
            }
            return
        }
        let ts = nowMs()
        if frame.book.isFixed {
            model.recordProgressSilently(bookKey: frame.bookKey, page: frame.pageIndex,
                                         totalPages: frame.totalPages ?? 0,
                                         progressPermille: frame.progressPermille,
                                         finished: finished, nowMs: ts)
        } else {
            model.recordFlowProgressSilently(bookKey: frame.bookKey,
                                             part: max(0, frame.part),
                                             offset: Int64(max(0, frame.readingOffset)),
                                             displayPage: frame.pageIndex,
                                             progressPermille: frame.progressPermille,
                                             finished: finished, nowMs: ts)
        }
        model.recordLocalReadingTimestamp(bookKey: frame.bookKey, timestamp: ts)
    }

    private func consumePendingSettings() {
        guard !busy, let settings = pendingSettings, let model,
              currentKey != nil, frame != nil else { return }
        pendingSettings = nil
        let dark = model.systemDark
        runFrameOperation(status: "正在应用排版…") { engine, box in
            try engine.applySettings(settings, systemDark: dark, cancel: box)
        }
    }

    func open(book: CoreBook, viewport: CGSize, settings: CoreSettings, systemDark: Bool,
              completion: ((Result<Void, Error>) -> Void)? = nil) {
        guard let model = model, model.runtime != nil else {
            completion?(.failure(ioError("书库尚未就绪")))
            return
        }
        if busy {
            completion?(.failure(HostError.invalidInput("正在处理上一项操作，请稍候")))
            return
        }
        if currentKey == book.key, frame != nil {
            completion?(.success(()))
            return
        }
        let safeViewport = viewport.width > 80 && viewport.height > 80
            ? viewport : CGSize(width: 720, height: 1040)
        self.viewport = safeViewport
        frame = nil
        currentKey = nil
        searchQuery = ""
        searchHits = []
        searchStatus = "输入文字，在本书中查找"
        searchComplete = false
        searchCursor = nil
        searchSourceKeyValue = nil
        navRows = []
        navPending = nil
        navStatus = "正在读取目录…"
        navParentStack = []
        navKey = nil
        sessionStart = nil
        sessionTurns = 0
        pendingSettings = nil
        let localTs = model.localReadingTimestamp(for: book.key)
        runFrameOperation(status: "正在打开…", completion: { [weak self] result in
            if case .success = result {
                self?.sessionStart = Date()
                self?.sessionTurns = 0
            }
            completion?(result)
        }) { engine, box in
            try engine.open(bookID: book.sdkId, key: book.key, viewport: safeViewport,
                            settings: settings, systemDark: systemDark,
                            coreBook: book, localReadingTimestamp: localTs, cancel: box)
        }
    }

    func turn(_ delta: Int, completion: ((Result<Void, Error>) -> Void)? = nil) {
        runFrameOperation(status: delta > 0 ? "正在翻到下一页…" : "正在翻到上一页…",
                          completion: { [weak self] result in
            if case .success = result { self?.sessionTurns += 1 }
            completion?(result)
        }) { engine, box in
            try engine.turn(delta, cancel: box)
        }
    }

    func applySettings(_ settings: CoreSettings, systemDark: Bool) {
        pendingSettings = settings
        consumePendingSettings()
    }

    func updateViewport(_ size: CGSize) {
        guard size.width > 80, size.height > 80 else { return }
        let previous = viewport
        viewport = size
        guard let frame, !frame.book.isFixed, currentKey != nil, !busy else { return }
        guard abs(size.width - previous.width) > 4 || abs(size.height - previous.height) > 4 else { return }
        viewportGeneration += 1
        let generation = viewportGeneration
        viewportWork?.cancel()
        let work = DispatchWorkItem { [weak self] in
            guard let self, self.viewportGeneration == generation, !self.busy,
                  let model = self.model, self.currentKey != nil, self.frame?.book.isFixed == false else {
                return
            }
            let settings = model.settings
            let dark = model.systemDark
            self.runFrameOperation(status: "正在重新排版…") { engine, box in
                try engine.resize(width: Double(size.width), height: Double(size.height),
                                  settings: settings, systemDark: dark, cancel: box)
            }
        }
        viewportWork = work
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.25, execute: work)
    }

    private static func contextWindow(in text: String, localStart: Int, localEnd: Int,
                                      maxScalars: Int = 32,
                                      maxBytes: Int = 128) -> (prefix: String, suffix: String) {
        let utf8 = Array(text.utf8)
        guard localStart >= 0, localEnd >= localStart, localEnd <= utf8.count else {
            return ("", "")
        }
        var pStart = max(0, localStart - maxBytes)
        while pStart < localStart && (utf8[pStart] & 0xC0) == 0x80 { pStart += 1 }
        var sEnd = min(utf8.count, localEnd + maxBytes)
        while sEnd > localEnd && sEnd < utf8.count && (utf8[sEnd] & 0xC0) == 0x80 { sEnd -= 1 }
        let rawPrefix = pStart < localStart
            ? String(decoding: utf8[pStart..<localStart], as: UTF8.self) : ""
        let rawSuffix = localEnd < sEnd
            ? String(decoding: utf8[localEnd..<sEnd], as: UTF8.self) : ""
        // SDK exr_anchor_validate enforces <= 32 Unicode scalars and <= 128 UTF-8 bytes.
        let prefixScalars = Array(rawPrefix.unicodeScalars.suffix(maxScalars))
        let suffixScalars = Array(rawSuffix.unicodeScalars.prefix(maxScalars))
        return (String(String.UnicodeScalarView(prefixScalars)),
                String(String.UnicodeScalarView(suffixScalars)))
    }

    func saveAnnotation(kind: AnnotationKind, color: Int, note: String, quote: String,
                        start: Int, end: Int, context: ReaderSelectionContext,
                        quoteRedacted: Bool = false,
                        completion: ((Result<Void, Error>) -> Void)? = nil) {
        guard let model, !busy, let activeFrame = frame, context == activeFrame.selection,
              start >= context.baseOffset, end > start,
              end - context.baseOffset <= context.text.utf8.count else {
            let error = HostError.invalidInput("选文已失效，请重新选择文字")
            errorText = error.errorDescription ?? "选文已失效"
            completion?(.failure(error))
            return
        }
        guard let operation = beginOperation("正在保存\(kind.title)…") else {
            completion?(.failure(HostError.invalidInput("正在处理上一项操作，请稍候")))
            return
        }
        let token = operation.0
        let box = operation.1
        let key = activeFrame.bookKey
        let page = activeFrame.pageIndex
        let isFlow = !activeFrame.book.isFixed
        let partIndex = isFlow ? max(0, context.part) : -1
        let localStart = start - context.baseOffset
        let localEnd = end - context.baseOffset
        let ctx = quoteRedacted ? (prefix: "", suffix: "") :
            Self.contextWindow(in: context.text, localStart: localStart, localEnd: localEnd)
        let chapter = context.path
        let pageLabel = activeFrame.location
        statusText = "正在保存\(kind.title)…"
        let queue = model.engineQueue
        queue.async { [weak self] in
            guard let self else { return }
            do {
                guard let engine = self.engine else { throw HostError.invalidInput("阅读器不可用") }
                let comment = note.isEmpty
                    ? (quoteRedacted ? kind.title : (kind == .highlight ? "摘录：\(quote)" : "笔记：\(quote)"))
                    : note
                let sdkNoteID = try engine.addSDKNote(start: start, end: end, comment: comment,
                                                      context: context, cancel: box)
                _ = try model.addAnnotationExtendedCore(
                    bookKey: key, kind: kind.rawValue, color: color,
                    page: page, endPage: page,
                    start: Int64(start), end: Int64(end),
                    isFlow: isFlow, part: partIndex,
                    byteStart: isFlow ? Int64(start) : 0,
                    byteEnd: isFlow ? Int64(end) : 0,
                    charStart: isFlow ? 0 : Int64(start),
                    charEnd: isFlow ? 0 : Int64(end),
                    pageLabel: pageLabel, chapter: chapter,
                    prefix: ctx.prefix, suffix: ctx.suffix,
                    quoteRedacted: quoteRedacted,
                    quote: quoteRedacted ? "" : quote,
                    note: note, sdkNoteId: sdkNoteID)
                DispatchQueue.main.async {
                    guard token == self.operationToken else {
                        completion?(.failure(HostError.cancelled))
                        return
                    }
                    self.busy = false
                    self.statusText = "已保存\(kind.title)"
                    self.errorText = ""
                    model.refreshCoreState()
                    completion?(.success(()))
                    self.consumePendingSettings()
                }
            } catch {
                DispatchQueue.main.async {
                    guard token == self.operationToken else {
                        completion?(.failure(error))
                        return
                    }
                    self.busy = false
                    let cancelled = (error as? HostError)?.isCancelled == true
                    self.errorText = cancelled ? "" : describeError(error)
                    self.statusText = cancelled ? "已取消" : "保存标注失败"
                    completion?(.failure(error))
                }
            }
        }
    }

    func addBookmark(label: String = "", completion: ((Result<Void, Error>) -> Void)? = nil) {
        guard let model, !busy, let activeFrame = frame, currentKey != nil else {
            completion?(.failure(ioError("请先打开书籍")))
            return
        }
        guard let operation = beginOperation("正在添加书签…") else {
            completion?(.failure(HostError.invalidInput("正在处理上一项操作，请稍候")))
            return
        }
        let token = operation.0
        let box = operation.1
        let key = activeFrame.bookKey
        let isFlow = !activeFrame.book.isFixed
        let partIndex = isFlow ? max(0, activeFrame.part) : -1
        let offset = isFlow ? Int64(max(0, activeFrame.readingOffset)) : 0
        let noteLabel = label.isEmpty ? (isFlow ? activeFrame.location : "") : label
        let queue = model.engineQueue
        queue.async { [weak self] in
            guard let self else { return }
            do {
                guard let engine = self.engine else { throw HostError.invalidInput("阅读器不可用") }
                let sdkNoteID = try engine.addBookmarkNote(cancel: box)
                _ = try model.addAnnotationExtendedCore(
                    bookKey: key, kind: AnnotationKind.bookmark.rawValue,
                    color: 0, page: activeFrame.pageIndex, endPage: activeFrame.pageIndex,
                    start: offset, end: offset,
                    isFlow: isFlow, part: partIndex,
                    byteStart: offset, byteEnd: offset,
                    charStart: 0, charEnd: 0,
                    pageLabel: activeFrame.location,
                    chapter: activeFrame.path,
                    prefix: "", suffix: "",
                    quoteRedacted: false, quote: "", note: noteLabel,
                    sdkNoteId: sdkNoteID)
                DispatchQueue.main.async {
                    guard token == self.operationToken else {
                        completion?(.failure(HostError.cancelled))
                        return
                    }
                    self.busy = false
                    self.statusText = "已添加书签"
                    self.errorText = ""
                    model.refreshCoreState()
                    completion?(.success(()))
                    self.consumePendingSettings()
                }
            } catch {
                DispatchQueue.main.async {
                    guard token == self.operationToken else {
                        completion?(.failure(error))
                        return
                    }
                    self.busy = false
                    self.errorText = describeError(error)
                    self.statusText = "添加书签失败"
                    completion?(.failure(error))
                }
            }
        }
    }

    func redactAnnotation(_ annotation: CoreAnnotation,
                          completion: ((Result<Void, Error>) -> Void)? = nil) {
        guard let model else {
            completion?(.failure(ioError("模型不可用")))
            return
        }
        do {
            try model.setAnnotationRedactedCore(id: annotation.id)
            model.refreshCoreState()
            completion?(.success(()))
        } catch {
            errorText = describeError(error)
            completion?(.failure(error))
        }
    }

    func updateAnnotation(_ annotation: CoreAnnotation, color: Int, note: String,
                          completion: ((Result<Void, Error>) -> Void)? = nil) {
        guard let model, !busy else {
            completion?(.failure(HostError.invalidInput("正在处理上一项操作，请稍候")))
            return
        }
        guard let operation = beginOperation("正在更新标注…") else {
            completion?(.failure(HostError.invalidInput("正在处理上一项操作，请稍候")))
            return
        }
        let token = operation.0
        let box = operation.1
        let queue = model.engineQueue
        queue.async { [weak self] in
            guard let self else { return }
            do {
                if annotation.sdkNoteId > 0, let engine = self.engine {
                    let text: String
                    if !note.isEmpty {
                        text = note
                    } else if annotation.isQuoteRedacted || annotation.quote.isEmpty {
                        text = annotation.kind == AnnotationKind.bookmark.rawValue ? "书签" : annotation.kindTitle
                    } else {
                        text = "摘录：\(annotation.quote)"
                    }
                    try engine.updateSDKNote(noteID: annotation.sdkNoteId, text: text, cancel: box)
                }
                try model.updateAnnotationCore(id: annotation.id, color: color, note: note)
                DispatchQueue.main.async {
                    guard token == self.operationToken else {
                        completion?(.failure(HostError.cancelled))
                        return
                    }
                    self.busy = false
                    self.statusText = "标注已更新"
                    self.errorText = ""
                    model.refreshCoreState()
                    completion?(.success(()))
                    self.consumePendingSettings()
                }
            } catch {
                DispatchQueue.main.async {
                    guard token == self.operationToken else {
                        completion?(.failure(error))
                        return
                    }
                    self.busy = false
                    self.errorText = describeError(error)
                    self.statusText = "更新标注失败"
                    completion?(.failure(error))
                }
            }
        }
    }

    func deleteAnnotation(_ annotation: CoreAnnotation,
                          completion: ((Result<Void, Error>) -> Void)? = nil) {
        guard let model, !busy else {
            completion?(.failure(HostError.invalidInput("正在处理上一项操作，请稍候")))
            return
        }
        guard let operation = beginOperation("正在删除标注…") else {
            completion?(.failure(HostError.invalidInput("正在处理上一项操作，请稍候")))
            return
        }
        let token = operation.0
        let box = operation.1
        let belongsToOpenBook = annotation.bookKey == currentKey
        let queue = model.engineQueue
        queue.async { [weak self] in
            guard let self else { return }
            do {
                if annotation.sdkNoteId > 0, belongsToOpenBook, let engine = self.engine {
                    try engine.deleteSDKNote(noteID: annotation.sdkNoteId, cancel: box)
                }
                try model.removeAnnotationCore(id: annotation.id)
                DispatchQueue.main.async {
                    guard token == self.operationToken else {
                        completion?(.failure(HostError.cancelled))
                        return
                    }
                    self.busy = false
                    self.statusText = "标注已删除"
                    self.errorText = ""
                    model.refreshCoreState()
                    completion?(.success(()))
                    self.consumePendingSettings()
                }
            } catch {
                DispatchQueue.main.async {
                    guard token == self.operationToken else {
                        completion?(.failure(error))
                        return
                    }
                    self.busy = false
                    self.errorText = describeError(error)
                    self.statusText = "删除标注失败"
                    completion?(.failure(error))
                }
            }
        }
    }

    func jumpToAnnotation(_ annotation: CoreAnnotation,
                          completion: ((Result<Void, Error>) -> Void)? = nil) {
        guard !busy, currentKey == annotation.bookKey else {
            completion?(.failure(HostError.invalidInput("标注不属于当前书籍")))
            return
        }
        runFrameOperation(status: "正在定位标注…", completion: completion) { engine, box in
            try engine.jump(to: annotation, cancel: box)
        }
    }

    // MARK: - Search

    func prepareSearch() {
        searchBox?.cancel()
        searchGeneration += 1
        searchHits = []
        searchComplete = false
        searchCursor = nil
        searchSourceKeyValue = nil
        searchRunning = false
        searchStatus = "输入文字，在本书中查找"
    }

    func searchQueryChanged() {
        searchBox?.cancel()
        searchGeneration += 1
        searchHits = []
        searchComplete = false
        searchCursor = nil
        searchSourceKeyValue = nil
        searchRunning = false
        searchStatus = "输入文字，在本书中查找"
    }

    func findInBook(restart: Bool = true, completion: ((Result<Int, Error>) -> Void)? = nil) {
        guard let model, !busy, currentKey != nil, let activeFrame = frame else {
            completion?(.failure(HostError.invalidInput("请先打开书籍")))
            return
        }
        let query = searchQuery
        guard !query.isEmpty, query.utf8.count <= 4096, !query.utf8.contains(0) else {
            let error = HostError.invalidInput("请输入 1 到 4096 字节的查找文字")
            searchStatus = error.errorDescription ?? "查找文字无效"
            completion?(.failure(error))
            return
        }
        searchBox?.cancel()
        searchGeneration += 1
        let generation = searchGeneration
        let box = HostCancelBox()
        searchBox = box
        searchRunning = true
        searchStatus = "正在查找…"
        let resume: reader_search_cursor? = restart ? nil : searchCursor
        let expectedKey = restart ? nil : searchSourceKeyValue
        let bookID = activeFrame.book.id
        let queue = model.engineQueue
        queue.async { [weak self] in
            guard let self else { return }
            do {
                guard let engine = self.engine, engine.currentBookID == bookID else {
                    throw HostError.invalidInput("书籍已切换，请重新查找")
                }
                let (batch, key) = try engine.search(query: query, resume: resume, cancel: box)
                DispatchQueue.main.async {
                    guard generation == self.searchGeneration else {
                        completion?(.failure(HostError.cancelled))
                        return
                    }
                    if let expectedKey, expectedKey != key {
                        self.searchRunning = false
                        self.searchStatus = "原件身份已变化，请重新查找"
                        completion?(.failure(HostError.invalidInput("原件身份已变化")))
                        return
                    }
                    if !batch.hits.isEmpty || self.searchCursor == nil {
                        self.searchHits = batch.hits
                    }
                    self.searchCursor = batch.next
                    self.searchSourceKeyValue = key
                    self.searchComplete = batch.complete
                    self.searchRunning = false
                    if self.searchHits.isEmpty && batch.complete {
                        self.searchStatus = "没有匹配结果"
                    } else {
                        let suffix = batch.complete ? " · 已查找完毕" : " · 还可继续查找"
                        self.searchStatus = "本批 \(self.searchHits.count) 项\(suffix)"
                    }
                    completion?(.success(batch.hits.count))
                }
            } catch {
                DispatchQueue.main.async {
                    guard generation == self.searchGeneration else {
                        completion?(.failure(error))
                        return
                    }
                    self.searchRunning = false
                    let cancelled = (error as? HostError)?.isCancelled == true
                    self.searchStatus = cancelled ? "已取消，可从上一批继续" : describeError(error)
                    completion?(.failure(error))
                }
            }
        }
    }

    func selectSearchHit(_ hit: HostSearchHit, completion: ((Result<Void, Error>) -> Void)? = nil) {
        guard let activeFrame = frame, hit.bookID == activeFrame.book.id else {
            completion?(.failure(HostError.invalidInput("搜索目标不属于当前书籍")))
            return
        }
        runFrameOperation(status: "正在定位选文…", completion: completion) { engine, box in
            try engine.jump(to: hit, cancel: box)
        }
    }

    // MARK: - Table of contents

    func prepareNavigation(completion: ((Result<Void, Error>) -> Void)? = nil) {
        navPending = nil
        navRows = []
        navParentStack = []
        navHasNext = false
        navHasPrev = false
        navParent = UInt64.max
        navFirst = 0
        navNext = UInt64.max
        loadNavigation(parent: UInt64.max, first: 0, completion: completion)
    }

    func loadNavigation(parent: UInt64, first: UInt64,
                        completion: ((Result<Void, Error>) -> Void)? = nil) {
        guard let model, currentKey != nil, frame != nil else {
            completion?(.failure(HostError.invalidInput("请先打开书籍")))
            return
        }
        navBox?.cancel()
        navGeneration += 1
        let generation = navGeneration
        let box = HostCancelBox()
        navBox = box
        navRunning = true
        navPending = nil
        navStatus = "正在读取目录…"
        let activeBookID = frame?.book.id
        let queue = model.engineQueue
        queue.async { [weak self] in
            guard let self else { return }
            do {
                guard let engine = self.engine, engine.currentBookID == activeBookID else {
                    throw HostError.invalidInput("书籍已切换")
                }
                let page = try engine.navigationPage(parent: parent, first: first, cancel: box)
                let key = engine.searchSourceKey
                DispatchQueue.main.async {
                    guard generation == self.navGeneration else {
                        completion?(.failure(HostError.cancelled))
                        return
                    }
                    self.navRows = page.rows
                    self.navParent = page.parent
                    self.navFirst = page.first
                    self.navNext = page.next
                    self.navIsPageList = page.pages
                    self.navHasPrev = page.first > 0
                    self.navHasNext = page.next != UInt64.max
                    self.navKey = key
                    self.navRunning = false
                    if page.pages {
                        self.navStatus = "按页入口 · 非作者目录"
                    } else if page.total == 0 {
                        self.navStatus = "本书没有作者目录"
                    } else {
                        self.navStatus = "本页 \(page.rows.count) 项 · 共 \(page.total) 项"
                    }
                    completion?(.success(()))
                }
            } catch {
                DispatchQueue.main.async {
                    guard generation == self.navGeneration else {
                        completion?(.failure(error))
                        return
                    }
                    self.navRunning = false
                    let cancelled = (error as? HostError)?.isCancelled == true
                    self.navStatus = cancelled ? "已取消，保留当前页面" : describeError(error)
                    completion?(.failure(error))
                }
            }
        }
    }

    func loadNextNavigationBatch() {
        guard navHasNext else { return }
        loadNavigation(parent: navParent, first: navNext)
    }

    func loadPreviousNavigationBatch() {
        guard navHasPrev else { return }
        loadNavigation(parent: navParent, first: navFirst >= 32 ? navFirst - 32 : 0)
    }

    func openNavigationChildren(row: HostNavigationRow) {
        navParentStack.append((navParent, navFirst))
        loadNavigation(parent: row.index, first: 0)
    }

    func navigationBack() {
        guard let previous = navParentStack.popLast() else { return }
        loadNavigation(parent: previous.0, first: previous.1)
    }

    func selectNavigation(row: UInt64, explicitPart: UInt64 = UInt64.max,
                          acceptPart: Bool = false, cfi: String = "",
                          completion: ((Result<Void, Error>) -> Void)? = nil) {
        guard let model, currentKey != nil, let activeBookID = frame?.book.id else {
            completion?(.failure(HostError.invalidInput("请先打开书籍")))
            return
        }
        guard let operation = beginOperation("正在核对目录目标…") else {
            completion?(.failure(HostError.invalidInput("正在处理上一项操作，请稍候")))
            return
        }
        let token = operation.0
        let box = operation.1
        let queue = model.engineQueue
        queue.async { [weak self] in
            guard let self else { return }
            do {
                guard let engine = self.engine, engine.currentBookID == activeBookID else {
                    throw HostError.invalidInput("书籍已切换")
                }
                let selection = try engine.navigationResolve(row: row, explicitPart: explicitPart,
                                                             cfi: cfi, cancel: box)
                let status = selection.resolution.status
                if status == READER_NAVIGATION_AMBIGUOUS ||
                    (status == READER_NAVIGATION_PART_ONLY && !acceptPart) {
                    DispatchQueue.main.async {
                        guard token == self.operationToken else {
                            completion?(.failure(HostError.cancelled))
                            return
                        }
                        self.busy = false
                        self.navRunning = false
                        self.navPending = selection
                        if status == READER_NAVIGATION_AMBIGUOUS {
                            self.navStatus = "章节路径重复，请选择具体位置"
                        } else {
                            self.navStatus = "片段不存在，是否打开本章开头？"
                        }
                        completion?(.success(()))
                        self.consumePendingSettings()
                    }
                    return
                }
                guard let jumped = try engine.jump(to: selection, cancel: box) else {
                    throw HostError.invalidInput("目录目标不可用，保留当前页面")
                }
                DispatchQueue.main.async {
                    guard token == self.operationToken else {
                        completion?(.failure(HostError.cancelled))
                        return
                    }
                    self.apply(jumped)
                    self.navPending = nil
                    self.navRunning = false
                    self.busy = false
                    self.statusText = jumped.textNotice ?? "已定位目录目标"
                    self.errorText = ""
                    completion?(.success(()))
                    self.consumePendingSettings()
                }
            } catch {
                DispatchQueue.main.async {
                    guard token == self.operationToken else {
                        completion?(.failure(error))
                        return
                    }
                    self.busy = false
                    let cancelled = (error as? HostError)?.isCancelled == true
                    self.errorText = cancelled ? "" : describeError(error)
                    self.statusText = cancelled ? "已取消" : "目录定位失败"
                    completion?(.failure(error))
                }
            }
        }
    }

    // MARK: - Session persistence

    func flushReadingSession() {
        guard let key = currentKey ?? frame?.bookKey, let activeFrame = frame, let model else { return }
        let start = sessionStart ?? Date()
        let seconds = max(0, Int(Date().timeIntervalSince(start)))
        let turns = sessionTurns
        guard seconds > 0 || turns > 0 else { return }
        sessionStart = Date()
        sessionTurns = 0
        let coreBook = model.book(for: key)
        model.addReadingStats(bookKey: key, title: coreBook?.title ?? activeFrame.book.title,
                              format: coreBook?.format ?? activeFrame.book.formatLabel.lowercased(),
                              totalPages: activeFrame.totalPages ?? 0,
                              page: activeFrame.pageIndex, seconds: seconds, pageTurns: turns)
    }

    func persistCurrentAsync() {
        guard let model, currentKey != nil else { return }
        let queue = model.engineQueue
        queue.async { [weak self] in
            if let engine = self?.engine { try? engine.persistCurrent() }
        }
    }

    func close(completion: (() -> Void)? = nil) {
        flushReadingSession()
        viewportWork?.cancel()
        viewportGeneration += 1
        operationToken += 1
        let token = operationToken
        activeCancel?.cancel()
        searchBox?.cancel()
        navBox?.cancel()
        searchGeneration += 1
        navGeneration += 1
        searchRunning = false
        navRunning = false
        busy = true
        statusText = "正在保存阅读位置…"
        guard let model else {
            cleanupAfterClose()
            completion?()
            return
        }
        let queue = model.engineQueue
        queue.async { [weak self] in
            var failure: Error?
            if let engine = self?.engine {
                do { try engine.persistCurrent() } catch { failure = error }
                engine.close()
            }
            DispatchQueue.main.async {
                guard let self else { completion?(); return }
                if token == self.operationToken {
                    self.busy = false
                }
                self.cleanupAfterClose()
                if let failure { self.model?.errorText = describeError(failure) }
                completion?()
            }
        }
    }

    private func cleanupAfterClose() {
        frame = nil
        currentKey = nil
        busy = false
        statusText = ""
        errorText = ""
        searchQuery = ""
        searchHits = []
        searchComplete = false
        searchCursor = nil
        searchSourceKeyValue = nil
        searchRunning = false
        searchStatus = "输入文字，在本书中查找"
        navRows = []
        navPending = nil
        navRunning = false
        navKey = nil
        navParentStack = []
        navStatus = "正在读取目录…"
        sessionStart = nil
        sessionTurns = 0
        pendingSettings = nil
    }

    func cancelWork() {
        activeCancel?.cancel()
        searchBox?.cancel()
        navBox?.cancel()
        statusText = "正在取消…"
    }
}
