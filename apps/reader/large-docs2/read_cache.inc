// SPDX-License-Identifier: MIT
// Included in large_docs2.cpp to reuse its private source and SHA-256 adapters.
namespace {
namespace fs = std::filesystem;
using File = std::unique_ptr<FILE, decltype(&fclose)>;
constexpr uint64_t cache_budget = 256u << 20;
constexpr size_t source_chunk = 4u << 20;
// Activity replacement may briefly overlap two otherwise serial host workers.
std::mutex cache_mutex;
bool cache_size(uint64_t bytes) { return bytes > (32u << 20) && bytes <= EXR2_LARGE_MAX_BYTES; }
bool digest_name(std::string_view s) {
    return s.size() == 64 && s.find_first_not_of("0123456789abcdef") == std::string_view::npos;
}
std::string utf8_path(const fs::path &path) {
    auto bytes = path.u8string();
    return {reinterpret_cast<const char *>(bytes.data()), bytes.size()};
}
bool ordinary(const fs::path &path) {
    if (!fs::is_regular_file(fs::symlink_status(path))) return false;
#ifdef _WIN32
    if (GetFileAttributesW(path.c_str()) & FILE_ATTRIBUTE_REPARSE_POINT) return false;
#endif
    return fs::hard_link_count(path) == 1;
}
fs::path cache_path(const char *root, exr_format format, const char *sha) {
    if (!root || !*root || !sha || !digest_name(sha) ||
        (format != EXR_PDF && format != EXR_CBZ)) return {};
    fs::path dir(std::u8string(root, root + std::strlen(root)));
    if (dir.filename().empty()) dir = dir.parent_path();
    if (!dir.is_absolute() || dir == dir.root_path() || !fs::is_directory(dir) ||
        fs::canonical(dir) != dir) return {};
#ifdef _WIN32
    for (auto p = dir; p != p.root_path(); p = p.parent_path())
        if (GetFileAttributesW(p.c_str()) & FILE_ATTRIBUTE_REPARSE_POINT) return {};
#endif
    return dir / (std::string("exr2-") + sha + (format == EXR_PDF ? ".pdf" : ".cbz"));
}
bool owned_name(const fs::path &path) {
    auto name = utf8_path(path.filename());
    return name.size() == 73 && name.starts_with("exr2-") &&
           (name.ends_with(".pdf") || name.ends_with(".cbz")) &&
           digest_name(std::string_view(name).substr(5, 64));
}
bool make_room(const fs::path &target, uint64_t bytes) {
    // Keep only our own content-addressed regular files in the accounting.
    for (;;) {
        fs::path oldest;
        uint64_t total = bytes;
        for (const auto &entry : fs::directory_iterator(target.parent_path())) {
            const auto &p = entry.path();
            if (p == target || !owned_name(p) || !ordinary(p)) continue;
            total += entry.file_size();
            if (oldest.empty() || entry.last_write_time() < fs::last_write_time(oldest))
                oldest = p;
        }
        if (total <= cache_budget) return true;
        if (oldest.empty() || !fs::remove(oldest)) return false;
    }
}
FILE *new_private(const fs::path &path) {
#ifdef _WIN32
    int fd = _wopen(path.c_str(), _O_CREAT | _O_EXCL | _O_WRONLY | _O_BINARY,
                    _S_IREAD | _S_IWRITE);
    if (fd < 0) return nullptr;
    auto file = _fdopen(fd, "wb");
    if (!file) _close(fd);
#else
    int fd = open(path.c_str(), O_CREAT | O_EXCL | O_WRONLY | O_CLOEXEC | O_NOFOLLOW, 0600);
    if (fd < 0) return nullptr;
    auto file = fdopen(fd, "wb");
    if (!file) close(fd);
#endif
    return file;
}
exr_status transfer(const exr_source &source, FILE *destination, const char *sha,
                    const exr_control *control) {
    const size_t capacity = source.read_at == file_read ? 128u << 10 : source_chunk;
    std::unique_ptr<unsigned char[]> buffer(new (std::nothrow) unsigned char[capacity]);
    if (!buffer) return EXR_MEMORY;
    Sha256 hash;
    hash.init();
    for (uint64_t offset = 0; offset < source.size;) {
        if (cancelled(control)) return EXR_CANCELLED;
        size_t n = std::min<uint64_t>(capacity, source.size - offset);
        size_t read = source.read_at(source.context, offset, buffer.get(), n);
        if (!read || read > n) return EXR_IO;
        if (destination && fwrite(buffer.get(), 1, read, destination) != read) return EXR_IO;
        hash.update(buffer.get(), read);
        offset += read;
    }
    unsigned char digest[32];
    hash.finish(digest);
    constexpr char hex[] = "0123456789abcdef";
    for (size_t i = 0; i < 32; ++i)
        if (sha[2*i] != hex[digest[i] >> 4] || sha[2*i+1] != hex[digest[i] & 15])
            return EXR_FORMAT;
    return cancelled(control) ? EXR_CANCELLED : EXR_OK;
}
struct Temp {
    fs::path path;
    ~Temp() { std::error_code ec; if (!path.empty()) fs::remove(path, ec); }
};
exr_status publish(const char *root, exr_format format, const exr_source &source,
                   const char *sha, const exr_control *control, exr_error *error) try {
    std::lock_guard lock(cache_mutex);
    auto target = cache_path(root, format, sha);
    if (target.empty() || !cache_size(source.size))
        return fail(error, EXR_ARGUMENT, "Invalid cache identity");
    if (cancelled(control)) return fail(error, EXR_CANCELLED, "Cache cancelled");
    if (fs::exists(fs::symlink_status(target)) && !ordinary(target))
        return fail(error, EXR_IO, "Unsafe cache target");
    auto part = target.parent_path() / "exr2-staging.part";
    if (ordinary(part)) fs::remove(part);
    if (!make_room(target, source.size)) return fail(error, EXR_IO, "Cache full");
    Temp temp{};
    File output(new_private(part), fclose);
    if (!output) return fail(error, EXR_IO, "Cannot stage cache");
    temp.path = part;
    auto status = transfer(source, output.get(), sha, control);
    if (status != EXR_OK) return fail(error, status, "Cache verification failed");
    if (fclose(output.release())) return fail(error, EXR_IO, "Cache write failed");
    fs::rename(part, target);
    temp.path.clear();
    return EXR_OK;
} catch (...) { return fail(error, EXR_IO, "Cache unavailable"); }

void attach_cache(exr2_large_document &doc, const char *root, exr_format format,
                  uint64_t bytes, const char *sha, const exr_fixed_open_options &opts) try {
    std::lock_guard lock(cache_mutex);
    auto path = cache_path(root, format, sha);
    if (path.empty() || !ordinary(path)) return;
    auto name = utf8_path(path);
    uint64_t length = 0;
    File file(open_regular(name.c_str(), length), fclose);
    if (!file) return;
    exr_source source{length, file_read, nullptr, file.get(), {}};
    auto status = length == bytes ? transfer(source, nullptr, sha, &opts.control) : EXR_FORMAT;
    if (status != EXR_OK) {
        file.reset();
        if (status == EXR_FORMAT) fs::remove(path);
        return;
    }
    if (format == EXR_CBZ) {
        exr_error ignored{};
        if (exr_fixed_open(name.c_str(), &opts, &doc.fixed, &ignored) != EXR_OK) return;
    } else {
        source.context = file.release();
        source.release = [](void *ctx) { fclose(static_cast<FILE *>(ctx)); };
    }
    doc.source.release(doc.source.context);
    doc.source = format == EXR_PDF ? source : exr_source{};
    doc.cached = true;
} catch (...) { /* Fall back to the SDK source. */ }
} // namespace

