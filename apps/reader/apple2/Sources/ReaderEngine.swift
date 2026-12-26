// SPDX-License-Identifier: MIT
import Foundation
import CoreGraphics
import CEXReader
import CReaderProduct

struct ReaderSelectionContext: Equatable {
    let bookID: Int64
    let revision: Int
    let baseOffset: Int
    let text: String
    let part: Int
    let path: String
}

struct ReaderFrame {
    let bookKey: String
    let book: HostBook
    let images: [CGImage]
    let location: String
    let progress: String
    let progressPermille: Int
    let pageText: String
    let pageIndex: Int
    let totalPages: Int?
    let pageRange: Range<Int>
    let part: Int
    let path: String
    let readingOffset: Int
    let canPrev: Bool
    let canNext: Bool
    let fontSize: Int
    let selection: ReaderSelectionContext
    let textNotice: String?
    let isUserMove: Bool
    let usedSyncedPosition: Bool
}

enum OptionalFixedTextPolicy: Equatable {
    case emptyNoNotice
    case emptyWithNotice
    case rethrow
}

private final class EXR2PagerTextSink {
    var data = Data()
    static let limit = 2 * 1024 * 1024
}

private func exr2PagerTextSink(_ context: UnsafeMutableRawPointer?, _ bytes: UnsafePointer<CChar>?,
                               _ size: Int, _ error: UnsafeMutablePointer<exr_error>?) -> exr_status {
    guard let context, let bytes else { return EXR_ARGUMENT }
    let owner = Unmanaged<EXR2PagerTextSink>.fromOpaque(context).takeUnretainedValue()
    guard size <= EXR2PagerTextSink.limit - owner.data.count else { return EXR_LIMIT }
    owner.data.append(UnsafeRawPointer(bytes).assumingMemoryBound(to: UInt8.self), count: size)
    return EXR_OK
}

final class EXR2Pager {
    private let pager: OpaquePointer
    private let document: HostDocument?
    private let publication: HostPublication?
    private let font: HostFont
    private var box: HostCancelBox
    private let background: UInt32?

    init(document: HostDocument, font: HostFont, width: Double, height: Double,
         settings: CoreSettings, systemDark: Bool, box: HostCancelBox) throws {
        self.document = document
        self.publication = nil
        self.font = font
        self.box = box
        let palette = ResolvedTheme.resolve(preset: settings.theme, systemDark: systemDark)
        self.background = settings.originalColors ? nil : palette.background
        let css = EXR2Pager.userCSS(settings: settings, palette: palette)
        let config = EXR2Pager.makeConfig(width: width, height: height, settings: settings, box: box)
        var result: OpaquePointer?
        var error = exr_error()
        try box.check()
        let status: exr_status
        if let css {
            status = css.withCString { pointer in
                var mutableConfig = config
                mutableConfig.user_css = pointer
                return exr_pager_create(document.handle, font.handle, &mutableConfig, &result, &error)
            }
        } else {
            var mutableConfig = config
            status = exr_pager_create(document.handle, font.handle, &mutableConfig, &result, &error)
        }
        try hostCheck(status, error)
        guard let result else { throw HostError.invalidResult("分页器无法创建") }
        if box.isCancelled { exr_pager_free(result); throw HostError.cancelled }
        pager = result
    }

    init(publication: HostPublication, part: Int, font: HostFont, width: Double, height: Double,
         settings: CoreSettings, systemDark: Bool, box: HostCancelBox) throws {
        self.document = nil
        self.publication = publication
        self.font = font
        self.box = box
        let palette = ResolvedTheme.resolve(preset: settings.theme, systemDark: systemDark)
        self.background = settings.originalColors ? nil : palette.background
        let css = EXR2Pager.userCSS(settings: settings, palette: palette)
        let config = EXR2Pager.makeConfig(width: width, height: height, settings: settings, box: box)
        _ = try publication.route(part)
        try publication.bind(box)
        var options = exr_chapter_options_defaults()
        options.workspace_budget = 16 * 1024 * 1024
        options.window_bytes = 16384
        var result: OpaquePointer?
        var error = exr_error()
        let status: exr_status
        if let css {
            status = css.withCString { pointer in
                var mutableConfig = config
                mutableConfig.user_css = pointer
                return exr_publication_pager_create(publication.handle, part, font.handle,
                                                    &mutableConfig, &options, &result, &error)
            }
        } else {
            var mutableConfig = config
            status = exr_publication_pager_create(publication.handle, part, font.handle,
                                                  &mutableConfig, &options, &result, &error)
        }
        try hostCheck(status, error)
        guard let result else { throw HostError.invalidResult("有界章节无法创建") }
        if box.isCancelled { exr_pager_free(result); throw HostError.cancelled }
        do {
            try hostCheck(exr_pager_set_cache(result, 2, 8 * 1024 * 1024, &error), error)
            try hostCheck(exr_pager_set_checkpoints(result, 4, 2 * 1024 * 1024, 16, &error), error)
        } catch {
            exr_pager_free(result)
            throw error
        }
        pager = result
    }

    deinit { exr_pager_free(pager) }

    var extent: Int {
        document?.text.count ?? Int(exr_pager_chapter_statistics(pager).projection_bytes)
    }

    func cancel() { box.cancel() }

    private static func userCSS(settings: CoreSettings, palette: ResolvedTheme) -> String? {
        guard !settings.originalColors else { return nil }
        return "*{color:\(exrCSSColor(palette.foreground)) !important;}"
    }

    private static func makeConfig(width: Double, height: Double, settings: CoreSettings,
                                   box: HostCancelBox) -> exr_layout_config {
        var config = exr_layout_config_defaults()
        config.page.width = Float(max(240, width))
        config.page.height = Float(max(320, height))
        config.page.margin = Float(max(8, settings.marginPoint))
        config.page.font_size = Float(max(12, min(34, settings.fontPoint)))
        config.page.line_height = Float(max(120, min(240, settings.linePercent))) / 100.0
        config.page.paragraph_spacing = Float(max(0, min(24, settings.paragraphPoint)))
        config.document_css = 1
        config.embedded_fonts = 1
        config.direction = settings.direction == 1 ? EXR_DIRECTION_RTL : EXR_DIRECTION_LTR
        config.control = hostControl(box)
        return config
    }

    private func bind(_ cancel: HostCancelBox?) throws {
        let active = cancel ?? HostCancelBox()
        try active.check()
        try publication?.bind(active)
        var control = hostControl(active)
        var error = exr_error()
        try hostCheck(exr_pager_set_control(pager, &control, &error), error)
        box = active
    }

    func pageRange(_ index: Int, cancel: HostCancelBox? = nil) throws -> Range<Int> {
        guard index >= 0 else { throw HostError.invalidInput("页码无效") }
        try bind(cancel)
        var layout: OpaquePointer?
        var error = exr_error()
        let status = exr_pager_get(pager, index, &layout, &error)
        try box.check()
        if status == EXR_ARGUMENT {
            do { try hostCheck(status, error) }
            catch HostError.engine(_, let message) where message == "Page index is outside the document" {
                throw HostError.endOfDocument
            }
        }
        try hostCheck(status, error)
        guard let layout else { throw HostError.invalidResult("页面不存在") }
        var count = 0
        guard let pages = exr_layout_pages(layout, &count), count > 0 else {
            throw HostError.invalidResult("页面布局为空")
        }
        return Int(pages[0].start)..<Int(pages[0].end)
    }

