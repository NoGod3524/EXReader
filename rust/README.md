# EXReader · Rust SDK

The Rust workspace builds a document engine, native C ABI, command-line tools
and a PDF WebAssembly package. It uses the repository's [public headers](../include/)
and fixtures. The Rust backends run independently of the C11 engine.
This workspace includes no reader UI.

本工作区提供 Rust 文档引擎、C ABI、命令行工具与 PDF WebAssembly 包。
Rust 后端独立运行，沿用原仓库的[公共头文件](../include/)和测试样本。
此处不包含阅读器界面。

## Choose an interface · 选择接口

| Interface / 接口 | Use / 用途 |
| --- | --- |
| [Rust](crates/exreader/src/lib.rs) | Add `exreader` as a path dependency. Select PDF, reflow, formats, fixed pages, library, audio, dictionary or OPDS features. 通过本地路径依赖引入，按需启用对应模块。 |
| [C ABI](docs/abi.md) | `exreader-abi` implements the public `exr_*` functions. Existing C and C++ clients keep their headers. 沿用原有头文件，重新链接匹配的动态导入库。 |
| [CLI](crates/exreader-cli) | Use `exreader --help` for reading, exporting, rendering, PDF, library and audio operations. 通过子命令检查文档、搜索、渲染、导出和管理书库。 |
| [Python](docs/python-outline.md) | The wheel loads the main DLL plus a separate PDF outline helper. Python 书签回调使用独立动态库。 |
| [WebAssembly](docs/wasm.md) | Build the PDF JavaScript and Worker modules with `node wasm/build.mjs`. 在浏览器或 Node.js 中使用独立的 PDF 接口。 |

The PDF crate uses `hayro-syntax`, `hayro-interpret` and `skrifa` 0.50.
The reflow crate has its own font dependencies. SQLite is bundled through
`rusqlite`. Native output is optional. FFI code is isolated at the adapter
boundary. Exact versions and feature declarations are in [Cargo.lock](Cargo.lock)
and the crate manifests.

PDF 后端直接使用 `hayro-syntax`、`hayro-interpret` 与 `skrifa` 0.50。
重排模块单独管理字体依赖。书库通过 `rusqlite` 构建 SQLite。
原生音频输出为可选功能。外部指针和回调由适配层处理。

## Build and test · 构建与测试

Use Rust 1.93 or later. Run in this directory within a full repository checkout.
Windows commands assume an x64 MSVC developer shell with the Windows SDK.
The ABI verification script requires Python and the MSVC tools.

使用 Rust 1.93 或更新版本，在完整仓库的 `rust/` 目录运行。Windows 验证需要
带 Windows SDK 的 x64 MSVC 开发者终端和 Python。保留仓库根目录下的
`include/`、`bindings/`、`tests/` 以及其他样本资源。

```powershell
cargo build --locked -p exreader-abi -p exreader-cli -p exreader-outline
cargo run --locked -p exreader-cli -- info ../tests/fixtures/sample.epub
cargo test --locked --workspace
cargo clippy --locked --workspace --all-targets -- -D warnings
python -B crates/exreader-abi/tools/verify.py signatures layout exports
python -B crates/exreader-abi/tools/native_tests.py --list
python -B crates/exreader-abi/tools/native_tests.py --group test_abi --group native-font-manager-discovery
```

### ICC color · ICC 颜色

`exreader`, `exreader-abi` and `exreader-cli` enable the `icc` feature by default,
like `EXR_ENABLE_ICC=ON` in the root `CMakeLists.txt`. It converts colors with ICC
profiles and statically links LittleCMS through the `lcms2` crate, which needs a C
compiler. `--no-default-features` removes it from the native libraries and the CLI.
CMYK then uses an arithmetic approximation. All other services stay, including the
library. SQLite still needs the C compiler. A separate target directory keeps both builds.

`exreader`、`exreader-abi` 与 `exreader-cli` 默认启用 `icc`，与根目录 `CMakeLists.txt` 的
`EXR_ENABLE_ICC=ON` 一致。该功能通过 `lcms2` 静态链接 LittleCMS，构建时需要 C 编译器。
使用 `--no-default-features` 可关闭，此时 CMYK 采用算术近似，书库等其他功能保持不变，
SQLite 仍需 C 编译器。使用单独的输出目录可同时保留两种构建。

```powershell
cargo build --locked -p exreader-abi -p exreader-cli -p exreader-outline --no-default-features --target-dir target/noicc
```

In Rust, `default-features = false` on `exreader` leaves only the core types. List
the services to keep. 在 Rust 工程中关闭默认功能后仅保留核心类型，需列出所需模块。

```toml
exreader = { path = "path/to/rust/crates/exreader", default-features = false, features = ["pdf", "formats", "reflow", "fixed", "library", "audio", "dictionary", "opds"] }
```

The engine crates such as `exreader-pdf` keep `icc` opt-in, and the WebAssembly
package does not include LittleCMS. Cargo merges features across the packages
selected in one command, so check them separately with `-p`.
`exreader-pdf` 等引擎模块仍需显式启用 `icc`，WebAssembly 包不含 LittleCMS。
Cargo 会合并同一命令所选各包的功能，单独检查时请使用 `-p`。

