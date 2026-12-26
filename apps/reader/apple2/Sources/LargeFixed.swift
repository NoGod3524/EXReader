// SPDX-License-Identifier: MIT
import Foundation
import CEXReader
import CReaderProduct

let smallSourceLimit: Int64 = 32 * 1024 * 1024

func sourceLimit(_ format: String) -> Int64 {
    switch format.lowercased() {
    case "pdf", "cbz": return exr2AppleSourceLimit()
    default: return smallSourceLimit
    }
}

extension HostLibrary {
    // Use the stored byte length, including when reopening from search/navigation.
    func largeFixedFormat(bookID: Int64) throws -> exr_format? {
        guard let book = try books().first(where: { $0.id == bookID }),
              book.isFixed, !book.isSlideDeck else { return nil }
        var source = exr_source(), error = exr_error()
        try hostCheck(exr_library_source(handle, bookID, &source, &error), error)
        defer { source.release?(source.context) }
        guard source.size > UInt64(smallSourceLimit) else { return nil }
        return book.format == Int32(EXR_PDF.rawValue) ? EXR_PDF : EXR_CBZ
    }

    func importStaged(_ copy: HostImportCopy, title: String, cancel: HostCancelBox) throws -> (id: Int64, created: Bool) {
        let fingerprint = copy.fingerprint
        if fingerprint.bytes <= smallSourceLimit {
            return try importUnique(file: copy.url, title: title, cancel: cancel, allowPresentations: true)
        }
        guard fingerprint.format == "pdf" || fingerprint.format == "cbz" else {
            throw HostError.invalidInput("仅 PDF 和 CBZ 支持超过 32 MiB 的文件")
        }
        let format = fingerprint.format == "pdf" ? EXR_PDF : EXR_CBZ
        // hostControl passes an unretained context to the synchronous SDK.
        defer { withExtendedLifetime(cancel) {} }
        var result = exr2_large_result(), error = exr_error()
        var control = hostControl(cancel)
        try copy.url.path.withCString { path in
            try title.withCString { name in
                try hostCheck(exr2_large_import(handle, format, path, name, &control, &result, &error), error)
            }
        }
        let digest = withUnsafeBytes(of: result.sha256) { String(decoding: $0.prefix(64), as: UTF8.self) }
        guard result.bytes == UInt64(fingerprint.bytes), digest == fingerprint.sha256 else {
            if result.created != 0 { try delete(bookID: result.id) }
            throw HostError.invalidResult("导入时原件发生变化")
        }
        return (result.id, result.created != 0)
    }
}

extension HostFixed {
    var allowsCopy: Bool {
        guard let largeOwner else { return true }
        return exr2AppleCanCopy(largeOwner) != 0
    }

    func sparsePage(_ page: Int, cancel: HostCancelBox) throws -> (id: String, geometry: HostFixedGeometry) {
        defer { withExtendedLifetime((self, cancel)) {} }
        try cancel.check()
        var control = hostControl(cancel), error = exr_error()
        var entry: UnsafePointer<exr_fixed_page>?
        try hostCheck(exr_fixed_page_at(handle, page, &control, &entry, &error), error)
        guard let record = entry?.pointee else { throw HostError.invalidResult("缺少页面信息") }
        let bounds = record.geometry.bounds, unit = record.geometry.unit_scale
        return (hostString(record.id), HostFixedGeometry(width: (bounds.2 - bounds.0) * unit,
                                                         height: (bounds.3 - bounds.1) * unit))
    }