    func existingRange(_ index: Int, cancel: HostCancelBox? = nil) throws -> Range<Int>? {
        do {
            return try pageRange(index, cancel: cancel)
        } catch HostError.endOfDocument {
            return nil
        }
    }

    func render(_ index: Int, cancel: HostCancelBox? = nil) throws -> HostBitmap {
        guard index >= 0 else { throw HostError.invalidInput("页码无效") }
        try bind(cancel)
        var layout: OpaquePointer?
        var error = exr_error()
        try hostCheck(exr_pager_get(pager, index, &layout, &error), error)
        guard let layout else { throw HostError.invalidResult("页面不存在") }
        var bitmap = exr_bitmap()
        defer { exr_bitmap_free(&bitmap) }
        var control = hostControl(box)
        if let background {
            try hostCheck(exr_render_page_background(layout, exr_layout_font(layout), 0, 4,
                                                     background, &control, &bitmap, &error), error)
        } else {
            try hostCheck(exr_render_page_ex(layout, exr_layout_font(layout), 0, 4,
                                             &control, &bitmap, &error), error)
        }
        try box.check()
        guard let pixels = bitmap.pixels, bitmap.width > 0, bitmap.height > 0 else {
            throw HostError.invalidResult("页面渲染失败")
        }
        let stride = Int(bitmap.stride)
        let height = Int(bitmap.height)
        return HostBitmap(width: Int(bitmap.width), height: height, stride: stride,
                          channels: Int(bitmap.channels),
                          pixels: Data(bytes: pixels, count: stride * height))
    }

    func text(_ range: Range<Int>, cancel: HostCancelBox? = nil) throws -> String {
        if let document {
            guard range.lowerBound >= 0, range.upperBound <= document.text.count else {
                throw HostError.invalidInput("文字范围越界")
            }
            return String(decoding: document.text[range], as: UTF8.self)
        }
        try bind(cancel)
        let owner = EXR2PagerTextSink()
        var error = exr_error()
        var control = hostControl(box)
        try hostCheck(exr_pager_read_text(pager, range.lowerBound, range.upperBound,
                                          exr2PagerTextSink,
                                          Unmanaged.passUnretained(owner).toOpaque(),
                                          &control, &error), error)
        try box.check()
        return String(decoding: owner.data, as: UTF8.self)
    }

    func makeAnchor(start: Int, end: Int, cancel: HostCancelBox? = nil) throws -> HostAnchor {
        try bind(cancel)
        if let document {
            return try document.makeAnchor(start: start, end: end, cancel: box)
        }
        var anchor = exr_anchor()
        var error = exr_error()
        var control = hostControl(box)
        try hostCheck(exr_pager_anchor_create(pager, start, end, &control, &anchor, &error), error)
        if box.isCancelled { exr_anchor_free(&anchor); throw HostError.cancelled }
        return HostAnchor(adopting: anchor)
    }

    func resolveInput(_ anchor: exr_anchor, cancel: HostCancelBox? = nil) throws -> HostAnchorMatch {
        try bind(cancel)
        if let document { return try document.resolveInput(anchor, cancel: cancel ?? box) }
        var value = anchor
        var match = exr_anchor_match()
        var error = exr_error()
        var control = hostControl(box)
        try hostCheck(exr_pager_anchor_resolve(pager, &value, &control, &match, &error), error)
        try box.check()
        let range: Range<Int>? = match.state == EXR_ANCHOR_FOUND ? Int(match.start)..<Int(match.end) : nil
        return HostAnchorMatch(state: match.state, range: range)
    }

    func resolveLocation(_ location: HostEPUBLocation, cancel: HostCancelBox? = nil) throws -> HostAnchorMatch {
        try bind(cancel)
        return try withExtendedLifetime(location) {
            try resolveInput(location.raw.selector, cancel: cancel ?? box)
        }
    }

    func pageIndex(for offset: Int, cancel: HostCancelBox? = nil) throws -> Int {
        let textCount = extent
        guard offset >= 0, offset <= textCount else { throw HostError.invalidInput("文字位置越界") }
        let active = cancel ?? HostCancelBox()
        try active.check()
        let first = try pageRange(0, cancel: active)
        if first.contains(offset) || (offset == textCount && first.upperBound == offset) { return 0 }
        var low = 0
        var high = 1
        while high < 262144 {
            guard let range = try existingRange(high, cancel: active) else { break }
            if range.upperBound > offset || (offset == textCount && range.upperBound == offset) { break }
            low = high
            high *= 2
        }
        while low < high {
            let middle = (low + high) / 2
            if let range = try existingRange(middle, cancel: active),
               range.upperBound < offset || (range.upperBound == offset && offset != textCount) {
                low = middle + 1
            } else {
                high = middle
            }
        }
        let range = try pageRange(low, cancel: active)
        guard range.contains(offset) || (offset == textCount && range.upperBound == offset) else {
            throw HostError.invalidResult("未找到包含文字位置的页面")
        }
        return low
    }
}

final class ReaderEngine {
    private let runtime: AppRuntime
    private(set) var book: HostBook?
    private(set) var bookKey: String?
    private var document: HostDocument?
    private var pager: EXR2Pager?
    private var fixed: HostFixed?
    private var publication: HostPublication?
    private var part = -1
    private var page = 0
    private var readingOffset = 0
    private var preserveUnresolvedProgress = false
    private var restoreNotice: String?
    private var pageRange: Range<Int> = 0..<0
    private var pageText = ""
    private var settings = CoreSettings.defaults
    private var systemDark = false
    private var viewport = CGSize(width: 720, height: 1040)
    private var revisionCounter = 0
    private var searchSourceKeyValue = ""
    private(set) var selectionContext: ReaderSelectionContext?

    init(runtime: AppRuntime) {
        self.runtime = runtime
    }

    static func optionalFixedTextPolicy(for statusCode: Int) -> OptionalFixedTextPolicy {
        switch statusCode {
        case Int(EXR_NO_TEXT_LAYER.rawValue):
            return .emptyNoNotice
        case Int(EXR_FORMAT.rawValue),
             Int(EXR_UNSUPPORTED.rawValue),
             Int(EXR_ENCODING.rawValue),
             Int(EXR_LIMIT.rawValue),
             Int(EXR_FONT.rawValue):
            return .emptyWithNotice
        default:
            return .rethrow
        }
    }

    // Raster rendering has already succeeded before this is called. Only narrow
    // text-layer failures downgrade to text-unavailable; cancellation, memory,
    // I/O, argument and other errors propagate strictly.
    static func loadOptionalFixedText(_ fixed: HostFixed, page: Int,
                                      cancel: HostCancelBox) throws -> (text: String, notice: String?) {
        try cancel.check()
        do {
            return (try fixed.text(page: page, cancel: cancel).text, nil)
        } catch let error as HostError where error.isCancelled {
            throw error
        } catch HostError.engine(let code, let message) {
            switch optionalFixedTextPolicy(for: code) {
            case .emptyNoNotice:
                return ("", nil)
            case .emptyWithNotice:
                let detail = message.isEmpty ? "当前页无法提取文字" : message
                return ("", "当前页文字不可用（仅显示画面）：\(detail)")
            case .rethrow:
                throw HostError.engine(code: code, message: message)
            }
        }
    }

