# EXReader · Windows x64 SDK

This package contains one Rust implementation of the public C ABI. Use the
headers in `include/` and the dynamic import library `lib/exreader.lib`. Deploy
`bin/exreader.dll` beside the client. `bin/exreader.exe` is the standalone CLI.

本包面向 Windows x64 MSVC。使用 `include/` 中的原版公共头文件和
`lib/exreader.lib` 动态导入库，将 `bin/exreader.dll` 放到应用程序旁。
`bin/exreader.exe` 是独立命令行工具。

## CMake

From this SDK directory in an x64 MSVC developer shell, build the included C
client. 在 x64 MSVC 开发者终端中进入本包根目录，运行以下命令验证安装。

```powershell
cmake -S examples/client -B build -G Ninja "-DCMAKE_PREFIX_PATH=$PWD" -DCMAKE_BUILD_TYPE=Release
cmake --build build
.\build\reader.exe
.\bin\exreader.exe --version
```

For an existing C or C++ target, point `CMAKE_PREFIX_PATH` at the SDK and link
`EXReader::exreader`. This distribution exposes the aggregate shared target.
Existing projects can use the same name with the Rust DLL after relinking.
An older client importing `exreader_abi.dll` must be relinked. Avoid loading
both names into one process or passing handles between implementations.
The MSVC static archive is excluded because it can embed local SQLite build paths.

现有 C 或 C++ 工程把 `CMAKE_PREFIX_PATH` 指向本包，链接统一共享目标
`EXReader::exreader`。原先导入 `exreader_abi.dll` 的程序需重新链接。
同一进程只加载一种引擎，句柄和内存均由创建它们的库释放。静态库可能包含
SQLite 的本机构建路径，故本包只提供动态导入库。

```cmake
find_package(EXReader CONFIG REQUIRED)
target_link_libraries(my_reader PRIVATE EXReader::exreader)
```

## Python

If `sdk.json` lists `python_helper` as true, copy `exreader.dll`,
`exreader-outline.dll` and `NotoSans-Regular.ttf` from `bin/` to the matching
Python package's `exreader/_native/` directory. Python code is supplied separately.
The helper has a private callback interface and does not replace the main DLL.

若 `sdk.json` 中的 `python_helper` 为真，可将 `bin/` 下两个 DLL 和
`NotoSans-Regular.ttf` 一起放入相应 Python 包的 `exreader/_native/` 目录。
Python 代码另行提供。目录辅助库仅为 Python 绑定提供书签回调。

## Verification · 校验

Compare the archive's SHA-256 with the separately obtained `.sha256` file.
After extraction, the following PowerShell check verifies each listed file.
将压缩包的 SHA-256 与从可信渠道取得的 `.sha256` 文件比对。解压后可逐项校验文件。

```powershell
Get-Content SHA256SUMS | ForEach-Object {
    $expected, $file = $_ -split '  ', 2
    if ((Get-FileHash -Algorithm SHA256 -LiteralPath $file -ErrorAction Stop).Hash -ne $expected) {
        throw "Hash mismatch in $file"
    }
}
```

See `sdk.json` for the SDK version, ABI epoch and export count. Keep `LICENSE`,
`THIRD_PARTY_NOTICES.txt`, `dependencies.json`, `licenses/` and `sources/` with
the package. The manifest describes the locked default dependency graph,
including build-only crates. Check the actual build inputs before redistribution.

`sdk.json` 记录版本、ABI 代次和导出数。分发时保留主许可证、第三方说明、
依赖清单、许可证目录及源码目录。依赖清单基于默认构建，包含仅构建时使用的包。
分发前应核对实际构建输入。
