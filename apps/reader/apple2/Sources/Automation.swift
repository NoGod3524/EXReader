// SPDX-License-Identifier: MIT
// Hidden CI validation driver. It is activated only by the explicit
// --exreader2-automation launch argument and is never exposed in normal UI.
import Foundation
import CoreGraphics
import QuartzCore
import Darwin
import CEXReader
#if os(iOS)
import UIKit
#else
import AppKit
#endif

struct AutomationCheck: Codable {
    let name: String
    let passed: Bool
    let detail: String
}

struct AutomationPhaseState: Codable {
    let phase: String
    let passed: Bool
    let checks: [AutomationCheck]
    let error: String
    let sourceSha: String
    let platform: String
    let screenshots: [String]
    let epubPart: Int?
    let epubPath: String?
    let epubOffset: Int?
    let epubPageIndex: Int?
    let epubPageTextPrefix: String?
}

struct AutomationReport: Codable {
    let schema: String
    let passed: Bool
    let phase: String
    let platform: String
    let deviceModel: String
    let systemVersion: String
    let clientVersion: String
    let sdkVersion: String
    let sourceSha: String
    let checks: [AutomationCheck]
    let screenshots: [String]
    let phase1: AutomationPhaseState?
    let error: String
    let fixtureHashes: [String: String]
    let summary: [String: Int]
}

final class AutomationRunner {
    static let shared = AutomationRunner()

    private var model: AppModel?
    private var phase = ""
    private var outputDir: URL?
    private var checks: [AutomationCheck] = []
    private var screenshots: [String] = []
    private var fixtureHashes: [String: String] = [:]
    private var phase1State: AutomationPhaseState?
    private var running = false
    private var finished = false
    private var storyFinalPart: Int?
    private var storyFinalPath: String?
    private var storyFinalOffset: Int?
    private var storyFinalPageIndex: Int?
    private var storyFinalTextPrefix: String?

    private var sourceSha: String {
        (Bundle.main.object(forInfoDictionaryKey: "EXRSourceSHA") as? String) ?? "unknown"
    }

    private var platformName: String {
#if os(iOS)
        return UIDevice.current.userInterfaceIdiom == .pad ? "iPad" : "iPhone"
#else
        return "macOS"
#endif
    }

    private var deviceModel: String {
#if os(iOS)
        return UIDevice.current.model
#else
        return "Mac"
#endif
    }

    private var systemVersion: String {
#if os(iOS)
        return UIDevice.current.systemVersion
#else
        return ProcessInfo.processInfo.operatingSystemVersionString
#endif
    }

    private var sdkVersion: String {
        (Bundle.main.object(forInfoDictionaryKey: "EXRSDKVersion") as? String) ?? HOST_SDK_VERSION
    }

    private func argumentValue(_ flag: String) -> String? {
        let args = CommandLine.arguments
        if let index = args.firstIndex(of: flag), index + 1 < args.count {
            return args[index + 1]
        }
        for value in args where value.hasPrefix(flag + "=") {
            return String(value.dropFirst(flag.count + 1))
        }
        return nil
    }

    func beginIfRequested(model: AppModel) {
        guard let requested = argumentValue("--exreader2-automation"), !running else { return }
        running = true
        phase = requested
        self.model = model
#if os(macOS)
        NSApplication.shared.activate(ignoringOtherApps: true)
#endif
        prepareOutputDirectory(model: model)
        poll(deadline: Date().addingTimeInterval(90), condition: {
            if model.ready { return true }
            if !model.startupError.isEmpty || (!model.errorText.isEmpty && !model.busy) { return true }
            return false
        }) { [weak self] ready in
            guard let self else { return }
            guard ready, model.ready else {
                self.fail("书库初始化失败：\(model.errorText.isEmpty ? model.startupError : model.errorText)")
                return
            }
            if requested == "phase1" {
                self.runPhase1()
            } else if requested == "phase2" {
                self.runPhase2()
            } else {
                self.fail("未知自动化阶段：\(requested)")
            }
        }
    }

    private func prepareOutputDirectory(model: AppModel) {
        let directory: URL
#if os(iOS)
        let documents = FileManager.default.urls(for: .documentDirectory, in: .userDomainMask).first
            ?? model.rootURL
        directory = documents.appendingPathComponent("exreader2-automation", isDirectory: true)
#else
        directory = model.rootURL.appendingPathComponent("automation", isDirectory: true)
#endif
        try? FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        try? FileManager.default.createDirectory(at: directory.appendingPathComponent("screenshots", isDirectory: true),
                                                  withIntermediateDirectories: true)
        try? FileManager.default.createDirectory(at: directory.appendingPathComponent("exports", isDirectory: true),
                                                  withIntermediateDirectories: true)
        outputDir = directory
    }