    private(set) var fixedOpenNanoseconds: UInt64 = 0
    var largeCacheHit: Bool {
        guard let owner = fixed?.largeOwner else { return false }
        return exr2_large_cache_hit(owner) != 0
    }

    var hasLargeSource: Bool { fixed?.largeOwner != nil }
    var largePDFBytesRead: UInt64 {
        guard let owner = fixed?.largeOwner else { return 0 }
        return exr2_large_pdf_bytes_read(owner)
    }

    var currentBookID: Int64? { book?.id }
    var searchSourceKey: String { searchSourceKeyValue }
    private var currentPath: String {
        publication?.parts.first(where: { $0.index == part })?.path ?? ""
    }

    private func closeHandles() {
        pager = nil
        document = nil
        fixed = nil
        publication = nil
        part = -1
        preserveUnresolvedProgress = false
        restoreNotice = nil
        pageRange = 0..<0
        pageText = ""
        selectionContext = nil
    }

    func close() {
        closeHandles()
        book = nil
        bookKey = nil
    }

    func open(bookID: Int64, key: String, viewport: CGSize, settings: CoreSettings,
              systemDark: Bool, coreBook: CoreBook? = nil, localReadingTimestamp: Int64 = 0,
              cancel: HostCancelBox) throws -> ReaderFrame {
        try cancel.check()
        guard let target = try runtime.library.books().first(where: { $0.id == bookID }) else {
            throw HostError.invalidInput("书籍不存在")
        }
        // PPT/PPTX decks live in clients2 + SDK library, not the legacy 9-format catalog.
        let sourceKey: String
        if target.isSlideDeck {
            sourceKey = ""
        } else {
            sourceKey = try runtime.catalog.searchSourceKey(sdkID: bookID)
        }
        closeHandles()
        self.book = target
        self.bookKey = key
        self.viewport = viewport.width > 80 && viewport.height > 80 ? viewport : CGSize(width: 720, height: 1040)
        self.settings = settings
        self.systemDark = systemDark
        self.searchSourceKeyValue = sourceKey
        self.page = 0
        self.readingOffset = 0
        self.pageRange = 0..<0
        self.pageText = ""
        self.revisionCounter += 1
        var usedSyncedPosition = false
        if target.isFixed {
            let started = DispatchTime.now().uptimeNanoseconds
            let handle = try runtime.library.fixed(bookID: target.id, font: runtime.font, cancel: cancel)
            fixedOpenNanoseconds = DispatchTime.now().uptimeNanoseconds - started
            if target.isSlideDeck && handle.pageCount <= 0 {
                throw HostError.invalidResult("演示文稿没有可渲染的幻灯片")
            }
            self.fixed = handle
            // Large books use the persisted clients2 page even when the local
            // timestamp equals the latest reading revision.
            let localPage = handle.largeOwner == nil ? target.position : (coreBook?.page ?? 0)
            var requestedPage = max(0, localPage)
            if let synced = coreBook,
               synced.totalPages > 0,
               synced.readingTimestamp > localReadingTimestamp {
                requestedPage = max(0, synced.page)
                usedSyncedPosition = true
            }
            self.page = min(max(0, requestedPage), max(0, handle.pageCount - 1))
        } else if try runtime.library.isBoundedEPUB(book: target) {
            let source = try HostPublication(library: runtime.library, bookID: target.id, cancel: cancel)
            self.publication = source
            guard let first = source.parts.first(where: { $0.reading }) else {
                throw HostError.invalidResult("EPUB 没有阅读章节")
            }
            let saved = try runtime.library.epubProgress(bookID: target.id)
            let synced = coreBook
            let preferSyncedFlow = synced != nil &&
                synced!.isFlowBook &&
                synced!.flowPartIndex >= 0 &&
                synced!.readingTimestamp > 0 &&
                synced!.readingTimestamp > localReadingTimestamp
            if preferSyncedFlow, let synced {
                let targetPart = synced.flowPartIndex
                if source.parts.indices.contains(targetPart) && source.parts[targetPart].reading {
                    do {
                        self.part = targetPart
                        _ = try source.route(self.part)
                        self.readingOffset = 0
                        self.page = 0
                        try rebuildPager(width: Double(self.viewport.width), height: Double(self.viewport.height),
                                         cancel: cancel)
                        if let active = self.pager {
                            let targetOffset = Int(max(0, min(Int64(active.extent), synced.flowByteOffset)))
                            self.readingOffset = targetOffset
                            self.page = try active.pageIndex(for: targetOffset, cancel: cancel)
                            usedSyncedPosition = true
                        }
                    } catch {
                        // Fall back cleanly to local SDK progress if synced chapter/offset fails.
                        self.restoreNotice = "同步的章节位置不可用，已使用本机记录打开"
                        usedSyncedPosition = false
                    }
                } else {
                    self.restoreNotice = "同步的章节索引越界，已使用本机记录打开"
                }
            }
            if !usedSyncedPosition {
                if let saved {
                    self.part = saved.part
                    _ = try source.route(part, path: saved.path)
                } else {
                    self.part = first.index
                }
                self.readingOffset = 0
                self.page = 0
                try rebuildPager(width: Double(self.viewport.width), height: Double(self.viewport.height),
                                 cancel: cancel)
                if let saved, let pager = self.pager {
                    let match = try pager.resolveLocation(saved, cancel: cancel)
                    if let range = match.range {
                        self.readingOffset = range.lowerBound
                        self.page = try pager.pageIndex(for: self.readingOffset, cancel: cancel)
                    } else {
                        self.preserveUnresolvedProgress = true
                    }
                }
            }
        } else {
            let loaded = try runtime.library.document(bookID: target.id, cancel: cancel)
            self.document = loaded
            self.page = 0
            self.readingOffset = target.position
            let saved = try runtime.library.progress(bookID: target.id)
            if saved.state == EXR_ANCHOR_FOUND || saved.state == EXR_ANCHOR_LEGACY {
                self.readingOffset = saved.anchor.start
            }
            if let synced = coreBook,
               synced.isFlowBook,
               synced.flowPartIndex == 0,
               synced.readingTimestamp > 0,
               synced.readingTimestamp > localReadingTimestamp,
               synced.flowByteOffset >= 0,
               synced.flowByteOffset <= Int64(loaded.text.count) {
                self.readingOffset = Int(synced.flowByteOffset)
                usedSyncedPosition = true
            }
            try rebuildPager(width: Double(self.viewport.width), height: Double(self.viewport.height),
                             cancel: cancel)
        }
        // Opening a synced position is not a user page turn: keep the exact
        // restored flow offset (including mid-page bounded EPUB offsets) while
        // still persisting the restored position when history is enabled.
        return try renderCurrent(cancel: cancel,
                                 persistProgress: settings.saveHistory && usedSyncedPosition,
                                 userMove: false, usedSyncedPosition: usedSyncedPosition)
    }

