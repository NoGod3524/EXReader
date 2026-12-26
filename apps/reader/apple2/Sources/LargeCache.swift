// SPDX-License-Identifier: MIT
import Foundation
import Darwin
import CEXReader

// Owned by the SDK library and accessed only on its serial queue. Only a full
// SDK source read supplies the identity, never the catalog or a remote peer.
final class LargeCache {
    private var verified: [Int64: HostSourceFingerprint] = [:]
    private let folder: String

    init(library: URL) {
        // The simulator container path changes across installs. Use the profile
        // directory name, which also isolates temporary validation profiles.
        let profile = library.deletingLastPathComponent().lastPathComponent
        folder = "EXReader2-Fixed-v1-" + sha256Hex(Data(profile.utf8))
    }

    func directory() -> URL? {
        let fm = FileManager.default
        guard let system = try? fm.url(for: .cachesDirectory, in: .userDomainMask,
                                       appropriateFor: nil, create: true) else { return nil }
        guard let canonical = realpath(system.path, nil) else { return nil }
        defer { free(canonical) }
        let root = URL(fileURLWithPath: String(cString: canonical), isDirectory: true)
            .appendingPathComponent(folder, isDirectory: true)
        guard mkdir(root.path, 0o700) == 0 || errno == EEXIST else { return nil }
        var info = stat()
        guard lstat(root.path, &info) == 0, info.st_uid == geteuid(),
              UInt32(info.st_mode) & UInt32(S_IFMT) == UInt32(S_IFDIR),
              info.st_mode & 0o077 == 0 else { return nil }
        return root
    }

    func remember(_ book: Int64, fingerprint: HostSourceFingerprint) {
        guard fingerprint.bytes > smallSourceLimit,
              fingerprint.bytes <= sourceLimit(fingerprint.format) else {
            verified.removeValue(forKey: book)
            return
        }
        verified[book] = fingerprint
    }

    func store(_ book: Int64, copy: HostImportCopy, cancel: HostCancelBox) {
        guard let source = verified[book], source == copy.fingerprint,
              let root = directory() else { return }
        let format = source.format == "pdf" ? EXR_PDF : EXR_CBZ
        var control = hostControl(cancel), error = exr_error()
        defer { withExtendedLifetime((cancel, copy)) {} }
        _ = exr2_large_cache_store(root.path, format, copy.url.path, UInt64(source.bytes),
                                   source.sha256, &control, &error)
    }

    func open(library: HostLibrary, book: Int64, format: exr_format, options: inout exr_fixed_open_options,
              owner: inout OpaquePointer?, error: inout exr_error) throws {
        guard let source = verified[book],
              source.format == HostLibrary.formatId(for: Int32(format.rawValue)),
              let root = directory() else {
            let status = exr2_large_open(library.handle, book, format, &options, &owner, &error)
            try hostCheck(status, error)
            return
        }
        let file = root.appendingPathComponent("exr2-" + source.sha256 + "." + source.format)
        let size = UInt64(source.bytes)
        var info = stat()
        if lstat(file.path, &info) != 0 && errno == ENOENT {
            // Missing or evicted: restore directly from the SDK in bounded
            // chunks. A failed cache write must not break opening the book.
            var ignored = exr_error()
            _ = exr2_large_cache_restore(root.path, format, library.handle, book, size,
                                         source.sha256, &options.control, &ignored)
        }
        // C++ verifies the complete digest before handing out a cached reader.
        // A corrupted entry is discarded; this open uses the SDK fallback.
        let status = exr2_large_open_cached(library.handle, book, format, &options, root.path, size,
                                            source.sha256, &owner, &error)
        try hostCheck(status, error)
    }

    func remove(_ book: Int64) {
        guard let source = verified.removeValue(forKey: book), let root = directory() else { return }
        let format = source.format == "pdf" ? EXR_PDF : EXR_CBZ
        exr2_large_cache_remove(root.path, format, source.sha256)
    }
}
