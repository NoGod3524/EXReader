// SPDX-License-Identifier: MIT
// Hidden CI validation driver. It is activated only by the explicit
// --exreader2-automation launch argument and is never exposed in normal UI.
import Foundation
import CoreGraphics
import QuartzCore
import Darwin
import CEXReader
import UniformTypeIdentifiers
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

struct DeckPhaseState: Codable {
    let phase: String
    let passed: Bool
    let checks: [AutomationCheck]
    let error: String
    let sourceSha: String
    let platform: String
    let screenshots: [String]
    let fixtureHashes: [String: String]
    let bookCount: Int
    let pptKey: String
    let pptxKey: String
    let pptPage: Int
    let pptPageDigest: String
    let pptxPage: Int
    let pptxPageDigest: String
    let pptxBookmarkId: String
    let fixedZoomPercent: Int
    let exports: [String: String]
}

struct DeckReport: Codable {
    let schema: String
    let phase: String
    let passed: Bool
    let platform: String
    let deviceModel: String
    let systemVersion: String
    let clientVersion: String
    let sdkVersion: String
    let sourceSha: String
    let checks: [AutomationCheck]
    let screenshots: [String]
    let fixtureHashes: [String: String]
    let summary: [String: Int]
    let error: String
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
    private var deckPptKey = ""
    private var deckPptxKey = ""
    private var deckPptPage = 0
    private var deckPptPageDigest = ""
    private var deckPptxPage = 0
    private var deckPptxPageDigest = ""
    private var deckPptxBookmarkId = ""
    private var deckExports: [String: String] = [:]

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
            } else if requested == "decks1" {
                self.runDecks1()
            } else if requested == "decks2" {
                self.runDecks2()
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
        if phase == "phase1" {
            let state = phaseState(passed: false, error: message)
            try? writeJSON(state, to: "phase1.json")
        } else if phase == "decks1" {
            try? writeJSON(deckState(passed: false, error: message), to: "decks1.json")
        } else if phase == "decks2" {
            try? writeJSON(deckReport(passed: false, error: message, summary: [:]), to: "decks2.json")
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

    private func deckState(passed: Bool, error: String) -> DeckPhaseState {
        DeckPhaseState(phase: phase, passed: passed, checks: checks, error: error,
                       sourceSha: sourceSha, platform: platformName, screenshots: screenshots,
                       fixtureHashes: fixtureHashes, bookCount: model?.books.count ?? 0,
                       pptKey: deckPptKey, pptxKey: deckPptxKey,
                       pptPage: deckPptPage, pptPageDigest: deckPptPageDigest,
                       pptxPage: deckPptxPage, pptxPageDigest: deckPptxPageDigest,
                       pptxBookmarkId: deckPptxBookmarkId,
                       fixedZoomPercent: model?.settings.fixedZoomPercent ?? 0,
                       exports: deckExports)
    }

    private func deckReport(passed: Bool, error: String, summary: [String: Int]) -> DeckReport {
        DeckReport(schema: "exreader2-apple-deck-validation-v1", phase: phase, passed: passed,
                   platform: platformName, deviceModel: deviceModel, systemVersion: systemVersion,
                   clientVersion: EXR2CoreBridge.clientVersion(), sdkVersion: sdkVersion,
                   sourceSha: sourceSha, checks: checks, screenshots: screenshots,
                   fixtureHashes: fixtureHashes, summary: summary, error: error)
    }

    private func finishDecks1() {
        guard !finished else { return }
        if let failed = checks.first(where: { !$0.passed }) {
            fail("检查未全部通过：\(failed.name)")
            return
        }
        finished = true
        do {
            try writeJSON(deckState(passed: true, error: ""), to: "decks1.json")
        } catch {
            Darwin.exit(2)
            return
        }
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.4) {
            Darwin.exit(0)
        }
    }

    private func finishDecks2(summary: [String: Int]) {
        guard !finished else { return }
        if let failed = checks.first(where: { !$0.passed }) {
            fail("检查未全部通过：\(failed.name)")
            return
        }
        finished = true
        do {
            try writeJSON(deckReport(passed: true, error: "", summary: summary), to: "decks2.json")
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
        let htmlSpec = formats.first(where: { $0.id == "html" })
        let fb2Spec = formats.first(where: { $0.id == "fb2" })
        let mobiSpec = formats.first(where: { $0.id == "mobi" })
        let pptSpec = formats.first(where: { $0.id == "ppt" })
        let pptxSpec = formats.first(where: { $0.id == "pptx" })
        let night = EXR2CoreBridge.themeColors(preset: ReaderTheme.night.rawValue, systemDark: false)
        let spreads = EXR2CoreBridge.comicSpreads(pageCount: 4, coverAlone: true,
                                                  wide: [NSNumber(value: 0), NSNumber(value: 0),
                                                         NSNumber(value: 0), NSNumber(value: 0)])
        let ordered = EXR2CoreBridge.visualSpreadOrder(pages: [NSNumber(value: 1), NSNumber(value: 2)],
                                                       rtl: true).map { $0.intValue }
        check("core.version", EXR2CoreBridge.clientVersion() == "2.0.0", EXR2CoreBridge.clientVersion())
        check("sdk.version", sdkVersion == "3.42.0" && HOST_SDK_VERSION == "3.42.0",
              "\(sdkVersion)/\(HOST_SDK_VERSION)")
        let formatsOK = formats.count == 11 &&
            formats.contains(where: { $0.id == "pdf" }) &&
            formats.contains(where: { $0.id == "epub" }) &&
            formats.contains(where: { $0.id == "cbz" }) &&
            htmlSpec?.extensions == ["html", "htm", "xhtml"] &&
            fb2Spec?.extensions == ["fb2", "fbz"] &&
            mobiSpec?.extensions == ["mobi", "prc", "azw", "azw3", "kf8"] &&
            pptSpec?.sdkCode == 10 && pptSpec?.fixed == true && pptSpec?.searchable == false &&
            pptSpec?.pageTheme == false && pptSpec?.maxBytes == Int64(32 * 1024 * 1024) &&
            pptSpec?.extensions == ["ppt"] &&
            pptxSpec?.sdkCode == 11 && pptxSpec?.fixed == true && pptxSpec?.searchable == false &&
            pptxSpec?.pageTheme == false && pptxSpec?.maxBytes == Int64(32 * 1024 * 1024) &&
            pptxSpec?.extensions == ["pptx"]
        check("core.formats", formatsOK,
              "count=\(formats.count) formats=\(formats.map { $0.id }.joined(separator: ",")) ppt=\(pptSpec?.sdkCode ?? -1) pptx=\(pptxSpec?.sdkCode ?? -1)")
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
                            self.phase1PortableSyncValidation()
                        }
                    }
                }
            }
        }
    }

    private func phase1PortableSyncValidation() {
        guard let model, let runtime = model.runtime, let outputDir else {
            fail("缺少运行环境以执行跨设备同步验证")
            return
        }
        guard let pagesURL = fixtureURL("EXReader2-Pages", "pdf"),
              let storyURL = fixtureURL("EXReader2-Story", "epub") else {
            fail("缺少同步验证夹具")
            return
        }

        // 1. Production HTTPS-only URL policy validation.
        let validUrl = (try? EXR2CoreBridge.syncValidateUrl("https://dav.example.com/sync/")) ?? ""
        let rejectHttp = (try? EXR2CoreBridge.syncValidateUrl("http://dav.example.com/sync/")) == nil
        let rejectUserInfo = (try? EXR2CoreBridge.syncValidateUrl("https://user:pass@dav.example.com/sync/")) == nil
        let rejectTraversal = (try? EXR2CoreBridge.syncValidateUrl("https://dav.example.com/../evil/")) == nil
        let rejectQuery = (try? EXR2CoreBridge.syncValidateUrl("https://dav.example.com/sync/?token=1")) == nil
        let urlPolicyOk = validUrl == "https://dav.example.com/sync/" &&
            rejectHttp && rejectUserInfo && rejectTraversal && rejectQuery
        check("sync.url.policy", urlPolicyOk, "https=\(validUrl) rejects=\(rejectHttp && rejectUserInfo && rejectTraversal && rejectQuery)")

        // 2. Endpoint- and username-bound credential store check (no real account/server).
        let creds = SyncCredentialStore()
        var credOk = false
        let testAccountId = UUID().uuidString.lowercased()
        let testEndpoint = "https://dav.example.com/sync/"
        let testUser = "reader-a"
        if var auth = try? SyncCredentialStore.buildBasicAuthorization(username: testUser, password: "synthetic-test-only") {
            let outcome = creds.save(accountId: testAccountId, endpoint: testEndpoint,
                                     username: testUser, authorization: auth,
                                     persistKeychain: false)
            SyncCredentialStore.wipe(&auth)
            let okMatch = (try? creds.load(accountId: testAccountId, endpoint: testEndpoint,
                                           username: testUser)) != nil
            let rejectEndpoint = (try? creds.load(accountId: testAccountId,
                                                  endpoint: "https://other.example.com/sync/",
                                                  username: testUser)) == nil
            let rejectUser = (try? creds.load(accountId: testAccountId, endpoint: testEndpoint,
                                              username: "other-user")) == nil
            creds.forget(accountId: testAccountId)
            let rejectAfterForget = (try? creds.load(accountId: testAccountId, endpoint: testEndpoint,
                                                     username: testUser)) == nil
            if case .memoryOnly = outcome {
                credOk = okMatch && rejectEndpoint && rejectUser && rejectAfterForget
            }
        }
        check("sync.credential.binding", credOk, "bound memory credential & forget verified")

        let tempDir = outputDir.appendingPathComponent("sync-validation-tmp", isDirectory: true)
        model.engineQueue.async {
            var catalogOk = false, catalogDetail = ""
            var mergeOk = false, mergeDetail = ""
            var conflictOk = false, conflictDetail = ""
            var tombOk = false, tombDetail = ""
            var redactOk = false, redactDetail = ""
            var privacyOk = false, privacyDetail = ""
            var resumeOk = false, resumeDetail = ""
            var idempOk = false, idempDetail = ""
            var offlineOk = false, offlineDetail = ""
            var optOutOk = false, optOutDetail = ""

            var syncStage = "setup"
            func decodeSnapshot(_ bridge: EXR2CoreBridge) -> CoreSnapshot? {
                guard let data = bridge.snapshotJson().data(using: .utf8) else { return nil }
                return try? JSONDecoder().decode(CoreSnapshot.self, from: data)
            }
            func decodeStatus(_ bridge: EXR2CoreBridge) -> PortableSyncStatus? {
                guard let data = bridge.syncStatusJson().data(using: .utf8) else { return nil }
                return try? JSONDecoder().decode(PortableSyncStatus.self, from: data)
            }
            func decodeReport(_ json: String) -> PortableSyncReport? {
                guard let data = json.data(using: .utf8) else { return nil }
                return try? JSONDecoder().decode(PortableSyncReport.self, from: data)
            }
            func runFolderSyncCycle(_ bridge: EXR2CoreBridge, folder: String, ts: Int64) throws -> PortableSyncReport {
                let draft = try bridge.beginSyncDraft(nowMs: ts)
                let runResult = bridge.runFolderSync(draft: draft, folderPath: folder, nowMs: ts)
                let json = try bridge.applySyncResult(runResult, nowMs: ts)
                guard let report = decodeReport(json) else {
                    throw ioError("无法解析同步报告 JSON")
                }
                return report
            }
            func jsonEscape(_ raw: String) -> String {
                if let data = try? JSONSerialization.data(withJSONObject: [raw]),
                   let str = String(data: data, encoding: .utf8),
                   str.count >= 2 {
                    return String(str.dropFirst().dropLast())
                }
                return "\"\""
            }

            do {
                try? FileManager.default.removeItem(at: tempDir)
                let coreADir = tempDir.appendingPathComponent("coreA", isDirectory: true)
                let syncRoot = tempDir.appendingPathComponent("syncRoot", isDirectory: true)
                try FileManager.default.createDirectory(at: coreADir, withIntermediateDirectories: true)
                try FileManager.default.createDirectory(at: syncRoot, withIntermediateDirectories: true)

                guard let migration = Bundle.main.url(forResource: "reader-catalog-v1", withExtension: "sql") else {
                    throw ioError("缺少迁移 SQL")
                }
                let isoCatalog = try HostCatalog(path: tempDir.appendingPathComponent("catalog.db"),
                                                 migrationURL: migration, ownerQueue: model.engineQueue)
                let isoLibrary = try HostLibrary(path: tempDir.appendingPathComponent("library.sqlite"))
                let isoRuntime = AppRuntime(root: tempDir, library: isoLibrary, catalog: isoCatalog,
                                            font: runtime.font, fontData: runtime.fontData, fontSHA: runtime.fontSHA)
                let coreA = try EXR2CoreBridge(directory: coreADir.path)
                let cancel = HostCancelBox()

                // Import real PDF and real bounded EPUB into isolated library + coreA
                // through the production import path so both fixtures receive
                // legitimate SDK rows, product-catalog mappings and core metadata.
                let pagesData = try Data(contentsOf: pagesURL)
                let pagesSha = sha256Hex(pagesData)
                let pagesKey = "pdf:\(pagesSha)"
                let pagesByteCount = pagesData.count
                let storyData = try Data(contentsOf: storyURL)
                let storySha = sha256Hex(storyData)
                let storyKey = "epub:\(storySha)"
                let storyByteCount = storyData.count

                func importSyncFixture(url: URL, title: String, expectedFormat: String,
                                       expectedSha: String, expectedBytes: Int) throws -> Int64 {
                    let importRoot = tempDir.appendingPathComponent("sync-import-staging", isDirectory: true)
                    let copy = try HostImportCopy(file: url, root: importRoot,
                                                  cancel: cancel, allowPresentations: true)
                    let outcome = try importVerifiedBook(copy: copy, title: title,
                                                         runtime: isoRuntime, core: coreA, cancel: cancel)
                    try copy.close()
                    let expectedKey = "\(expectedFormat):\(expectedSha)"
                    let expectedFingerprint = HostSourceFingerprint(format: expectedFormat,
                                                                    sha256: expectedSha,
                                                                    bytes: Int64(expectedBytes))
                    guard copy.fingerprint == expectedFingerprint, outcome.key == expectedKey else {
                        throw ioError("同步样书导入身份不一致")
                    }
                    let matching = try isoLibrary.books().filter {
                        HostLibrary.formatId(for: $0.format) == expectedFormat
                    }
                    guard matching.count == 1, let stored = matching.first, stored.title == title else {
                        throw ioError("同步样书导入后未找到唯一的 SDK 原件")
                    }
                    let actual = try isoLibrary.sourceFingerprint(book: stored, cancel: cancel)
                    guard actual == expectedFingerprint else {
                        throw ioError("同步样书 SDK 原件与导入副本不一致")
                    }
                    let product = try isoCatalog.readingBook(sdkID: stored.id)
                    let expectedLocation = expectedFormat == "pdf" ? "fixed_page" : "epub_chapter"
                    guard product.sdkID == stored.id, product.key == expectedKey,
                          product.format == expectedFormat, product.sha256 == expectedSha,
                          product.bytes == Int64(expectedBytes), product.title == title,
                          product.locationKind == expectedLocation else {
                        throw ioError("同步样书缺少有效的产品目录映射")
                    }
                    let actualSource = try isoCatalog.searchSourceKey(sdkID: stored.id)
                    guard actualSource == expectedFingerprint.searchKey else {
                        throw ioError("同步样书产品目录搜索身份无效")
                    }
                    guard let snapshot = decodeSnapshot(coreA),
                          let coreBook = snapshot.books.first(where: { $0.key == expectedKey }),
                          coreBook.sdkId == stored.id,
                          coreBook.format == expectedFormat,
                          coreBook.sha256 == expectedSha,
                          coreBook.bytes == Int64(expectedBytes) else {
                        throw ioError("同步样书核心元数据与 SDK 导入不一致")
                    }
                    return stored.id
                }

                syncStage = "catalog_import_pdf"
                let pagesBookID = try importSyncFixture(url: pagesURL, title: "PagesSync",
                                                        expectedFormat: "pdf", expectedSha: pagesSha,
                                                        expectedBytes: pagesByteCount)
                syncStage = "catalog_import_epub"
                let storyBookID = try importSyncFixture(url: storyURL, title: "StorySync",
                                                        expectedFormat: "epub", expectedSha: storySha,
                                                        expectedBytes: storyByteCount)
                syncStage = "catalog_verify"
                let mappedIDs = try isoCatalog.localIDs()
                let mappedCount = decodeSnapshot(coreA)?.books.count ?? -1
                catalogOk = mappedIDs == Set([pagesBookID, storyBookID]) && mappedCount == 2
                catalogDetail = "ids=\(mappedIDs.count) core=\(mappedCount)"

                // Inspect real reading parts & text in structure.epub dynamically.
                let pub = try HostPublication(library: isoLibrary, bookID: storyBookID, cancel: cancel)
                let readingParts = pub.parts.filter { $0.reading }
                guard let firstPart = readingParts.first else {
                    throw ioError("EPUB 缺少阅读章节")
                }
                syncStage = "inspect_epub"
                let secondPart = readingParts.count > 1 ? readingParts[1] : firstPart
                let secondPager = try EXR2Pager(publication: pub, part: secondPart.index,
                                                font: runtime.font, width: 640, height: 960,
                                                settings: .defaults, systemDark: false, box: cancel)
                let secondText = try secondPager.text(0..<secondPager.extent, cancel: cancel)
                let secondUtf8 = Array(secondText.utf8)
                var targetFlowOffset = min(secondUtf8.count, secondUtf8.count > 8 ? 8 : 0)
                while targetFlowOffset < secondUtf8.count && (secondUtf8[targetFlowOffset] & 0xC0) == 0x80 {
                    targetFlowOffset += 1
                }
                let expectedSecondPage = try secondPager.pageIndex(for: targetFlowOffset, cancel: cancel)
                let expectedSecondRange = try secondPager.pageRange(expectedSecondPage, cancel: cancel)
                let targetFlowOffsetMidPage = targetFlowOffset > expectedSecondRange.lowerBound &&
                    targetFlowOffset < expectedSecondRange.upperBound

                // Capture real quote + prefix + suffix + chapter for "Alpha" inside firstPart.
                let firstPager = try EXR2Pager(publication: pub, part: firstPart.index,
                                               font: runtime.font, width: 640, height: 960,
                                               settings: .defaults, systemDark: false, box: cancel)
                let chText = try firstPager.text(0..<firstPager.extent, cancel: cancel)
                let alphaNS = chText as NSString
                let alphaRange = alphaNS.range(of: "Alpha")
                guard alphaRange.location != NSNotFound else {
                    throw ioError("structure.epub 首章不包含 Alpha")
                }
                let alphaByteStart = alphaNS.substring(to: alphaRange.location).utf8.count
                let alphaByteEnd = alphaByteStart + alphaNS.substring(with: alphaRange).utf8.count
                let alphaPrefixFull = alphaNS.substring(to: alphaRange.location)
                let alphaPrefix = String(alphaPrefixFull.suffix(24))
                let alphaSuffixStart = alphaRange.location + alphaRange.length
                let alphaSuffix = String(alphaNS.substring(from: alphaSuffixStart).prefix(24))

                // Profile A local edits before initial sync.
                try coreA.updateProgress(bookKey: pagesKey, page: 1, totalPages: 5,
                                         progressPermille: 400, finished: false, nowMs: 2000)
                try coreA.updateFlowProgress(bookKey: storyKey, part: firstPart.index, offset: 0,
                                             displayPage: 0, progressPermille: 100, finished: false, nowMs: 2000)
                let conflictId = try coreA.addAnnotationExtended(
                    bookKey: storyKey, kind: AnnotationKind.highlight.rawValue, color: 0,
                    page: 0, endPage: 0, start: Int64(alphaByteStart), end: Int64(alphaByteEnd),
                    isFlow: true, part: firstPart.index,
                    byteStart: Int64(alphaByteStart), byteEnd: Int64(alphaByteEnd),
                    charStart: 0, charEnd: 0, pageLabel: "第1章", chapter: firstPart.path,
                    prefix: alphaPrefix, suffix: alphaSuffix, quoteRedacted: false,
                    quote: "Alpha", note: "A版本笔记", sdkNoteId: 0, nowMs: 2000)
                let deleteId = try coreA.addAnnotationExtended(
                    bookKey: pagesKey, kind: AnnotationKind.highlight.rawValue, color: 1,
                    page: 1, endPage: 1, start: 0, end: 5,
                    isFlow: false, part: -1, byteStart: 0, byteEnd: 0, charStart: 0, charEnd: 5,
                    pageLabel: "第2页", chapter: "", prefix: "", suffix: "",
                    quoteRedacted: false, quote: "page 2", note: "待删除笔记", sdkNoteId: 0, nowMs: 2000)
                let redactId = try coreA.addAnnotationExtended(
                    bookKey: storyKey, kind: AnnotationKind.highlight.rawValue, color: 3,
                    page: 0, endPage: 0, start: Int64(alphaByteStart), end: Int64(alphaByteEnd),
                    isFlow: true, part: firstPart.index,
                    byteStart: Int64(alphaByteStart), byteEnd: Int64(alphaByteEnd),
                    charStart: 0, charEnd: 0, pageLabel: "第1章", chapter: firstPart.path,
                    prefix: "", suffix: "", quoteRedacted: false,
                    quote: "绝密原文不应同步", note: "位置笔记", sdkNoteId: 0, nowMs: 2000)
                try coreA.setAnnotationRedacted(id: redactId, redacted: true, nowMs: 2100)
                _ = try coreA.addAnnotationExtended(
                    bookKey: storyKey, kind: AnnotationKind.bookmark.rawValue, color: 0,
                    page: 0, endPage: 0, start: 5, end: 5,
                    isFlow: true, part: firstPart.index, byteStart: 5, byteEnd: 5,
                    charStart: 0, charEnd: 0, pageLabel: "第1章", chapter: firstPart.path,
                    prefix: "", suffix: "", quoteRedacted: false, quote: "",
                    note: "第1章书签", sdkNoteId: 0, nowMs: 2000)

                // Verify disabled-by-default guard rejects sync until explicitly enabled.
                syncStage = "disabled_guard"
                let r0 = try runFolderSyncCycle(coreA, folder: syncRoot.path, ts: 2500)
                guard !r0.ok && !r0.error.isEmpty else {
                    throw ioError("未启用同步时应拒绝执行文件夹同步")
                }

                // Explicitly enable folder sync just as AppModel.runPortableFolderSync does in production.
                syncStage = "configure_folder"
                _ = try coreA.syncConfigure(
                    enabled: true,
                    backend: PortableSyncBackend.folder.rawValue,
                    folderPath: syncRoot.path,
                    webdavUrl: "",
                    username: "",
                    hasStoredCredential: false)

                // Sync #1: publish Profile A baseline.
                syncStage = "sync1"
                let r1 = try runFolderSyncCycle(coreA, folder: syncRoot.path, ts: 3000)
                guard r1.ok else {
                    throw ioError("首次文件夹同步失败：\(r1.error)")
                }

                // Concurrent local edit on conflictId after baseline so Sync #2 triggers a real 3-way conflict.
                try coreA.updateAnnotation(id: conflictId, color: 0, note: "A并发冲突笔记", nowMs: 4000)

                // Write synthetic Windows Desktop 2.0 Profile B snapshot (includes float fraction/ratio/pan/rects).
                let deviceB = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"
                let deviceBDir = syncRoot
                    .appendingPathComponent("exreader-sync-v2", isDirectory: true)
                    .appendingPathComponent("devices", isDirectory: true)
                    .appendingPathComponent(deviceB, isDirectory: true)
                try FileManager.default.createDirectory(at: deviceBDir, withIntermediateDirectories: true)
                let pdfBid = "sha256:\(pagesSha)"
                let epubBid = "sha256:\(storySha)"
                let profileBJson = """
                {
                  "schema": 2,
                  "deviceId": "\(deviceB)",
                  "updatedAt": 5000,
                  "seq": 2,
                  "books": {
                    "\(pdfBid)": {
                      "reading": {
                        "isFlow": false,
                        "page": 3,
                        "pages": 5,
                        "rotation": 1,
                        "fraction": 0.375,
                        "ratio": 1.25,
                        "pan": 0.42,
                        "zoom": 0,
                        "flowPart": -1,
                        "flowOffset": 0,
                        "updatedAt": 5000,
                        "deviceId": "\(deviceB)",
                        "fixedMarks": [{"page": 3, "deleted": false, "updatedAt": 5000, "deviceId": "\(deviceB)"}],
                        "flowMarks": []
                      },
                      "notes": [
                        {
                          "id": "\(deleteId)",
                          "revision": 2,
                          "createdAt": 2000,
                          "updatedAt": 5000,
                          "deviceId": "\(deviceB)",
                          "deleted": true,
                          "kind": "highlight",
                          "color": "green",
                          "isFlow": false,
                          "quoteRedacted": false,
                          "page": 1,
                          "endPage": 1,
                          "pageLabel": "",
                          "chapter": "",
                          "part": -1,
                          "byteStart": 0,
                          "byteEnd": 0,
                          "charStart": 0,
                          "charEnd": 5,
                          "quote": "",
                          "prefix": "",
                          "suffix": "",
                          "note": "",
                          "spans": []
                        }
                      ]
                    },
                    "\(epubBid)": {
                      "reading": {
                        "isFlow": true,
                        "page": 0,
                        "pages": 0,
                        "rotation": 0,
                        "fraction": 0.5,
                        "ratio": 1.0,
                        "pan": 0.5,
                        "zoom": 1,
                        "flowPart": \(secondPart.index),
                        "flowOffset": \(targetFlowOffset),
                        "updatedAt": 5000,
                        "deviceId": "\(deviceB)",
                        "fixedMarks": [],
                        "flowMarks": [
                          {"part": \(secondPart.index), "offset": \(targetFlowOffset), "label": "远端书签", "deleted": false, "updatedAt": 5000, "deviceId": "\(deviceB)"}
                        ]
                      },
                      "meta": {
                        "title": "故事同步标题",
                        "author": "同步作者",
                        "series": "同步系列",
                        "seriesIndex": 2,
                        "favorite": true,
                        "metaEdited": true,
                        "updatedAt": 5000,
                        "deviceId": "\(deviceB)",
                        "tags": ["同步", "EPUB"]
                      },
                      "notes": [
                        {
                          "id": "\(conflictId)",
                          "revision": 2,
                          "createdAt": 2000,
                          "updatedAt": 5000,
                          "deviceId": "\(deviceB)",
                          "deleted": false,
                          "kind": "highlight",
                          "color": "blue",
                          "isFlow": true,
                          "quoteRedacted": false,
                          "page": 0,
                          "endPage": 0,
                          "pageLabel": "第1章",
                          "chapter": \(jsonEscape(firstPart.path)),
                          "part": \(firstPart.index),
                          "byteStart": \(alphaByteStart),
                          "byteEnd": \(alphaByteEnd),
                          "charStart": 0,
                          "charEnd": 0,
                          "quote": "Alpha",
                          "prefix": \(jsonEscape(alphaPrefix)),
                          "suffix": \(jsonEscape(alphaSuffix)),
                          "note": "B版本胜出笔记",
                          "spans": [{"page": 0, "part": \(firstPart.index), "byteStart": \(alphaByteStart), "byteEnd": \(alphaByteEnd), "charStart": 0, "charEnd": 0, "rects": [[0.1, 0.2, 0.5, 0.25]]}]
                        },
                        {
                          "id": "\(redactId)",
                          "revision": 2,
                          "createdAt": 2000,
                          "updatedAt": 5100,
                          "deviceId": "\(deviceB)",
                          "deleted": false,
                          "kind": "highlight",
                          "color": "pink",
                          "isFlow": true,
                          "quoteRedacted": false,
                          "page": 0,
                          "endPage": 0,
                          "pageLabel": "第1章",
                          "chapter": \(jsonEscape(firstPart.path)),
                          "part": \(firstPart.index),
                          "byteStart": \(alphaByteStart),
                          "byteEnd": \(alphaByteEnd),
                          "charStart": 0,
                          "charEnd": 0,
                          "quote": "攻击尝试原文",
                          "prefix": "",
                          "suffix": "",
                          "note": "位置笔记",
                          "spans": []
                        },
                        {
                          "id": "note-resolve-1",
                          "revision": 1,
                          "createdAt": 4900,
                          "updatedAt": 4900,
                          "deviceId": "\(deviceB)",
                          "deleted": false,
                          "kind": "highlight",
                          "color": "purple",
                          "isFlow": true,
                          "quoteRedacted": false,
                          "page": 0,
                          "endPage": 0,
                          "pageLabel": "第1章",
                          "chapter": \(jsonEscape(firstPart.path)),
                          "part": \(firstPart.index),
                          "byteStart": 0,
                          "byteEnd": 0,
                          "charStart": 0,
                          "charEnd": 0,
                          "quote": "Alpha",
                          "prefix": \(jsonEscape(alphaPrefix)),
                          "suffix": \(jsonEscape(alphaSuffix)),
                          "note": "上下文定位测试",
                          "spans": []
                        }
                      ]
                    }
                  }
                }
                """
                try Data(profileBJson.utf8).write(to: deviceBDir.appendingPathComponent("snapshot.json"), options: .atomic)

                // Sync #2: merge Profile B into real Profile A store.
                syncStage = "sync2"
                let r2 = try runFolderSyncCycle(coreA, folder: syncRoot.path, ts: 6000)
                guard r2.ok else {
                    throw ioError("第二次文件夹同步失败：\(r2.error)")
                }
                guard let snap2 = decodeSnapshot(coreA), let st2 = decodeStatus(coreA) else {
                    throw ioError("同步后无法读取快照或状态")
                }
                guard let syncedPdf = snap2.books.first(where: { $0.key == pagesKey }),
                      let syncedStory = snap2.books.first(where: { $0.key == storyKey }) else {
                    throw ioError("同步后缺少书籍记录")
                }

                // Verify merge: metadata, micro-units, flow reading state, flow bookmark label.
                let remoteBm = snap2.annotations.first(where: {
                    $0.bookKey == storyKey && $0.kind == AnnotationKind.bookmark.rawValue && $0.note == "远端书签"
                })
                mergeOk = syncedStory.title == "故事同步标题" &&
                    syncedStory.author == "同步作者" &&
                    syncedStory.seriesText == "同步系列" &&
                    syncedStory.seriesOrder == 2 &&
                    syncedStory.tagList.contains("同步") &&
                    syncedStory.favorite &&
                    (syncedStory.metaEdited ?? false) &&
                    syncedPdf.page == 3 &&
                    syncedPdf.fractionMicros == 375000 &&
                    syncedPdf.ratioMicros == 1250000 &&
                    syncedPdf.panMicros == 420000 &&
                    syncedPdf.rotation == 1 &&
                    syncedPdf.zoomMode == 0 &&
                    syncedStory.isFlowBook &&
                    syncedStory.flowPartIndex == secondPart.index &&
                    syncedStory.flowByteOffset == Int64(targetFlowOffset) &&
                    remoteBm != nil
                mergeDetail = "pdfPage=\(syncedPdf.page) frac=\(syncedPdf.fractionMicros ?? -1) storyPart=\(syncedStory.flowPartIndex)/\(syncedStory.flowByteOffset) remoteBm=\(remoteBm != nil)"

                // Verify conflict preservation.
                conflictOk = st2.conflicts.contains(where: {
                    $0.itemId == conflictId && $0.loserText == "A并发冲突笔记"
                })
                conflictDetail = "conflicts=\(st2.conflicts.count)"

                // Verify tombstone deletion.
                tombOk = !snap2.annotations.contains(where: { $0.id == deleteId })
                tombDetail = "deletedPresent=\(!tombOk)"

                // Verify sticky quoteRedacted + privacy exclusions in exported snapshot.
                let exportedJson = try coreA.exportSyncSnapshot(nowMs: 6100)
                let redactedAnn = snap2.annotations.first(where: { $0.id == redactId })
                redactOk = redactedAnn?.isQuoteRedacted == true &&
                    (redactedAnn?.quote.isEmpty ?? false) &&
                    exportedJson.contains("\"quoteRedacted\":true") &&
                    !exportedJson.contains("绝密原文不应同步") &&
                    !exportedJson.contains("攻击尝试原文")
                redactDetail = "redactedFlag=\(redactedAnn?.isQuoteRedacted ?? false)"

                privacyOk = !exportedJson.contains("/Users/") &&
                    !exportedJson.contains("/private/") &&
                    !exportedJson.contains("/var/") &&
                    !exportedJson.contains("file://") &&
                    !exportedJson.contains("Basic ") &&
                    !exportedJson.contains("Authorization") &&
                    !exportedJson.contains("synthetic-test-only")
                privacyDetail = "exportedBytes=\(exportedJson.utf8.count)"

                // Verify real SDK resume on device (both PDF & bounded EPUB) + exact+prefix+suffix+chapter resolution!
                syncStage = "sdk_resume"
                let isoEngine = ReaderEngine(runtime: isoRuntime)
                var pdfResumeOk = false, epubResumeOk = false
                var resolveOk = false
                var fallbackOk = false
                var persistedEpubExact = false
                var persistedEpubDetail = "missing"
                var resumePartial = ""
                do {
                    syncStage = "sdk_resume_pdf_open"
                    let openedPdf = try isoEngine.open(bookID: pagesBookID, key: pagesKey,
                                                       viewport: CGSize(width: 640, height: 960),
                                                       settings: .defaults, systemDark: false,
                                                       coreBook: syncedPdf, localReadingTimestamp: 1000,
                                                       cancel: cancel)
                    resumePartial = "pdf=\(openedPdf.pageIndex)/\(openedPdf.totalPages ?? 0) pdfSynced=\(openedPdf.usedSyncedPosition)"
                    syncStage = "sdk_resume_pdf_turn"
                    let turned = try isoEngine.turn(1, cancel: cancel)
                    pdfResumeOk = openedPdf.pageIndex == 3 && openedPdf.totalPages == 5 &&
                        openedPdf.usedSyncedPosition && !openedPdf.isUserMove &&
                        turned.pageIndex == 4 && turned.isUserMove && !turned.usedSyncedPosition
                    resumePartial += " turn=\(turned.pageIndex) pdfOK=\(pdfResumeOk)"
                    syncStage = "sdk_resume_epub_open"
                    let openedEpub = try isoEngine.open(bookID: storyBookID, key: storyKey,
                                                        viewport: CGSize(width: 640, height: 960),
                                                        settings: .defaults, systemDark: false,
                                                        coreBook: syncedStory, localReadingTimestamp: 1000,
                                                        cancel: cancel)
                    resumePartial += " epub=\(openedEpub.part)/\(openedEpub.readingOffset) epubPage=\(openedEpub.pageIndex) epubSynced=\(openedEpub.usedSyncedPosition)"
                    syncStage = "sdk_resume_epub_progress"
                    if let savedLocation = try isoLibrary.epubProgress(bookID: storyBookID) {
                        let savedMatch = try secondPager.resolveLocation(savedLocation, cancel: cancel)
                        persistedEpubExact = savedLocation.part == secondPart.index &&
                            savedLocation.path == secondPart.path &&
                            savedMatch.isFound &&
                            savedMatch.range?.lowerBound == targetFlowOffset
                        persistedEpubDetail = "part=\(savedLocation.part) off=\(savedMatch.range?.lowerBound ?? -1) state=\(savedMatch.label)"
                    }
                    syncStage = "sdk_resume_epub_reopen"
                    let reopened = try isoEngine.open(bookID: storyBookID, key: storyKey,
                                                      viewport: CGSize(width: 640, height: 960),
                                                      settings: .defaults, systemDark: false, cancel: cancel)
                    epubResumeOk = targetFlowOffsetMidPage && persistedEpubExact &&
                        openedEpub.part == secondPart.index && openedEpub.path == secondPart.path &&
                        openedEpub.readingOffset == targetFlowOffset && openedEpub.pageIndex == expectedSecondPage &&
                        openedEpub.usedSyncedPosition && !openedEpub.isUserMove &&
                        reopened.part == secondPart.index && reopened.path == secondPart.path &&
                        reopened.readingOffset == targetFlowOffset && reopened.pageIndex == expectedSecondPage &&
                        !reopened.usedSyncedPosition && !reopened.isUserMove
                    resumePartial += " saved=\(persistedEpubDetail) reopened=\(reopened.part)/\(reopened.readingOffset) epubOK=\(epubResumeOk)"
                    if let resolveAnn = snap2.annotations.first(where: { $0.id == "note-resolve-1" }) {
                        syncStage = "sdk_resume_epub_resolve"
                        let jumped = try isoEngine.jump(to: resolveAnn, cancel: cancel)
                        resolveOk = jumped.part == firstPart.index && jumped.pageText.contains("Alpha")
                    }
                    if let fallbackAnn = redactedAnn {
                        syncStage = "sdk_resume_epub_fallback"
                        let jumpedFb = try isoEngine.jump(to: fallbackAnn, cancel: cancel)
                        fallbackOk = jumpedFb.part == firstPart.index
                    }
                    isoEngine.close()
                    syncStage = "sdk_resume_verify"
                } catch {
                    isoEngine.close()
                    resumeDetail = "stage=\(syncStage) err=\(describeError(error))" +
                        (resumePartial.isEmpty ? "" : " \(resumePartial)")
                    throw error
                }
                resumeOk = pdfResumeOk && epubResumeOk && resolveOk && fallbackOk
                resumeDetail = "\(resumePartial) midPage=\(targetFlowOffsetMidPage) resolve=\(resolveOk) fallback=\(fallbackOk)"

                // Sync #3: idempotency (no duplicates, no resurrection).
                syncStage = "sync3_idempotent"
                let countBefore = snap2.annotations.count
                let r3 = try runFolderSyncCycle(coreA, folder: syncRoot.path, ts: 7000)
                guard r3.ok else {
                    throw ioError("第三次幂等同步失败：\(r3.error)")
                }
                guard let snap3 = decodeSnapshot(coreA) else {
                    throw ioError("第三次幂等同步后无法读取快照")
                }
                idempOk = r3.apply.booksUpdated == 0 &&
                    r3.apply.annotationsAdded == 0 &&
                    r3.apply.annotationsUpdated == 0 &&
                    r3.apply.annotationsRemoved == 0 &&
                    r3.apply.bookmarksAdded == 0 &&
                    r3.apply.bookmarksRemoved == 0 &&
                    snap3.annotations.count == countBefore &&
                    !snap3.annotations.contains(where: { $0.id == deleteId })
                idempDetail = "added=\(r3.apply.annotationsAdded) updated=\(r3.apply.annotationsUpdated) removed=\(r3.apply.annotationsRemoved) total=\(snap3.annotations.count)"

                // Offline import round-trip + malformed snapshot rejection.
                let offlineSnap = """
                {
                  "schema": 2,
                  "deviceId": "\(deviceB)",
                  "updatedAt": 8000,
                  "seq": 3,
                  "books": {
                    "\(epubBid)": {
                      "notes": [{
                        "id": "note-offline-1",
                        "revision": 1,
                        "createdAt": 8000,
                        "updatedAt": 8000,
                        "deviceId": "\(deviceB)",
                        "deleted": false,
                        "kind": "page",
                        "color": "yellow",
                        "isFlow": true,
                        "quoteRedacted": false,
                        "page": 0,
                        "endPage": 0,
                        "pageLabel": "第1章",
                        "chapter": \(jsonEscape(firstPart.path)),
                        "part": \(firstPart.index),
                        "byteStart": 0,
                        "byteEnd": 0,
                        "charStart": 0,
                        "charEnd": 0,
                        "quote": "",
                        "prefix": "",
                        "suffix": "",
                        "note": "离线快照导入测试",
                        "spans": []
                      }]
                    }
                  }
                }
                """
                syncStage = "offline_roundtrip"
                let draftOff = try coreA.beginSyncDraft(nowMs: 8100)
                let badRes = coreA.prepareOfflineImport(draft: draftOff, snapshotJson: "{bad json", nowMs: 8100)
                let goodRes = coreA.prepareOfflineImport(draft: draftOff, snapshotJson: offlineSnap, nowMs: 8100)
                let goodJson = try coreA.applySyncResult(goodRes, nowMs: 8100)
                let goodReport = decodeReport(goodJson)
                let snapOff = decodeSnapshot(coreA)
                offlineOk = !badRes.ok &&
                    goodReport?.ok == true &&
                    (snapOff?.annotations.contains(where: { $0.id == "note-offline-1" }) ?? false)
                offlineDetail = "badRejected=\(!badRes.ok) goodOk=\(goodReport?.ok ?? false)"

                // History opt-out: saveHistory = false must exclude reading & bookmarks.
                let optOutSettings = EXR2Settings()
                optOutSettings.saveHistory = false
                _ = try coreA.setSettings(optOutSettings)
                let optOutExport = try coreA.exportSyncSnapshot(nowMs: 9000)
                let optOutIncoming = """
                {
                  "schema": 2,
                  "deviceId": "\(deviceB)",
                  "updatedAt": 9500,
                  "seq": 4,
                  "books": {
                    "\(pdfBid)": {
                      "reading": {
                        "isFlow": false, "page": 4, "pages": 5, "rotation": 0,
                        "fraction": 0.5, "ratio": 1.0, "pan": 0.5, "zoom": 1,
                        "flowPart": -1, "flowOffset": 0, "updatedAt": 9500,
                        "deviceId": "\(deviceB)",
                        "fixedMarks": [{"page": 4, "deleted": false, "updatedAt": 9500, "deviceId": "\(deviceB)"}],
                        "flowMarks": []
                      },
                      "meta": {
                        "title": "隐私模式下元数据仍可同步", "author": "AuthorB",
                        "series": "", "seriesIndex": 0, "favorite": false,
                        "metaEdited": true, "updatedAt": 9500, "deviceId": "\(deviceB)", "tags": []
                      }
                    }
                  }
                }
                """
                syncStage = "history_opt_out"
                let draftOpt = try coreA.beginSyncDraft(nowMs: 9600)
                let optRes = coreA.prepareOfflineImport(draft: draftOpt, snapshotJson: optOutIncoming, nowMs: 9600)
                _ = try coreA.applySyncResult(optRes, nowMs: 9600)
                let snapOpt = decodeSnapshot(coreA)
                let pdfAfterOpt = snapOpt?.books.first(where: { $0.key == pagesKey })
                let bmPage4 = snapOpt?.annotations.contains(where: {
                    $0.bookKey == pagesKey && $0.kind == AnnotationKind.bookmark.rawValue && $0.page == 4
                }) ?? false
                optOutOk = !optOutExport.contains("\"reading\":") &&
                    !optOutExport.contains("\"fixedMarks\":") &&
                    !optOutExport.contains("\"flowMarks\":") &&
                    pdfAfterOpt?.page == 3 &&
                    !bmPage4 &&
                    pdfAfterOpt?.title == "隐私模式下元数据仍可同步"
                optOutDetail = "pageKept=\(pdfAfterOpt?.page ?? -1) bm4=\(bmPage4) meta=\(pdfAfterOpt?.title ?? "")"
            } catch {
                let diag = "stage=\(syncStage) err=\(describeError(error))"
                if !catalogOk && catalogDetail.isEmpty { catalogDetail = diag }
                if !mergeOk && mergeDetail.isEmpty { mergeDetail = diag }
                if !conflictOk && conflictDetail.isEmpty { conflictDetail = diag }
                if !tombOk && tombDetail.isEmpty { tombDetail = diag }
                if !redactOk && redactDetail.isEmpty { redactDetail = diag }
                if !privacyOk && privacyDetail.isEmpty { privacyDetail = diag }
                if !resumeOk && resumeDetail.isEmpty { resumeDetail = diag }
                if !idempOk && idempDetail.isEmpty { idempDetail = diag }
                if !offlineOk && offlineDetail.isEmpty { offlineDetail = diag }
                if !optOutOk && optOutDetail.isEmpty { optOutDetail = diag }
            }
            try? FileManager.default.removeItem(at: tempDir)
            DispatchQueue.main.async {
                self.require("sync.catalog.mapping", catalogOk, catalogDetail) {
                    self.require("sync.two_profile.merge", mergeOk, mergeDetail) {
                        self.require("sync.conflict.preserved", conflictOk, conflictDetail) {
                            self.require("sync.tombstone.applied", tombOk, tombDetail) {
                                self.require("sync.redacted.sticky", redactOk, redactDetail) {
                                    self.require("sync.privacy.no_leaks", privacyOk, privacyDetail) {
                                        self.require("sync.sdk.epub_resume", resumeOk, resumeDetail) {
                                            self.require("sync.idempotent", idempOk, idempDetail) {
                                                self.require("sync.offline_roundtrip", offlineOk, offlineDetail) {
                                                    self.require("sync.history_opt_out", optOutOk, optOutDetail) {
                                                        self.phase1Epub()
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
        guard let model, let runtime = model.runtime else { fail("缺少大文件运行环境"); return }
        model.engineQueue.async {
            var results: [AutomationCheck] = []
            for format in ["pdf", "cbz"] {
                do {
                    let detail = try autoreleasepool {
                        try LargeValidation.run(format: format, model: model, runtime: runtime)
                    }
                    results.append(AutomationCheck(name: "large." + format, passed: true, detail: detail))
                } catch {
                    results.append(AutomationCheck(name: "large." + format, passed: false, detail: describeError(error)))
                }
            }
            let evidence = results
            DispatchQueue.main.async {
                self.checks.append(contentsOf: evidence)
                if let failed = evidence.first(where: { !$0.passed }) {
                    self.fail(failed.name + " " + failed.detail)
                    return
                }
                self.verifyRestart()
            }
        }
    }

    private func verifyRestart() {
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

    // MARK: - Deck (PPT / PPTX) validation

    private func imageStats(_ image: CGImage) -> (digest: String, ink: Int, width: Int, height: Int)? {
        let width = image.width
        let height = image.height
        guard width > 0, height > 0, width <= 4096, height <= 4096 else { return nil }
        var pixels = [UInt8](repeating: 0, count: width * height * 4)
        return pixels.withUnsafeMutableBytes { raw -> (digest: String, ink: Int, width: Int, height: Int)? in
            guard let base = raw.baseAddress,
                  let context = CGContext(data: base, width: width, height: height,
                                          bitsPerComponent: 8, bytesPerRow: width * 4,
                                          space: CGColorSpaceCreateDeviceRGB(),
                                          bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue) else {
                return nil
            }
            context.draw(image, in: CGRect(x: 0, y: 0, width: width, height: height))
            let bytes = base.assumingMemoryBound(to: UInt8.self)
            var ink = 0
            var index = 0
            let count = raw.count
            while index + 3 < count {
                let red = Int(bytes[index])
                let green = Int(bytes[index + 1])
                let blue = Int(bytes[index + 2])
                let alpha = Int(bytes[index + 3])
                if alpha > 0 && (red < 245 || green < 245 || blue < 245) { ink += 1 }
                index += 4
            }
            let digest = sha256Hex(Data(bytes: UnsafeRawPointer(base), count: count))
            return (digest, ink, width, height)
        }
    }

    private func deckFrameInfo(_ frame: ReaderFrame) -> (digest: String, detail: String)? {
        guard frame.book.isSlideDeck, frame.book.isFixed, frame.images.count == 1,
              let image = frame.images.first,
              let stats = imageStats(image), stats.width >= 300, stats.height >= 150,
              stats.ink >= 100, stats.ink < stats.width * stats.height else {
            return nil
        }
        return (stats.digest, "size=\(stats.width)x\(stats.height) ink=\(stats.ink) digest=\(stats.digest.prefix(16))")
    }

    private func deckBook(for key: String) -> CoreBook? {
        model?.books.first(where: { $0.key == key })
    }

    private func deckFixtures() -> (ppt: URL?, pptx: URL?, hashes: [String: String]) {
        let slidesURL = fixtureURL("EXReader2-Slides", "ppt")
        let deckURL = fixtureURL("EXReader2-Deck", "pptx")
        let hashes = [
            "EXReader2-Slides.ppt": fixtureHash(slidesURL),
            "EXReader2-Deck.pptx": fixtureHash(deckURL)
        ]
        return (slidesURL, deckURL, hashes)
    }

    private func writeExportBytes(_ data: Data, name: String) {
        guard let outputDir else { return }
        try? data.write(to: outputDir.appendingPathComponent("exports").appendingPathComponent(name),
                        options: .atomic)
    }

    private func deckNegativeChecks(runtime: AppRuntime, outputDir: URL,
                                    completion: @escaping (_ zipRejected: Bool, _ oleRejected: Bool,
                                                           _ capRejected: Bool, _ detail: String) -> Void) {
        guard let queue = model?.engineQueue else {
            completion(false, false, false, "missing engine queue")
            return
        }
        let tempDir = outputDir.appendingPathComponent("deck-negative-tmp", isDirectory: true)
        queue.async {
            var zipRejected = false
            var oleRejected = false
            var capRejected = false
            var detail = ""
            do {
                try? FileManager.default.removeItem(at: tempDir)
                try FileManager.default.createDirectory(at: tempDir, withIntermediateDirectories: true)
                let library = try HostLibrary(path: tempDir.appendingPathComponent("negative.sqlite"))
                let cancel = HostCancelBox()
                let staging = tempDir.appendingPathComponent("staging", isDirectory: true)
                let rawZip = tempDir.appendingPathComponent("raw-archive.pptx")
                let rawOle = tempDir.appendingPathComponent("raw-ole.ppt")
                try Data([0x50, 0x4b, 0x03, 0x04, 0x00, 0x00, 0x00, 0x00, 0x66, 0x6f, 0x6f]).write(to: rawZip)
                try Data([0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1, 0, 0, 0, 0]).write(to: rawOle)
                do {
                    let copy = try HostImportCopy(file: rawZip, root: staging, cancel: cancel,
                                                  allowPresentations: true)
                    defer { try? copy.close() }
                    _ = try library.importUnique(file: copy.url, title: "rawZip", cancel: cancel,
                                                 allowPresentations: true)
                } catch {
                    zipRejected = true
                }
                do {
                    let copy = try HostImportCopy(file: rawOle, root: staging, cancel: cancel,
                                                  allowPresentations: true)
                    defer { try? copy.close() }
                    _ = try library.importUnique(file: copy.url, title: "rawOle", cancel: cancel,
                                                 allowPresentations: true)
                } catch {
                    oleRejected = true
                }
                let oversized = tempDir.appendingPathComponent("oversized.pptx")
                _ = FileManager.default.createFile(atPath: oversized.path, contents: Data())
                let handle = try FileHandle(forWritingTo: oversized)
                try handle.truncate(atOffset: UInt64(32 * 1024 * 1024 + 1))
                try handle.close()
                do {
                    _ = try HostImportCopy(file: oversized, root: staging, cancel: cancel,
                                           allowPresentations: true)
                } catch {
                    capRejected = true
                }
                let remaining = try library.books().count
                if remaining != 0 {
                    zipRejected = false
                    oleRejected = false
                }
                detail = "rawZipRejected=\(zipRejected) rawOleRejected=\(oleRejected) over32MiBRejected=\(capRejected) books=\(remaining)"
            } catch {
                detail = "negative check setup error: \(describeError(error))"
            }
            try? FileManager.default.removeItem(at: tempDir)
            DispatchQueue.main.async {
                completion(zipRejected, oleRejected, capRejected, detail)
            }
        }
    }

    private func runDecks1() {
        guard let model else { return }
        let fixtures = deckFixtures()
        fixtureHashes = fixtures.hashes
        let formatsData = EXR2CoreBridge.formatsJson().data(using: .utf8)
        let formats = formatsData.flatMap { try? JSONDecoder().decode([CoreFormat].self, from: $0) } ?? []
        let htmlSpec = formats.first(where: { $0.id == "html" })
        let fb2Spec = formats.first(where: { $0.id == "fb2" })
        let mobiSpec = formats.first(where: { $0.id == "mobi" })
        let pptSpec = formats.first(where: { $0.id == "ppt" })
        let pptxSpec = formats.first(where: { $0.id == "pptx" })
        check("core.version", EXR2CoreBridge.clientVersion() == "2.0.0", EXR2CoreBridge.clientVersion())
        check("sdk.version", sdkVersion == "3.42.0" && HOST_SDK_VERSION == "3.42.0",
              "\(sdkVersion)/\(HOST_SDK_VERSION)")
        let formatsOK = formats.count == 11 &&
            formats.contains(where: { $0.id == "pdf" }) &&
            formats.contains(where: { $0.id == "epub" }) &&
            formats.contains(where: { $0.id == "cbz" }) &&
            htmlSpec?.extensions == ["html", "htm", "xhtml"] &&
            fb2Spec?.extensions == ["fb2", "fbz"] &&
            mobiSpec?.extensions == ["mobi", "prc", "azw", "azw3", "kf8"] &&
            pptSpec?.sdkCode == 10 && pptSpec?.fixed == true && pptSpec?.searchable == false &&
            pptSpec?.pageTheme == false && pptSpec?.maxBytes == Int64(32 * 1024 * 1024) &&
            pptSpec?.extensions == ["ppt"] &&
            pptxSpec?.sdkCode == 11 && pptxSpec?.fixed == true && pptxSpec?.searchable == false &&
            pptxSpec?.pageTheme == false && pptxSpec?.maxBytes == Int64(32 * 1024 * 1024) &&
            pptxSpec?.extensions == ["pptx"]
        check("core.formats", formatsOK,
              "count=\(formats.count) ppt=\(pptSpec?.sdkCode ?? -1) pptx=\(pptxSpec?.sdkCode ?? -1)")
        let rawZip = Data([0x50, 0x4b, 0x03, 0x04, 0x00, 0x00, 0x00, 0x00, 0x66, 0x6f, 0x6f])
        let rawOle = Data([0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1, 0, 0, 0, 0])
        let cases: [(String, String, Data?, String)] = [
            ("page.htm", "", nil, "html"), ("page.xhtml", "", nil, "html"),
            ("novel.fbz", "", nil, "fb2"), ("book.azw3", "", nil, "mobi"),
            ("book.azw", "", nil, "mobi"), ("book.prc", "", nil, "mobi"),
            ("book.kf8", "", nil, "mobi"), ("deck.ppt", "", nil, "ppt"),
            ("Deck.PPTX", "", nil, "pptx"),
            ("deck.bin", "application/vnd.ms-powerpoint", nil, "ppt"),
            ("deck.bin", "application/vnd.openxmlformats-officedocument.presentationml.presentation", nil, "pptx"),
            ("archive.bin", "application/octet-stream", rawZip, "unknown"),
            ("raw.bin", "application/octet-stream", rawOle, "unknown")
        ]
        var detectionResults: [String] = []
        var detectOK = true
        for (name, mime, head, expected) in cases {
            let actual = EXR2CoreBridge.detectFormat(fileName: name, mime: mime, head: head)
            let label = mime.isEmpty || head != nil ? name : mime
            let detail = "\(label) expected=\(expected) actual=\(actual)"
            check("core.detect." + label, actual == expected, detail)
            detectionResults.append(detail)
            if actual != expected { detectOK = false }
        }
        check("core.detect", detectOK, detectionResults.joined(separator: ", "))
        let pptType = UTType(filenameExtension: "ppt")
        let pptxType = UTType(filenameExtension: "pptx")
        let deckTypesOK = pptType != nil && pptxType != nil &&
            model.importContentTypes.contains(pptType!) && model.importContentTypes.contains(pptxType!)
        let hostFormatsOK = HostLibrary.format(forExtension: "htm") == .some(EXR_HTML) &&
            HostLibrary.format(forExtension: "fbz") == .some(EXR_FB2) &&
            HostLibrary.format(forExtension: "prc") == .some(EXR_MOBI) &&
            HostLibrary.format(forExtension: "azw") == .some(EXR_MOBI) &&
            HostLibrary.format(forExtension: "azw3") == .some(EXR_MOBI) &&
            HostLibrary.format(forExtension: "kf8") == .some(EXR_MOBI) &&
            HostLibrary.presentationFormat(forExtension: "ppt") == .some(EXR_PPT) &&
            HostLibrary.presentationFormat(forExtension: "PPTX") == .some(EXR_PPTX) &&
            HostLibrary.format(forExtension: "zip") == nil &&
            HostLibrary.presentationFormat(forExtension: "zip") == nil &&
            deckTypesOK &&
            HostLibrary.formatId(for: Int32(EXR_PPT.rawValue)) == "ppt" &&
            HostLibrary.formatId(for: Int32(EXR_PPTX.rawValue)) == "pptx"
        check("host.formats", hostFormatsOK, "11-format aliases and deck host mapping")
        require("fixtures.bundled", fixtures.ppt != nil && fixtures.pptx != nil &&
                fixtureHashes.values.allSatisfy { $0.count == 64 }, "deck fixture hashes complete") {
            model.importFiles([fixtures.ppt!, fixtures.pptx!]) { [weak self] result in
                guard let self else { return }
                switch result {
                case .failure(let error):
                    self.fail("导入 PPT/PPTX 夹具失败：\(describeError(error))")
                case .success(let imported):
                    self.require("deck.import", imported.count == 2 && model.books.count == 2,
                                 "imported=\(imported.count) books=\(model.books.count)") {
                        let pptKey = "ppt:" + (self.fixtureHashes["EXReader2-Slides.ppt"] ?? "")
                        let pptxKey = "pptx:" + (self.fixtureHashes["EXReader2-Deck.pptx"] ?? "")
                        guard let ppt = self.deckBook(for: pptKey), let pptx = self.deckBook(for: pptxKey) else {
                            self.fail("导入后未找到 PPT/PPTX 书籍记录")
                            return
                        }
                        self.deckPptKey = ppt.key
                        self.deckPptxKey = pptx.key
                        let formatFlagsOK = ppt.format == "ppt" && pptx.format == "pptx" &&
                            ppt.bytes > 0 && pptx.bytes > 0 && ppt.sdkId > 0 && pptx.sdkId > 0
                        self.require("deck.formats", formatFlagsOK,
                                     "ppt=\(ppt.format)/\(ppt.bytes) pptx=\(pptx.format)/\(pptx.bytes)") {
                            self.decks1VerifyStored(ppt: ppt, pptx: pptx,
                                                    slidesURL: fixtures.ppt!, deckURL: fixtures.pptx!)
                        }
                    }
                }
            }
        }
    }

    private func decks1VerifyStored(ppt: CoreBook, pptx: CoreBook, slidesURL: URL, deckURL: URL) {
        guard let model, let runtime = model.runtime, let outputDir else {
            fail("缺少运行环境以验证演示文稿存储")
            return
        }
        let expectedPptSha = fixtureHashes["EXReader2-Slides.ppt"] ?? ""
        let expectedPptxSha = fixtureHashes["EXReader2-Deck.pptx"] ?? ""
        let pptBytes = ((try? Data(contentsOf: slidesURL)) ?? Data()).count
        let pptxBytes = ((try? Data(contentsOf: deckURL)) ?? Data()).count
        model.engineQueue.async {
            var storedOK = false
            var storedDetail = ""
            var catalogAvoided = false
            var coverStored = false
            do {
                let books = try runtime.library.books()
                var sdkPpt: HostBook?
                var sdkPptx: HostBook?
                for book in books {
                    if book.id == ppt.sdkId { sdkPpt = book }
                    if book.id == pptx.sdkId { sdkPptx = book }
                }
                var pptFingerprint: HostSourceFingerprint?
                var pptxFingerprint: HostSourceFingerprint?
                if let sdkPpt { pptFingerprint = try runtime.library.sourceFingerprint(book: sdkPpt) }
                if let sdkPptx { pptxFingerprint = try runtime.library.sourceFingerprint(book: sdkPptx) }
                let expectedPpt = HostSourceFingerprint(format: "ppt", sha256: expectedPptSha, bytes: Int64(pptBytes))
                let expectedPptx = HostSourceFingerprint(format: "pptx", sha256: expectedPptxSha, bytes: Int64(pptxBytes))
                storedOK = books.count == 2 && pptFingerprint == expectedPpt && pptxFingerprint == expectedPptx
                storedDetail = "books=\(books.count) ppt=\(pptFingerprint?.sha256.prefix(12) ?? "")/\(pptFingerprint?.bytes ?? 0) pptx=\(pptxFingerprint?.sha256.prefix(12) ?? "")/\(pptxFingerprint?.bytes ?? 0)"
                let pptKeyAttempt = (try? runtime.catalog.searchSourceKey(sdkID: ppt.sdkId)) == nil
                let pptxKeyAttempt = (try? runtime.catalog.searchSourceKey(sdkID: pptx.sdkId)) == nil
                catalogAvoided = pptKeyAttempt && pptxKeyAttempt
                let pptCover = runtime.library.coverData(bookID: ppt.sdkId)
                let pptxCover = runtime.library.coverData(bookID: pptx.sdkId)
                coverStored = (pptCover?.count ?? 0) > 0 && (pptxCover?.count ?? 0) > 0
            } catch {
                storedDetail = describeError(error)
            }
            DispatchQueue.main.async {
                self.require("deck.sdk.stored", storedOK, storedDetail) {
                    self.require("deck.thumbnails",
                                 coverStored && model.coverImage(for: ppt) != nil &&
                                 model.coverImage(for: pptx) != nil,
                                 "stored thumbnails decode for both decks") {
                        self.require("deck.catalog.avoided",
                                     catalogAvoided && model.cloudBooks.isEmpty,
                                     "decks bypass legacy 9-format catalog and legacy cloud sharing") {
                            self.deckNegativeChecks(runtime: runtime, outputDir: outputDir) { zipRejected, oleRejected, capRejected, detail in
                                self.require("deck.reject.raw_zip", zipRejected, detail) {
                                    self.require("deck.reject.raw_ole", oleRejected, detail) {
                                        self.require("deck.limit32", capRejected, detail) {
                                            self.decks1ConfigureAndOpen(ppt: ppt, pptx: pptx,
                                                                        slidesURL: slidesURL, deckURL: deckURL)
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

    private func decks1ConfigureAndOpen(ppt: CoreBook, pptx: CoreBook, slidesURL: URL, deckURL: URL) {
        guard let model else { return }
        var next = model.settings
        next.fixedZoomPercent = 125
        model.updateSettings(next) { [weak self] result in
            guard let self else { return }
            switch result {
            case .failure(let error):
                self.fail("更新固定版式缩放失败：\(describeError(error))")
            case .success:
                self.require("deck.zoom.setting", model.settings.fixedZoomPercent == 125,
                             "fixedZoom=\(model.settings.fixedZoomPercent)") {
                    self.captureScreenshot("09-decks-library.png") { captured in
                        self.require("screenshot.09-decks-library", captured, "09-decks-library.png") {
                            self.decks1OpenPpt(ppt: ppt, pptx: pptx,
                                               slidesURL: slidesURL, deckURL: deckURL)
                        }
                    }
                }
            }
        }
    }

    private func decks1OpenPpt(ppt: CoreBook, pptx: CoreBook, slidesURL: URL, deckURL: URL) {
        guard let model else { return }
        activateBook(ppt) { [weak self] result in
            guard let self else { return }
            guard case .success = result, let frame = model.reader.frame else {
                self.fail("打开 PPT 失败：\(model.reader.errorText)")
                return
            }
            let info = self.deckFrameInfo(frame)
            let renderOK = frame.book.isSlideDeck && frame.book.isFixed && frame.totalPages == 20 &&
                frame.pageIndex == 0 && frame.pageText.isEmpty && frame.canNext && !frame.canPrev &&
                info != nil
            self.require("deck.ppt.render", renderOK,
                         "pages=\(frame.totalPages ?? 0) index=\(frame.pageIndex) text=\(frame.pageText.utf8.count) \(info?.detail ?? "no-image")") {
                model.reader.prepareSearch()
                model.reader.searchQuery = "roadmap"
                model.reader.findInBook { [weak self] searchResult in
                    guard let self else { return }
                    var rejected = false
                    if case .failure = searchResult { rejected = true }
                    let searchOK = rejected && model.reader.searchHits.isEmpty &&
                        model.reader.searchStatus.contains("不支持文字搜索")
                    self.require("deck.no_text_search", searchOK,
                                 "status=\(model.reader.searchStatus)") {
                        model.reader.prepareNavigation { [weak self] navResult in
                            guard let self else { return }
                            var navRejected = false
                            if case .failure = navResult { navRejected = true }
                            let navOK = navRejected && model.reader.navRows.isEmpty &&
                                model.reader.navStatus.contains("不支持目录导航")
                            self.require("deck.no_navigation", navOK,
                                         "status=\(model.reader.navStatus)") {
                                model.reader.saveAnnotation(kind: .note, color: 0, note: "deck fake selection",
                                                            quote: "roadmap", start: 0, end: 7,
                                                            context: frame.selection) { [weak self] saveResult in
                                    guard let self else { return }
                                    var selectionRejected = false
                                    if case .failure = saveResult { selectionRejected = true }
                                    let noFake = selectionRejected && frame.pageText.isEmpty &&
                                        frame.selection.text.isEmpty &&
                                        model.annotations(for: ppt.key).isEmpty &&
                                        model.reader.errorText.contains("选文")
                                    self.require("deck.no_text_selection", noFake,
                                                 "error=\(model.reader.errorText)") {
                                        self.decks1PptNavigate(ppt: ppt, pptx: pptx,
                                                               slidesURL: slidesURL, deckURL: deckURL)
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    private func decks1PptNavigate(ppt: CoreBook, pptx: CoreBook, slidesURL: URL, deckURL: URL) {
        guard let model else { return }
        model.reader.turn(1) { [weak self] result in
            guard let self else { return }
            guard case .success = result, let turned = model.reader.frame,
                  let info = self.deckFrameInfo(turned) else {
                self.fail("PPT 翻页失败：\(model.reader.errorText)")
                return
            }
            self.require("deck.ppt.navigation",
                         turned.pageIndex == 1 && turned.totalPages == 20 &&
                         turned.canPrev && turned.canNext,
                         "index=\(turned.pageIndex) \(info.detail)") {
                model.reader.addBookmark { [weak self] bookmarkResult in
                    guard let self else { return }
                    guard case .success = bookmarkResult else {
                        self.fail("PPT 书签保存失败：\(model.reader.errorText)")
                        return
                    }
                    let bookmarks = model.annotations(for: ppt.key).filter {
                        $0.kind == AnnotationKind.bookmark.rawValue && $0.page == 1
                    }
                    self.require("deck.ppt.bookmark", bookmarks.count == 1,
                                 "bookmarks=\(bookmarks.count)") {
                        self.captureScreenshot("10-ppt-slide2.png") { captured in
                            self.require("screenshot.10-ppt-slide2", captured, "10-ppt-slide2.png") {
                                self.deckPptPage = 1
                                self.deckPptPageDigest = info.digest
                                self.decks1PptExport(ppt: ppt, pptx: pptx,
                                                     slidesURL: slidesURL, deckURL: deckURL)
                            }
                        }
                    }
                }
            }
        }
    }

    private func decks1PptExport(ppt: CoreBook, pptx: CoreBook, slidesURL: URL, deckURL: URL) {
        guard let model else { return }
        model.exportOriginal(ppt) { [weak self] result in
            guard let self else { return }
            switch result {
            case .failure(let error):
                self.fail("导出 PPT 原件失败：\(describeError(error))")
            case .success:
                let data = model.exportData
                let sha = sha256Hex(data)
                let expected = self.fixtureHashes["EXReader2-Slides.ppt"] ?? ""
                self.writeExportBytes(data, name: "EXReader2-Slides-export.ppt")
                self.deckExports["EXReader2-Slides-export.ppt"] = sha
                model.exporting = false
                self.require("deck.export.ppt",
                             data.count > 0 && sha == expected && model.exportFilename.hasSuffix(".ppt"),
                             "bytes=\(data.count) sha=\(sha.prefix(16)) file=\(model.exportFilename)") {
                    self.decks1OpenPptx(ppt: ppt, pptx: pptx, slidesURL: slidesURL, deckURL: deckURL)
                }
            }
        }
    }

    private func decks1OpenPptx(ppt: CoreBook, pptx: CoreBook, slidesURL: URL, deckURL: URL) {
        guard let model else { return }
        activateBook(pptx) { [weak self] result in
            guard let self else { return }
            guard case .success = result, let frame = model.reader.frame,
                  let info0 = self.deckFrameInfo(frame) else {
                self.fail("打开 PPTX 失败：\(model.reader.errorText)")
                return
            }
            let openOK = frame.book.isSlideDeck && frame.book.isFixed && frame.totalPages == 20 &&
                frame.pageIndex == 0 && frame.pageText.isEmpty
            self.require("deck.pptx.render", openOK,
                         "pages=\(frame.totalPages ?? 0) index=\(frame.pageIndex) \(info0.detail)") {
                model.reader.turn(1) { [weak self] r1 in
                    guard let self else { return }
                    guard case .success = r1, let frame1 = model.reader.frame,
                          let info1 = self.deckFrameInfo(frame1), frame1.pageIndex == 1 else {
                        self.fail("PPTX 翻页 1 失败：\(model.reader.errorText)")
                        return
                    }
                    model.reader.turn(1) { [weak self] r2 in
                        guard let self else { return }
                        guard case .success = r2, let frame2 = model.reader.frame,
                              let info2 = self.deckFrameInfo(frame2), frame2.pageIndex == 2 else {
                            self.fail("PPTX 翻页 2 失败：\(model.reader.errorText)")
                            return
                        }
                        let navOK = info1.digest != info0.digest && info2.digest != info1.digest &&
                            frame2.canPrev && frame2.canNext
                        self.require("deck.pptx.navigation", navOK,
                                     "p0=\(info0.digest.prefix(12)) p1=\(info1.digest.prefix(12)) p2=\(info2.digest.prefix(12))") {
                            model.reader.addBookmark { [weak self] bookmarkResult in
                                guard let self else { return }
                                guard case .success = bookmarkResult else {
                                    self.fail("PPTX 书签保存失败：\(model.reader.errorText)")
                                    return
                                }
                                let bookmarks = model.annotations(for: pptx.key).filter {
                                    $0.kind == AnnotationKind.bookmark.rawValue && $0.page == 2
                                }
                                guard let bookmark = bookmarks.first else {
                                    self.fail("PPTX 书签未持久化")
                                    return
                                }
                                self.deckPptxBookmarkId = bookmark.id
                                self.require("deck.pptx.bookmark", bookmarks.count == 1,
                                             "bookmarks=\(bookmarks.count) id=\(bookmark.id)") {
                                    self.captureScreenshot("11-pptx-slide3.png") { captured in
                                        self.require("screenshot.11-pptx-slide3", captured, "11-pptx-slide3.png") {
                                            self.deckPptxPage = 2
                                            self.deckPptxPageDigest = info2.digest
                                            self.decks1PptxExport(ppt: ppt, pptx: pptx,
                                                                  slidesURL: slidesURL, deckURL: deckURL,
                                                                  bookmarkId: bookmark.id)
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

    private func decks1PptxExport(ppt: CoreBook, pptx: CoreBook, slidesURL: URL, deckURL: URL,
                                  bookmarkId: String) {
        guard let model else { return }
        model.exportOriginal(pptx) { [weak self] result in
            guard let self else { return }
            switch result {
            case .failure(let error):
                self.fail("导出 PPTX 原件失败：\(describeError(error))")
            case .success:
                let data = model.exportData
                let sha = sha256Hex(data)
                let expected = self.fixtureHashes["EXReader2-Deck.pptx"] ?? ""
                self.writeExportBytes(data, name: "EXReader2-Deck-export.pptx")
                self.deckExports["EXReader2-Deck-export.pptx"] = sha
                model.exporting = false
                self.require("deck.export.pptx",
                             data.count > 0 && sha == expected && model.exportFilename.hasSuffix(".pptx"),
                             "bytes=\(data.count) sha=\(sha.prefix(16)) file=\(model.exportFilename)") {
                    let markdown = model.annotationsExportText(bookKey: pptx.key,
                                                               title: pptx.displayTitle, format: "md") ?? ""
                    let json = model.annotationsExportText(bookKey: pptx.key,
                                                           title: pptx.displayTitle, format: "json") ?? ""
                    self.writeExport(markdown, name: "decks-annotations.md")
                    self.writeExport(json, name: "decks-annotations.json")
                    let annotationsOK = markdown.contains("EXReader 2.0 批注与书签") &&
                        json.contains("exreader2-annotations-v1") && json.contains(bookmarkId)
                    self.require("deck.annotations_export", annotationsOK,
                                 "md=\(markdown.utf8.count) json=\(json.utf8.count)") {
                        let snapshot = model.core?.snapshotJson() ?? ""
                        var syncSnapshot = ""
                        if let core = model.core {
                            syncSnapshot = (try? core.exportSyncSnapshot(nowMs: nowMs())) ?? ""
                        }
                        let snapshotOK = snapshot.contains(pptx.key) && snapshot.contains(ppt.key) &&
                            snapshot.contains(bookmarkId) &&
                            syncSnapshot.contains(pptx.sha256) && syncSnapshot.contains(ppt.sha256) &&
                            !syncSnapshot.contains("/Users/") && !syncSnapshot.contains("/private/") &&
                            !syncSnapshot.contains("file://") &&
                            !syncSnapshot.contains("Authorization")
                        self.require("deck.snapshot", snapshotOK,
                                     "local=\(snapshot.utf8.count) sync=\(syncSnapshot.utf8.count)") {
                            self.decks1PersistAndFinish(ppt: ppt, pptx: pptx)
                        }
                    }
                }
            }
        }
    }

    private func decks1PersistAndFinish(ppt: CoreBook, pptx: CoreBook) {
        guard let model else { return }
        model.closeCurrentBook { [weak self] in
            guard let self else { return }
            let pptPage = self.deckBook(for: ppt.key)?.page ?? -1
            let pptxPage = self.deckBook(for: pptx.key)?.page ?? -1
            let savedBookmarks = model.annotations(for: pptx.key).filter {
                $0.kind == AnnotationKind.bookmark.rawValue && $0.page == 2
            }
            self.require("deck.persist",
                         pptPage == 1 && pptxPage == 2 && savedBookmarks.count == 1 &&
                         model.settings.fixedZoomPercent == 125,
                         "pptPage=\(pptPage) pptxPage=\(pptxPage) bookmarks=\(savedBookmarks.count) zoom=\(model.settings.fixedZoomPercent)") {
                self.finishDecks1()
            }
        }
    }

    private func runDecks2() {
        guard let model, let outputDir else { return }
        let fixtures = deckFixtures()
        fixtureHashes = fixtures.hashes
        guard let savedData = try? Data(contentsOf: outputDir.appendingPathComponent("decks1.json")),
              let saved = try? JSONDecoder().decode(DeckPhaseState.self, from: savedData),
              saved.phase == "decks1", saved.passed, saved.sourceSha == sourceSha,
              saved.platform == platformName else {
            fail("缺少已通过的 decks1.json，无法验证演示文稿重启恢复")
            return
        }
        deckPptKey = saved.pptKey
        deckPptxKey = saved.pptxKey
        deckPptPage = saved.pptPage
        deckPptPageDigest = saved.pptPageDigest
        deckPptxPage = saved.pptxPage
        deckPptxPageDigest = saved.pptxPageDigest
        deckPptxBookmarkId = saved.pptxBookmarkId
        deckExports = saved.exports
        require("decks2.restart.books", model.books.count == 2, "books=\(model.books.count)") {
            self.require("decks2.restart.settings", model.settings.fixedZoomPercent == 125,
                         "fixedZoom=\(model.settings.fixedZoomPercent)") {
                guard let ppt = self.deckBook(for: saved.pptKey),
                      let pptx = self.deckBook(for: saved.pptxKey) else {
                    self.fail("重启后缺少演示文稿书籍")
                    return
                }
                let pptxBookmarks = model.annotations(for: pptx.key)
                let bookmark = pptxBookmarks.first(where: {
                    $0.id == saved.pptxBookmarkId && $0.kind == AnnotationKind.bookmark.rawValue &&
                    $0.page == saved.pptxPage
                })
                let pptBookmark = model.annotations(for: ppt.key).contains(where: {
                    $0.kind == AnnotationKind.bookmark.rawValue && $0.page == saved.pptPage
                })
                self.require("decks2.restart.annotations", bookmark != nil && pptBookmark,
                             "pptx=\(pptxBookmarks.count) pptBookmark=\(pptBookmark)") {
                    self.decks2OpenPptx(ppt: ppt, pptx: pptx, saved: saved)
                }
            }
        }
    }

    private func decks2OpenPptx(ppt: CoreBook, pptx: CoreBook, saved: DeckPhaseState) {
        guard let model else { return }
        activateBook(pptx) { [weak self] result in
            guard let self else { return }
            guard case .success = result, let frame = model.reader.frame,
                  let info = self.deckFrameInfo(frame) else {
                self.fail("重启后打开 PPTX 失败：\(model.reader.errorText)")
                return
            }
            let resumeOK = frame.pageIndex == saved.pptxPage && frame.totalPages == 20 &&
                info.digest == saved.pptxPageDigest && frame.pageText.isEmpty
            self.require("deck.pptx.resume", resumeOK,
                         "expected=\(saved.pptxPage)/\(saved.pptxPageDigest.prefix(12)) got=\(frame.pageIndex)/\(info.digest.prefix(12))") {
                self.captureScreenshot("12-pptx-restored.png") { captured in
                    self.require("screenshot.12-pptx-restored", captured, "12-pptx-restored.png") {
                        guard let bookmark = model.annotations(for: pptx.key).first(where: {
                            $0.id == saved.pptxBookmarkId
                        }) else {
                            self.fail("缺少 PPTX 书签标注")
                            return
                        }
                        model.reader.jumpToAnnotation(bookmark) { [weak self] jumpResult in
                            guard let self else { return }
                            guard case .success = jumpResult, let jumped = model.reader.frame,
                                  let jumpedInfo = self.deckFrameInfo(jumped) else {
                                self.fail("重启后 PPTX 标注跳转失败：\(model.reader.errorText)")
                                return
                            }
                            let jumpOK = jumped.pageIndex == saved.pptxPage &&
                                jumpedInfo.digest == saved.pptxPageDigest
                            self.require("deck.pptx.bookmark_jump", jumpOK,
                                         "page=\(jumped.pageIndex) \(jumpedInfo.detail)") {
                                self.decks2OpenPpt(ppt: ppt, pptx: pptx, saved: saved)
                            }
                        }
                    }
                }
            }
        }
    }

    private func decks2OpenPpt(ppt: CoreBook, pptx: CoreBook, saved: DeckPhaseState) {
        guard let model else { return }
        activateBook(ppt) { [weak self] result in
            guard let self else { return }
            guard case .success = result, let frame = model.reader.frame,
                  let info = self.deckFrameInfo(frame) else {
                self.fail("重启后打开 PPT 失败：\(model.reader.errorText)")
                return
            }
            let resumeOK = frame.pageIndex == saved.pptPage && frame.totalPages == 20 &&
                info.digest == saved.pptPageDigest && frame.pageText.isEmpty
            self.require("deck.ppt.resume", resumeOK,
                         "expected=\(saved.pptPage)/\(saved.pptPageDigest.prefix(12)) got=\(frame.pageIndex)/\(info.digest.prefix(12))") {
                self.captureScreenshot("13-ppt-restored.png") { captured in
                    self.require("screenshot.13-ppt-restored", captured, "13-ppt-restored.png") {
                        model.closeCurrentBook { [weak self] in
                            guard let self else { return }
                            let summary: [String: Int] = [
                                "books": model.books.count,
                                "annotations": model.annotations.count,
                                "pptPage": saved.pptPage,
                                "pptxPage": saved.pptxPage,
                                "pptPages": 20,
                                "pptxPages": 20,
                                "fixedZoomPercent": model.settings.fixedZoomPercent
                            ]
                            self.finishDecks2(summary: summary)
                        }
                    }
                }
            }
        }
    }
}