    private func rebuildPager(width: Double, height: Double, cancel: HostCancelBox) throws {
        guard document != nil || publication != nil else { return }
        try cancel.check()
        guard width.isFinite, height.isFinite else { throw HostError.invalidInput("页面尺寸无效") }
        let offset = max(0, readingOffset)
        viewport = CGSize(width: width, height: height)
        let nextPager: EXR2Pager
        if let publication {
            nextPager = try EXR2Pager(publication: publication, part: part, font: runtime.font,
                                      width: width, height: height, settings: settings,
                                      systemDark: systemDark, box: cancel)
        } else if let document {
            nextPager = try EXR2Pager(document: document, font: runtime.font, width: width,
                                      height: height, settings: settings, systemDark: systemDark,
                                      box: cancel)
        } else {
            throw HostError.invalidResult("阅读器不可用")
        }
        pager = nextPager
        page = try nextPager.pageIndex(for: min(offset, nextPager.extent), cancel: cancel)
        _ = try nextPager.pageRange(page, cancel: cancel)
    }

    private func fixedTargetPage(forward: Bool) -> Int? {
        guard let fixed, let book else { return nil }
        let count = fixed.pageCount
        guard count > 0 else { return nil }
        if fixed.largeOwner == nil && book.format == Int32(EXR_CBZ.rawValue) && settings.comicLayout == 1 {
            let wide = fixed.geometries.map { geometry -> NSNumber in
                NSNumber(value: EXR2CoreBridge.isWideComicPage(width: geometry.width, height: geometry.height))
            }
            let spreads = EXR2CoreBridge.comicSpreads(pageCount: count,
                                                      coverAlone: settings.comicCoverAlone,
                                                      wide: wide).map { row in row.map { $0.intValue } }
            guard let index = spreads.firstIndex(where: { $0.contains(page) }) else { return nil }
            let target = index + (forward ? 1 : -1)
            guard spreads.indices.contains(target), let first = spreads[target].first else { return nil }
            return first
        }
        let target = page + (forward ? 1 : -1)
        return target >= 0 && target < count ? target : nil
    }

    private func renderCurrent(cancel: HostCancelBox, persistProgress: Bool, userMove: Bool,
                               usedSyncedPosition: Bool = false) throws -> ReaderFrame {
        try cancel.check()
        guard let book else { throw HostError.invalidInput("没有打开的书") }
        if let fixed {
            var displayPages = [page]
            if fixed.largeOwner == nil && book.format == Int32(EXR_CBZ.rawValue) && settings.comicLayout == 1 {
                let wide = fixed.geometries.map { geometry -> NSNumber in
                    NSNumber(value: EXR2CoreBridge.isWideComicPage(width: geometry.width, height: geometry.height))
                }
                let spreads = EXR2CoreBridge.comicSpreads(pageCount: fixed.pageCount,
                                                          coverAlone: settings.comicCoverAlone,
                                                          wide: wide).map { row in row.map { $0.intValue } }
                if let spread = spreads.first(where: { $0.contains(page) }) {
                    let ordered = EXR2CoreBridge.visualSpreadOrder(
                        pages: spread.map { NSNumber(value: $0) }, rtl: settings.comicRtl
                    ).map { $0.intValue }
                    if !ordered.isEmpty { displayPages = ordered }
                }
            }
            var images: [CGImage] = []
            for pageIndex in displayPages {
                let bitmap = try fixed.render(page: pageIndex, maximumDimension: 2600, cancel: cancel)
                guard var image = makeCGImage(bitmap) else {
                    throw HostError.invalidResult("固定页面图像无法创建")
                }
                if book.format == Int32(EXR_CBZ.rawValue) {
                    let box = EXR2CoreBridge.comicCrop(rgba: bitmap.pixels, width: bitmap.width,
                                                       height: bitmap.height,
                                                       safetyPermille: settings.comicSafetyPermille,
                                                       autoCrop: settings.comicAutoCrop,
                                                       showOriginal: settings.comicShowOriginal)
                    if !box.isNull && box.width > 0 && box.height > 0 {
                        let pixelRect = CGRect(x: box.origin.x * CGFloat(image.width),
                                               y: box.origin.y * CGFloat(image.height),
                                               width: box.width * CGFloat(image.width),
                                               height: box.height * CGFloat(image.height)).integral
                        if let cropped = image.cropping(to: pixelRect) { image = cropped }
                    }
                }
                images.append(image)
            }
            let text: String
            let textNotice: String?
            if book.isSlideDeck {
                // The public SDK provides no text provider for PPT/PPTX; never
                // invent fake selectable text for slide decks.
                text = ""
                textNotice = nil
            } else {
                let loaded = try Self.loadOptionalFixedText(fixed, page: page, cancel: cancel)
                text = loaded.text
                textNotice = loaded.notice
            }
            if persistProgress && settings.saveHistory {
                try cancel.commit {
                    if fixed.largeOwner == nil { try runtime.library.updatePosition(book: book, position: page) }
                    self.pageText = text
                    self.pageRange = 0..<0
                }
            } else {
                try cancel.check()
                pageText = text
                pageRange = 0..<0
            }
            let total = max(1, fixed.pageCount)
            let percent = Int((Double(page + 1) / Double(total) * 100.0).rounded())
            let permille = min(1000, max(0, Int((Double(page + 1) / Double(total) * 1000.0).rounded())))
            revisionCounter += 1
            let context = ReaderSelectionContext(bookID: book.id, revision: revisionCounter,
                                                 baseOffset: 0, text: pageText, part: -1, path: "")
            selectionContext = context
            return ReaderFrame(bookKey: bookKey ?? "", book: book, images: images,
                               location: "第 \(page + 1) / \(total) 页",
                               progress: "\(percent)% · 固定版式", progressPermille: permille,
                               pageText: pageText, pageIndex: page, totalPages: total,
                               pageRange: 0..<0, part: -1, path: "", readingOffset: 0,
                               canPrev: fixedTargetPage(forward: false) != nil,
                               canNext: fixedTargetPage(forward: true) != nil,
                               fontSize: settings.fontPoint, selection: context,
                               textNotice: textNotice,
                               isUserMove: userMove,
                               usedSyncedPosition: usedSyncedPosition)
        }
        guard let pager else { throw HostError.invalidInput("分页尚未就绪") }
        let range = try pager.pageRange(page, cancel: cancel)
        let nextOffset = userMove ? range.lowerBound : max(0, min(pager.extent, readingOffset))
        let bitmap = try pager.render(page, cancel: cancel)
        guard let image = makeCGImage(bitmap) else {
            throw HostError.invalidResult("页面图像无法创建")
        }
        let text = try pager.text(range, cancel: cancel)
        let totalBytes = max(1, pager.extent)
        let percent = min(100, Int((Double(range.upperBound) / Double(totalBytes) * 100.0).rounded()))
        let permille = min(1000, max(0, Int((Double(range.upperBound) / Double(totalBytes) * 1000.0).rounded())))
        if persistProgress && settings.saveHistory {
            let anchor = try pager.makeAnchor(start: nextOffset, end: nextOffset, cancel: cancel)
            try cancel.commit {
                if self.publication != nil {
                    if userMove { self.preserveUnresolvedProgress = false }
                    if !self.preserveUnresolvedProgress {
                        try self.runtime.library.setEPUBProgress(bookID: book.id, part: self.part,
                                                                 path: self.currentPath, anchor: anchor)
                    }
                } else {
                    try self.runtime.library.setProgress(bookID: book.id, anchor: anchor)
                }
                self.readingOffset = nextOffset
                self.pageRange = range
                self.pageText = text
            }
        } else {
            try cancel.check()
            if publication != nil && userMove { preserveUnresolvedProgress = false }
            readingOffset = nextOffset
            pageRange = range
            pageText = text
        }
        let hasNextPage = (try? pager.existingRange(page + 1, cancel: cancel)) != nil
        let hasPrevPage = page > 0
        let hasNextPart = publication?.parts.contains(where: { $0.reading && $0.index > part }) ?? false
        let hasPrevPart = publication?.parts.contains(where: { $0.reading && $0.index < part }) ?? false
        revisionCounter += 1
        let context = ReaderSelectionContext(bookID: book.id, revision: revisionCounter,
                                             baseOffset: range.lowerBound, text: pageText,
                                             part: part, path: currentPath)
        selectionContext = context
        let activeNotice = restoreNotice
        restoreNotice = nil
        return ReaderFrame(bookKey: bookKey ?? "", book: book, images: [image],
                           location: publication == nil ? "第 \(page + 1) 页" : "第 \(part + 1) 章 · 第 \(page + 1) 页",
                           progress: publication == nil ? "\(percent)%" :
                             (preserveUnresolvedProgress ? "保存位置未精确匹配；从章首浏览" : "本章 \(percent)% · 有界 EPUB"),
                           progressPermille: permille, pageText: pageText, pageIndex: page,
                           totalPages: nil, pageRange: range, part: part, path: currentPath,
                           readingOffset: readingOffset,
                           canPrev: hasPrevPage || hasPrevPart,
                           canNext: hasNextPage || hasNextPart,
                           fontSize: settings.fontPoint, selection: context,
                           textNotice: activeNotice,
                           isUserMove: userMove,
                           usedSyncedPosition: usedSyncedPosition)
    }

