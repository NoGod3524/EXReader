// SPDX-License-Identifier: MIT
import Foundation
import CoreGraphics
import Darwin

// Run on the app's SDK queue, in a profile separate from the existing restart checks.
enum LargeValidation {
    static func peakRSS() throws -> Int64 {
        var usage = rusage()
        guard getrusage(RUSAGE_SELF, &usage) == 0, usage.ru_maxrss > 0 else {
            throw ioError("无法读取进程峰值内存")
        }
        return Int64(usage.ru_maxrss)
    }

    static func contrast(_ frame: ReaderFrame) throws -> Int {
        guard let image = frame.images.first, image.bitsPerPixel == 32,
              image.width >= 100, image.height >= 100,
              let data = image.dataProvider?.data, let base = CFDataGetBytePtr(data),
              CFDataGetLength(data) >= image.bytesPerRow * image.height else {
            throw ioError("大文件渲染结果无效")
        }
        let row = base.advanced(by: image.bytesPerRow * (image.height / 4))
        return Int(row[(image.width / 4) * 4 + 1]) - Int(row[(image.width * 3 / 4) * 4 + 1])
    }

    static func run(format: String, model: AppModel, runtime: AppRuntime) throws -> String {
        let sample = model.rootURL.appendingPathComponent("large-inbox/panels." + format)
        let root = model.rootURL.appendingPathComponent(UUID().uuidString, isDirectory: true)
        let fm = FileManager.default
        try fm.createDirectory(at: root, withIntermediateDirectories: true)
        defer { try? fm.removeItem(at: root) }
        guard let migration = Bundle.main.url(forResource: "reader-catalog-v1", withExtension: "sql") else {
            throw ioError("缺少迁移 SQL")
        }
        let cancel = HostCancelBox()
        let profile = try AppRuntime(root: root, library: HostLibrary(path: root.appendingPathComponent("library.sqlite")),
                                     catalog: HostCatalog(path: root.appendingPathComponent("catalog.db"),
                                                          migrationURL: migration, ownerQueue: model.engineQueue),
                                     font: runtime.font, fontData: runtime.fontData, fontSHA: runtime.fontSHA)
        let coreDir = root.appendingPathComponent("core")
        try fm.createDirectory(at: coreDir, withIntermediateDirectories: true)
        let core = try EXR2CoreBridge(directory: coreDir.path)
        func stamp() -> UInt64 { DispatchTime.now().uptimeNanoseconds }
        func milliseconds(_ nanos: UInt64) -> String {
            String(format: "%.3f", locale: Locale(identifier: "en_US_POSIX"), Double(nanos) / 1_000_000)
        }
        let baseline = try peakRSS()
        let importStart = stamp()
        let imported = try importBookFile(url: sample, root: root, runtime: profile, core: core, cancel: cancel)
        let importTime = milliseconds(stamp() - importStart)
        let afterImport = try peakRSS()
        func lookup(_ bridge: EXR2CoreBridge) throws -> CoreBook {
            let snapshot = try JSONDecoder().decode(CoreSnapshot.self, from: Data(bridge.snapshotJson().utf8))
            guard let book = snapshot.books.first, snapshot.books.count == 1, book.key == imported.key,
                  book.bytes > smallSourceLimit, book.bytes <= sourceLimit(format), book.format == format else {
                throw ioError("大文件未成功导入")
            }
            return book
        }
        let book = try lookup(core)
        guard let cache = profile.library.largeCache.directory() else { throw ioError("缓存目录不可用") }
        defer { _ = rmdir(cache.path) }
        let cached = cache.appendingPathComponent("exr2-" + book.sha256 + "." + format)
        var info = stat()
        guard lstat(cached.path, &info) == 0, info.st_size == book.bytes, info.st_nlink == 1,
              UInt32(info.st_mode) & UInt32(S_IFMT) == UInt32(S_IFREG),
              info.st_mode & 0o077 == 0 else { throw ioError("导入后缓存缺失、权限或大小错误") }
        let engine = ReaderEngine(runtime: profile)
        defer { engine.close() }
        let viewport = CGSize(width: 640, height: 960)
        let firstStart = stamp()
        let first = try engine.open(bookID: book.sdkId, key: book.key, viewport: viewport,
                                    settings: .defaults, systemDark: false, coreBook: book, cancel: cancel)
        let firstTime = milliseconds(stamp() - firstStart)
        let openTime = milliseconds(engine.fixedOpenNanoseconds)
        let firstPeak = try peakRSS()
        guard engine.largeCacheHit else { throw ioError("首次打开未命中已验证缓存") }
        let firstDelta = try contrast(first)
        guard engine.hasLargeSource, first.pageIndex == 0, first.totalPages == 12, abs(firstDelta) > 100 else {
            throw ioError("首页未按范围读取或色块对比不足 \(firstDelta)")
        }
        if format == "pdf" {
            let cancelled = HostCancelBox()
            cancelled.cancel()
            do {
                _ = try engine.search(query: "Panel", resume: nil, cancel: cancelled)
                throw ioError("已取消的 PDF 搜索未终止")
            } catch HostError.cancelled {}
            let (batch, _) = try engine.search(query: "Panel", resume: nil, cancel: cancel)
            let (end, _) = try engine.search(query: "Panel", resume: batch.next, cancel: cancel)
            let (changed, _) = try engine.search(query: "Panel 1", resume: batch.next, cancel: cancel)
            var foreign = batch.next
            foreign.source_key.0 = 0
            let (reset, _) = try engine.search(query: "Panel", resume: foreign, cancel: cancel)
            guard batch.complete, end.complete, end.hits.isEmpty,
                  changed.hits.first?.unit == 0, reset.hits.first?.unit == 0 else {
                throw ioError("PDF 搜索游标的续查或重置失败")
            }
            guard first.pageText.contains("Panel 1"), batch.hits.first?.unit == 0, batch.hits.last?.unit == 11 else {
                throw ioError("PDF 文字或跨页搜索失败 \(batch.hits.count)")
            }
        }
        let directory = try engine.navigationPage(parent: .max, first: 0, cancel: cancel)
        guard directory.rows.count == 12, directory.rows.last?.index == 11 else { throw ioError("页码目录不完整") }
        var last = first
        var lastTime = ""
        for page in 1..<12 {
            let turnStart = stamp()
            last = try engine.turn(1, cancel: cancel)
            if page == 11 { lastTime = milliseconds(stamp() - turnStart) }
            guard last.pageIndex == page, last.isUserMove else { throw ioError("翻页失败 \(page)") }
        }
        let lastDelta = try contrast(last)
        guard abs(lastDelta) > 100, lastDelta * firstDelta < 0, !last.canNext else {
            throw ioError("末页色块或页码不匹配 \(lastDelta)")
        }
        try engine.persistCurrent()
        try core.updateProgress(bookKey: book.key, page: last.pageIndex, totalPages: 12,
                                progressPermille: last.progressPermille, finished: true, nowMs: 1000)
        let rangeBytes = engine.largePDFBytesRead
        engine.close()
        let afterRead = try peakRSS()
        let saved = try lookup(EXR2CoreBridge(directory: coreDir.path))
        guard try profile.library.books().first?.position == 0,
              format != "pdf" || rangeBytes > 0 else { throw ioError("大文件进度或按范围读取异常") }
        let reopenStart = stamp()
        let reopened = try engine.open(bookID: saved.sdkId, key: saved.key, viewport: viewport,
                                       settings: .defaults, systemDark: false, coreBook: saved,
                                       localReadingTimestamp: saved.readingTimestamp, cancel: cancel)
        let reopenTime = milliseconds(stamp() - reopenStart)
        let reopenPeak = try peakRSS()
        guard engine.largeCacheHit, reopened.pageIndex == 11, try contrast(reopened) == lastDelta else { throw ioError("末页恢复失败") }
        engine.close()
        // Change one byte without changing the length. Validation must reject
        // this hit before rendering, then repopulate from the SDK on next open.
        let descriptor = Darwin.open(cached.path, O_RDWR | O_NOFOLLOW | O_CLOEXEC)
        guard descriptor >= 0 else { throw ioError("无法验证缓存完整性") }
        var byte: UInt8 = 0
        let readCount = pread(descriptor, &byte, 1, 0)
        byte ^= 1
        let wrote = pwrite(descriptor, &byte, 1, 0)
        Darwin.close(descriptor)
        guard readCount == 1, wrote == 1 else { throw ioError("无法注入等长缓存损坏") }
        func verifyOpen(hit: Bool) throws -> String {
            let start = stamp()
            let frame = try engine.open(bookID: saved.sdkId, key: saved.key, viewport: viewport,
                                        settings: .defaults, systemDark: false, coreBook: saved,
                                        localReadingTimestamp: saved.readingTimestamp, cancel: cancel)
            let elapsed = milliseconds(stamp() - start)
            defer { engine.close() }
            guard engine.largeCacheHit == hit, frame.pageIndex == 11, try contrast(frame) == lastDelta else {
                throw ioError("缓存恢复失败 hit=\(engine.largeCacheHit) page=\(frame.pageIndex)")
            }
            return elapsed
        }
        let fallbackTime = try verifyOpen(hit: false)
        guard !fm.fileExists(atPath: cached.path) else { throw ioError("损坏缓存未被移除") }
        let rebuildTime = try verifyOpen(hit: true)
        let fingerprint = HostSourceFingerprint(format: format, sha256: book.sha256, bytes: book.bytes)
        let export = root.appendingPathComponent("exports")
        try profile.requireOriginalExport(bookID: book.sdkId, expected: fingerprint, cancel: cancel)
        try profile.library.exportSyncOriginal(bookID: book.sdkId, expected: fingerprint,
                                               directory: export, cancel: cancel)
        let restored = try importBookFile(url: export.appendingPathComponent(book.sha256 + "." + format),
                                          root: root, runtime: profile, core: core, cancel: cancel)
        guard restored.key == book.key, try lookup(core).page == 11,
              try profile.library.books().count == 1 else { throw ioError("导出后重新导入不一致") }
        let finalPeak = try peakRSS()
        try profile.library.delete(bookID: book.sdkId)
        guard !fm.fileExists(atPath: cached.path) else { throw ioError("删除书籍后仍有缓存") }
        let timing = "importMs=\(importTime) openMs=\(openTime) firstMs=\(firstTime) lastMs=\(lastTime) reopenMs=\(reopenTime) fallbackMs=\(fallbackTime) rebuildMs=\(rebuildTime)"
        let memory = "peakRSSDeltaBytes=\(afterImport - baseline),\(firstPeak - afterImport),\(afterRead - firstPeak),\(reopenPeak - afterRead),\(finalPeak - reopenPeak)"
        return "format=\(format) cache=hit,reopen,fallback,rebuild,removed \(timing) \(memory) size=\(book.bytes) sha256=\(book.sha256) pages=12 contrast=\(firstDelta),\(lastDelta) resume=11 pdfBytesRead=\(rangeBytes) peakRSSBytes=\(baseline),\(afterImport),\(afterRead),\(finalPeak)"
    }
}