    private func poll(deadline: Date, condition: @escaping () -> Bool, completion: @escaping (Bool) -> Void) {
        if condition() {
            completion(true)
            return
        }
        if Date() >= deadline {
            completion(false)
            return
        }
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.1) { [weak self] in
            self?.poll(deadline: deadline, condition: condition, completion: completion)
        }
    }

    private func check(_ name: String, _ condition: Bool, _ detail: String = "") {
        checks.append(AutomationCheck(name: name, passed: condition, detail: detail))
    }

    private func require(_ name: String, _ condition: Bool, _ detail: String, next: @escaping () -> Void) {
        check(name, condition, detail)
        if condition {
            next()
        } else {
            fail("检查失败：\(name)（\(detail)）")
        }
    }

    private func fixtureURL(_ name: String, _ ext: String) -> URL? {
        Bundle.main.url(forResource: name, withExtension: ext)
    }

    private func fixtureHash(_ url: URL?) -> String {
        guard let url, let data = try? Data(contentsOf: url) else { return "" }
        return sha256Hex(data)
    }

    private func writeJSON<T: Encodable>(_ value: T, to name: String) throws {
        guard let outputDir else { throw ioError("缺少自动化输出目录") }
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.prettyPrinted, .sortedKeys]
        let data = try encoder.encode(value)
        try data.write(to: outputDir.appendingPathComponent(name), options: .atomic)
    }

    private func phaseState(passed: Bool, error: String) -> AutomationPhaseState {
        AutomationPhaseState(phase: phase, passed: passed, checks: checks, error: error,
                             sourceSha: sourceSha, platform: platformName, screenshots: screenshots,
                             epubPart: storyFinalPart, epubPath: storyFinalPath,
                             epubOffset: storyFinalOffset, epubPageIndex: storyFinalPageIndex,
                             epubPageTextPrefix: storyFinalTextPrefix)
    }

    private func fail(_ message: String) {
        guard !finished else { return }
        finished = true
        checks.append(AutomationCheck(name: "automation", passed: false, detail: message))
        let state = phaseState(passed: false, error: message)
        if phase == "phase1" {
            try? writeJSON(state, to: "phase1.json")
        } else {
            let report = AutomationReport(schema: "exreader2-apple-app-validation-v1", passed: false,
                                          phase: phase, platform: platformName, deviceModel: deviceModel,
                                          systemVersion: systemVersion,
                                          clientVersion: EXR2CoreBridge.clientVersion(),
                                          sdkVersion: sdkVersion, sourceSha: sourceSha,
                                          checks: checks, screenshots: screenshots, phase1: phase1State,
                                          error: message, fixtureHashes: fixtureHashes, summary: [:])
            try? writeJSON(report, to: "report.json")
        }
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.3) {
            Darwin.exit(2)
        }
    }

    private func finishPhase1() {
        guard !finished else { return }
        if let failed = checks.first(where: { !$0.passed }) {
            fail("检查未全部通过：\(failed.name)")
            return
        }
        finished = true
        let state = phaseState(passed: true, error: "")
        do {
            try writeJSON(state, to: "phase1.json")
        } catch {
            Darwin.exit(2)
            return
        }
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.4) {
            Darwin.exit(0)
        }
    }

    private func finishPhase2(summary: [String: Int]) {
        guard !finished else { return }
        if let failed = checks.first(where: { !$0.passed }) {
            fail("检查未全部通过：\(failed.name)")
            return
        }
        finished = true
        let report = AutomationReport(schema: "exreader2-apple-app-validation-v1", passed: true,
                                      phase: phase, platform: platformName, deviceModel: deviceModel,
                                      systemVersion: systemVersion,
                                      clientVersion: EXR2CoreBridge.clientVersion(),
                                      sdkVersion: sdkVersion, sourceSha: sourceSha,
                                      checks: checks, screenshots: screenshots, phase1: phase1State,
                                      error: "", fixtureHashes: fixtureHashes, summary: summary)
        do {
            try writeJSON(report, to: "report.json")
        } catch {
            Darwin.exit(2)
            return
        }
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.4) {
            Darwin.exit(0)
        }
    }

    // MARK: - Screenshots

    private func captureScreenshot(_ name: String, completion: @escaping (Bool) -> Void) {
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.45) { [weak self] in
            guard let self, let outputDir = self.outputDir else {
                completion(false)
                return
            }
            let destination = outputDir.appendingPathComponent("screenshots").appendingPathComponent(name)
#if os(iOS)
            let scenes = UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }
            let windows = scenes.flatMap { $0.windows }
            guard let window = windows.first(where: { $0.isKeyWindow }) ?? windows.first else {
                completion(false)
                return
            }
            let bounds = window.bounds
            guard bounds.width > 0, bounds.height > 0 else {
                completion(false)
                return
            }
            let renderer = UIGraphicsImageRenderer(bounds: bounds)
            let image = renderer.image { _ in
                window.drawHierarchy(in: bounds, afterScreenUpdates: true)
            }
            guard let data = image.pngData() else {
                completion(false)
                return
            }
#else
            guard let window = NSApplication.shared.windows.first(where: { $0.isVisible }) ?? NSApplication.shared.windows.first,
                  let view = window.contentView else {
                completion(false)
                return
            }
            window.makeKeyAndOrderFront(nil)
            NSApplication.shared.activate(ignoringOtherApps: true)
            let bounds = view.bounds
            guard bounds.width > 0, bounds.height > 0 else {
                completion(false)
                return
            }
            var candidates: [Data] = []
            if let representation = view.bitmapImageRepForCachingDisplay(in: bounds) {
                view.cacheDisplay(in: bounds, to: representation)
                if let png = representation.representation(using: .png, properties: [:]) {
                    candidates.append(png)
                }
            }
            let scale = window.backingScaleFactor > 0 ? window.backingScaleFactor : 1.0
            let pixelWidth = Int(bounds.width * scale)
            let pixelHeight = Int(bounds.height * scale)
            if pixelWidth > 0, pixelHeight > 0,
               let context = CGContext(data: nil, width: pixelWidth, height: pixelHeight,
                                       bitsPerComponent: 8, bytesPerRow: 0,
                                       space: CGColorSpaceCreateDeviceRGB(),
                                       bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue) {
                context.scaleBy(x: scale, y: scale)
                if let layer = view.layer {
                    layer.render(in: context)
                }
                if let rendered = context.makeImage(),
                   let png = NSBitmapImageRep(cgImage: rendered).representation(using: .png, properties: [:]) {
                    candidates.append(png)
                }
            }
            guard let data = candidates.max(by: { $0.count < $1.count }) else {
                completion(false)
                return
            }