    func turn(_ delta: Int, cancel: HostCancelBox) throws -> ReaderFrame {
        guard delta == -1 || delta == 1 else { throw HostError.invalidInput("翻页方向无效") }
        guard let book else { throw HostError.invalidInput("没有打开的书") }
        if fixed != nil {
            guard let target = fixedTargetPage(forward: delta > 0), target != page else {
                return try renderCurrent(cancel: cancel, persistProgress: false, userMove: false)
            }
            page = target
            return try renderCurrent(cancel: cancel, persistProgress: true, userMove: true)
        }
        guard let pager else { throw HostError.invalidInput("分页尚未就绪") }
        let next = page + delta
        if next >= 0, try pager.existingRange(next, cancel: cancel) != nil {
            page = next
        } else if let publication,
                  let route = (delta > 0
                    ? publication.parts.first(where: { $0.reading && $0.index > part })
                    : publication.parts.last(where: { $0.reading && $0.index < part })) {
            part = route.index
            readingOffset = 0
            try rebuildPager(width: Double(viewport.width), height: Double(viewport.height), cancel: cancel)
            if delta < 0, let rebuilt = self.pager {
                page = try rebuilt.pageIndex(for: rebuilt.extent, cancel: cancel)
            } else {
                page = 0
            }
        } else {
            return try renderCurrent(cancel: cancel, persistProgress: false, userMove: false)
        }
        return try renderCurrent(cancel: cancel, persistProgress: true, userMove: true)
    }

    func resize(width: Double, height: Double, settings: CoreSettings, systemDark: Bool,
                cancel: HostCancelBox) throws -> ReaderFrame {
        guard width.isFinite, height.isFinite, width > 80, height > 80 else {
            throw HostError.invalidInput("页面尺寸无效")
        }
        self.viewport = CGSize(width: width, height: height)
        self.settings = settings
        self.systemDark = systemDark
        if fixed == nil {
            try rebuildPager(width: width, height: height, cancel: cancel)
        }
        return try renderCurrent(cancel: cancel, persistProgress: false, userMove: false)
    }

    func applySettings(_ settings: CoreSettings, systemDark: Bool, cancel: HostCancelBox) throws -> ReaderFrame {
        self.settings = settings
        self.systemDark = systemDark
        if fixed == nil {
            try rebuildPager(width: Double(viewport.width), height: Double(viewport.height), cancel: cancel)
        }
        return try renderCurrent(cancel: cancel, persistProgress: false, userMove: false)
    }

    private func makeEPUBNote(bookID: Int64, part: Int, path: String, anchor: HostAnchor,
                              text: String) throws -> Int64 {
        guard !text.utf8.contains(0) else { throw HostError.invalidInput("标注包含空字符") }
        var note = exr_epub_note()
        var noteID: Int64 = 0
        var error = exr_error()
        note.book_id = bookID
        note.location.part = part
        note.location.selector = anchor.raw
        let status = withExtendedLifetime(anchor) {
            path.withCString { route -> exr_status in
                text.withCString { comment -> exr_status in
                    note.location.path = UnsafeMutablePointer(mutating: route)
                    note.text = UnsafeMutablePointer(mutating: comment)
                    return exr_library_epub_note(runtime.library.handle, &note, &noteID, &error)
                }
            }
        }
        try hostCheck(status, error)
        return noteID
    }

    private func firstScalarByteLength(_ text: String) -> Int {
        guard let first = text.unicodeScalars.first else { return 0 }
        let value = first.value
        if value < 0x80 { return 1 }
        if value < 0x800 { return 2 }
        if value < 0x10000 { return 3 }
        return 4
    }

    func addBookmarkNote(cancel: HostCancelBox) throws -> Int64 {
        try cancel.check()
        guard let book else { throw HostError.invalidInput("没有打开的书") }
        if fixed?.largeOwner != nil { return 0 }
        let bytes = firstScalarByteLength(pageText)
        guard bytes > 0 else { return 0 }
        if fixed != nil {
            return try runtime.library.addFixedNote(bookID: book.id, page: page, start: 0, end: bytes,
                                                    text: "书签", cancel: cancel)
        }
        guard let pager else { throw HostError.invalidInput("分页尚未就绪") }
        let start = max(0, min(pager.extent, pageRange.lowerBound))
        let end = min(pager.extent, start + bytes)
        guard end > start else { return 0 }
        let anchor = try pager.makeAnchor(start: start, end: end, cancel: cancel)
        if publication != nil {
            return try makeEPUBNote(bookID: book.id, part: part, path: currentPath,
                                    anchor: anchor, text: "书签")
        }
        return try runtime.library.addNote(bookID: book.id, start: start, end: end, text: "书签")
    }

    func addSDKNote(start: Int, end: Int, comment: String, context: ReaderSelectionContext,
                    cancel: HostCancelBox) throws -> Int64 {
        try cancel.check()
        guard let book, let current = selectionContext, context == current else {
            throw HostError.invalidInput("选文页面已变化，请重新选择")
        }
        if book.isSlideDeck {
            throw HostError.invalidInput("PPT/PPTX 演示文稿为固定版式渲染，不支持选字")
        }
        guard start >= context.baseOffset, end > start,
              end - context.baseOffset <= context.text.utf8.count else {
            throw HostError.invalidInput("选文范围无效")
        }
        if let owner = fixed?.largeOwner {
            guard exr2AppleCanAnnotate(owner) != 0 else {
                throw HostError.invalidInput("PDF 权限不允许添加标注")
            }
            return 0 // The caller persists this selection in clients2 only.
        }
        if fixed != nil {
            return try runtime.library.addFixedNote(bookID: book.id, page: page, start: start, end: end,
                                                    text: comment, cancel: cancel)
        }
        guard let pager else { throw HostError.invalidInput("分页尚未就绪") }
        let anchor = try pager.makeAnchor(start: start, end: end, cancel: cancel)
        if publication != nil {
            return try makeEPUBNote(bookID: book.id, part: part, path: currentPath,
                                    anchor: anchor, text: comment)
        }
        return try runtime.library.addNote(bookID: book.id, start: start, end: end, text: comment)
    }

