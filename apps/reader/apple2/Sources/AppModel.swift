// SPDX-License-Identifier: MIT
import Foundation
import Combine
import CoreGraphics
import UniformTypeIdentifiers
import CReaderProduct

final class AppModel: ObservableObject {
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
    @Published var exporting = false
    @Published private(set) var exportData = Data()
    @Published private(set) var exportFilename = "EXReader2-export.txt"
    @Published private(set) var exportUTType: UTType = .data
    @Published var importingFiles = false

    private var started = false
    private var pendingOpenURLs: [URL] = []
    private var cancelBox: HostCancelBox?
    private var syncCancel: HostCancelBox?
    private var syncSession: HostAccountSession?

    init() {
        let base = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask).first
            ?? FileManager.default.temporaryDirectory
        let root = base.appendingPathComponent("EXReader2", isDirectory: true)
        if ProcessInfo.processInfo.environment["EXR2_AUTOMATION_RESET"] == "1" {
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
            refreshCoreState()
        }
    }

    var importContentTypes: [UTType] {
        var types: [UTType] = [.data]
        for ext in ["pdf", "epub", "cbz", "txt", "html", "htm", "xhtml", "fb2", "docx", "rtf", "mobi"] {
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
                    try catalog.repairMissing(library: library, books: sdkBooks, cancel: nil)
                }
                var cachedCovers: [String: Data] = [:]
                for book in sdkBooks {
                    guard let fingerprint = try? library.sourceFingerprint(book: book) else { continue }
                    let key = fingerprint.format + ":" + fingerprint.sha256
                    _ = try? bridge.upsertBook(sha256: fingerprint.sha256, title: book.title,
                                               author: book.author, format: fingerprint.format,
                                               bytes: fingerprint.bytes, sdkId: book.id, nowMs: nowMs())
                    if let cover = library.coverData(bookID: book.id) {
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
            try core.setFavorite(favorite, forBookKey: book.key)
            refreshCoreState()
            do {
                try updateProductBookMetadata(
                    databaseURL: rootURL.appendingPathComponent("reader-catalog.db"),
                    bookKey: book.key, favorite: favorite)
            } catch {
                transientMessage = "收藏已保存；产品目录索引待更新：\(describeError(error))"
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
            if let updated = books.first(where: { $0.key == key }) {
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
                    try removeProductBookRecord(databaseURL: self.rootURL.appendingPathComponent("reader-catalog.db"),
                                                sdkID: book.sdkId, bookKey: book.key)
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

    func recordProgressSilently(bookKey: String, page: Int, totalPages: Int,
                                progressPermille: Int, finished: Bool) {
        guard settings.saveHistory, let core else { return }
        _ = try? core.updateProgress(bookKey: bookKey, page: page, totalPages: totalPages,
                                     progressPermille: progressPermille, finished: finished,
                                     nowMs: nowMs())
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

    func presentExport(data: Data, filename: String, type: UTType) {
        exportData = data
        exportFilename = filename
        exportUTType = type
        exporting = true
    }

    func handleExportResult(_ result: Result<URL, Error>) {
        exporting = false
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
                try runtime.library.exportSyncOriginal(bookID: book.sdkId, expected: expected,
                                                       directory: destinationFolder, cancel: box)
                let url = destinationFolder.appendingPathComponent(book.sha256 + "." + book.format)
                let data = try Data(contentsOf: url)
                DispatchQueue.main.async {
                    self.busy = false
                    let filename = sanitizedFilename(book.displayTitle, fallback: "book") + "." + book.format
                    let type = UTType(filenameExtension: book.format) ?? .data
                    self.presentExport(data: data, filename: filename, type: type)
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
                guard selected.bytes > 0, selected.bytes <= 32 * 1024 * 1024 else {
                    throw HostError.invalidInput("云端原件超过 32 MiB 导入上限")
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
