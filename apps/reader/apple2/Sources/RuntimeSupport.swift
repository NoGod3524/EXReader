// SPDX-License-Identifier: MIT
import Foundation
import CoreFoundation
import CoreGraphics
import CryptoKit
import ImageIO
import CEXReader
import CReaderSQLite

final class AppRuntime {
    let root: URL
    let library: HostLibrary
    let catalog: HostCatalog
    let font: HostFont
    let fontData: Data
    let fontSHA: String

    init(root: URL, library: HostLibrary, catalog: HostCatalog, font: HostFont,
         fontData: Data, fontSHA: String) {
        self.root = root
        self.library = library
        self.catalog = catalog
        self.font = font
        self.fontData = fontData
        self.fontSHA = fontSHA
    }

    func coverData(bookID: Int64) -> Data? {
        library.coverData(bookID: bookID)
    }
}

extension HostLibrary {
    func coverData(bookID: Int64) -> Data? {
        var blob: UnsafeMutableRawPointer?
        var size = 0
        var error = exr_error()
        let status = exr_library_blob(handle, bookID, 1, &blob, &size, &error)
        guard status == EXR_OK, let blob, size > 0, size <= 8 * 1024 * 1024 else { return nil }
        defer { exr_free(blob) }
        return Data(bytes: blob, count: size)
    }

    func storeCoverData(bookID: Int64, data: Data) -> Bool {
        guard !data.isEmpty, data.count <= 8 * 1024 * 1024 else { return false }
        var error = exr_error()
        let status: exr_status = data.withUnsafeBytes { raw in
            guard let base = raw.baseAddress else { return EXR_ARGUMENT }
            return exr_library_cover(handle, bookID, base, data.count, &error)
        }
        return status == EXR_OK
    }

    // Deck originals carry no embedded cover; render the first slide through the
    // real SDK fixed renderer and store a bounded PNG thumbnail in the private library.
    func generateAndStoreFirstPageCover(bookID: Int64, font: HostFont) -> Data? {
        guard let fixed = try? HostFixed(library: self, bookID: bookID, font: font),
              fixed.pageCount > 0,
              let bitmap = try? fixed.render(page: 0, maximumDimension: 640, cancel: nil),
              let image = makeCGImage(bitmap) else {
            return nil
        }
        guard let output = CFDataCreateMutable(nil, 0) else { return nil }
        guard let destination = CGImageDestinationCreateWithData(output, "public.png" as CFString, 1, nil) else {
            return nil
        }
        CGImageDestinationAddImage(destination, image, nil)
        guard CGImageDestinationFinalize(destination) else { return nil }
        let length = Int(CFDataGetLength(output))
        guard length > 0, length <= 8 * 1024 * 1024,
              let pointer = CFDataGetBytePtr(output) else {
            return nil
        }
        let data = Data(bytes: pointer, count: length)
        guard storeCoverData(bookID: bookID, data: data) else { return nil }
        return data
    }

    func epubNoteRows(bookID: Int64) throws -> [HostNoteRow] {
        var list: UnsafeMutablePointer<exr_epub_note>?
        var count = 0
        var error = exr_error()
        try hostCheck(exr_library_epub_notes(handle, bookID, &list, &count, &error), error)
        defer { exr_epub_notes_free(list, count) }
        guard let list else { return [] }
        var rows: [HostNoteRow] = []
        for index in 0..<count {
            // Move the nested selector strings into one owner, then clear the
            // array slot so notes_free cannot release them twice.
            let location = HostEPUBLocation(adopting: list[index].location)
            list[index].location = exr_epub_location()
            rows.append(HostNoteRow(id: list[index].id, bookID: list[index].book_id,
                                    quote: hostString(location.raw.selector.exact),
                                    comment: hostString(list[index].text),
                                    page: -1, start: Int.max, end: Int.max,
                                    state: "待定位", location: location))
        }
        return rows
    }
}

enum HostImportPublication {
    private static let lock = NSRecursiveLock()

    static func perform<T>(_ operation: () throws -> T) rethrows -> T {
        lock.lock()
        defer { lock.unlock() }
        return try operation()
    }
}

