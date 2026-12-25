// SPDX-License-Identifier: MIT
import Foundation
import Combine
import CoreGraphics
import UniformTypeIdentifiers
import CReaderProduct

final class AppModel: ObservableObject {
    static var automationResetRequested: Bool {
        ProcessInfo.processInfo.environment["EXR2_AUTOMATION_RESET"] == "1" ||
            CommandLine.arguments.contains("--exreader2-reset")
    }

    let rootURL: URL
    let engineQueue = DispatchQueue(label: "org.exreader.reader2.engine")
    let core: EXR2CoreBridge?
    let accounts: HostAccounts
    let reader: ReaderModel
    private(set) var runtime: AppRuntime?

    @Published private(set) var ready = false
    @Published private(set) var busy = false
    @Published private(set) var statusText = "正在准备书库…"
    @Published var errorText = ""
    @Published var startupError = ""
    @Published var transientMessage = ""
    @Published private(set) var settings = CoreSettings.defaults
    @Published private(set) var books: [CoreBook] = []
    @Published private(set) var annotations: [CoreAnnotation] = []
    @Published private(set) var shelfKeys: [String] = []
    @Published var shelfFilter = 0 { didSet { refreshShelf() } }
    @Published var shelfSort = 0 { didSet { refreshShelf() } }
    @Published var shelfAscending = false { didSet { refreshShelf() } }
    @Published var shelfQuery = "" { didSet { refreshShelf() } }
    @Published var openedBookKey: String?
    @Published private(set) var covers: [String: Data] = [:]
    @Published var systemDark = false
    @Published private(set) var statsReport: CoreStatsReport?
    @Published private(set) var cloudBooks: [HostShelfBook] = []
    @Published private(set) var syncConfigured = false
    @Published private(set) var syncPreparing = false
    @Published private(set) var syncRunning = false
    @Published private(set) var syncStatus = "默认离线；未配置云盘"
    @Published var syncMessage = ""
    @Published private(set) var portableSyncStatus = PortableSyncStatus.empty
    @Published private(set) var portableSyncRunning = false
    @Published var portableSyncMessage = ""
    @Published var portableSyncError = ""
    @Published var importingSyncSnapshot = false
    @Published var selectingSyncFolder = false
    @Published var exporting = false
    @Published private(set) var exportData = Data()
    @Published private(set) var exportFile: URL?
    @Published private(set) var exportFilename = "EXReader2-export.txt"
    @Published private(set) var exportUTType: UTType = .data
    @Published var importingFiles = false

    let syncCredentials = SyncCredentialStore()
    private let syncQueue = DispatchQueue(label: "org.exreader.reader2.portable-sync")
    private let localReadingTimestampsKey = "EXR2LocalReadingTimestamps"
    private var localReadingTimestamps: [String: Int64] = [:]
    private var started = false
    private var pendingOpenURLs: [URL] = []
    private var cancelBox: HostCancelBox?
    private var syncCancel: HostCancelBox?
    private var syncSession: HostAccountSession?
    private var activeDavTransport: PortableSyncDavTransport?
    private var activeSyncFolderURL: URL?