#endif
            do {
                try data.write(to: destination, options: .atomic)
                self.screenshots.append(name)
                completion(true)
            } catch {
                completion(false)
            }
        }
    }

    // MARK: - Reader helpers

    private func waitReaderLoaded(_ key: String, deadline: Date = Date().addingTimeInterval(60),
                                  completion: @escaping (Bool) -> Void) {
        guard let model else {
            completion(false)
            return
        }
        if model.reader.currentKey == key, model.reader.frame != nil, !model.reader.busy {
            completion(true)
            return
        }
        if Date() >= deadline {
            completion(false)
            return
        }
        if !model.reader.busy, model.reader.currentKey == nil, !model.reader.errorText.isEmpty {
            completion(false)
            return
        }
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.12) { [weak self] in
            self?.waitReaderLoaded(key, deadline: deadline, completion: completion)
        }
    }

    private func activateBook(_ book: CoreBook, completion: @escaping (Result<Void, Error>) -> Void) {
        guard let model else {
            completion(.failure(ioError("模型不可用")))
            return
        }
        let openIt = { [weak self] in
            model.openBook(book)
            self?.waitReaderLoaded(book.key) { loaded in
                if loaded {
                    completion(.success(()))
                } else {
                    completion(.failure(ioError(model.reader.errorText.isEmpty ? "打开书籍失败" : model.reader.errorText)))
                }
            }
        }
        if model.openedBookKey != nil {
            model.closeCurrentBook { openIt() }
        } else {
            openIt()
        }
    }

    private func book(named title: String) -> CoreBook? {
        model?.books.first(where: { $0.title == title })
    }

    private func writeExport(_ text: String, name: String) {
        guard let outputDir else { return }
        try? Data(text.utf8).write(to: outputDir.appendingPathComponent("exports").appendingPathComponent(name),
                                   options: .atomic)
    }

    // MARK: - Phase 1

    private func runPhase1() {
        guard let model else { return }
        let guideURL = fixtureURL("EXReader2-Guide", "pdf")
        let pagesURL = fixtureURL("EXReader2-Pages", "pdf")
        let storyURL = fixtureURL("EXReader2-Story", "epub")
        let comicURL = fixtureURL("EXReader2-Comic", "cbz")
        let textURL = fixtureURL("EXReader2-Text", "txt")
        fixtureHashes = [
            "EXReader2-Guide.pdf": fixtureHash(guideURL),
            "EXReader2-Pages.pdf": fixtureHash(pagesURL),
            "EXReader2-PagesParser.pdf": fixtureHash(fixtureURL("EXReader2-PagesParser", "pdf")),
            "EXReader2-ImageOnly.pdf": fixtureHash(fixtureURL("EXReader2-ImageOnly", "pdf")),
            "EXReader2-Story.epub": fixtureHash(storyURL),
            "EXReader2-Comic.cbz": fixtureHash(comicURL),
            "EXReader2-Text.txt": fixtureHash(textURL)
        ]
        let formatsData = EXR2CoreBridge.formatsJson().data(using: .utf8)
        let formats = formatsData.flatMap { try? JSONDecoder().decode([CoreFormat].self, from: $0) } ?? []
        let night = EXR2CoreBridge.themeColors(preset: ReaderTheme.night.rawValue, systemDark: false)
        let spreads = EXR2CoreBridge.comicSpreads(pageCount: 4, coverAlone: true,
                                                  wide: [NSNumber(value: 0), NSNumber(value: 0),
                                                         NSNumber(value: 0), NSNumber(value: 0)])
        let ordered = EXR2CoreBridge.visualSpreadOrder(pages: [NSNumber(value: 1), NSNumber(value: 2)],
                                                       rtl: true).map { $0.intValue }
        check("core.version", EXR2CoreBridge.clientVersion() == "2.0.0", EXR2CoreBridge.clientVersion())
        check("sdk.version", sdkVersion == "3.42.0" && HOST_SDK_VERSION == "3.42.0",
              "\(sdkVersion)/\(HOST_SDK_VERSION)")
        check("core.formats", formats.count == 9 && formats.contains(where: { $0.id == "pdf" }) &&
              formats.contains(where: { $0.id == "epub" }) && formats.contains(where: { $0.id == "cbz" }),
              "formats=\(formats.map { $0.id }.joined(separator: ","))")
        check("core.theme", night.count == 4 && night[0].uint32Value == 0xE5E1D8FF &&
              night[1].uint32Value == 0x171716FF && night[2].boolValue && night[3].intValue == 2,
              "night=\(night)")
        check("core.detect", EXR2CoreBridge.detectFormat(fileName: "book.bin", mime: "application/epub+zip",
                                                         head: nil) == "epub", "mime epub")
        let spreadInts = spreads.map { row in row.map { $0.intValue } }
        check("core.comic", spreadInts.count == 3 && spreadInts.first == [0] &&
              spreadInts[1] == [1, 2] && ordered == [2, 1], "spreads=\(spreadInts)")
        check("core.defaults", model.settings == CoreSettings.defaults, "default settings")
        let fixtures = [guideURL, pagesURL, storyURL, comicURL, textURL]
        require("fixtures.bundled", fixtures.allSatisfy { $0 != nil } &&
                fixtureHashes.values.allSatisfy { $0.count == 64 }, "fixture hashes complete") {
            model.importFiles(fixtures.compactMap { $0 }) { [weak self] result in
                guard let self else { return }
                switch result {
                case .failure(let error):
                    self.fail("导入仓库真实文档失败：\(describeError(error))")
                case .success(let imported):
                    self.require("import.five", imported.count == 5 && model.books.count == 5,
                                 "imported=\(imported.count) books=\(model.books.count)") {
                        self.captureScreenshot("01-library.png") { captured in
                            self.require("screenshot.01-library", captured, "01-library.png") {
                                self.phase1PdfGuide()
                            }
                        }
                    }
                }
            }
        }
    }

    private func phase1PdfGuide() {
        guard let model, let guide = book(named: "EXReader2-Guide") else {
            fail("缺少导入的 PDF 指南")
            return
        }
        activateBook(guide) { [weak self] result in
            guard let self else { return }
            guard case .success = result, let frame = model.reader.frame else {
                self.fail("打开 PDF 指南失败：\(model.reader.errorText)")
                return
            }
            self.require("pdf.open", frame.totalPages == 1 && frame.pageText.contains("EXReader"),
                         "pages=\(frame.totalPages ?? 0) text=\(frame.pageText.prefix(60))") {
                model.reader.prepareSearch()
                model.reader.searchQuery = "EXReader"
                model.reader.findInBook { [weak self] result in
                    guard let self else { return }
                    guard case .success = result, let hit = model.reader.searchHits.first else {
                        self.fail("PDF 书内查找未找到 EXReader：\(model.reader.searchStatus)")
                        return
                    }
                    self.check("pdf.search", model.reader.searchHits.count >= 1 && hit.quote.contains("EXReader"),
                               "hits=\(model.reader.searchHits.count)")
                    model.reader.selectSearchHit(hit) { [weak self] jumpResult in
                        guard let self else { return }
                        guard case .success = jumpResult, let updated = model.reader.frame else {
                            self.fail("PDF 搜索结果跳转失败：\(model.reader.errorText)")
                            return
                        }
                        self.require("pdf.search.jump", updated.pageText.contains("EXReader"),
                                     "jumped=\(updated.pageText.prefix(40))") {
                            model.reader.addBookmark { [weak self] bookmarkResult in
                                guard let self else { return }
                                guard case .success = bookmarkResult else {
                                    self.fail("添加 PDF 书签失败：\(model.reader.errorText)")
                                    return
                                }
                                let bookmarks = model.annotations(for: guide.key).filter {
                                    $0.kind == AnnotationKind.bookmark.rawValue
                                }
                                self.require("pdf.bookmark", bookmarks.count == 1,
                                             "bookmarks=\(bookmarks.count)") {
                                    self.captureScreenshot("02-pdf-reader.png") { captured in
                                        self.require("screenshot.02-pdf-reader", captured, "02-pdf-reader.png") {
                                            self.phase1PdfPages()
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    private func phase1PdfPages() {
        guard let model, let pages = book(named: "EXReader2-Pages") else {
            fail("缺少导入的分页 PDF")
            return
        }
        activateBook(pages) { [weak self] result in
            guard let self else { return }
            guard case .success = result, let frame = model.reader.frame else {
                self.fail("打开分页 PDF 失败：\(model.reader.errorText)")
                return
            }
            self.require("pdf.pages.open", frame.totalPages == 5 && frame.pageIndex == 0 &&
                         !frame.images.isEmpty && frame.pageText.contains("page 1"),
                         "pages=\(frame.totalPages ?? 0) index=\(frame.pageIndex) text=\(frame.pageText.prefix(60))") {
                model.reader.turn(1) { [weak self] turnResult in
                    guard let self else { return }
                    guard case .success = turnResult, let turned = model.reader.frame else {
                        self.fail("PDF 翻页失败：\(model.reader.errorText)")
                        return
                    }
                    self.require("pdf.pages.turn", turned.pageIndex == 1 && turned.totalPages == 5 &&
                                 !turned.images.isEmpty && turned.pageText.contains("page 2"),
                                 "index=\(turned.pageIndex) total=\(turned.totalPages ?? 0) text=\(turned.pageText.prefix(60))") {
                        model.reader.addBookmark { [weak self] bookmarkResult in
                            guard let self else { return }
                            guard case .success = bookmarkResult else {
                                self.fail("添加分页 PDF 书签失败：\(model.reader.errorText)")
                                return
                            }
                            let bookmarks = model.annotations(for: pages.key).filter {
                                $0.kind == AnnotationKind.bookmark.rawValue
                            }
                            self.require("pdf.pages.bookmark", bookmarks.count == 1,
                                         "bookmarks=\(bookmarks.count)") {
                                self.captureScreenshot("03-pdf-page2.png") { captured in
                                    self.require("screenshot.03-pdf-page2", captured, "03-pdf-page2.png") {
                                        self.phase1PdfEdgeRegressions()
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    private func phase1PdfEdgeRegressions() {
        guard let model, let runtime = model.runtime, let outputDir else {
            fail("缺少运行环境以执行 PDF 回归测试")
            return
        }
        let policyOK =
            ReaderEngine.optionalFixedTextPolicy(for: Int(EXR_NO_TEXT_LAYER.rawValue)) == .emptyNoNotice &&
            ReaderEngine.optionalFixedTextPolicy(for: Int(EXR_FORMAT.rawValue)) == .emptyWithNotice &&
            ReaderEngine.optionalFixedTextPolicy(for: Int(EXR_UNSUPPORTED.rawValue)) == .emptyWithNotice &&
            ReaderEngine.optionalFixedTextPolicy(for: Int(EXR_ENCODING.rawValue)) == .emptyWithNotice &&
            ReaderEngine.optionalFixedTextPolicy(for: Int(EXR_LIMIT.rawValue)) == .emptyWithNotice &&
            ReaderEngine.optionalFixedTextPolicy(for: Int(EXR_FONT.rawValue)) == .emptyWithNotice &&
            ReaderEngine.optionalFixedTextPolicy(for: Int(EXR_CANCELLED.rawValue)) == .rethrow &&
            ReaderEngine.optionalFixedTextPolicy(for: Int(EXR_MEMORY.rawValue)) == .rethrow &&
            ReaderEngine.optionalFixedTextPolicy(for: Int(EXR_IO.rawValue)) == .rethrow &&
            ReaderEngine.optionalFixedTextPolicy(for: Int(EXR_ARGUMENT.rawValue)) == .rethrow
        require("pdf.text.policy", policyOK, "narrow optional text error policy") { [weak self] in
            guard let self else { return }
            guard let parserURL = self.fixtureURL("EXReader2-PagesParser", "pdf"),
                  let imageOnlyURL = self.fixtureURL("EXReader2-ImageOnly", "pdf") else {
                self.fail("缺少 PDF 回归测试夹具")
                return
            }
            let tempDir = outputDir.appendingPathComponent("pdf-regression-tmp", isDirectory: true)
            model.engineQueue.async {
                var parserDetail = ""
                var parserPassed = false
                var imageDetail = ""
                var imagePassed = false
                do {
                    try? FileManager.default.removeItem(at: tempDir)
                    try FileManager.default.createDirectory(at: tempDir, withIntermediateDirectories: true)
                    let library = try HostLibrary(path: tempDir.appendingPathComponent("regression.sqlite"))
                    let cancel = HostCancelBox()

                    // tests/fixtures/pdf-pages.pdf is a low-level page-tree fixture whose
                    // page 0 contains '(hello) Tj' outside BT/ET and page 1 contains '(hel'.
                    // Render errors must NOT be suppressed; empty page 2 must still render.
                    let parserBook = try library.importUnique(file: parserURL, title: "PagesParser", cancel: cancel)
                    let parserFixed = try library.fixed(bookID: parserBook.id, font: runtime.font, cancel: cancel)
                    var page0Error = ""
                    do {
                        _ = try parserFixed.render(page: 0, maximumDimension: 600, cancel: cancel)
                    } catch HostError.engine(let code, let message) where code == Int(EXR_FORMAT.rawValue) {
                        page0Error = message
                    }
                    var page1ErrorCode = 0
                    do {
                        _ = try parserFixed.render(page: 1, maximumDimension: 600, cancel: cancel)
                    } catch HostError.engine(let code, _) {
                        page1ErrorCode = code
                    }
                    let page2Bitmap = try parserFixed.render(page: 2, maximumDimension: 600, cancel: cancel)
                    let page2Text = try ReaderEngine.loadOptionalFixedText(parserFixed, page: 2, cancel: cancel)
                    parserPassed = parserFixed.pageCount == 3 &&
                        page0Error.contains("Tj") &&
                        page1ErrorCode == Int(EXR_FORMAT.rawValue) &&
                        page2Bitmap.width > 0 && page2Bitmap.height > 0 &&
                        page2Text.text.isEmpty && page2Text.notice == nil
                    parserDetail = "pages=\(parserFixed.pageCount) p0=\(page0Error) p1Code=\(page1ErrorCode) p2=\(page2Bitmap.width)x\(page2Bitmap.height)"

                    // tests/fixtures/pdf-hybrid-real/image-only.pdf must render cleanly with
                    // empty optional text and no warning.
                    let imageBook = try library.importUnique(file: imageOnlyURL, title: "ImageOnly", cancel: cancel)
                    let imageFixed = try library.fixed(bookID: imageBook.id, font: runtime.font, cancel: cancel)
                    let imageBitmap = try imageFixed.render(page: 0, maximumDimension: 1200, cancel: cancel)
                    let imageText = try ReaderEngine.loadOptionalFixedText(imageFixed, page: 0, cancel: cancel)
                    imagePassed = imageFixed.pageCount == 1 &&
                        imageBitmap.width > 0 && imageBitmap.height > 0 &&
                        imageText.text.isEmpty && imageText.notice == nil
                    imageDetail = "pages=\(imageFixed.pageCount) size=\(imageBitmap.width)x\(imageBitmap.height) textBytes=\(imageText.text.utf8.count) notice=\(imageText.notice ?? "none")"
                } catch {
                    if !parserPassed && parserDetail.isEmpty { parserDetail = describeError(error) }
                    if !imagePassed && imageDetail.isEmpty { imageDetail = describeError(error) }
                }
                try? FileManager.default.removeItem(at: tempDir)
                DispatchQueue.main.async {
                    self.require("pdf.malformed.surface_and_recover", parserPassed, parserDetail) {
                        self.require("pdf.image_only.render", imagePassed, imageDetail) {
                            self.phase1Epub()
                        }
                    }
                }
            }
        }
    }

    private func phase1Epub() {
        guard let model, let story = book(named: "EXReader2-Story") else {
            fail("缺少导入的 EPUB")
            return
        }
        activateBook(story) { [weak self] result in
            guard let self else { return }
            guard case .success = result, let frame = model.reader.frame else {
                self.fail("打开 EPUB 失败：\(model.reader.errorText)")
                return
            }
            self.require("epub.open", frame.pageText.contains("Alpha") && !frame.path.isEmpty,
                         "part=\(frame.part) path=\(frame.path)") {
                model.reader.prepareSearch()
                model.reader.searchQuery = "Alpha"
                model.reader.findInBook { [weak self] searchResult in
                    guard let self else { return }
                    guard case .success = searchResult, let hit = model.reader.searchHits.first else {
                        self.fail("EPUB 书内查找未找到 Alpha：\(model.reader.searchStatus)")
                        return
                    }
                    self.check("epub.search", hit.quote.contains("Alpha") || hit.quote.contains("bold"),
                               "hits=\(model.reader.searchHits.count) quote=\(hit.quote)")
                    model.reader.selectSearchHit(hit) { [weak self] jumpResult in
                        guard let self else { return }
                        guard case .success = jumpResult, let located = model.reader.frame else {
                            self.fail("EPUB 搜索跳转失败：\(model.reader.errorText)")
                            return
                        }
                        let nsText = located.pageText as NSString
                        let range = nsText.range(of: "Alpha")
                        guard range.location != NSNotFound else {
                            self.fail("EPUB 定位页面不包含 Alpha")
                            return
                        }
                        let startBytes = nsText.substring(to: range.location).utf8.count
                        let endBytes = startBytes + nsText.substring(with: range).utf8.count
                        let absoluteStart = located.selection.baseOffset + startBytes
                        let absoluteEnd = located.selection.baseOffset + endBytes
                        model.reader.saveAnnotation(kind: .highlight, color: 2, note: "自动化高亮",
                                                    quote: "Alpha", start: absoluteStart, end: absoluteEnd,
                                                    context: located.selection) { [weak self] saveResult in
                            guard let self else { return }
                            guard case .success = saveResult else {
                                self.fail("EPUB 高亮保存失败：\(model.reader.errorText)")
                                return
                            }
                            let highlights = model.annotations(for: story.key).filter {
                                $0.kind == AnnotationKind.highlight.rawValue && $0.quote == "Alpha" &&
                                $0.note == "自动化高亮"
                            }
                            self.require("epub.highlight", highlights.count == 1,
                                         "highlights=\(highlights.count)") {
                                model.reader.addBookmark { [weak self] bookmarkResult in
                                    guard let self else { return }
                                    guard case .success = bookmarkResult else {
                                        self.fail("EPUB 书签保存失败：\(model.reader.errorText)")
                                        return
                                    }
                                    self.require("epub.bookmark",
                                                 model.annotations(for: story.key).contains(where: {
                                                     $0.kind == AnnotationKind.bookmark.rawValue
                                                 }), "bookmark persisted") {
                                        self.captureScreenshot("04-epub-reader.png") { captured in
                                            self.require("screenshot.04-epub-reader", captured, "04-epub-reader.png") {
                                                model.reader.turn(1) { [weak self] turnResult in
                                                    guard let self else { return }
                                                    guard case .success = turnResult, let next = model.reader.frame else {
                                                        self.fail("EPUB 章节翻页失败：\(model.reader.errorText)")
                                                        return
                                                    }
                                                    self.require("epub.turn",
                                                                 next.readingOffset != located.readingOffset ||
                                                                 next.path != located.path || next.pageIndex != located.pageIndex,
                                                                 "from \(located.part)/\(located.pageIndex) to \(next.part)/\(next.pageIndex)") {
                                                        self.storyFinalPart = next.part
                                                        self.storyFinalPath = next.path
                                                        self.storyFinalOffset = next.readingOffset
                                                        self.storyFinalPageIndex = next.pageIndex
                                                        self.storyFinalTextPrefix = String(next.pageText.prefix(160))
                                                        self.phase1ComicAndText()
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    private func phase1ComicAndText() {
        guard let model else { return }
        model.closeCurrentBook { [weak self] in
            guard let self else { return }
            var settings = model.settings
            settings.comicLayout = 1
            settings.comicCoverAlone = true
            settings.comicAutoCrop = false
            model.updateSettings(settings) { [weak self] settingsResult in
                guard let self else { return }
                guard case .success = settingsResult else {
                    self.fail("更新漫画设置失败：\(model.errorText)")
                    return
                }
                guard let comic = self.book(named: "EXReader2-Comic") else {
                    self.fail("缺少导入的 CBZ 漫画")
                    return
                }
                self.activateBook(comic) { [weak self] result in
                    guard let self else { return }
                    guard case .success = result, let frame = model.reader.frame else {
                        self.fail("打开 CBZ 失败：\(model.reader.errorText)")
                        return
                    }
                    self.require("comic.open", frame.totalPages == 4 && frame.images.count == 1,
                                 "pages=\(frame.totalPages ?? 0) images=\(frame.images.count)") {
                        model.reader.turn(1) { [weak self] turnResult in
                            guard let self else { return }
                            guard case .success = turnResult, let spread = model.reader.frame else {
                                self.fail("漫画翻页失败：\(model.reader.errorText)")
                                return
                            }
                            self.require("comic.spread", spread.pageIndex == 1 && spread.images.count == 2,
                                         "page=\(spread.pageIndex) images=\(spread.images.count)") {
                                self.captureScreenshot("05-comic-spread.png") { captured in
                                    self.require("screenshot.05-comic-spread", captured, "05-comic-spread.png") {
                                        self.phase1Text()
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    private func phase1Text() {
        guard let model, let textBook = book(named: "EXReader2-Text") else {
            fail("缺少导入的 TXT")
            return
        }
        activateBook(textBook) { [weak self] result in
            guard let self else { return }
            guard case .success = result, let frame = model.reader.frame else {
                self.fail("打开 TXT 失败：\(model.reader.errorText)")
                return
            }
            self.require("txt.open", !frame.pageText.isEmpty &&
                         (frame.pageText.contains("Native") || frame.pageText.contains("中文") || frame.pageText.contains("This sentence")),
                         "text=\(frame.pageText.prefix(60))") {
                var changed = model.settings
                changed.fontPoint = 28
                changed.linePercent = 180
                changed.theme = ReaderTheme.sepia.rawValue
                changed.originalColors = false
                model.updateSettings(changed) { [weak self] settingsResult in
                    guard let self else { return }
                    guard case .success = settingsResult else {
                        self.fail("应用排版设置失败：\(model.errorText)")
                        return
                    }
                    self.poll(deadline: Date().addingTimeInterval(30), condition: {
                        !model.reader.busy && model.reader.frame != nil && model.settings.fontPoint == 28
                    }) { applied in
                        guard applied, let styled = model.reader.frame else {
                            self.fail("排版重排超时：\(model.reader.errorText)")
                            return
                        }
                        self.require("txt.typography", model.settings.fontPoint == 28 &&
                                     model.settings.linePercent == 180 && model.settings.theme == 2 &&
                                     styled.fontSize == 28 && !styled.pageText.isEmpty,
                                     "font=\(model.settings.fontPoint) line=\(model.settings.linePercent) theme=\(model.settings.theme)") {
                            model.reader.turn(1) { [weak self] turnResult in
                                guard let self else { return }
                                guard case .success = turnResult, let turned = model.reader.frame else {
                                    self.fail("TXT 翻页失败：\(model.reader.errorText)")
                                    return
                                }
                                self.require("txt.turn", turned.pageIndex == 1,
                                             "index=\(turned.pageIndex) location=\(turned.location)") {
                                    self.captureScreenshot("06-txt-reader.png") { captured in
                                        self.require("screenshot.06-txt-reader", captured, "06-txt-reader.png") {
                                            self.finishPhase1Exports()
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    private func finishPhase1Exports() {
        guard let model, let story = book(named: "EXReader2-Story") else {
            fail("缺少 EPUB 以生成导出")
            return
        }
        model.closeCurrentBook { [weak self] in
            guard let self else { return }
            model.loadStatsReport()
            let markdown = model.annotationsExportText(bookKey: story.key, title: story.displayTitle,
                                                       format: "md") ?? ""
            let json = model.annotationsExportText(bookKey: story.key, title: story.displayTitle,
                                                  format: "json") ?? ""
            self.writeExport(markdown, name: "annotations.md")
            self.writeExport(json, name: "annotations.json")
            let statsMD = model.statsExportText(format: "md") ?? ""
            let statsJSON = model.statsExportText(format: "json") ?? ""
            self.writeExport(statsMD, name: "stats.md")
            self.writeExport(statsJSON, name: "stats.json")
            self.require("export.annotations", markdown.contains("EXReader 2.0 批注与书签") &&
                         markdown.contains("自动化高亮") && json.contains("exreader2-annotations-v1") &&
                         json.contains("自动化高亮"), "markdown/json exported") {
                self.require("export.stats", statsMD.contains("EXReader 2.0 阅读统计") &&
                             statsMD.contains("今日阅读") && statsJSON.contains("exreader2-stats-v1"),
                             "stats markdown/json exported") {
                    let summary = model.statsReport?.summary
                    self.require("stats.turns", (summary?.totalPageTurns ?? 0) >= 4 &&
                                 (summary?.todayPageTurns ?? 0) >= 4 && (summary?.totalBooks ?? 0) >= 4,
                                 "totalTurns=\(summary?.totalPageTurns ?? 0) today=\(summary?.todayPageTurns ?? 0) books=\(summary?.totalBooks ?? 0)") {
                        self.finishPhase1()
                    }
                }
            }
        }
    }

    // MARK: - Phase 2

    private func runPhase2() {
        guard let model else { return }
        let phase1URL = outputDir?.appendingPathComponent("phase1.json")
        guard let data = phase1URL.flatMap({ try? Data(contentsOf: $0) }),
              let saved = try? JSONDecoder().decode(AutomationPhaseState.self, from: data),
              saved.phase == "phase1", saved.passed else {
            fail("缺少已通过的 phase1.json，无法验证重启恢复")
            return
        }
        phase1State = saved
        let fixturePairs: [(String, String, String)] = [
            ("EXReader2-Guide", "pdf", "EXReader2-Guide.pdf"),
            ("EXReader2-Pages", "pdf", "EXReader2-Pages.pdf"),
            ("EXReader2-PagesParser", "pdf", "EXReader2-PagesParser.pdf"),
            ("EXReader2-ImageOnly", "pdf", "EXReader2-ImageOnly.pdf"),
            ("EXReader2-Story", "epub", "EXReader2-Story.epub"),
            ("EXReader2-Comic", "cbz", "EXReader2-Comic.cbz"),
            ("EXReader2-Text", "txt", "EXReader2-Text.txt")
        ]
        for (name, ext, hashed) in fixturePairs {
            fixtureHashes[hashed] = fixtureHash(fixtureURL(name, ext))
        }
        require("restart.books", model.books.count == 5, "books=\(model.books.count)") {
            self.require("restart.settings", model.settings.fontPoint == 28 &&
                         model.settings.linePercent == 180 && model.settings.theme == 2 &&
                         model.settings.comicLayout == 1,
                         "font=\(model.settings.fontPoint) line=\(model.settings.linePercent) theme=\(model.settings.theme) comic=\(model.settings.comicLayout)") {
                guard let story = self.book(named: "EXReader2-Story") else {
                    self.fail("重启后缺少 EPUB")
                    return
                }
                let storyAnnotations = model.annotations(for: story.key)
                let highlight = storyAnnotations.first(where: {
                    $0.kind == AnnotationKind.highlight.rawValue && $0.quote == "Alpha" &&
                    $0.note == "自动化高亮"
                })
                let bookmark = storyAnnotations.first(where: { $0.kind == AnnotationKind.bookmark.rawValue })
                self.require("restart.annotations", highlight != nil && bookmark != nil,
                             "story annotations=\(storyAnnotations.count)") {
                    guard let pages = self.book(named: "EXReader2-Pages") else {
                        self.fail("重启后缺少分页 PDF")
                        return
                    }
                    self.activateBook(pages) { [weak self] result in
                        guard let self else { return }
                        guard case .success = result, let frame = model.reader.frame else {
                            self.fail("重启后打开分页 PDF 失败：\(model.reader.errorText)")
                            return
                        }
                        self.require("restart.pdf.page", frame.pageIndex == 1 && frame.totalPages == 5 &&
                                     !frame.images.isEmpty && frame.pageText.contains("page 2"),
                                     "restored page=\(frame.pageIndex)/\(frame.totalPages ?? 0) text=\(frame.pageText.prefix(60))") {
                            guard let savedStory = self.book(named: "EXReader2-Story") else { return }
                            self.activateBook(savedStory) { [weak self] result in
                                guard let self else { return }
                                guard case .success = result, let restored = model.reader.frame else {
                                    self.fail("重启后打开 EPUB 失败：\(model.reader.errorText)")
                                    return
                                }
                                let samePosition = restored.part == saved.epubPart &&
                                    restored.path == saved.epubPath &&
                                    (saved.epubOffset == nil || restored.readingOffset == saved.epubOffset)
                                self.require("restart.epub.position", samePosition,
                                             "expected \(saved.epubPart ?? -1)/\(saved.epubPageIndex ?? -1)/\(saved.epubOffset ?? -1) got \(restored.part)/\(restored.pageIndex)/\(restored.readingOffset)") {
                                    guard let savedHighlight = highlight else { return }
                                    model.reader.jumpToAnnotation(savedHighlight) { [weak self] jumpResult in
                                        guard let self else { return }
                                        guard case .success = jumpResult, let jumped = model.reader.frame else {
                                            self.fail("重启后定位 EPUB 标注失败：\(model.reader.errorText)")
                                            return
                                        }
                                        self.require("restart.epub.highlight", jumped.pageText.contains("Alpha"),
                                                     "page=\(jumped.part)/\(jumped.pageIndex)") {
                                            self.captureScreenshot("07-epub-restored.png") { captured in
                                                self.require("screenshot.07-epub-restored", captured, "07-epub-restored.png") {
                                                    self.phase2FinalChecks(highlight: savedHighlight)
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    private func phase2FinalChecks(highlight: CoreAnnotation) {
        guard let model, let story = book(named: "EXReader2-Story") else { return }
        model.closeCurrentBook { [weak self] in
            guard let self else { return }
            let speech = SpeechController()
            speech.speak("EXReader 自动化朗读检查")
            let ttsStarted = speech.speaking
            speech.stop()
            self.check("tts.invoke", ttsStarted && !speech.speaking, "AVSpeechSynthesizer path exercised")
            self.check("sync.offline.default", model.accounts.current == nil && !model.syncRunning &&
                       !model.syncConfigured, "no account configured; no network started")
            model.loadStatsReport()
            let report = model.statsReport
            self.require("stats.persisted", report?.schema == "exreader2-stats-v1" &&
                         (report?.summary.totalPageTurns ?? 0) >= 4 &&
                         (report?.summary.totalBooks ?? 0) >= 4,
                         "turns=\(report?.summary.totalPageTurns ?? 0) books=\(report?.summary.totalBooks ?? 0)") {
                let markdown = model.annotationsExportText(bookKey: story.key, title: story.displayTitle,
                                                           format: "md") ?? ""
                let json = model.annotationsExportText(bookKey: story.key, title: story.displayTitle,
                                                      format: "json") ?? ""
                let statsMD = model.statsExportText(format: "md") ?? ""
                self.writeExport(markdown, name: "phase2-annotations.md")
                self.writeExport(json, name: "phase2-annotations.json")
                self.writeExport(statsMD, name: "phase2-stats.md")
                self.require("export.phase2", markdown.contains("自动化高亮") &&
                             json.contains(highlight.id) && statsMD.contains("EXReader 2.0 阅读统计"),
                             "phase2 exports written") {
                    self.captureScreenshot("08-library.png") { captured in
                        self.require("screenshot.08-library", captured, "08-library.png") {
                            let summary: [String: Int] = [
                                "books": model.books.count,
                                "annotations": model.annotations.count,
                                "highlightKind": highlight.kind,
                                "totalPageTurns": report?.summary.totalPageTurns ?? 0,
                                "todayPageTurns": report?.summary.todayPageTurns ?? 0,
                                "activeDays": report?.summary.activeDays ?? 0
                            ]
                            self.finishPhase2(summary: summary)
                        }
                    }
                }
            }
        }
    }
}