extension HostCatalog {
    @discardableResult
    func attach(book: HostBook, fingerprint: HostSourceFingerprint, library: HostLibrary) throws -> Int64 {
        let locationKind = try library.locationKind(book: book)
        return try attach(format: fingerprint.format, sha256: fingerprint.sha256,
                          bytes: fingerprint.bytes, title: book.title, author: book.author,
                          sdkID: book.id, locationKind: locationKind)
    }

    func repairMissing(library: HostLibrary, books: [HostBook], cancel: HostCancelBox? = nil) throws -> [String] {
        try HostImportPublication.perform {
            let mapped = try localIDs()
            var failures: [String] = []
            // PPT/PPTX decks are intentionally outside the legacy 9-format catalog
            // and are persisted in the SDK library plus clients2 DataStore instead.
            for book in books.sorted(by: { $0.id < $1.id }) where !mapped.contains(book.id) && !book.isSlideDeck {
                try cancel?.check()
                do {
                    let fingerprint = try library.sourceFingerprint(book: book, cancel: cancel)
                    try attach(book: book, fingerprint: fingerprint, library: library)
                } catch let error as HostError where error.isCancelled {
                    throw error
                } catch {
                    failures.append("\(book.id)：\(error.localizedDescription)")
                }
            }
            return failures
        }
    }
}

func makeCGImage(_ bitmap: HostBitmap) -> CGImage? {
    guard bitmap.channels == 4, bitmap.width > 0, bitmap.height > 0,
          bitmap.stride >= bitmap.width * 4,
          bitmap.pixels.count >= bitmap.stride * bitmap.height,
          let provider = CGDataProvider(data: bitmap.pixels as CFData) else { return nil }
    return CGImage(width: bitmap.width, height: bitmap.height, bitsPerComponent: 8, bitsPerPixel: 32,
                   bytesPerRow: bitmap.stride, space: CGColorSpaceCreateDeviceRGB(),
                   bitmapInfo: CGBitmapInfo(rawValue: CGImageAlphaInfo.last.rawValue),
                   provider: provider, decode: nil, shouldInterpolate: true, intent: .defaultIntent)
}

func decodeCGImage(_ data: Data) -> CGImage? {
    guard !data.isEmpty, let source = CGImageSourceCreateWithData(data as CFData, nil) else { return nil }
    return CGImageSourceCreateImageAtIndex(source, 0, nil)
}

func isDeckFormat(_ id: String) -> Bool {
    id == "ppt" || id == "pptx"
}

func supportedImportFormat(forExtension ext: String) -> exr_format? {
    if let legacy = HostLibrary.format(forExtension: ext) { return legacy }
    return HostLibrary.presentationFormat(forExtension: ext)
}