    func updateSDKNote(noteID: Int64, text: String, cancel: HostCancelBox) throws {
        try cancel.check()
        guard let book, noteID > 0 else { return }
        if fixed != nil {
            try runtime.library.updateFixedNoteText(bookID: book.id, noteID: noteID, text: text, cancel: cancel)
        } else if publication != nil {
            try runtime.library.updateEPUBNote(bookID: book.id, noteID: noteID, text: text)
        } else {
            try runtime.library.updateNoteText(noteID: noteID, text: text)
        }
    }

    func deleteSDKNote(noteID: Int64, cancel: HostCancelBox) throws {
        try cancel.check()
        guard noteID > 0 else { return }
        if fixed != nil {
            try runtime.library.removeFixedNote(noteID: noteID)
        } else if publication != nil {
            try runtime.library.removeEPUBNote(noteID: noteID)
        } else {
            try runtime.library.removeNote(noteID: noteID)
        }
    }

    func jumpToSDKNote(noteID: Int64, cancel: HostCancelBox) throws -> ReaderFrame {
        try cancel.check()
        guard let book, noteID > 0 else { throw HostError.invalidInput("标注不存在") }
        if let fixed {
            let rows = try runtime.library.fixedNotes(bookID: book.id, fixed: fixed, cancel: cancel)
            guard let row = rows.first(where: { $0.id == noteID }), row.page >= 0,
                  row.page < fixed.pageCount else { throw HostError.invalidInput("该标注无法精确恢复") }
            page = Int(row.page)
            return try renderCurrent(cancel: cancel, persistProgress: true, userMove: true)
        }
        if let publication {
            let rows = try runtime.library.epubNoteRows(bookID: book.id)
            guard let row = rows.first(where: { $0.id == noteID }), let location = row.location else {
                throw HostError.invalidInput("该标注无法精确恢复")
            }
            if location.part != part {
                _ = try publication.route(location.part, path: location.path)
                part = location.part
                readingOffset = 0
                try rebuildPager(width: Double(viewport.width), height: Double(viewport.height), cancel: cancel)
            }
            guard let active = self.pager else { throw HostError.invalidInput("分页尚未就绪") }
            let match = try active.resolveLocation(location, cancel: cancel)
            guard let range = match.range else { throw HostError.invalidInput("该标注无法精确恢复") }
            readingOffset = range.lowerBound
            page = try active.pageIndex(for: readingOffset, cancel: cancel)
            return try renderCurrent(cancel: cancel, persistProgress: true, userMove: true)
        }
        if let document, let pager {
            let rows = try runtime.library.reflowNotes(bookID: book.id, document: document, cancel: cancel)
            guard let row = rows.first(where: { $0.id == noteID }), row.start != Int.max else {
                throw HostError.invalidInput("该标注无法精确恢复")
            }
            readingOffset = row.start
            page = try pager.pageIndex(for: readingOffset, cancel: cancel)
            return try renderCurrent(cancel: cancel, persistProgress: true, userMove: true)
        }
        throw HostError.invalidInput("该标注无法精确恢复")
    }

    private static func clampAnchorContext(_ text: String, keepTail: Bool,
                                           maxScalars: Int = 32,
                                           maxBytes: Int = 128) -> String {
        guard !text.isEmpty, !text.utf8.contains(0) else { return "" }
        let scalars = Array(text.unicodeScalars)
        var selected: [UnicodeScalar] = []
        var bytes = 0
        if keepTail {
            for scalar in scalars.reversed() {
                if selected.count >= maxScalars { break }
                let len = String(scalar).utf8.count
                if bytes + len > maxBytes { break }
                selected.append(scalar)
                bytes += len
            }
            selected.reverse()
        } else {
            for scalar in scalars {
                if selected.count >= maxScalars { break }
                let len = String(scalar).utf8.count
                if bytes + len > maxBytes { break }
                selected.append(scalar)
                bytes += len
            }
        }
        return String(String.UnicodeScalarView(selected))
    }

    private func resolveTextAnchor(exact: String, prefix: String, suffix: String, chapter: String,
                                   byteStart: Int, byteEnd: Int, cancel: HostCancelBox) -> Range<Int>? {
        guard !exact.isEmpty, !exact.utf8.contains(0), exact.utf8.count <= 65536 else { return nil }
        let safePrefix = Self.clampAnchorContext(prefix, keepTail: true)
        let safeSuffix = Self.clampAnchorContext(suffix, keepTail: false)
        let safeChapter = (!chapter.utf8.contains(0) && chapter.utf8.count <= 2046) ? chapter : ""
        let exactByteLen = exact.utf8.count
        let rangeMatchesQuote = byteStart >= 0 && byteEnd >= byteStart && (byteEnd - byteStart) == exactByteLen
        // exr_anchor_validate requires start==end==SIZE_MAX when offset range disagrees with exact quote length.
        let unsetOffset = Int(bitPattern: UInt.max)
        let anchorStart = rangeMatchesQuote ? byteStart : unsetOffset
        let anchorEnd = rangeMatchesQuote ? byteEnd : unsetOffset
        func withOptionalCString<T>(_ value: String,
                                    _ body: (UnsafeMutablePointer<CChar>?) -> T) -> T {
            if value.isEmpty { return body(nil) }
            return value.withCString { pointer in
                body(UnsafeMutablePointer(mutating: pointer))
            }
        }
        func attempt(p: String, s: String, c: String) -> HostAnchorMatch? {
            exact.withCString { exactPtr in
                withOptionalCString(p) { prefixPtr in
                    withOptionalCString(s) { suffixPtr in
                        withOptionalCString(c) { chapterPtr in
                            var raw = exr_anchor()
                            raw.start = anchorStart
                            raw.end = anchorEnd
                            raw.exact = UnsafeMutablePointer(mutating: exactPtr)
                            raw.prefix = prefixPtr
                            raw.suffix = suffixPtr
                            raw.chapter = chapterPtr
                            if let pager {
                                return try? pager.resolveInput(raw, cancel: cancel)
                            }
                            if let document {
                                return try? document.resolveInput(raw, cancel: cancel)
                            }
                            return nil
                        }
                    }
                }
            }
        }
        // Prefer full exact + prefix + suffix + chapter match first.
        if let match = attempt(p: safePrefix, s: safeSuffix, c: safeChapter),
           match.isFound, let range = match.range {
            return range
        }
        // If chapter path differed across platforms, retry exact + prefix + suffix.
        if !safeChapter.isEmpty,
           let match = attempt(p: safePrefix, s: safeSuffix, c: ""),
           match.isFound, let range = match.range {
            return range
        }
        return nil
    }