    // Match the v2 fixed cursor binding in reader/search/src/search.cpp.
    // Large searches bypass reader_search_open_fixed to avoid loading the page directory.
    private func largeCursor(source: String, query: String,
                             resume: reader_search_cursor?) throws -> reader_search_cursor {
        guard !query.isEmpty, query.utf8.count <= 4096, !query.utf8.contains(0) else {
            throw HostError.invalidInput("无效的搜索词")
        }
        let units = UInt64(pageCount)
        var cursor = reader_search_cursor()
        cursor.version = 2
        cursor.mode = READER_SEARCH_FIXED.rawValue
        let key = Array(source.utf8)
        guard !key.isEmpty, !key.contains(0), key.count < MemoryLayout.size(ofValue: cursor.source_key) else {
            throw HostError.invalidInput("无效的搜索原件身份")
        }
        withUnsafeMutableBytes(of: &cursor.source_key) { $0.copyBytes(from: key) }
        var binding: UInt64 = 1469598103934665603
        func appendBytes(_ bytes: UnsafeRawBufferPointer) {
            for byte in bytes { binding = (binding ^ UInt64(byte)) &* 1099511628211 }
        }
        withUnsafeBytes(of: cursor.mode, appendBytes)
        withUnsafeBytes(of: units, appendBytes)
        withUnsafeBytes(of: UInt64(query.utf8.count), appendBytes)
        Array(query.utf8).withUnsafeBytes(appendBytes)
        cursor.binding = binding
        guard let saved = resume else { return cursor }
        let sameSource = withUnsafeBytes(of: saved.source_key) { previous in
            withUnsafeBytes(of: cursor.source_key) { previous.elementsEqual($0) }
        }
        // A stale cursor must never skip matches in a different book or query.
        guard sameSource, saved.version == cursor.version, saved.mode == cursor.mode,
              saved.binding == binding, saved.reserved == 0 else { return cursor }
        guard saved.unit <= units, saved.offset <= UInt64(Int.max), saved.complete <= 1,
              saved.unit < units || saved.offset == 0, saved.complete == 0 || saved.unit == units else {
            throw HostError.invalidInput("无效的搜索位置")
        }
        return saved
    }

    // Keep search on the same source-backed document. The generic SDK search
    // worker would enumerate every page before returning the first result.
    func searchLarge(bookID: Int64, source: String, query: String, resume: reader_search_cursor?,
                     cancel: HostCancelBox) throws -> HostSearchBatch {
        guard allowsCopy else { throw HostError.invalidInput("PDF 权限不允许提取文字") }
        defer { withExtendedLifetime(cancel) {} }
        try cancel.check()
        var cursor = try largeCursor(source: source, query: query, resume: resume)
        var hits: [HostSearchHit] = []
        var control = hostControl(cancel), error = exr_error()
        let stop = min(UInt64(pageCount), cursor.unit + 32)
        while cursor.unit < stop && hits.count < 32 {
            try cancel.check()
            let index = Int(cursor.unit)
            let id = try sparsePage(index, cancel: cancel).id
            let layer: HostFixedPageText
            do { layer = try text(page: index, cancel: cancel) }
            catch HostError.engine(let code, _) where ReaderEngine.optionalFixedTextPolicy(for: code) != .rethrow {
                cursor.unit += 1
                cursor.offset = 0
                continue
            }
            defer { withExtendedLifetime(layer) {} }
            guard cursor.offset <= UInt64(layer.text.utf8.count) else {
                throw HostError.invalidInput("搜索偏移超出页面")
            }
            while hits.count < 32 {
                var start = 0, end = 0
                try query.withCString { q in
                    try hostCheck(exr_fixed_text_find(layer.handle, q, query.utf8.count, Int(cursor.offset),
                                                      &control, &start, &end, &error), error)
                }
                guard start >= 0, end > start else {
                    cursor.unit += 1
                    cursor.offset = 0
                    break
                }
                var anchor = exr_fixed_anchor()
                try id.withCString { pointer in
                    try hostCheck(exr_fixed_anchor_create(pointer, layer.handle, start, end, &anchor, &error), error)
                }
                defer { exr_fixed_anchor_free(&anchor) }
                hits.append(HostSearchHit(mode: READER_SEARCH_FIXED, unit: index, path: "", pageID: id,
                                          pageLabel: "", sourceKey: source, bookID: bookID,
                                          anchor: HostSearchAnchor(exr_anchor()), fixed: try HostSearchFixedAnchor(anchor)))
                cursor.offset = UInt64(end)
            }
        }
        try cancel.check()
        cursor.complete = cursor.unit == UInt64(pageCount) ? 1 : 0
        return HostSearchBatch(hits: hits, next: cursor, complete: cursor.complete != 0)
    }
}

extension AppRuntime {
    func requireOriginalExport(bookID: Int64, expected: HostSourceFingerprint, cancel: HostCancelBox) throws {
        guard expected.format == "pdf", expected.bytes > smallSourceLimit else { return }
        let document = try library.fixed(bookID: bookID, font: font, cancel: cancel)
        guard document.largeOwner != nil, document.allowsCopy else {
            throw HostError.invalidInput("PDF 权限不允许导出原件")
        }
    }
}