func importVerifiedBook(copy: HostImportCopy, title: String, runtime: AppRuntime,
                        core: EXR2CoreBridge?, cancel: HostCancelBox) throws -> (key: String, cover: Data?) {
    try cancel.check()
    let cleanTitle = title.trimmingCharacters(in: .whitespacesAndNewlines)
    guard !cleanTitle.utf8.contains(0), cleanTitle.unicodeScalars.count <= 4096 else {
        throw HostError.invalidInput("书名包含空字符或超过长度上限")
    }
    guard copy.fingerprint.bytes > 0, copy.fingerprint.bytes <= sourceLimit(copy.fingerprint.format) else {
        throw HostError.invalidInput("文件为空或超过该格式导入上限")
    }
    var published = false
    var created = false
    var importedID: Int64?
    do {
        let result = try runtime.library.importStaged(copy, title: cleanTitle, cancel: cancel)
        importedID = result.id
        created = result.created
        guard let stored = try runtime.library.books().first(where: { $0.id == result.id }) else {
            throw HostError.invalidResult("SDK 导入后未找到原件记录")
        }
        // A completed large PDF commit must be reconciled even if cancellation
        // arrived while the SDK was freezing its on-disk snapshot.
        let reconcile = copy.fingerprint.bytes > smallSourceLimit && copy.fingerprint.format == "pdf"
            ? HostCancelBox() : cancel
        let actual = try runtime.library.sourceFingerprint(book: stored, cancel: reconcile)
        guard actual == copy.fingerprint else {
            throw HostError.invalidResult("SDK 存储原件与私有导入副本不一致")
        }
        try reconcile.commit {}
        let deck = isDeckFormat(actual.format)
        let canonicalID: Int64
        if deck {
            // Legacy catalog/commands/original-sharing cannot represent PowerPoint;
            // keep the deck in the SDK library and clients2 store only.
            canonicalID = stored.id
            published = true
        } else {
            canonicalID = try runtime.catalog.attach(book: stored, fingerprint: actual, library: runtime.library)
            published = true
        }
        if let core {
            try core.upsertBook(sha256: actual.sha256, title: stored.title, author: stored.author,
                                format: actual.format, bytes: actual.bytes, sdkId: canonicalID,
                                nowMs: nowMs())
            try core.save()
        }
        if actual.bytes > smallSourceLimit, canonicalID == stored.id {
            runtime.library.largeCache.store(canonicalID, copy: copy, cancel: reconcile)
        }
        var cover = runtime.library.coverData(bookID: canonicalID)
        if deck && cover == nil {
            cover = runtime.library.generateAndStoreFirstPageCover(bookID: canonicalID, font: runtime.font)
        }
        return (actual.format + ":" + actual.sha256, cover)
    } catch {
        if !published, created, let importedID {
            try? runtime.library.delete(bookID: importedID)
        }
        throw error
    }
}

func importBookFile(url: URL, root: URL, runtime: AppRuntime, core: EXR2CoreBridge?,
                    cancel: HostCancelBox) throws -> (key: String, cover: Data?) {
    try cancel.check()
    guard url.isFileURL else { throw HostError.invalidInput("仅支持本地书籍文件") }
    let scoped = url.startAccessingSecurityScopedResource()
    defer { if scoped { url.stopAccessingSecurityScopedResource() } }
    guard supportedImportFormat(forExtension: url.pathExtension) != nil else {
        throw HostError.invalidInput("不支持的格式：\(url.pathExtension.isEmpty ? "无扩展名" : url.pathExtension)")
    }
    let values = try url.resourceValues(forKeys: [.isRegularFileKey, .fileSizeKey])
    guard values.isRegularFile == true, let fileSize = values.fileSize else {
        throw HostError.invalidInput("请选择普通的本地书籍文件")
    }
    let size = Int64(fileSize)
    let limit = sourceLimit(url.pathExtension)
    guard size > 0 else { throw HostError.invalidInput("文件为空") }
    guard size <= limit else {
        throw HostError.invalidInput("\(formatDisplayName(url.pathExtension)) 文件超过 \(limit / 1048576) MiB 导入上限")
    }
    let copy = try HostImportCopy(file: url, root: root.appendingPathComponent("import-staging", isDirectory: true),
                                  cancel: cancel, allowPresentations: true)
    do {
        let title = url.deletingPathExtension().lastPathComponent
        let outcome = try importVerifiedBook(copy: copy, title: title.isEmpty ? "未命名书籍" : title,
                                             runtime: runtime, core: core, cancel: cancel)
        try copy.close()
        return outcome
    } catch {
        try? copy.close()
        throw error
    }
}

func sha256Hex(_ data: Data) -> String {
    SHA256.hash(data: data).map { String(format: "%02x", $0) }.joined()
}