    func jump(to annotation: CoreAnnotation, cancel: HostCancelBox) throws -> ReaderFrame {
        try cancel.check()
        guard let book, annotation.bookKey == bookKey else {
            throw HostError.invalidInput("标注不属于当前书籍")
        }
        if annotation.sdkNoteId > 0, let frame = try? jumpToSDKNote(noteID: annotation.sdkNoteId, cancel: cancel) {
            return frame
        }
        if let fixed {
            let target = max(0, min(max(0, fixed.pageCount - 1), annotation.page))
            page = target
            return try renderCurrent(cancel: cancel, persistProgress: true, userMove: true)
        }
        if let publication {
            var targetPart = part
            if annotation.partIndex >= 0 && annotation.partIndex < publication.parts.count &&
                publication.parts[annotation.partIndex].reading {
                targetPart = annotation.partIndex
            } else if let ch = annotation.chapter, !ch.isEmpty,
                      let found = publication.parts.first(where: { $0.reading && $0.path == ch }) {
                targetPart = found.index
            }
            if targetPart != part {
                _ = try publication.route(targetPart)
                part = targetPart
                readingOffset = 0
                try rebuildPager(width: Double(viewport.width), height: Double(viewport.height), cancel: cancel)
            }
        }
        guard let pager else { throw HostError.invalidInput("分页尚未就绪") }
        let rawStart = Int(max(0, min(Int64(pager.extent), annotation.effectiveByteStart)))
        let rawEnd = Int(max(Int64(rawStart), min(Int64(pager.extent), annotation.effectiveByteEnd)))
        // Resolve non-redacted highlights/notes via SDK exact + prefix + suffix + chapter before fallback.
        if !annotation.isQuoteRedacted && !annotation.quote.isEmpty &&
            annotation.kind != AnnotationKind.bookmark.rawValue,
           let matched = resolveTextAnchor(exact: annotation.quote,
                                           prefix: annotation.prefix ?? "",
                                           suffix: annotation.suffix ?? "",
                                           chapter: annotation.chapter ?? "",
                                           byteStart: rawStart,
                                           byteEnd: rawEnd,
                                           cancel: cancel) {
            readingOffset = max(0, min(pager.extent, matched.lowerBound))
            page = try pager.pageIndex(for: readingOffset, cancel: cancel)
            return try renderCurrent(cancel: cancel, persistProgress: true, userMove: true)
        }
        let validatedOffset = max(0, min(pager.extent, rawStart))
        readingOffset = validatedOffset
        page = try pager.pageIndex(for: validatedOffset, cancel: cancel)
        return try renderCurrent(cancel: cancel, persistProgress: true, userMove: true)
    }

    func jump(to hit: HostSearchHit, cancel: HostCancelBox) throws -> ReaderFrame {
        try cancel.check()
        guard let book, hit.bookID == book.id else { throw HostError.invalidInput("搜索目标不属于当前书籍") }
        if book.isSlideDeck {
            throw HostError.invalidInput("PPT/PPTX 演示文稿为固定版式渲染，不支持文字搜索")
        }
        if let fixed {
            guard hit.mode == READER_SEARCH_FIXED else { throw HostError.invalidInput("搜索目标模式不匹配") }
            let selectedPage: Int
            if fixed.largeOwner != nil {
                guard hit.sourceKey == searchSourceKeyValue, !hit.pageID.isEmpty,
                      try fixed.sparsePage(hit.unit, cancel: cancel).id.utf8.elementsEqual(hit.pageID.utf8)
                else { throw HostError.invalidInput("搜索页面已变化") }
                selectedPage = hit.unit
            } else {
                let candidates = fixed.pageIDs.enumerated().filter { $0.element.utf8.elementsEqual(hit.pageID.utf8) }
                guard candidates.count == 1, !hit.pageID.isEmpty else {
                    throw HostError.invalidInput("页面目标缺失或不唯一")
                }
                selectedPage = candidates[0].offset
            }
            let text = try fixed.text(page: selectedPage, cancel: cancel)
            let match = try hit.fixed.withInput { try text.resolve($0, pageID: hit.pageID, cancel: cancel) }
            guard match.isFound else { throw HostError.invalidInput("选文未精确匹配") }
            page = selectedPage
            return try renderCurrent(cancel: cancel, persistProgress: true, userMove: true)
        }
        if hit.mode == READER_SEARCH_EPUB, let publication {
            _ = try publication.route(hit.unit, path: hit.path)
            if part != hit.unit {
                part = hit.unit
                readingOffset = 0
                try rebuildPager(width: Double(viewport.width), height: Double(viewport.height), cancel: cancel)
            }
            guard let active = self.pager else { throw HostError.invalidInput("章节分页不可用") }
            let match = try hit.anchor.withInput { try active.resolveInput($0, cancel: cancel) }
            guard match.isFound, let range = match.range else {
                throw HostError.invalidInput("选文未精确匹配")
            }
            readingOffset = range.lowerBound
            page = try active.pageIndex(for: readingOffset, cancel: cancel)
            return try renderCurrent(cancel: cancel, persistProgress: true, userMove: true)
        }
        if hit.mode == READER_SEARCH_REFLOW, let document, let pager {
            let match = try hit.anchor.withInput { try document.resolveInput($0, cancel: cancel) }
            guard match.isFound, let range = match.range else {
                throw HostError.invalidInput("选文未精确匹配")
            }
            readingOffset = range.lowerBound
            page = try pager.pageIndex(for: readingOffset, cancel: cancel)
            return try renderCurrent(cancel: cancel, persistProgress: true, userMove: true)
        }
        throw HostError.invalidInput("搜索模式与书籍不一致")
    }

    func search(query: String, resume: reader_search_cursor?,
                cancel: HostCancelBox) throws -> (HostSearchBatch, String) {
        try cancel.check()
        guard let book else { throw HostError.invalidInput("没有打开的书") }
        if book.isSlideDeck {
            throw HostError.invalidInput("PPT/PPTX 演示文稿为固定版式渲染，不支持文字搜索")
        }
        if let fixed, fixed.largeOwner != nil {
            let batch = try fixed.searchLarge(bookID: book.id, source: searchSourceKeyValue,
                                              query: query, resume: resume, cancel: cancel)
            return (batch, searchSourceKeyValue)
        }
        let batch = try HostSearchWorker.batch(library: runtime.library, font: runtime.font,
                                               bookID: book.id, sourceKey: searchSourceKeyValue,
                                               query: query, resume: resume, cancel: cancel)
        return (batch, searchSourceKeyValue)
    }

    func navigationPage(parent: UInt64, first: UInt64,
                        cancel: HostCancelBox) throws -> HostNavigationPage {
        try cancel.check()
        guard let book else { throw HostError.invalidInput("没有打开的书") }
        if book.isSlideDeck {
            throw HostError.invalidInput("PPT/PPTX 演示文稿为固定版式渲染，不支持目录导航")
        }
        if let fixed, fixed.largeOwner != nil {
            let total = UInt64(fixed.pageCount)
            guard parent == UInt64.max, first <= total else { throw HostError.invalidInput("无效页码") }
            let end = min(total, first + 32)
            let rows = (first..<end).map {
                HostNavigationRow(index: $0, parent: parent, children: 0, label: "第 \($0 + 1) 页", href: "")
            }
            return HostNavigationPage(rows: rows, parent: parent, first: first,
                                      next: end < total ? end : UInt64.max, total: total, pages: true)
        }
        return try HostNavigationWorker.page(library: runtime.library, font: runtime.font,
                                             bookID: book.id, key: searchSourceKeyValue,
                                             parent: parent, first: first, cancel: cancel)
    }