See [native C client checks](docs/native-tests.md) for the full 249-scenario
manifest, extra test dependencies and per-scenario logs.
完整的 249 项场景清单、额外依赖及逐项日志见[原版 C 客户端验证](docs/native-tests.md)。

The Windows MSVC check compared 533 exported functions with the public headers.
Matching names and layouts do not establish identical behavior on all documents.
Fonts, unsupported formats and resource budgets can change results. Run the
host tests against the exact build being deployed.

Windows MSVC 验证核对了 533 个公开导出。接口核对只覆盖符号和数据布局。
实际阅读结果还取决于字体、格式特性和资源预算，部署前应使用目标构建进行宿主测试。

## Windows package · Windows 打包

Use Python 3.11+, CMake 3.24+, Ninja and MSVC x64. Run these commands in a
fresh developer shell. The manual packager uses an existing release build, Cargo's
local registry cache and the matching lockfile. With a custom Cargo target
directory, supply its release directory via `--input`.

使用 Python 3.11+、CMake 3.24+、Ninja 和 MSVC x64。在新的开发者终端执行。
打包工具读取当前源码对应的 release 产物、本地 Cargo 缓存及锁文件。
若自定义 Cargo 输出目录，请用 `--input` 指向 release 目录。

```powershell
$env:CARGO_ENCODED_RUSTFLAGS = @("--remap-path-prefix=$PWD=rust", "--remap-path-prefix=$HOME=developer", "-Clink-arg=/PDBALTPATH:%_PDB%") -join [char]31
cargo build --release --locked -p exreader-abi -p exreader-cli -p exreader-outline
python -B packaging/windows.py --with-python
```

A fresh directory, ZIP and SHA-256 digest appear under `dist/`. Choose a new
`--name` for another build. Omit `--with-python` to exclude the private helper
and standalone font. Packaging checks the DLL against the headers, builds a
new import library for `exreader.dll`, runs a minimal C host and both modes of
the original C++ consumer, and collects notices and source archives.
See [Windows SDK](docs/windows-sdk.md) for deployment.

The package uses ICC by default and includes the LittleCMS and default profile
notices. The packager paints DeviceCMYK with the DLL and CLI, and stops if either
result disagrees with the selected mode. `--icc` states the default explicitly.
For a package without ICC, build all three crates with `--no-default-features` in
the same developer shell and pass `--no-icc`. Its default name ends in `-noicc`.

```powershell
cargo build --release --locked -p exreader-abi -p exreader-cli -p exreader-outline --no-default-features --target-dir target/noicc
python -B packaging/windows.py --with-python --no-icc --input target/noicc/release
```

默认打包启用 ICC 的构建，并加入 LittleCMS 和默认配置的许可说明，`--icc` 可显式声明该模式。
脚本会实测 DLL 与命令行工具的 DeviceCMYK 颜色，与所选模式不符时停止。
若需不含 ICC 的包，请在同一终端用 `--no-default-features` 构建三个包，再传入 `--no-icc`，
默认名称以 `-noicc` 结尾。

输出位于 `dist/`，包含独立目录、ZIP 与 SHA-256 校验文件。工具不覆盖既有产物，
重复打包需指定新的 `--name`。省略 `--with-python` 可跳过辅助库和独立字体。
脚本检查 DLL 导出，重新生成指向 `exreader.dll` 的导入库，编译运行 C 示例和
原版 C++ 消费者的两种模式，并收集许可及源码。部署见 [Windows SDK](docs/windows-sdk.md)。

## Host contracts · 宿主约定

- Strings and text offsets use UTF-8 bytes. Pages are zero-based. For range
  readers, retain the source and callbacks until the document closes.
  字符串和文本偏移使用 UTF-8 字节，页码从零开始。范围读取时应保留数据源及回调直到关闭文档。
- Check Rust `Result` or C `exr_status` and `exr_error`. Serialize operations
  on each handle. Keep callbacks synchronous, avoid re-entry and use matching
  release functions. 检查错误状态和诊断信息。同一句柄串行使用，回调期间避免重入或销毁句柄，按接口约定释放资源。
- Cancellation is cooperative. Input, decoded resources, page caches and work
  have [separate limits](crates/exreader-core/src/error.rs). For untrusted
  files, use a restricted worker process with host memory and time limits.
  取消由操作主动检查。输入、解码、缓存与工作量各有上限。处理不可信文件时，建议使用受限子进程并设置内存和时间上限。

[PDF](docs/pdf.md) · [PDF comparison / 三引擎对照](docs/pdf-three-way.md) ·
[Presentations / 幻灯片](docs/presentations.md) ·
[Formats / 格式](docs/format-parity.md) · [Layout / 排版](docs/layout-abi.md) ·
[Tables / 表格](docs/tables.md) · [Graphics / 绘制](docs/graphics.md) ·
[Editing / 编辑](docs/edit-abi.md) · [Library and audio / 书库与音频](docs/library-audio-abi.md) ·
[MIT License](../LICENSE)
