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
        let baseline = try peakRSS()
        let imported = try importBookFile(url: sample, root: root, runtime: profile, core: core, cancel: cancel)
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
        let engine = ReaderEngine(runtime: profile)
        defer { engine.close() }
        let viewport = CGSize(width: 640, height: 960)
        let first = try engine.open(bookID: book.sdkId, key: book.key, viewport: viewport,
                                    settings: .defaults, systemDark: false, coreBook: book, cancel: cancel)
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
        for page in 1..<12 {
            last = try engine.turn(1, cancel: cancel)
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
        let reopened = try engine.open(bookID: saved.sdkId, key: saved.key, viewport: viewport,
                                       settings: .defaults, systemDark: false, coreBook: saved,
                                       localReadingTimestamp: saved.readingTimestamp, cancel: cancel)
        guard reopened.pageIndex == 11, try contrast(reopened) == lastDelta else { throw ioError("末页恢复失败") }
        engine.close()
        let fingerprint = HostSourceFingerprint(format: format, sha256: book.sha256, bytes: book.bytes)
        let export = root.appendingPathComponent("exports")
        try profile.requireOriginalExport(bookID: book.sdkId, expected: fingerprint, cancel: cancel)
        try profile.library.exportSyncOriginal(bookID: book.sdkId, expected: fingerprint,
                                               directory: export, cancel: cancel)
        let restored = try importBookFile(url: export.appendingPathComponent(book.sha256 + "." + format),
                                          root: root, runtime: profile, core: core, cancel: cancel)
        guard restored.key == book.key, try lookup(core).page == 11,
              try profile.library.books().count == 1 else { throw ioError("导出后重新导入不一致") }
        return "size=\(book.bytes) sha256=\(book.sha256) pages=12 contrast=\(firstDelta),\(lastDelta) resume=11 pdfBytesRead=\(rangeBytes) peakRSSBytes=\(baseline),\(afterImport),\(afterRead),\(try peakRSS())"
    }
}