    init() {
        let base = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask).first
            ?? FileManager.default.temporaryDirectory
        let root = base.appendingPathComponent("EXReader2", isDirectory: true)
        if Self.automationResetRequested {
            try? FileManager.default.removeItem(at: root)
        }
        try? FileManager.default.createDirectory(at: root, withIntermediateDirectories: true,
                                                  attributes: [.posixPermissions: 0o700])
        rootURL = root
        let coreDirectory = root.appendingPathComponent("core", isDirectory: true)
        try? FileManager.default.createDirectory(at: coreDirectory, withIntermediateDirectories: true,
                                                  attributes: [.posixPermissions: 0o700])
        var openedCore: EXR2CoreBridge?
        var openingError = ""
        do {
            openedCore = try EXR2CoreBridge(directory: coreDirectory.path)
        } catch {
            openingError = describeError(error)
        }
        core = openedCore
        startupError = openingError
        accounts = HostAccounts(folder: root)
        let readerObject = ReaderModel()
        reader = readerObject
        syncConfigured = accounts.current != nil
        readerObject.attach(self)
        if core != nil {
            loadLocalReadingTimestamps()
            refreshCoreState()
            refreshPortableSyncStatus()
        }
    }

    var importContentTypes: [UTType] {
        var types: [UTType] = [.data]
        for ext in ["pdf", "epub", "cbz", "txt", "html", "htm", "xhtml", "fb2", "fbz",
                    "docx", "rtf", "mobi", "prc", "azw", "azw3", "kf8", "ppt", "pptx"] {
            if let type = UTType(filenameExtension: ext), !types.contains(type) {
                types.append(type)
            }
        }
        return types
    }

    var shelfBooks: [CoreBook] {
        let byKey = Dictionary(uniqueKeysWithValues: books.map { ($0.key, $0) })
        return shelfKeys.compactMap { byKey[$0] }
    }

    var themePalette: ResolvedTheme {
        ResolvedTheme.resolve(preset: settings.theme, systemDark: systemDark)
    }

    func retryStartup() {
        guard !ready, core != nil else { return }
        startupError = ""
        errorText = ""
        started = false
        start()
    }

    func start() {
        guard !started else { return }
        if !startupError.isEmpty {
            errorText = startupError
            statusText = "客户端核心不可用"
            return
        }
        guard let bridge = core else {
            errorText = "客户端核心不可用"
            statusText = "初始化失败"
            return
        }
        started = true
        busy = true
        errorText = ""
        statusText = "正在准备书库…"
        let root = rootURL
        let queue = engineQueue
        queue.async {
            do {
                for folder in ["", "import-staging", "sync-originals", "exports"] {
                    let path = folder.isEmpty ? root : root.appendingPathComponent(folder, isDirectory: true)
                    try FileManager.default.createDirectory(at: path, withIntermediateDirectories: true,
                                                            attributes: [.posixPermissions: 0o700])
                }
                guard let migration = Bundle.main.url(forResource: "reader-catalog-v1", withExtension: "sql") else {
                    throw HostError.invalidInput("缺少产品书库迁移资源")
                }
                let catalog = try HostCatalog(path: root.appendingPathComponent("reader-catalog.db"),
                                              migrationURL: migration, ownerQueue: queue)
                let library = try HostLibrary(path: root.appendingPathComponent("library.sqlite"))
                try HostImportCopy.discardInterrupted(in: root.appendingPathComponent("import-staging", isDirectory: true))
                guard let fontURL = Bundle.main.url(forResource: "Reader", withExtension: "otf") else {
                    throw HostError.invalidInput("缺少内置中文字体 Reader.otf")
                }
                let fontData = try Data(contentsOf: fontURL)
                let font = try HostFont(data: fontData)
                let fontSHA = sha256Hex(fontData)
                let runtime = AppRuntime(root: root, library: library, catalog: catalog, font: font,
                                         fontData: fontData, fontSHA: fontSHA)
                let sdkBooks = try library.books()
                let repairProblems = try HostImportPublication.perform {
                    try catalog.repairMissing(library: library,
                                              books: sdkBooks.filter { !$0.isSlideDeck }, cancel: nil)
                }
                var cachedCovers: [String: Data] = [:]
                for book in sdkBooks {
                    guard let fingerprint = try? library.sourceFingerprint(book: book) else { continue }
                    let key = fingerprint.format + ":" + fingerprint.sha256
                    _ = try? bridge.upsertBook(sha256: fingerprint.sha256, title: book.title,
                                               author: book.author, format: fingerprint.format,
                                               bytes: fingerprint.bytes, sdkId: book.id, nowMs: nowMs())
                    var cover = library.coverData(bookID: book.id)
                    if cover == nil && book.isSlideDeck {
                        cover = library.generateAndStoreFirstPageCover(bookID: book.id, font: font)
                    }
                    if let cover {
                        cachedCovers[key] = cover
                    }
                }
                _ = try? bridge.save()
                let cloudRows = Self.loadCloudBooks(from: catalog)
                DispatchQueue.main.async {
                    self.runtime = runtime
                    self.covers = cachedCovers
                    self.cloudBooks = cloudRows
                    self.syncConfigured = self.accounts.current != nil
                    if self.syncConfigured {
                        self.syncStatus = "已配置云盘账号；同步仅在手动点击时发起"
                    } else {
                        self.syncStatus = "默认离线；未配置云盘"
                    }
                    self.refreshCoreState()
                    self.ready = true
                    self.busy = false
                    if repairProblems.isEmpty {
                        self.statusText = "书库已就绪"
                    } else {
                        self.statusText = "书籍已保留；索引待修复"
                        self.errorText = "产品索引待修复：" + repairProblems.joined(separator: "；")
                    }
                    if !self.pendingOpenURLs.isEmpty {
                        let urls = self.pendingOpenURLs
                        self.pendingOpenURLs = []
                        self.importFiles(urls)
                    }
                }
            } catch {
                DispatchQueue.main.async {
                    self.errorText = describeError(error)
                    self.startupError = self.errorText
                    self.statusText = "初始化失败"
                    self.busy = false
                    self.ready = false
                }
            }
        }
    }

    func refreshCoreState() {
        guard let core else { return }
        let json = core.snapshotJson()
        guard let data = json.data(using: .utf8),
              let snapshot = try? JSONDecoder().decode(CoreSnapshot.self, from: data) else {
            errorText = "客户端状态无法读取"
            return
        }
        settings = snapshot.settings
        books = snapshot.books
        annotations = snapshot.annotations
        if snapshot.corrupt && !snapshot.notice.isEmpty {
            transientMessage = snapshot.notice
        }
        refreshShelf()
    }

    func refreshShelf() {
        guard let core else {
            shelfKeys = []
            return
        }
        let json = core.shelfJson(filter: shelfFilter, sort: shelfSort,
                                  ascending: shelfAscending, query: shelfQuery)
        if let data = json.data(using: .utf8),
           let keys = try? JSONDecoder().decode([String].self, from: data) {
            shelfKeys = keys
        } else {
            shelfKeys = []
        }
    }

    func book(for key: String?) -> CoreBook? {
        guard let key else { return nil }
        return books.first(where: { $0.key == key })
    }

    func annotations(for bookKey: String?) -> [CoreAnnotation] {
        guard let bookKey else { return [] }
        return annotations.filter { $0.bookKey == bookKey }
    }

    func coverImage(for book: CoreBook) -> CGImage? {
        guard let data = covers[book.key] else { return nil }
        return decodeCGImage(data)
    }

    func openBook(_ book: CoreBook) {
        guard ready, !busy, book.sdkId > 0 else { return }
        errorText = ""
        openedBookKey = book.key
    }

    func closeCurrentBook(completion: (() -> Void)? = nil) {
        reader.close { [weak self] in
            guard let self else { completion?(); return }
            self.openedBookKey = nil
            self.refreshCoreState()
            completion?()
        }
    }

    func handleImportSelection(_ result: Result<[URL], Error>) {
        importingFiles = false
        switch result {
        case .success(let urls):
            importFiles(urls)
        case .failure(let error):
            let nsError = error as NSError
            if nsError.code != NSUserCancelledError {
                errorText = describeError(error)
            }
        }
    }

    func handleOpenURL(_ url: URL) {
        guard url.isFileURL else {
            transientMessage = "仅支持打开本地书籍文件"
            return
        }
        if !ready {
            pendingOpenURLs.append(url)
            return
        }
        importFiles([url])
    }

    func importFiles(_ urls: [URL], completion: ((Result<[CoreBook], Error>) -> Void)? = nil) {
        guard !urls.isEmpty else {
            completion?(.success([]))
            return
        }
        guard ready, let runtime, let core else {
            let error = ioError("书库尚未就绪")
            errorText = error.localizedDescription
            completion?(.failure(error))
            return
        }
        guard !busy else {
            let error = ioError("正在处理上一项操作，请稍候")
            transientMessage = error.localizedDescription
            completion?(.failure(error))
            return
        }
        busy = true
        errorText = ""
        statusText = "正在导入 \(urls.count) 件…"
        let box = HostCancelBox()
        cancelBox = box
        let root = rootURL
        let queue = engineQueue
        queue.async {
            var keys: [String] = []
            var newCovers: [String: Data] = [:]
            var failure: Error?
            for url in urls {
                do {
                    try box.check()
                    let outcome = try importBookFile(url: url, root: root, runtime: runtime,
                                                     core: core, cancel: box)
                    keys.append(outcome.key)
                    if let cover = outcome.cover { newCovers[outcome.key] = cover }
                } catch {
                    failure = error
                    break
                }
            }
            DispatchQueue.main.async {
                self.busy = false
                self.covers.merge(newCovers) { _, new in new }
                self.refreshCoreState()
                if let failure {
                    let cancelled = (failure as? HostError)?.isCancelled == true
                    self.errorText = cancelled ? "" : describeError(failure)
                    self.statusText = cancelled ? "已取消导入" : "导入失败"
                    if !cancelled { self.transientMessage = self.errorText }
                    completion?(.failure(failure))
                } else {
                    let imported = keys.compactMap { key in self.books.first(where: { $0.key == key }) }
                    self.statusText = "已导入 \(imported.count) 本"
                    self.transientMessage = self.statusText
                    completion?(.success(imported))
                }
            }
        }
    }

    func setFavorite(_ book: CoreBook, favorite: Bool, completion: ((Result<Void, Error>) -> Void)? = nil) {
        guard let core else { return }
        do {
            try core.setFavorite(favorite, forBookKey: book.key, nowMs: nowMs())
            refreshCoreState()
            if !isDeckFormat(book.format) {
                do {
                    try updateProductBookMetadata(
                        databaseURL: rootURL.appendingPathComponent("reader-catalog.db"),
                        bookKey: book.key, favorite: favorite)
                } catch {
                    transientMessage = "收藏已保存；产品目录索引待更新：\(describeError(error))"
                }
            }
            completion?(.success(()))
        } catch {
            errorText = describeError(error)
            completion?(.failure(error))
        }
    }

    func updateBookMeta(key: String, title: String, author: String,
                        completion: ((Result<Void, Error>) -> Void)? = nil) {
        guard let core else { return }
        do {
            try core.updateBookMeta(key: key, title: title, author: author)
            refreshCoreState()
            if let updated = books.first(where: { $0.key == key }), !isDeckFormat(updated.format) {
                do {
                    try updateProductBookMetadata(
                        databaseURL: rootURL.appendingPathComponent("reader-catalog.db"),
                        bookKey: key, title: updated.title, author: updated.author)
                } catch {
                    transientMessage = "书籍信息已保存；产品目录索引待更新：\(describeError(error))"
                }
            }
            completion?(.success(()))
        } catch {
            errorText = describeError(error)
            completion?(.failure(error))
        }
    }

    func updateBookDetails(key: String, title: String, author: String,
                           series: String, seriesIndex: Int, tags: [String],
                           metaEdited: Bool = true,
                           completion: ((Result<Void, Error>) -> Void)? = nil) {
        guard let core else { return }
        do {
            try core.updateBookDetails(key: key, title: title, author: author,
                                       series: series, seriesIndex: seriesIndex,
                                       tags: tags, metaEdited: metaEdited,
                                       nowMs: nowMs())
            refreshCoreState()
            refreshPortableSyncStatus()
            if let updated = books.first(where: { $0.key == key }), !isDeckFormat(updated.format) {
                do {
                    try updateProductBookMetadata(
                        databaseURL: rootURL.appendingPathComponent("reader-catalog.db"),
                        bookKey: key, title: updated.title, author: updated.author)
                } catch {
                    transientMessage = "书籍信息已保存；产品目录索引待更新：\(describeError(error))"
                }
            }
            completion?(.success(()))
        } catch {
            errorText = describeError(error)
            completion?(.failure(error))
        }
    }

    func deleteBook(_ book: CoreBook, completion: ((Result<Void, Error>) -> Void)? = nil) {
        guard !busy, let runtime, let core else {
            let error = ioError("书库尚未就绪")
            errorText = error.localizedDescription
            completion?(.failure(error))
            return
        }
        busy = true
        let box = HostCancelBox()
        cancelBox = box
        engineQueue.async {
            do {
                try box.check()
                if book.sdkId > 0 {
                    if !isDeckFormat(book.format) {
                        try removeProductBookRecord(databaseURL: self.rootURL.appendingPathComponent("reader-catalog.db"),
                                                    sdkID: book.sdkId, bookKey: book.key)
                    }
                    try runtime.library.delete(bookID: book.sdkId)
                }
                try core.removeBook(key: book.key)
                try core.save()
                DispatchQueue.main.async {
                    self.busy = false
                    self.covers.removeValue(forKey: book.key)
                    self.refreshCoreState()
                    self.statusText = "已移除 \(book.displayTitle)"
                    completion?(.success(()))
                }
            } catch {
                DispatchQueue.main.async {
                    self.busy = false
                    self.errorText = describeError(error)
                    completion?(.failure(error))
                }
            }
        }
    }

    func updateSettings(_ newSettings: CoreSettings,
                        completion: ((Result<CoreSettings, Error>) -> Void)? = nil) {
        guard let core else { return }
        do {
            let json = try core.setSettings(newSettings.bridgeSettings())
            guard let data = json.data(using: .utf8),
                  let snapshot = try? JSONDecoder().decode(CoreSnapshot.self, from: data) else {
                throw ioError("设置已保存，但状态读取失败")
            }
            settings = snapshot.settings
            books = snapshot.books
            annotations = snapshot.annotations
            refreshShelf()
            if openedBookKey != nil {
                reader.applySettings(snapshot.settings, systemDark: systemDark)
            }
            if statsReport != nil {
                loadStatsReport()
            }
            completion?(.success(snapshot.settings))
        } catch {
            errorText = describeError(error)
            completion?(.failure(error))
        }
    }

    func resetSettings(completion: ((Result<CoreSettings, Error>) -> Void)? = nil) {
        updateSettings(.defaults, completion: completion)
    }

    func setSystemDark(_ dark: Bool) {
        guard systemDark != dark else { return }
        systemDark = dark
        if ready && settings.theme == ReaderTheme.system.rawValue && openedBookKey != nil {
            reader.applySettings(settings, systemDark: dark)
        }
    }

    private func loadLocalReadingTimestamps() {
        guard !Self.automationResetRequested else {
            UserDefaults.standard.removeObject(forKey: localReadingTimestampsKey)
            localReadingTimestamps = [:]
            return
        }
        guard let raw = UserDefaults.standard.dictionary(forKey: localReadingTimestampsKey) else {
            localReadingTimestamps = [:]
            return
        }
        var parsed: [String: Int64] = [:]
        for (key, value) in raw {
            if let num = value as? NSNumber {
                parsed[key] = num.int64Value
            }
        }
        localReadingTimestamps = parsed
    }

    func localReadingTimestamp(for bookKey: String) -> Int64 {
        localReadingTimestamps[bookKey] ?? 0
    }

    func recordLocalReadingTimestamp(bookKey: String, timestamp: Int64) {
        guard timestamp > 0 else { return }
        let previous = localReadingTimestamps[bookKey] ?? 0
        guard timestamp >= previous else { return }
        localReadingTimestamps[bookKey] = timestamp
        var dict: [String: NSNumber] = [:]
        for (key, value) in localReadingTimestamps {
            dict[key] = NSNumber(value: value)
        }
        UserDefaults.standard.set(dict, forKey: localReadingTimestampsKey)
    }

    func recordProgressSilently(bookKey: String, page: Int, totalPages: Int,
                                progressPermille: Int, finished: Bool,
                                nowMs timestamp: Int64? = nil) {
        guard settings.saveHistory, let core else { return }
        let ts = timestamp ?? nowMs()
        _ = try? core.updateProgress(bookKey: bookKey, page: page, totalPages: totalPages,
                                     progressPermille: progressPermille, finished: finished,
                                     nowMs: ts)
    }

    func recordFlowProgressSilently(bookKey: String, part: Int, offset: Int64,
                                    displayPage: Int, progressPermille: Int,
                                    finished: Bool, nowMs timestamp: Int64? = nil) {
        guard settings.saveHistory, let core else { return }
        let ts = timestamp ?? nowMs()
        _ = try? core.updateFlowProgress(bookKey: bookKey, part: part, offset: offset,
                                         displayPage: displayPage,
                                         progressPermille: progressPermille,
                                         finished: finished, nowMs: ts)
    }

    func addReadingStats(bookKey: String, title: String, format: String, totalPages: Int,
                         page: Int, seconds: Int, pageTurns: Int) {
        guard settings.saveHistory, let core else { return }
        do {
            try core.addStatsReading(bookKey: bookKey, title: title, format: format,
                                     totalPages: totalPages, page: page, seconds: Int64(seconds),
                                     pageTurns: pageTurns, nowMs: nowMs(),
                                     tzOffsetMinutes: timezoneOffsetMinutes())
            if statsReport != nil { loadStatsReport() }
        } catch {
            errorText = describeError(error)
        }
    }

    func addAnnotationCore(bookKey: String, kind: Int, color: Int, page: Int,
                           start: Int64, end: Int64, quote: String, note: String,
                           sdkNoteId: Int64) throws -> String {
        guard let core else { throw ioError("客户端核心不可用") }
        return try core.addAnnotation(bookKey: bookKey, kind: kind, color: color, page: page,
                                      start: start, end: end, quote: quote, note: note,
                                      sdkNoteId: sdkNoteId, nowMs: nowMs())
    }

    func addAnnotationExtendedCore(bookKey: String, kind: Int, color: Int,
                                   page: Int, endPage: Int,
                                   start: Int64, end: Int64,
                                   isFlow: Bool, part: Int,
                                   byteStart: Int64, byteEnd: Int64,
                                   charStart: Int64, charEnd: Int64,
                                   pageLabel: String, chapter: String,
                                   prefix: String, suffix: String,
                                   quoteRedacted: Bool,
                                   quote: String, note: String,
                                   sdkNoteId: Int64) throws -> String {
        guard let core else { throw ioError("客户端核心不可用") }
        return try core.addAnnotationExtended(
            bookKey: bookKey, kind: kind, color: color,
            page: page, endPage: endPage,
            start: start, end: end,
            isFlow: isFlow, part: part,
            byteStart: byteStart, byteEnd: byteEnd,
            charStart: charStart, charEnd: charEnd,
            pageLabel: pageLabel, chapter: chapter,
            prefix: prefix, suffix: suffix,
            quoteRedacted: quoteRedacted,
            quote: quote, note: note,
            sdkNoteId: sdkNoteId, nowMs: nowMs())
    }

    func setAnnotationRedactedCore(id: String) throws {
        guard let core else { throw ioError("客户端核心不可用") }
        try core.setAnnotationRedacted(id: id, redacted: true, nowMs: nowMs())
        refreshPortableSyncStatus()
    }

    func updateAnnotationCore(id: String, color: Int, note: String) throws {
        guard let core else { throw ioError("客户端核心不可用") }
        try core.updateAnnotation(id: id, color: color, note: note, nowMs: nowMs())
    }

    func removeAnnotationCore(id: String) throws {
        guard let core else { throw ioError("客户端核心不可用") }
        try core.removeAnnotation(id: id)
    }

    func loadStatsReport() {
        guard let core else { return }
        let json = core.statsReportJson(nowMs: nowMs(), tzOffsetMinutes: timezoneOffsetMinutes())
        if let data = json.data(using: .utf8),
           let report = try? JSONDecoder().decode(CoreStatsReport.self, from: data) {
            statsReport = report
        }
    }

    func updateGoal(minutes: Int) {
        var next = settings
        next.dailyGoalMinutes = max(5, min(600, minutes))
        updateSettings(next) { _ in
            self.loadStatsReport()
        }
    }

    func clearStats() {
        guard let core else { return }
        do {
            try core.clearStats()
            loadStatsReport()
            transientMessage = "阅读统计已清空"
        } catch {
            errorText = describeError(error)
        }
    }

    func annotationsExportText(bookKey: String, title: String, format: String) -> String? {
        guard let core else { return nil }
        return try? core.exportAnnotations(bookKey: bookKey, title: title, format: format)
    }

    func statsExportText(format: String) -> String? {
        guard let core else { return nil }
        return try? core.statsExport(format: format, nowMs: nowMs(),
                                     tzOffsetMinutes: timezoneOffsetMinutes())
    }

    func presentExport(data: Data, filename: String, type: UTType, file: URL? = nil) {
        exportFile = file
        exportData = data
        exportFilename = filename
        exportUTType = type
        exporting = true
    }

    func handleExportResult(_ result: Result<URL, Error>) {
        exporting = false
        exportFile = nil
        switch result {
        case .success(let url):
            transientMessage = "已导出到 \(url.lastPathComponent)"
        case .failure(let error):
            let nsError = error as NSError
            if nsError.code != NSUserCancelledError {
                errorText = describeError(error)
            }
        }
    }

    func exportAnnotations(bookKey: String, title: String, format: String) {
        guard let text = annotationsExportText(bookKey: bookKey, title: title, format: format) else {
            errorText = "无法生成标注导出"
            return
        }
        let ext = format == "json" ? "json" : "md"
        let filename = sanitizedFilename(title, fallback: "annotations") + "-annotations." + ext
        let type: UTType = format == "json" ? .json : (UTType(filenameExtension: "md") ?? .plainText)
        presentExport(data: Data(text.utf8), filename: filename, type: type)
    }

    func exportStats(format: String) {
        guard let text = statsExportText(format: format) else {
            errorText = "无法生成统计导出"
            return
        }
        let ext = format == "json" ? "json" : "md"
        let filename = "EXReader2-stats-\(nowMs())." + ext
        let type: UTType = format == "json" ? .json : (UTType(filenameExtension: "md") ?? .plainText)
        presentExport(data: Data(text.utf8), filename: filename, type: type)
    }

    func exportOriginal(_ book: CoreBook, completion: ((Result<Void, Error>) -> Void)? = nil) {
        guard !busy, let runtime, book.sdkId > 0 else {
            completion?(.failure(ioError("书籍原件不可用")))
            return
        }
        busy = true
        let box = HostCancelBox()
        cancelBox = box
        let destinationFolder = rootURL.appendingPathComponent("exports", isDirectory: true)
            .appendingPathComponent(UUID().uuidString, isDirectory: true)
        engineQueue.async {
            do {
                let expected = HostSourceFingerprint(format: book.format, sha256: book.sha256,
                                                     bytes: book.bytes)
                if isDeckFormat(book.format) {
                    try runtime.library.exportDeckOriginal(bookID: book.sdkId, expected: expected,
                                                           directory: destinationFolder, cancel: box)
                } else {
                    try runtime.requireOriginalExport(bookID: book.sdkId, expected: expected, cancel: box)
                    try runtime.library.exportSyncOriginal(bookID: book.sdkId, expected: expected,
                                                           directory: destinationFolder, cancel: box)
                }
                let url = destinationFolder.appendingPathComponent(book.sha256 + "." + book.format)
                let file = book.bytes > smallSourceLimit ? url : nil
                let data = try file == nil ? Data(contentsOf: url) : Data()
                DispatchQueue.main.async {
                    self.busy = false
                    let filename = sanitizedFilename(book.displayTitle, fallback: "book") + "." + book.format
                    let type = UTType(filenameExtension: book.format) ?? .data
                    self.presentExport(data: data, filename: filename, type: type, file: file)
                    completion?(.success(()))
                }
            } catch {
                DispatchQueue.main.async {
                    self.busy = false
                    self.errorText = describeError(error)
                    completion?(.failure(error))
                }
            }
        }
    }

    func persistNow() {
        _ = try? core?.save()
        reader.flushReadingSession()
        reader.persistCurrentAsync()
    }

    func handleAppBackground() {
        persistNow()
        if portableSyncRunning {
            cancelPortableSync()
        }
        if syncPreparing || syncRunning {
            cancelSync()
        }
    }

    // MARK: - Cross-Device Reading-State Sync (portable-sync2, Windows Desktop 2.0 schema v2)

    func refreshPortableSyncStatus() {
        guard let core else {
            portableSyncStatus = .empty
            return
        }
        let json = core.syncStatusJson()
        if let data = json.data(using: .utf8),
           let decoded = try? JSONDecoder().decode(PortableSyncStatus.self, from: data) {
            portableSyncStatus = decoded
        }
    }

    private func decodeSyncReport(_ json: String) -> PortableSyncReport? {
        guard let data = json.data(using: .utf8) else { return nil }
        return try? JSONDecoder().decode(PortableSyncReport.self, from: data)
    }

    func configurePortableWebDAV(url: String, username: String, password: String,
                                 rememberKeychain: Bool,
                                 completion: @escaping (Result<PortableSyncStatus, Error>) -> Void) {
        guard let core else {
            let err = ioError("客户端核心不可用")
            portableSyncError = err.localizedDescription
            completion(.failure(err))
            return
        }
        guard !portableSyncRunning else {
            let err = ioError("同步正在进行，请先等待或取消")
            portableSyncError = err.localizedDescription
            completion(.failure(err))
            return
        }
        let trimmedUrl = url.trimmingCharacters(in: .whitespacesAndNewlines)
        let trimmedUser = username.trimmingCharacters(in: .whitespacesAndNewlines)
        do {
            let normalized = try EXR2CoreBridge.syncValidateUrl(trimmedUrl)
            let before = portableSyncStatus
            let endpointChanged = before.webdavUrl != normalized || before.username != trimmedUser
            if password.isEmpty && (endpointChanged ||
                (!before.hasStoredCredential &&
                 !syncCredentials.hasMemoryCredential(accountId: before.accountId,
                                                      endpoint: normalized,
                                                      username: trimmedUser))) {
                throw ioError("首次连接或更换地址/用户名时必须输入密码或应用专用密码")
            }
            if endpointChanged {
                syncCredentials.forget(accountId: before.accountId)
            }
            let persistFlag = rememberKeychain &&
                (!password.isEmpty || (!endpointChanged && before.hasStoredCredential))
            _ = try core.syncConfigure(
                enabled: true,
                backend: PortableSyncBackend.webdav.rawValue,
                folderPath: "",
                webdavUrl: normalized,
                username: trimmedUser,
                hasStoredCredential: persistFlag)
            refreshPortableSyncStatus()
            let updated = portableSyncStatus
            var credentialMessage = ""
            if !password.isEmpty {
                var auth = try SyncCredentialStore.buildBasicAuthorization(
                    username: trimmedUser, password: password)
                let outcome = syncCredentials.save(
                    accountId: updated.accountId,
                    endpoint: normalized,
                    username: trimmedUser,
                    authorization: auth,
                    persistKeychain: rememberKeychain)
                SyncCredentialStore.wipe(&auth)
                switch outcome {
                case .savedKeychain:
                    credentialMessage = "凭据已安全保存至系统钥匙串"
                case .memoryOnly(let reason):
                    credentialMessage = reason
                    if rememberKeychain {
                        _ = try? core.syncConfigure(
                            enabled: true,
                            backend: PortableSyncBackend.webdav.rawValue,
                            folderPath: "",
                            webdavUrl: normalized,
                            username: trimmedUser,
                            hasStoredCredential: false)
                        refreshPortableSyncStatus()
                    }
                }
            } else {
                credentialMessage = "已更新 WebDAV 配置"
            }
            portableSyncError = ""
            portableSyncMessage = credentialMessage
            completion(.success(portableSyncStatus))
        } catch {
            portableSyncError = describeError(error)
            completion(.failure(error))
        }
    }

    func runPortableWebDAVSync(completion: ((Result<PortableSyncReport, Error>) -> Void)? = nil) {
        guard let core else {
            let err = ioError("客户端核心不可用")
            portableSyncError = err.localizedDescription
            completion?(.failure(err))
            return
        }
        guard !portableSyncRunning else {
            let err = ioError("跨设备同步正在进行，请稍候")
            portableSyncError = err.localizedDescription
            completion?(.failure(err))
            return
        }
        let status = portableSyncStatus
        guard status.enabled, status.backendKind == .webdav, !status.webdavUrl.isEmpty else {
            let err = ioError("请先同意并配置 HTTPS WebDAV 地址")
            portableSyncError = err.localizedDescription
            completion?(.failure(err))
            return
        }
        do {
            let auth = try syncCredentials.load(
                accountId: status.accountId,
                endpoint: status.webdavUrl,
                username: status.username)
            let transport = try PortableSyncDavTransport(
                validatedRootUrl: status.webdavUrl,
                authorization: auth)
            // Step 1 (Main queue): capture DataStoreDraft.
            let draft = try core.beginSyncDraft(nowMs: nowMs())
            portableSyncRunning = true
            portableSyncError = ""
            portableSyncMessage = "正在通过 HTTPS WebDAV 同步…"
            activeDavTransport = transport
            let targetUrl = status.webdavUrl
            let targetUser = status.username
            // Step 2 (Background queue): buildSnapshotFromDataStoreDraft + runDavSync.
            syncQueue.async { [weak self] in
                guard let self else {
                    transport.clearCredentials()
                    return
                }
                let runResult = core.runDavSync(
                    draft: draft,
                    webdavUrl: targetUrl,
                    username: targetUser,
                    transport: transport,
                    nowMs: nowMs())
                transport.clearCredentials()
                // Step 3 (Main queue): applySnapshotToDataStore + store.save().
                DispatchQueue.main.async {
                    self.activeDavTransport = nil
                    self.finishPortableSyncOnMain(runResult: runResult, completion: completion)
                }
            }
        } catch {
            portableSyncError = describeError(error)
            completion?(.failure(error))
        }
    }

    func handleSelectSyncFolder(_ result: Result<[URL], Error>) {
        selectingSyncFolder = false
        switch result {
        case .success(let urls):
            guard let folder = urls.first else { return }
            runPortableFolderSync(folderURL: folder)
        case .failure(let error):
            let nsError = error as NSError
            if nsError.code != NSUserCancelledError {
                portableSyncError = describeError(error)
            }
        }
    }

    func runPortableFolderSync(folderURL: URL?, folderPath: String? = nil,
                               completion: ((Result<PortableSyncReport, Error>) -> Void)? = nil) {
        guard let core else {
            let err = ioError("客户端核心不可用")
            portableSyncError = err.localizedDescription
            completion?(.failure(err))
            return
        }
        guard !portableSyncRunning else {
            let err = ioError("跨设备同步正在进行，请稍候")
            portableSyncError = err.localizedDescription
            completion?(.failure(err))
            return
        }
        var scoped = false
        let resolvedPath: String
        if let folderURL {
            guard folderURL.isFileURL else {
                let err = ioError("请选择本地同步文件夹")
                portableSyncError = err.localizedDescription
                completion?(.failure(err))
                return
            }
            scoped = folderURL.startAccessingSecurityScopedResource()
            activeSyncFolderURL = scoped ? folderURL : nil
            resolvedPath = folderURL.path
        } else if let folderPath, !folderPath.isEmpty {
            resolvedPath = folderPath
        } else {
            let err = ioError("请先选择同步文件夹")
            portableSyncError = err.localizedDescription
            completion?(.failure(err))
            return
        }
        do {
            _ = try core.syncConfigure(
                enabled: true,
                backend: PortableSyncBackend.folder.rawValue,
                folderPath: resolvedPath,
                webdavUrl: "",
                username: "",
                hasStoredCredential: false)
            refreshPortableSyncStatus()
            // Step 1 (Main queue): capture DataStoreDraft.
            let draft = try core.beginSyncDraft(nowMs: nowMs())
            portableSyncRunning = true
            portableSyncError = ""
            portableSyncMessage = "正在同步本地文件夹…"
            let scopedURL = scoped ? folderURL : nil
            // Step 2 (Background queue): buildSnapshotFromDataStoreDraft + runFolderSync.
            syncQueue.async { [weak self] in
                guard let self else {
                    scopedURL?.stopAccessingSecurityScopedResource()
                    return
                }
                let runResult = core.runFolderSync(
                    draft: draft,
                    folderPath: resolvedPath,
                    nowMs: nowMs())
                // Step 3 (Main queue): applySnapshotToDataStore + store.save().
                DispatchQueue.main.async {
                    if let scopedURL {
                        scopedURL.stopAccessingSecurityScopedResource()
                        if self.activeSyncFolderURL == scopedURL {
                            self.activeSyncFolderURL = nil
                        }
                    }
                    self.finishPortableSyncOnMain(runResult: runResult, completion: completion)
                }
            }
        } catch {
            if scoped, let folderURL {
                folderURL.stopAccessingSecurityScopedResource()
                activeSyncFolderURL = nil
            }
            portableSyncError = describeError(error)
            completion?(.failure(error))
        }
    }

    func exportPortableSyncSnapshot() {
        guard let core else {
            portableSyncError = "客户端核心不可用"
            return
        }
        do {
            let json = try core.exportSyncSnapshot(nowMs: nowMs())
            let filename = "exreader-sync-snapshot-\(nowMs()).json"
            portableSyncError = ""
            portableSyncMessage = "已生成 Windows 兼容设备快照"
            presentExport(data: Data(json.utf8), filename: filename, type: .json)
        } catch {
            portableSyncError = describeError(error)
        }
    }

    func handleImportSyncSnapshotSelection(_ result: Result<[URL], Error>) {
        importingSyncSnapshot = false
        switch result {
        case .success(let urls):
            guard let url = urls.first else { return }
            importPortableSyncSnapshot(url: url)
        case .failure(let error):
            let nsError = error as NSError
            if nsError.code != NSUserCancelledError {
                portableSyncError = describeError(error)
            }
        }
    }

    func importPortableSyncSnapshot(url: URL,
                                    completion: ((Result<PortableSyncReport, Error>) -> Void)? = nil) {
        guard let core else {
            let err = ioError("客户端核心不可用")
            portableSyncError = err.localizedDescription
            completion?(.failure(err))
            return
        }
        guard !portableSyncRunning else {
            let err = ioError("跨设备同步正在进行，请稍候")
            portableSyncError = err.localizedDescription
            completion?(.failure(err))
            return
        }
        guard url.isFileURL else {
            let err = ioError("请选择本地快照 JSON 文件")
            portableSyncError = err.localizedDescription
            completion?(.failure(err))
            return
        }
        do {
            // Step 1 (Main queue): capture DataStoreDraft.
            let draft = try core.beginSyncDraft(nowMs: nowMs())
            portableSyncRunning = true
            portableSyncError = ""
            portableSyncMessage = "正在导入并合并设备快照…"
            // Step 2 (Background queue): read sandboxed file + parse with portable-sync2 + merge.
            syncQueue.async { [weak self] in
                guard let self else { return }
                let scoped = url.startAccessingSecurityScopedResource()
                defer { if scoped { url.stopAccessingSecurityScopedResource() } }
                let maxBytes = 8 * 1024 * 1024
                do {
                    let values = try url.resourceValues(forKeys: [.isRegularFileKey, .fileSizeKey])
                    guard values.isRegularFile == true else {
                        throw ioError("请选择普通的快照 JSON 文件")
                    }
                    if let fileSize = values.fileSize, fileSize > maxBytes {
                        throw ioError("快照文件超过 8 MiB 上限")
                    }
                    let data = try Data(contentsOf: url, options: [.mappedIfSafe])
                    guard data.count > 0, data.count <= maxBytes else {
                        throw ioError("快照文件为空或超过 8 MiB 上限")
                    }
                    guard let jsonText = String(data: data, encoding: .utf8) else {
                        throw ioError("快照文件不是有效的 UTF-8 文本")
                    }
                    let runResult = core.prepareOfflineImport(
                        draft: draft,
                        snapshotJson: jsonText,
                        nowMs: nowMs())
                    // Step 3 (Main queue): applySnapshotToDataStore + store.save().
                    DispatchQueue.main.async {
                        self.finishPortableSyncOnMain(runResult: runResult, completion: completion)
                    }
                } catch {
                    DispatchQueue.main.async {
                        self.portableSyncRunning = false
                        self.portableSyncError = describeError(error)
                        self.portableSyncMessage = ""
                        completion?(.failure(error))
                    }
                }
            }
        } catch {
            portableSyncError = describeError(error)
            completion?(.failure(error))
        }
    }

    private func finishPortableSyncOnMain(runResult: EXR2SyncRunResult,
                                          completion: ((Result<PortableSyncReport, Error>) -> Void)?) {
        portableSyncRunning = false
        guard let core else {
            let err = ioError("客户端核心不可用")
            portableSyncError = err.localizedDescription
            completion?(.failure(err))
            return
        }
        do {
            let reportJson = try core.applySyncResult(runResult, nowMs: nowMs())
            refreshCoreState()
            refreshPortableSyncStatus()
            if let report = decodeSyncReport(reportJson) {
                if report.ok {
                    portableSyncError = ""
                    portableSyncMessage = report.summary
                    completion?(.success(report))
                } else {
                    portableSyncError = report.error.isEmpty ? "同步未完成" : report.error
                    portableSyncMessage = report.cancelled ? "同步已取消" : ""
                    completion?(.failure(ioError(portableSyncError)))
                }
            } else {
                let err = ioError("同步报告无法读取")
                portableSyncError = err.localizedDescription
                completion?(.failure(err))
            }
        } catch {
            portableSyncError = describeError(error)
            completion?(.failure(error))
        }
    }

    func cancelPortableSync() {
        core?.syncCancel()
        activeDavTransport?.cancel()
        if portableSyncRunning {
            portableSyncMessage = "正在取消同步…"
        }
    }

    func disconnectPortableSync(completion: ((Result<Void, Error>) -> Void)? = nil) {
        cancelPortableSync()
        guard let core else {
            completion?(.failure(ioError("客户端核心不可用")))
            return
        }
        let accountId = portableSyncStatus.accountId
        syncCredentials.forget(accountId: accountId)
        if let folderURL = activeSyncFolderURL {
            folderURL.stopAccessingSecurityScopedResource()
            activeSyncFolderURL = nil
        }
        do {
            _ = try core.syncDisconnect()
            refreshPortableSyncStatus()
            portableSyncError = ""
            portableSyncMessage = "已断开同步并清除凭据（本机书籍与批注已保留）"
            completion?(.success(()))
        } catch {
            portableSyncError = describeError(error)
            completion?(.failure(error))
        }
    }

    // MARK: - Explicit WebDAV sync

    func connectSync(root: String, username: String, password: String, remember: Bool,
                     completion: @escaping (Result<String, Error>) -> Void) {
        let cleanedRoot = root.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !syncPreparing, !syncRunning else {
            let error = ioError("同步正在进行，请先等待或取消")
            syncMessage = error.localizedDescription
            completion(.failure(error))
            return
        }
        do {
            if let current = accounts.current, current.root == cleanedRoot {
                try accounts.updateCredentials(current, username: username, password: password,
                                               remember: remember)
                let existing = accounts.controller(for: current)
                existing.close()
                syncSession = nil
            } else {
                try accounts.create(root: cleanedRoot, username: username, password: password,
                                    remember: remember)
            }
            syncConfigured = accounts.current != nil
            syncStatus = "已配置云盘账号；同步仅在手动点击时发起"
            syncMessage = accounts.message
            completion(.success(syncStatus))
        } catch {
            syncMessage = describeError(error)
            completion(.failure(error))
        }
    }

    func syncNow(completion: ((Result<String, Error>) -> Void)? = nil) {
        guard !syncPreparing, !syncRunning, !busy else {
            let error = ioError("当前有操作正在进行，请稍后再同步")
            syncMessage = error.localizedDescription
            completion?(.failure(error))
            return
        }
        guard let profile = accounts.current, runtime != nil else {
            let error = ioError("请先配置 HTTPS WebDAV 云盘账号")
            syncMessage = error.localizedDescription
            completion?(.failure(error))
            return
        }
        do {
            let authorization = try accounts.authorization(for: profile)
            let session = accounts.controller(for: profile)
            syncSession = session
            let box = HostCancelBox()
            syncCancel = box
            try session.beginPreparation { box.cancel() }
            syncPreparing = true
            syncStatus = "正在准备原书…"
            syncMessage = ""
            prepareSyncPage(after: nil, profile: profile, authorization: authorization,
                            cancel: box, completion: completion)
        } catch {
            syncMessage = describeError(error)
            completion?(.failure(error))
        }
    }

    private func prepareSyncPage(after: String?, profile: HostAccountProfile, authorization: Data,
                                 cancel: HostCancelBox,
                                 completion: ((Result<String, Error>) -> Void)?) {
        engineQueue.async {
            guard let runtime = self.runtime else {
                DispatchQueue.main.async {
                    self.syncPreparing = false
                    self.syncSession?.finishPreparation()
                    completion?(.failure(ioError("书库尚未就绪")))
                }
                return
            }
            do {
                try cancel.check()
                let page = try runtime.catalog.syncPage(after: after)
                try runtime.catalog.withHistory { history in
                    for book in page {
                        let expected = HostSourceFingerprint(format: book.format, sha256: book.sha256,
                                                             bytes: book.bytes)
                        try runtime.requireOriginalExport(bookID: book.sdkID, expected: expected, cancel: cancel)
                        try runtime.library.exportSyncOriginal(
                            bookID: book.sdkID, expected: expected,
                            directory: self.rootURL.appendingPathComponent("sync-originals", isDirectory: true),
                            cancel: cancel)
                        try runtime.catalog.bootstrapVerified(book, store: history)
                    }
                }
                try cancel.check()
                if page.count == 50 {
                    self.prepareSyncPage(after: page.last?.key, profile: profile,
                                         authorization: authorization, cancel: cancel,
                                         completion: completion)
                } else {
                    DispatchQueue.main.async {
                        self.syncPreparing = false
                        self.syncSession?.finishPreparation()
                        guard !cancel.isCancelled else {
                            self.syncStatus = "同步已取消"
                            completion?(.failure(HostError.cancelled))
                            return
                        }
                        do {
                            try self.syncSession?.start(
                                profile: profile, directory: self.rootURL,
                                authorization: authorization,
                                terminal: { state in
                                    DispatchQueue.main.async {
                                        if state == READER_SESSION_CANCELLED {
                                            self.syncStatus = "同步已取消"
                                            self.syncRunning = false
                                            completion?(.failure(HostError.cancelled))
                                        } else if state == READER_SESSION_FAILED {
                                            self.syncStatus = "同步失败，可重试"
                                            self.syncRunning = false
                                            completion?(.failure(ioError("云盘同步失败，可重试")))
                                        }
                                    }
                                },
                                completed: { [weak self] in
                                    DispatchQueue.main.async {
                                        self?.receiveSyncBooks(completion: completion)
                                    }
                                })
                            self.syncRunning = true
                            self.syncStatus = "正在同步…"
                        } catch {
                            self.syncStatus = describeError(error)
                            completion?(.failure(error))
                        }
                    }
                }
            } catch {
                DispatchQueue.main.async {
                    self.syncPreparing = false
                    self.syncSession?.finishPreparation()
                    if cancel.isCancelled {
                        self.syncStatus = "同步已取消"
                        completion?(.failure(HostError.cancelled))
                    } else {
                        self.syncStatus = describeError(error)
                        completion?(.failure(error))
                    }
                }
            }
        }
    }

    func cancelSync() {
        syncCancel?.cancel()
        syncSession?.cancel()
        if syncPreparing || syncRunning {
            syncStatus = "正在取消同步…"
        }
    }

    private func receiveSyncBooks(completion: ((Result<String, Error>) -> Void)?) {
        guard runtime != nil else {
            syncRunning = false
            completion?(.failure(ioError("书库尚未就绪")))
            return
        }
        let cancel = HostCancelBox()
        syncCancel = cancel
        syncPreparing = true
        syncRunning = false
        syncStatus = "正在接收书架…"
        receiveSyncPage(after: nil, projected: 0, conflicts: 0, retained: 0, cancel: cancel,
                        completion: completion)
    }

    private func receiveSyncPage(after: String?, projected: Int, conflicts: Int, retained: Int,
                                 cancel: HostCancelBox,
                                 completion: ((Result<String, Error>) -> Void)?) {
        engineQueue.async {
            guard let runtime = self.runtime else {
                DispatchQueue.main.async {
                    self.syncPreparing = false
                    completion?(.failure(ioError("书库尚未就绪")))
                }
                return
            }
            do {
                try cancel.check()
                let page = try runtime.catalog.receivePage(after: after) { try cancel.check() }
                let totalProjected = projected + page.projected
                let totalConflicts = conflicts + page.conflicts
                let totalRetained = retained + page.retained
                if page.count == 50 {
                    self.receiveSyncPage(after: page.last, projected: totalProjected,
                                         conflicts: totalConflicts, retained: totalRetained,
                                         cancel: cancel, completion: completion)
                } else {
                    DispatchQueue.main.async {
                        self.syncPreparing = false
                        self.syncStatus = "已接收 \(totalProjected) 本；待处理冲突 \(totalConflicts) 项；保留本地元数据 \(totalRetained) 项"
                        self.syncMessage = self.syncStatus
                        self.refreshCoreState()
                        self.refreshCloudBooks()
                        completion?(.success(self.syncStatus))
                    }
                }
            } catch {
                DispatchQueue.main.async {
                    self.syncPreparing = false
                    self.syncStatus = "接收未完成，可重试"
                    self.syncMessage = describeError(error)
                    completion?(.failure(error))
                }
            }
        }
    }

    private static func loadCloudBooks(from catalog: HostCatalog) -> [HostShelfBook] {
        do {
            return try catalog.shelf(query: "", anchor: nil).filter { $0.sdkID == 0 }
        } catch {
            return []
        }
    }

    func refreshCloudBooks() {
        guard let runtime else { return }
        engineQueue.async {
            let rows = Self.loadCloudBooks(from: runtime.catalog)
            DispatchQueue.main.async {
                self.cloudBooks = rows
            }
        }
    }

    func downloadCloudBook(_ book: HostShelfBook,
                           completion: ((Result<String, Error>) -> Void)? = nil) {
        guard !busy, let runtime, let core, let profile = accounts.current else {
            let error = ioError("请先连接云盘并确认当前没有其他操作")
            errorText = error.localizedDescription
            completion?(.failure(error))
            return
        }
        busy = true
        errorText = ""
        statusText = "正在下载并校验 \(book.title)…"
        let authorization: Data? = try? accounts.authorization(for: profile)
        let box = HostCancelBox()
        cancelBox = box
        engineQueue.async {
            do {
                try box.check()
                let selected = try runtime.catalog.receivedBook(key: book.id)
                guard selected.bytes > 0, selected.bytes <= sourceLimit(selected.format) else {
                    throw HostError.invalidInput("云端原件超过该格式导入上限")
                }
                let copy = try HostReceivedOriginal.prepare(selected, directory: self.rootURL,
                                                            profile: profile,
                                                            authorization: authorization,
                                                            cancel: box)
                var closed = false
                defer { if !closed { try? copy.close() } }
                try box.check()
                let current = try runtime.catalog.receivedBook(key: book.id)
                guard current.revision == selected.revision else {
                    throw HostError.invalidInput("接收期间版本改变；未导入，请重新同步")
                }
                let outcome = try importVerifiedBook(copy: copy, title: selected.title,
                                                     runtime: runtime, core: core, cancel: box)
                try copy.close()
                closed = true
                DispatchQueue.main.async {
                    self.busy = false
                    if let cover = outcome.cover { self.covers[outcome.key] = cover }
                    self.refreshCoreState()
                    self.refreshCloudBooks()
                    self.statusText = "已接收 \(selected.title)"
                    completion?(.success(outcome.key))
                }
            } catch {
                DispatchQueue.main.async {
                    self.busy = false
                    self.errorText = describeError(error)
                    self.statusText = "接收失败"
                    completion?(.failure(error))
                }
            }
        }
    }
}
