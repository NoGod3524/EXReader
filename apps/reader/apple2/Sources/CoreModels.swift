// SPDX-License-Identifier: MIT
import Foundation
import SwiftUI
import UniformTypeIdentifiers

struct CoreSettings: Codable, Equatable {
    var fontPoint: Int
    var linePercent: Int
    var paragraphPoint: Int
    var marginPoint: Int
    var theme: Int
    var originalColors: Bool
    var direction: Int
    var fixedZoomPercent: Int
    var comicLayout: Int
    var comicRtl: Bool
    var comicCoverAlone: Bool
    var comicAutoCrop: Bool
    var comicShowOriginal: Bool
    var comicSafetyPermille: Int
    var dailyGoalMinutes: Int
    var saveHistory: Bool

    static let defaults = CoreSettings(
        fontPoint: 24, linePercent: 160, paragraphPoint: 12, marginPoint: 48,
        theme: 0, originalColors: false, direction: 0, fixedZoomPercent: 100,
        comicLayout: 0, comicRtl: false, comicCoverAlone: true, comicAutoCrop: false,
        comicShowOriginal: false, comicSafetyPermille: 15, dailyGoalMinutes: 30,
        saveHistory: true)

    func bridgeSettings() -> EXR2Settings {
        let value = EXR2Settings()
        value.fontPoint = fontPoint
        value.linePercent = linePercent
        value.paragraphPoint = paragraphPoint
        value.marginPoint = marginPoint
        value.theme = theme
        value.originalColors = originalColors
        value.direction = direction
        value.fixedZoomPercent = fixedZoomPercent
        value.comicLayout = comicLayout
        value.comicRtl = comicRtl
        value.comicCoverAlone = comicCoverAlone
        value.comicAutoCrop = comicAutoCrop
        value.comicShowOriginal = comicShowOriginal
        value.comicSafetyPermille = comicSafetyPermille
        value.dailyGoalMinutes = dailyGoalMinutes
        value.saveHistory = saveHistory
        return value
    }
}

struct CoreBook: Codable, Identifiable, Equatable {
    let key: String
    let sha256: String
    let title: String
    let author: String
    let series: String?
    let seriesIndex: Int?
    let tags: [String]?
    let format: String
    let bytes: Int64
    let sdkId: Int64
    let favorite: Bool
    let metaEdited: Bool?
    let metaUpdatedAt: Int64?
    let addedAt: Int64
    let lastOpenedAt: Int64
    let page: Int
    let totalPages: Int
    let progressPermille: Int
    let finished: Bool
    let isFlow: Bool?
    let flowPart: Int?
    let flowOffset: Int64?
    let rotation: Int?
    let fractionMicros: Int64?
    let ratioMicros: Int64?
    let panMicros: Int64?
    let zoomMode: Int?
    let readingUpdatedAt: Int64?
    var id: String { key }
    var displayTitle: String { title.isEmpty ? "未命名书籍" : title }
    var authorText: String { author.isEmpty ? "未知作者" : author }
    var seriesText: String { series ?? "" }
    var seriesOrder: Int { seriesIndex ?? 0 }
    var tagList: [String] { tags ?? [] }
    var isFlowBook: Bool { isFlow ?? false }
    var flowPartIndex: Int { flowPart ?? -1 }
    var flowByteOffset: Int64 { flowOffset ?? 0 }
    var readingTimestamp: Int64 { readingUpdatedAt ?? 0 }
    var progressFraction: Double { Double(max(0, min(1000, progressPermille))) / 1000.0 }
    var progressPercent: Int { Int((progressFraction * 100).rounded()) }
}

enum AnnotationKind: Int, Hashable {
    case highlight = 0
    case note = 1
    case bookmark = 2
    case pageNote = 3

    var title: String {
        switch self {
        case .highlight: return "高亮"
        case .note: return "笔记"
        case .bookmark: return "书签"
        case .pageNote: return "页面笔记"
        }
    }
}

struct CoreTextSpan: Codable, Equatable {
    let page: Int?
    let part: Int?
    let byteStart: Int64?
    let byteEnd: Int64?
    let charStart: Int64?
    let charEnd: Int64?
    // clients2 stores rect coordinates as integer micro-units: [[l, t, r, b], ...].
    let rects: [[Int64]]?
}

struct CoreAnnotation: Codable, Identifiable, Equatable {
    let id: String
    let bookKey: String
    let kind: Int
    let color: Int
    let page: Int
    let endPage: Int?
    let start: Int64
    let end: Int64
    let isFlow: Bool?
    let quoteRedacted: Bool?
    let part: Int?
    let byteStart: Int64?
    let byteEnd: Int64?
    let charStart: Int64?
    let charEnd: Int64?
    let pageLabel: String?
    let chapter: String?
    let prefix: String?
    let suffix: String?
    let spans: [CoreTextSpan]?
    let quote: String
    let note: String
    let sdkNoteId: Int64
    let createdAt: Int64
    let updatedAt: Int64

