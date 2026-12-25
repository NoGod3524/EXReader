# Native C client checks · 原版 C 客户端验证

[The runner](../crates/exreader-abi/tools/native_tests.py) compiles the
[listed clients](../crates/exreader-abi/tools/native_scenarios.json) from the
repository's `tests/` directory. Run it manually from the repository root with
64-bit Python 3.11 or later and an x64 MSVC developer shell. It needs the
original headers, fixtures and Python drivers. A packaged SDK alone is
insufficient. The manifest covers **249 scenarios in 164 C clients**.
A passing selection establishes the results of those scenarios on that build.
It does not measure every format, binding, private implementation test or platform.

请从仓库根目录在 x64 MSVC 开发者终端中手动执行，使用 64 位 Python 3.11 或更高版本。
工具需要仓库原版头文件、样本和测试驱动。清单列出 164 个 C 客户端中的 249 个场景。
结果仅代表所选场景与被测 DLL，其他绑定、内部实现和平台需另行验证。

## Select clients · 选择场景

```powershell
cargo build --locked --manifest-path rust/Cargo.toml -p exreader-abi
$run = 'rust/crates/exreader-abi/tools/native_tests.py'
python -B $run --list
python -B $run --group test_abi --group native-font-manager-discovery
```

Repeat `--group` for client stems or exact scenario names. Each selected C
source compiles once. Overlapping selections run each scenario once.
Use `--dll path/to/release/exreader_abi.dll` for another Cargo build. Its
import library defaults to the adjacent `exreader_abi.dll.lib`. For
`--dll path/to/sdk/bin/exreader.dll` the default is `path/to/sdk/lib/exreader.lib`.
Use `--implib` to select an explicit matching MSVC import library. The runner
checks import records and stages a copy of the DLL next to the clients.
Use `--fixtures` for a separate complete copy of `tests/fixtures`.

`--group` 可重复，接受源文件名去掉扩展名后的名称或完整场景名。重叠场景会去重。
每个客户端只编译一次。可用 `--dll`、`--implib` 指定成对的 DLL 和导入库。
工具检查导入记录，复制 DLL 到客户端目录运行。`--fixtures` 可指定完整样本副本。

## Python interoperability checks · Python 互操作验证

The manifest includes the repository's CMake Python interoperability scenarios:

- `native-pdf-signature-verify` (under `test_pdf_ocg_sigs`): runs
  `tests/test_pdf_signature_verify.py` against the compiled `test_pdf_ocg_sigs.exe`
  probe, covering `exr_pdf_signature_verify` and `exr_pdf_signature_verify_ex`
  with the checked-in fixtures in `tests/fixtures/`.
- `native-hyphen-compound-oracle` (under `test_hyphen`): runs
  `tools/check_hyphen_compound.py` with the staged x64 DLL as its sole argument.
- `native-hyphen-replacement-oracle` and `native-hyphen-conditional-oracle`
  (under `test_hyphen_replacements`): run `tools/check_hyphen_replacements.py`
  and `tools/check_hyphen_conditional.py` with the staged x64 DLL as sole argument.

These four checks require only the 64-bit Python 3.11+ interpreter (standard
library only, invoked with `-B`) and repository files. They run their built-in
independent oracles without external dictionaries, `Pyphen`, `libhyphen`, `perl`,
third-party Python packages, or optional C test libraries (miniz, Expat, SQLite,
LittleCMS). Run them individually, by parent client, or as part of the full
249-scenario matrix:

```powershell
python -B $run --group native-pdf-signature-verify --group native-hyphen-compound-oracle --group native-hyphen-replacement-oracle --group native-hyphen-conditional-oracle
python -B $run --group test_pdf_ocg_sigs --group test_hyphen --group test_hyphen_replacements
```

清单包含仓库 CMake 中的四项 Python 互操作场景：归属 `test_pdf_ocg_sigs` 的
`native-pdf-signature-verify`（调用编译后的探针验证签名与信任链接口），归属
`test_hyphen` 的 `native-hyphen-compound-oracle`，以及归属
`test_hyphen_replacements` 的 `native-hyphen-replacement-oracle` 与
`native-hyphen-conditional-oracle`（均仅传入被测 DLL，通过 `ctypes` 直接调用内置对比器）。
这四项仅依赖 64 位 Python 3.11+ 标准库与仓库内置样本，无需外部词典、`Pyphen`、
`libhyphen`、`perl`、第三方 Python 包或额外 C 测试依赖，可按场景名、父客户端或完整
249 项清单运行。

## Full manifest · 完整清单

Some clients construct or inspect inputs using miniz, Expat and SQLite.
Supply x64 MSVC static builds using the dynamic CRT (`/MD`) for those clients.
Include generated headers such as `miniz_export.h`. Replace the example
paths below with local dependency locations. The runner never builds or
links the original C engine. Two clients include private declarations from
`src/`. C clients that use Python receive the interpreter running the tool.

部分客户端需要 miniz、Expat 和 SQLite 生成或检查输入。请提供 x64 MSVC
按 `/MD` 编译的静态依赖库及头文件，包含生成的头文件。将下面的路径改为
本地位置。两个客户端需要 `src/` 中的私有声明，工具不编译或链接原 C 引擎。