// HostCatalog owns short-lived transactions on the product database and has no
// public local-book detach helper. Remove the local mapping and metadata rows
// transactionally so a deleted book cannot reappear as a cloud-only row or
// keep a stale SDK ID that would break a later re-import of the same file.
// Immutable revision history (if any) is retained by design.
func removeProductBookRecord(databaseURL: URL, sdkID: Int64, bookKey: String) throws {
    guard sdkID > 0, bookKey.utf8.count <= 96,
          bookKey.utf8.allSatisfy({ ($0 >= 97 && $0 <= 122) || ($0 >= 48 && $0 <= 57) || $0 == 58 }) else {
        throw HostError.invalidInput("产品书籍移除参数无效")
    }
    var opened: OpaquePointer?
    let status = databaseURL.path.withCString {
        sqlite3_open_v2($0, &opened, SQLITE_OPEN_READWRITE | SQLITE_OPEN_FULLMUTEX, nil)
    }
    guard status == SQLITE_OK, let database = opened else {
        if let opened { _ = sqlite3_close_v2(opened) }
        throw HostError.invalidResult("无法打开产品书库以移除书籍")
    }
    defer { _ = sqlite3_close_v2(database) }
    _ = sqlite3_busy_timeout(database, 5000)
    func execute(_ sql: String) throws {
        if sqlite3_exec(database, sql, nil, nil, nil) != SQLITE_OK {
            throw HostError.invalidResult("产品书籍移除失败：\(String(cString: sqlite3_errmsg(database)))")
        }
    }
    try execute("PRAGMA foreign_keys=ON;")
    try execute("BEGIN IMMEDIATE;")
    do {
        for table in ["reader_book_shelves", "reader_book_tags", "reader_book_series"] {
            try execute("DELETE FROM \(table) WHERE book_key='\(bookKey)';")
        }
        try execute("DELETE FROM reader_local_books WHERE sdk_book_id=\(sdkID);")
        try execute("DELETE FROM reader_books WHERE book_key='\(bookKey)';")
        try execute("COMMIT;")
    } catch {
        _ = try? execute("ROLLBACK;")
        throw error
    }
}

// Keep the product catalog's copy of book metadata aligned with user edits so
// product shelf queries and the first explicit WebDAV sync use current values.
func updateProductBookMetadata(databaseURL: URL, bookKey: String, title: String? = nil,
                               author: String? = nil, favorite: Bool? = nil) throws {
    guard bookKey.utf8.count <= 96,
          bookKey.utf8.allSatisfy({ ($0 >= 97 && $0 <= 122) || ($0 >= 48 && $0 <= 57) || $0 == 58 }) else {
        throw HostError.invalidInput("产品书籍元数据参数无效")
    }
    guard title != nil || author != nil || favorite != nil else { return }
    guard FileManager.default.fileExists(atPath: databaseURL.path) else { return }
    var opened: OpaquePointer?
    let status = databaseURL.path.withCString {
        sqlite3_open_v2($0, &opened, SQLITE_OPEN_READWRITE | SQLITE_OPEN_FULLMUTEX, nil)
    }
    guard status == SQLITE_OK, let database = opened else {
        if let opened { _ = sqlite3_close_v2(opened) }
        throw HostError.invalidResult("无法打开产品书库以更新书目信息")
    }
    defer { _ = sqlite3_close_v2(database) }
    _ = sqlite3_busy_timeout(database, 5000)
    func execute(_ sql: String) throws {
        if sqlite3_exec(database, sql, nil, nil, nil) != SQLITE_OK {
            throw HostError.invalidResult("产品书目信息更新失败：\(String(cString: sqlite3_errmsg(database)))")
        }
    }
    func literal(_ value: String) throws -> String {
        guard !value.utf8.contains(0) else { throw HostError.invalidInput("书目信息包含空字符") }
        return "'" + value.replacingOccurrences(of: "'", with: "''") + "'"
    }
    var assignments: [String] = []
    if let title {
        guard !title.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else {
            throw HostError.invalidInput("书名不能为空")
        }
        let titleSQL = try literal(title)
        let sortSQL = try literal(title.precomposedStringWithCanonicalMapping)
        assignments.append("title=" + titleSQL)
        assignments.append("sort_title=" + sortSQL)
    }
    if let author {
        let authorSQL = try literal(author)
        assignments.append("author=" + authorSQL)
    }
    if let favorite {
        assignments.append("favorite=\(favorite ? 1 : 0)")
    }
    try execute("PRAGMA foreign_keys=ON;")
    try execute("BEGIN IMMEDIATE;")
    do {
        try execute("UPDATE reader_books SET \(assignments.joined(separator: ", ")) WHERE book_key='\(bookKey)';")
        try execute("COMMIT;")
    } catch {
        _ = try? execute("ROLLBACK;")
        throw error
    }
}