    var kindValue: AnnotationKind { AnnotationKind(rawValue: kind) ?? .highlight }
    var kindTitle: String { kindValue.title }
    var isQuoteRedacted: Bool { quoteRedacted ?? false }
    var isFlowAnnotation: Bool { isFlow ?? false }
    var partIndex: Int { part ?? -1 }
    var effectiveByteStart: Int64 {
        if let bs = byteStart, bs > 0 { return bs }
        return max(0, start)
    }
    var effectiveByteEnd: Int64 {
        if let be = byteEnd, be > 0 { return max(effectiveByteStart, be) }
        return max(effectiveByteStart, end)
    }
    var displayText: String {
        if !note.isEmpty { return note }
        if !isQuoteRedacted && !quote.isEmpty { return quote }
        if isQuoteRedacted { return "（已脱敏摘录）" }
        return pageLabelText
    }
    var pageLabelText: String {
        if let label = pageLabel, !label.isEmpty { return label }
        if isFlowAnnotation && partIndex >= 0 {
            return "第 \(partIndex + 1) 章"
        }
        return "第 \(page + 1) 页"
    }
}

struct CoreAnnotationColor {
    static let names = ["琥珀黄", "青柠绿", "天空蓝", "珊瑚粉", "薰衣草"]
    static let hexes: [UInt32] = [0xF2C14EFF, 0x9BCB6BFF, 0x6CA9E0FF, 0xEF8A7AFF, 0xA992E0FF]

    static func name(_ index: Int) -> String {
        names[max(0, min(names.count - 1, index))]
    }

    static func color(_ index: Int, opacity: Double = 1) -> Color {
        exrColor(hexes[max(0, min(hexes.count - 1, index))], opacity: opacity)
    }
}

struct CoreSnapshot: Codable {
    let version: Int
    let settings: CoreSettings
    let books: [CoreBook]
    let annotations: [CoreAnnotation]
    let corrupt: Bool
    let notice: String
}

struct CoreFormat: Codable, Identifiable, Equatable {
    let id: String
    let label: String
    let sdkCode: Int
    let fixed: Bool
    let searchable: Bool
    let pageTheme: Bool
    let maxBytes: Int64
    let extensions: [String]
}

struct CoreStatsSummary: Codable, Equatable {
    let totalSeconds: Int
    let todaySeconds: Int
    let weekSeconds: Int
    let monthSeconds: Int
    let totalPageTurns: Int
    let todayPageTurns: Int
    let activeDays: Int
    let currentStreak: Int
    let longestStreak: Int
    let goalDays: Int
    let goalStreak: Int
    let totalBooks: Int
}

struct CoreStatsDay: Codable, Identifiable, Equatable {
    let date: String
    let seconds: Int
    let pageTurns: Int
    let level: Int
    var id: String { date }
}

struct CoreBookStats: Codable, Identifiable, Equatable {
    let key: String
    let title: String
    let format: String
    let seconds: Int
    let pageTurns: Int
    let totalPages: Int
    let lastPage: Int
    let progressPermille: Int
    let lastDate: String
    var id: String { key }
}

struct CoreStatsReport: Codable, Equatable {
    let schema: String
    let app: String
    let generatedAt: Int64
    let today: String
    let dailyGoalMinutes: Int
    let summary: CoreStatsSummary
    let days: [CoreStatsDay]
    let books: [CoreBookStats]
    let privacyNote: String
}

enum ReaderTheme: Int, CaseIterable, Identifiable {
    case paper = 0
    case day = 1
    case sepia = 2
    case night = 3
    case system = 4

    var id: Int { rawValue }
    var title: String {
        switch self {
        case .paper: return "纸感"
        case .day: return "日间"
        case .sepia: return "护眼"
        case .night: return "夜间"
        case .system: return "跟随系统"
        }
    }
    var detail: String {
        switch self {
        case .paper: return "暖纸底色，长时间阅读"
        case .day: return "明亮清爽的白色页面"
        case .sepia: return "柔和米黄，减轻眩光"
        case .night: return "深色背景与柔白文字"
        case .system: return "随系统外观切换日间/夜间"
        }
    }
}

struct ResolvedTheme: Equatable {
    let foreground: UInt32
    let background: UInt32
    let resolvedDark: Bool
    let nativeTheme: Int