exr_status exr2_large_cache_store(const char *root, exr_format format, const char *staged,
                                  uint64_t bytes, const char *sha, const exr_control *control,
                                  exr_error *error) {
    uint64_t length = 0;
    File input(staged ? open_regular(staged, length) : nullptr, fclose);
    if (!input || bytes != length) return fail(error, EXR_IO, "Cache source length mismatch");
    exr_source source{length, file_read, nullptr, input.get(), {}};
    return publish(root, format, source, sha, control, error);
}

exr_status exr2_large_cache_restore(const char *root, exr_format format, exr_library *library,
                                    int64_t book, uint64_t bytes, const char *sha,
                                    const exr_control *control, exr_error *error) {
    exr_source source{};
    auto status = exr_library_source(library, book, &source, error);
    if (status != EXR_OK) return status;
    status = source.size == bytes ? publish(root, format, source, sha, control, error)
                                  : fail(error, EXR_FORMAT, "Stored length mismatch");
    source.release(source.context);
    return status;
}

void exr2_large_cache_remove(const char *root, exr_format format, const char *sha) try {
    std::lock_guard lock(cache_mutex);
    auto path = cache_path(root, format, sha);
    if (!path.empty() && ordinary(path)) fs::remove(path);
} catch (...) { /* Best effort, including when the OS already evicted it. */ }