```powershell
$deps = 'path/to/dependencies'
$opts = @(
    '--miniz-include', "$deps/miniz",
    '--miniz-include', "$deps/miniz-build",
    '--miniz-lib', "$deps/miniz-build/miniz.lib",
    '--expat-include', "$deps/expat/lib",
    '--expat-include', "$deps/expat-build",
    '--expat-lib', "$deps/expat-build/libexpatMD.lib",
    '--sqlite-include', "$deps/sqlite",
    '--sqlite-lib', "$deps/sqlite-build/sqlite3.lib"
)
$icc = @(
    '--icc',
    '--lcms-include', "$deps/lcms/include",
    '--lcms-lib', "$deps/lcms-build/exr_lcms.lib",
    '--icc-miniz-lib', "$deps/miniz-mt/miniz.lib"
)
cargo build --release --locked --manifest-path rust/Cargo.toml -p exreader-abi
python -B $run @opts @icc --dll rust/target/release/exreader_abi.dll --timeout 600
if ($LASTEXITCODE) { throw "Native client verification failed ($LASTEXITCODE)" }
```

The default build uses ICC, so a full run needs `@icc`. See [ICC builds](#icc-builds--icc-构建).
默认构建启用 ICC，完整运行时须加上 `@icc`，详见 [ICC 构建](#icc-builds--icc-构建)。

Omit all `--group` options for a full run. Header directories can be
repeated. SQLite headers and the corresponding `sqlite3.lib` can also come
from a matching bundled `libsqlite3-sys` build. Keep the repository and
output paths short where possible for the original clients' path buffers.

省略所有 `--group` 参数即可运行完整清单。头文件目录选项可重复。
SQLite 也可使用配套的 `libsqlite3-sys` 内置源码头文件与构建生成的
`sqlite3.lib`。建议使用较短路径，以适应原客户端的路径缓冲区。

## ICC builds · ICC 构建

The C reference and the Rust ABI both enable ICC by default. The runner still
needs an explicit `--icc`, because its color clients require extra libraries.
The option keeps the same 164 clients and 249 scenarios. It compiles nine color
clients with `EXR_ENABLE_ICC=1`, matching the root `CMakeLists.txt`. They compute
expected colors with a separate LittleCMS build, linked only into the test client.
Selections without a color client run on either build without these options.

原版 C 引擎与 Rust ABI 均默认启用 ICC。颜色客户端需要额外的库，因此运行工具时仍须
显式传入 `--icc`。该选项不改变场景清单，其中九个颜色客户端会按根目录
`CMakeLists.txt` 的设置定义 `EXR_ENABLE_ICC=1`，并用仅供测试的 LittleCMS 静态库
计算参考颜色。所选场景不含颜色客户端时，两种构建都无需这些选项。

To test a build without ICC, disable the default features and omit `@icc`.
测试不含 ICC 的构建时，关闭默认功能并省略 `@icc`。

```powershell
cargo build --release --locked --manifest-path rust/Cargo.toml -p exreader-abi --no-default-features --target-dir rust/target/noicc
python -B $run @opts --dll rust/target/noicc/release/exreader_abi.dll --timeout 600
```

- `--icc-miniz-lib` defaults to `--miniz-lib`. LittleCMS and this miniz must use
  the same release runtime. The nine clients are compiled with `/MT` or `/MD` to
  match. Other clients keep `/MD` and `--miniz-lib`.
  两个库必须使用相同的发布版运行库，九个客户端据此选择 `/MT` 或 `/MD`，其余仍用 `/MD`。
- `default_cmyk_profile.h` is generated from `src/profiles/`. To use an existing
  copy, pass its directory with `--icc-include`. Its contents must match.
  配置文件头默认自动生成。用 `--icc-include` 指定已有副本时会核对内容。
- Before compiling any color client, the runner paints DeviceCMYK through the
  canvas and PDF functions of the DLL. It stops if the measured colors do not
  match the selected mode, or if only one renderer uses ICC.
  编译颜色客户端前会实测 DLL 的画布与 PDF 颜色，与所选模式不符或两者不一致时停止。

`report.json` records the mode as `icc`. The color probe alone is available as
`python -B rust/packaging/icc_probe.py path/to/exreader_abi.dll`.
Run the tool checks with `python -B rust/packaging/test_tools.py`.
`verify.py` accepts the same ICC options for its [ABI consumers](abi.md#selecting-a-build).

`verify.py` 的 [ABI 客户端检查](abi.md#selecting-a-build)使用相同的 ICC 选项。

## Results · 结果

By default the runner removes the temporary client tree on return and keeps
`native-latest.json` under the target directory. A [supervised run](../../tools/exr-guard.md)
keeps the JSON in its bounded receipt. An explicit `--out` must name a new
directory. During agent runs it must be inside `EXR_RUN_DIR` and lasts only
until the supervisor exits. Direct manual runs retain an explicit output.
Each build and scenario gets a separate
working directory, temporary directory and `run.log`. The fuzz driver uses
private fixture copies. Conversion inputs are generated in the scenario's
own directory by `tools/generate_conversion_corpus.py`.

`report.json` records DLL and manifest SHA-256 values, selections, exit
codes, timings and relative log paths. Inspect `builds` when a scenario is
`build_blocked`. The runner returns nonzero for errors, failures, timeouts
or missing selected results. `--timeout` is in seconds per build, preparation
or test command (default 300). Slow debug builds may require more time.
Logs can contain local paths and test data. Keep them outside packages.

默认在退出时清理临时目录，手动运行只在目标目录保留 `native-latest.json`。
受管任务的报告由[统一入口](../../tools/exr-guard.md)收存。显式 `--out` 必须指向新目录。
代理指定的输出目录必须在 `EXR_RUN_DIR` 内，任务结束时一并回收。手动指定的目录保留。
每次编译和各场景均有
独立的工作目录、临时目录与日志。模糊测试使用样本副本，转换语料单独生成。
`report.json` 记录 DLL 和清单的 SHA-256、退出码、耗时与日志相对路径。
遇到 `build_blocked` 请先检查 `builds`。失败、超时、漏测都会返回非零状态。
`--timeout` 按单条命令计算，默认 300 秒。日志可含本机路径，不应随 SDK 分发。
