# External ICC reference · ICC 外部基准

[icc_reference.c](../crates/exreader-core/tools/icc_reference.c) is a standalone
test generator for [icc_intents.rs](../crates/exreader-core/tests/icc_intents.rs).
Use **LittleCMS 2.19** headers and library. The generator checks both versions
and links only to LittleCMS and the C runtime. Build from the repository root.
Keep the generated profile and table under `rust/target/`.

此工具只用于生成测试数据。请独立准备 LittleCMS 2.19 的头文件和库。
工具会检查编译与运行时版本。以下命令从仓库根目录运行，生成物留在
`rust/target/` 下，无需原版 EXReader 引擎。

## Windows x64 MSVC

In an x64 developer shell set `LCMS_INCLUDE` to the directory containing
`lcms2.h` and `LCMS_LIB` to the full path of the LittleCMS static library.
Use the same runtime option as the library (`/MT` below, or `/MD`).
Start with a new output directory. Python 3 is used only to unpack and check
the [public-domain profile](../../src/profiles/README.md).

在 x64 开发者终端中，将 `LCMS_INCLUDE` 设为头文件目录，`LCMS_LIB`
设为静态库的完整路径。编译参数 `/MT` 或 `/MD` 应与库一致。
请使用新的输出目录。Python 3 仅用于解压和校验仓库自带的公有领域配置文件。

```powershell
$dir = 'rust/target/icc-reference'
New-Item -ItemType Directory -Path $dir -ErrorAction Stop | Out-Null
python -B -c "import hashlib,pathlib,zlib,sys; p=pathlib.Path; b=zlib.decompress(p('src/profiles/default_cmyk.icc.zlib').read_bytes()); assert len(b)==227488 and hashlib.sha256(b).hexdigest()=='85492c07a7125ea25a2478121bdd0bb2149def88fd9372df1b841bd95521fd18'; p(sys.argv[1]).write_bytes(b)" "$dir/default.icc"
if ($LASTEXITCODE) { throw 'Profile extraction failed' }
cl.exe /nologo /std:c11 /utf-8 /MT /D_CRT_SECURE_NO_WARNINGS "/I$env:LCMS_INCLUDE" "/Fo$dir/icc_reference.obj" "/Fe$dir/icc_reference.exe" rust/crates/exreader-core/tools/icc_reference.c "$env:LCMS_LIB"
if ($LASTEXITCODE) { throw 'Generator build failed' }
& "$dir/icc_reference.exe" "$dir/default.icc" "$dir/reference.txt"
if ($LASTEXITCODE) { throw 'Reference generation failed' }
$env:EXREADER_ICC_REFERENCE = (Resolve-Path "$dir/reference.txt").Path
cargo test --locked --manifest-path rust/Cargo.toml -p exreader-core --features icc --test icc_intents -- --ignored --exact full_grid_matches_an_external_reference --nocapture
if ($LASTEXITCODE) { throw 'External ICC comparison failed' }
```

With the uncompressed profile already available, supply its path as the
first argument. The second must name a new file. Discard any partial table
if the generator exits unsuccessfully. Confirm the Rust output says
`1 passed` because this test is ignored in the ordinary suite.

已有解压后的配置文件时，直接把其路径作为第一个参数。第二个参数必须是新文件。
生成失败时请勿使用残缺的表。此测试平时被忽略，执行后请确认输出为 `1 passed`。

## Table format · 色表格式

Each of the four intents starts with saturated red (0%, 100%, 100%, 0%),
followed by 9⁴ CMYK combinations from 0% to 100% in 12.5% steps.
Cyan changes fastest, then magenta, yellow and black. Intent IDs 0 through 3
mean perceptual, relative colorimetric, saturation and absolute colorimetric.
Both ends use double precision. Optimization and pixel caching are disabled.
Only relative colorimetric uses black point compensation.

每种意图先写饱和红，再按青、品红、黄、黑从快到慢遍历九档网格。
四组依次为感知、相对比色、饱和度和绝对比色。仅相对比色开启黑点补偿。
输入与输出均为双精度，关闭优化和像素缓存。

The 26,248 rows contain four space-separated integers `intent r g b`.
RGB components are rounded after multiplying by 255. Signed out-of-range
values are preserved for the Rust test to clip. The original test allows
at most six differing pixels per intent with a maximum channel gap of one.

共 26,248 行。每行四个整数，以单个空格分隔。RGB 乘 255 后四舍五入，
保留超出显示范围的有符号数值，由 Rust 测试截断。原测试每种意图最多允许
六个像素有差异，单通道最大偏差为一。