    static func resolve(preset: Int, systemDark: Bool) -> ResolvedTheme {
        let values = EXR2CoreBridge.themeColors(preset: preset, systemDark: systemDark)
        let foreground = values.count > 0 ? values[0].uint32Value : 0x000000FF
        let background = values.count > 1 ? values[1].uint32Value : 0xFFFFFFFF
        let dark = values.count > 2 && values[2].boolValue
        let native = values.count > 3 ? values[3].intValue : 1
        return ResolvedTheme(foreground: foreground, background: background,
                             resolvedDark: dark, nativeTheme: native)
    }
}

func exrColor(_ argb: UInt32, opacity: Double = 1) -> Color {
    let red = Double((argb >> 24) & 0xFF) / 255.0
    let green = Double((argb >> 16) & 0xFF) / 255.0
    let blue = Double((argb >> 8) & 0xFF) / 255.0
    let alpha = Double(argb & 0xFF) / 255.0
    return Color(.sRGB, red: red, green: green, blue: blue, opacity: alpha * opacity)
}

func exrCSSColor(_ argb: UInt32) -> String {
    String(format: "#%06X", (argb >> 8) & 0x00FFFFFF)
}

enum EXRDesign {
    static let accent = Color(.sRGB, red: 0.10, green: 0.36, blue: 0.32, opacity: 1)
    static let accentSoft = Color(.sRGB, red: 0.10, green: 0.36, blue: 0.32, opacity: 0.12)
    static let gold = Color(.sRGB, red: 0.78, green: 0.57, blue: 0.22, opacity: 1)
    static let card = Color(.sRGB, red: 0.98, green: 0.97, blue: 0.94, opacity: 1)
}

func nowMs() -> Int64 {
    Int64(Date().timeIntervalSince1970 * 1000.0)
}

func timezoneOffsetMinutes() -> Int {
    TimeZone.current.secondsFromGMT() / 60
}

func durationText(_ seconds: Int) -> String {
    if seconds < 60 { return "\(max(0, seconds)) 秒" }
    let minutes = seconds / 60
    if minutes < 60 { return "\(minutes) 分钟" }
    return "\(minutes / 60) 小时 \(minutes % 60) 分钟"
}

func formatDisplayName(_ id: String) -> String {
    switch id.lowercased() {
    case "epub": return "EPUB"
    case "pdf": return "PDF"
    case "cbz": return "CBZ"
    case "txt": return "TXT"
    case "html", "htm", "xhtml": return "HTML"
    case "fb2", "fbz": return "FB2"
    case "docx": return "DOCX"
    case "rtf": return "RTF"
    case "mobi", "prc", "azw", "azw3", "kf8": return "MOBI"
    case "ppt": return "PPT"
    case "pptx": return "PPTX"
    default: return id.uppercased()
    }
}

func formatSymbol(_ id: String) -> String {
    switch id.lowercased() {
    case "epub": return "book.closed"
    case "pdf": return "doc.richtext"
    case "cbz": return "photo.on.rectangle.angled"
    case "txt": return "doc.plaintext"
    case "html", "htm", "xhtml": return "globe"
    case "fb2", "fbz", "docx", "rtf", "mobi", "prc", "azw", "azw3", "kf8": return "doc.text"
    case "ppt", "pptx": return "play.rectangle"
    default: return "book"
    }
}

func sanitizedFilename(_ raw: String, fallback: String = "EXReader2") -> String {
    let forbidden = CharacterSet(charactersIn: "/\\:*?\"<>|\n\r\t").union(.controlCharacters)
    var cleaned = raw.components(separatedBy: forbidden).joined(separator: "_")
    cleaned = cleaned.trimmingCharacters(in: .whitespacesAndNewlines)
    while cleaned.hasPrefix(".") { _ = cleaned.removeFirst() }
    if cleaned.isEmpty { cleaned = fallback }
    return String(cleaned.prefix(96))
}

func ioError(_ message: String) -> NSError {
    NSError(domain: EXR2BridgeErrorDomain, code: 1,
            userInfo: [NSLocalizedDescriptionKey: message])
}

func describeError(_ error: Error) -> String {
    if let localized = error as? LocalizedError, let message = localized.errorDescription, !message.isEmpty {
        return message
    }
    let nsError = error as NSError
    if let message = nsError.userInfo[NSLocalizedDescriptionKey] as? String, !message.isEmpty {
        return message
    }
    return nsError.localizedDescription
}

struct ExportDocument: FileDocument {
    static var readableContentTypes: [UTType] { [.data] }
    var data: Data

    var file: URL?

    init(data: Data, file: URL? = nil) {
        self.file = file
        self.data = data
    }

    init(configuration: ReadConfiguration) throws {
        self.data = configuration.file.regularFileContents ?? Data()
    }

    func fileWrapper(configuration: WriteConfiguration) throws -> FileWrapper {
        if let file { return try FileWrapper(url: file, options: []) }
        return FileWrapper(regularFileWithContents: data)
    }
}
