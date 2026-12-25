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

## Color management · 颜色管理

`icc` in `sdk.json` and `EXReader_ICC` in the CMake package state whether the DLL
and CLI convert colors through ICC profiles. The packager sets both from colors
measured in the binaries. When true, embedded PDF profiles are applied and
DeviceCMYK uses the bundled default profile. When false, CMYK uses an arithmetic
approximation, so colors differ between the two packages. The headers, exports
and ABI epoch are the same. Packages use ICC by default. The default name of a
package built without it ends in `-noicc`.

`sdk.json` 的 `icc` 与 CMake 变量 `EXReader_ICC` 表示 DLL 和命令行工具是否通过 ICC
配置文件转换颜色，其值来自打包时的实测结果。启用时使用 PDF 内嵌配置，DeviceCMYK
使用内置默认配置。未启用时 CMYK 采用算术近似，两种包的颜色会有差异。
头文件、导出函数与 ABI 代次相同。默认提供启用 ICC 的包，不含 ICC 的包默认名称以
`-noicc` 结尾。

ICC packages statically link LittleCMS. Keep `licenses/LittleCMS.txt`, the
`lcms2` and `lcms2-sys` notices and `licenses/default-cmyk-profile.txt` with them.
The license in `licenses/lcms2-sys-<version>/vendor/` covers the bundled C code.
The published `lcms2-sys` crate has no license file for its Rust wrapper, so
`licenses/lcms2-sys-<version>.txt` records the license and authors from its metadata.
The `bundled` entry in `dependencies.json` gives the LittleCMS version, and the
`lcms2-sys` archive in `sources/` contains the source used.

启用 ICC 的包静态链接 LittleCMS。分发时须保留上述许可与默认配置说明。
`licenses/lcms2-sys-<version>/vendor/` 中的许可证适用于内置 C 源码。`lcms2-sys`
未附带 Rust 封装层的许可证文件，`licenses/lcms2-sys-<version>.txt` 据包元数据
记录其许可证与作者。`dependencies.json` 的 `bundled` 项给出 LittleCMS 版本，
`sources/` 中的 `lcms2-sys` 归档包含所用源码。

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
the package. The manifest describes the locked dependency graph for the packaged
ICC setting, including build-only crates. Check the actual build inputs before redistribution.

`sdk.json` 记录版本、ABI 代次和导出数。分发时保留主许可证、第三方说明、
依赖清单、许可证目录及源码目录。依赖清单对应本包的 ICC 设置，包含仅构建时使用的包。
分发前应核对实际构建输入。