    func navigationResolve(row: UInt64, explicitPart: UInt64, cfi: String,
                           cancel: HostCancelBox) throws -> HostNavigationSelection {
        try cancel.check()
        guard let book else { throw HostError.invalidInput("没有打开的书") }
        if book.isSlideDeck {
            throw HostError.invalidInput("PPT/PPTX 演示文稿为固定版式渲染，不支持目录导航")
        }
        if let fixed, fixed.largeOwner != nil {
            guard row < UInt64(fixed.pageCount), cfi.isEmpty else { throw HostError.invalidInput("无效页码") }
            _ = try fixed.sparsePage(Int(row), cancel: cancel)
            var target = reader_navigation_target()
            target.kind = READER_NAVIGATION_RESULT_PAGE.rawValue
            target.row = row
            target.part = row
            let resolution = HostNavigationResolution(status: READER_NAVIGATION_OK,
                                                       target: HostNavigationTarget(target), candidates: [])
            return HostNavigationSelection(bookID: book.id, sourceKey: searchSourceKeyValue,
                                           row: row, cfi: "", resolution: resolution)
        }
        return try HostNavigationWorker.resolve(library: runtime.library, font: runtime.font,
                                                bookID: book.id, key: searchSourceKeyValue,
                                                row: row, explicitPart: explicitPart, cfi: cfi,
                                                cancel: cancel)
    }

    private func nodeStartOffset(documentHandle: OpaquePointer, node: UInt64) -> Int? {
        guard node != UInt64.max else { return nil }
        var count = 0
        guard let nodes = exr_document_nodes(documentHandle, &count), node < UInt64(count) else {
            return nil
        }
        return nodes[Int(node)].start
    }

    private func chapterRootOffset(documentHandle: OpaquePointer, chapter: Int) -> Int? {
        guard chapter >= 0 else { return nil }
        var chapterCount = 0
        guard let chapters = exr_document_chapters(documentHandle, &chapterCount), chapter < chapterCount else {
            return nil
        }
        var nodeCount = 0
        guard let nodes = exr_document_nodes(documentHandle, &nodeCount),
              chapters[chapter].root >= 0, chapters[chapter].root < nodeCount else { return nil }
        return nodes[chapters[chapter].root].start
    }

    private func cfiOffset(publication: HostPublication, cfi: String, cancel: HostCancelBox) throws -> Int? {
        guard !cfi.isEmpty else { return nil }
        var resolvedPart = -1
        var documentHandle: OpaquePointer?
        var point = exr_cfi_point()
        var error = exr_error()
        var control = hostControl(cancel)
        let status = cfi.withCString {
            exr_publication_cfi_resolve(publication.handle, $0, &control, &resolvedPart, &documentHandle,
                                        &point, &error)
        }
        try hostCheck(status, error)
        guard let handle = documentHandle else { return nil }
        defer { exr_document_free(handle) }
        return nodeStartOffset(documentHandle: handle, node: UInt64(max(0, point.node)))
    }

    func jump(to selection: HostNavigationSelection, cancel: HostCancelBox) throws -> ReaderFrame? {
        try cancel.check()
        guard let book, selection.bookID == book.id else { throw HostError.invalidInput("目录目标不属于当前书籍") }
        if book.isSlideDeck {
            throw HostError.invalidInput("PPT/PPTX 演示文稿为固定版式渲染，不支持目录导航")
        }
        let status = selection.resolution.status
        guard status == READER_NAVIGATION_OK || status == READER_NAVIGATION_PART_ONLY else { return nil }
        let target = selection.resolution.target
        if let fixed {
            let destination = Int(target.part)
            page = max(0, min(max(0, fixed.pageCount - 1), destination))
            return try renderCurrent(cancel: cancel, persistProgress: true, userMove: true)
        }
        if let publication {
            guard target.part < UInt64(publication.parts.count) else {
                throw HostError.invalidInput("目录章节无效")
            }
            let targetPart = Int(target.part)
            if !target.path.isEmpty { _ = try publication.route(targetPart, path: target.path) }
            part = targetPart
            readingOffset = 0
            try rebuildPager(width: Double(viewport.width), height: Double(viewport.height), cancel: cancel)
            guard let active = self.pager else { throw HostError.invalidInput("目录分页不可用") }
            var offset = 0
            if target.kind == READER_NAVIGATION_RESULT_CFI.rawValue, !target.cfi.isEmpty {
                offset = try cfiOffset(publication: publication, cfi: target.cfi, cancel: cancel) ?? 0
            } else if target.kind == READER_NAVIGATION_RESULT_SPINE.rawValue {
                var handle: OpaquePointer?
                var error = exr_error()
                try hostCheck(exr_publication_load(publication.handle, targetPart, &handle, &error), error)
                guard let loadedHandle = handle else { throw HostError.invalidResult("目录章节无法加载") }
                defer { exr_document_free(loadedHandle) }
                if let nodeOffset = nodeStartOffset(documentHandle: loadedHandle, node: target.node) {
                    offset = nodeOffset
                } else if let rootOffset = chapterRootOffset(documentHandle: loadedHandle, chapter: 0) {
                    offset = rootOffset
                }
            }
            readingOffset = max(0, min(active.extent, offset))
            page = try active.pageIndex(for: readingOffset, cancel: cancel)
            return try renderCurrent(cancel: cancel, persistProgress: true, userMove: true)
        }
        if let document, let pager {
            var offset = 0
            let requestedChapter = target.part <= UInt64(Int.max) ? Int(target.part) : 0
            if let nodeOffset = nodeStartOffset(documentHandle: document.handle, node: target.node) {
                offset = nodeOffset
            } else if let rootOffset = chapterRootOffset(documentHandle: document.handle, chapter: requestedChapter) {
                offset = rootOffset
            } else if let rootOffset = chapterRootOffset(documentHandle: document.handle, chapter: 0) {
                offset = rootOffset
            }
            readingOffset = max(0, min(pager.extent, offset))
            page = try pager.pageIndex(for: readingOffset, cancel: cancel)
            return try renderCurrent(cancel: cancel, persistProgress: true, userMove: true)
        }
        _ = pager
        throw HostError.invalidInput("目录目标不可用")
    }

    func persistCurrent() throws {
        guard let book else { return }
        guard settings.saveHistory else { return }
        if let fixed {
            if fixed.largeOwner == nil { try runtime.library.updatePosition(book: book, position: page) }
        } else if publication != nil, let pager {
            if !preserveUnresolvedProgress {
                let anchor = try pager.makeAnchor(start: readingOffset, end: readingOffset)
                try runtime.library.setEPUBProgress(bookID: book.id, part: part, path: currentPath, anchor: anchor)
            }
        } else if let document {
            let anchor = try document.makeAnchor(start: readingOffset, end: readingOffset)
            try runtime.library.setProgress(bookID: book.id, anchor: anchor)
        }
    }
}
