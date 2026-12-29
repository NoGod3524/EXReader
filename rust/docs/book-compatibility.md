# Book API comparison · 电子书接口对照

Run [compare_books.py](../crates/exreader-abi/tools/compare_books.py)
manually from the repository root with 64-bit Python 3.11+ on Windows.
Build the reference and candidate separately against the same public
headers. Supply trusted DLLs and their runtime dependencies. The tool accepts
relative and absolute paths. It checks the ABI version in
[version.h](../../include/exr/version.h) and starts a fresh process for
each DLL. It reuses the repository's [ctypes bindings](../../tests/book_formats.py).

在仓库根目录用 64 位 Windows Python 3.11 或更高版本手动运行。请分别构建
使用同一套公开头文件的基准库和候选库，并确保两个 DLL 及其运行时依赖可信。
可传相对路径或绝对路径。工具按头文件核对 ABI 版本，每个 DLL 各用一个进程。

```powershell
$tool = 'rust/crates/exreader-abi/tools/compare_books.py'
$ref = 'path/to/reference/exreader.dll'
$new = 'rust/target/debug/exreader_abi.dll'
python -B $tool --reference $ref --candidate $new --output rust/target/book-report.json
if ($LASTEXITCODE) { throw "Book comparison failed ($LASTEXITCODE)" }
```

Replace `$ref` with the reference DLL path. Omit `--output` to print JSON
to stdout. A named report must be a new file. The exit code is zero only
when both runs complete and agree on every selected case. A missing
fixture, ABI mismatch, worker error or timeout fails the run. A difference
also returns nonzero and produces a report. The default timeout is 120
seconds per DLL. Set `--timeout` to change it.

将 `$ref` 换成基准 DLL 路径。不传 `--output` 时，JSON 写到标准输出。
指定报告文件时须使用新文件名。所有用例完成且一致才返回零。样本缺失、
ABI 不匹配、进程异常或超时均返回非零。对照发现差异时也返回非零并输出报告。
每个 DLL 默认限时 120 秒，可通过 `--timeout` 调整。

## Scope · 对照范围

| Calls / 接口 | Cases / 项数 | Compared / 比较内容 |
| --- | ---: | --- |
| `exr_publication_open`, parts, load, navigation, TOC | 412 | Open and load statuses, ordered part metadata, UTF-8 text, authored navigation and effective TOC / 打开与分章读取状态、章节顺序和元数据、正文、原始导航及有效目录 |
| `exr_document_open` | 60 | Open status and UTF-8 text / 打开状态和正文 |
| Publication input contracts / 输入契约 | 44 | Typed bytes, empty input, path dispatch, aliases, 17-byte short reads, cancellation, I/O failure, cleared outputs and release counts / 指定格式、空输入、路径分派、扩展名别名、短读、取消、读取失败、输出清零及释放次数 |

The [fixed list](../crates/exreader-abi/tools/book_fixtures.txt) contains
353 EPUBs, 41 AZW3s, 12 MOBIs and two each of FB2, HTML and DOCX. The document
check reuses the 59 non-EPUB files and adds `sample.txt`. Some cases exercise
expected rejections and deferred part errors. Check `open_statuses` and
`load_statuses` alongside `differing_cases`. Agreement with the reference
does not validate every input or measure rendering, pagination or performance.

清单含 353 个 EPUB、41 个 AZW3、12 个 MOBI，另有 FB2、HTML 和 DOCX 各 2 个。
文档测试复用 59 个非 EPUB 样本，另加 `sample.txt`。部分场景检查拒绝输入或
分章加载时报错。请同时查看 `open_statuses`、`load_statuses` 和
`differing_cases`。本项只对照上述接口，不测绘制、分页或性能。

## Diagnostics and limits · 诊断与限制

Each difference names the repository fixture or input case and includes a
count and the first 12 differing fields. Part and entry indices start at
zero. Text comparisons use SHA-256 over the original bytes. The additional
`line_breaks`, `whitespace` and `content` classifications never suppress
a difference. Reports omit book text, native diagnostic strings and machine
paths. Scratch files live under `rust/target/` during each run.

每条差异给出仓库样本名或输入用例名、差异总数和前 12 个不同字段。
章节和目录索引从零开始。正文按原始 UTF-8 字节计算 SHA-256。仅换行、
其他空白和内容变化分别标记，三类均计为差异。报告不含正文、引擎诊断原文或
本机路径。临时文件位于 `rust/target/`。

Only repository fixtures are accepted. The tool rejects files above
2,000,000 bytes and ZIP inputs above 90 members or 2,000,000 declared
uncompressed bytes. It requires fewer than 1,024 parts, 10,000 entries
per navigation list or TOC, and 4,000,000 text bytes per returned document.
Worker result files are capped at 16 MiB. These are test limits.

工具只读取指定仓库样本。单个文件最多 2,000,000 字节，ZIP 最多 90 个成员，
声明解压总量最多 2,000,000 字节。分章数须小于 1,024，导航和目录条目各少于
10,000，单份文档正文少于 4,000,000 字节。单进程结果文件上限为 16 MiB。
这些数值只用于本次对照。

## Random layouts · 随机排版

[compare_layouts.py](../crates/exreader-abi/tools/compare_layouts.py) lays out
generated EPUB documents with both DLLs. It compares pages, lines, boxes and
glyphs within 0.02 pixels. A seed always yields the same document, and
`--shrink` reduces a differing one to the markup that matters. No book is read.

该工具用两个 DLL 排版随机生成的 EPUB，比较页、行、框和字形，容差 0.02 像素。
同一种子总是生成同一文档。`--shrink` 会把有差异的文档缩减到关键标记。不读取任何书籍。

```powershell
$tool = 'rust/crates/exreader-abi/tools/compare_layouts.py'
$font = 'C:/Windows/Fonts/msyh.ttc'
python -B $tool --reference $ref --candidate $new --font $font --features vertical,ruby,table
```

Repeat `--font` for a fallback list, with `FILE@1` for another face of a
collection. `--paged` uses a pager instead of the whole layout. The generator
leaves out two intended differences. Ruby in right-to-left paragraphs follows
the order of CSS in Rust, and neighbouring combined cells do not shape each
other. Both DLLs run in the tool's own process, so a crash ends the run.

`--font` 可重复，按顺序回退，`文件@1` 选择字体集合中的其他字面。`--paged` 改用分页器。
生成器避开两处有意的差异：从右到左段落中的注音在 Rust 中按 CSS 排序，
相邻的纵中横单元互不影响字形。两个 DLL 都在工具进程内运行，崩溃会中止对照。

### Repeat the same comparison · 固定样本复测

Pass `--output` to save the failing seeds. On the next run, keep the same
reference, settings and font files in fallback order. Use `--baseline` to
list which seeds were fixed, which newly differ, and which still differ.
Both runs need a complete report. A change to the generated documents, page
settings, fonts, tolerance or observed reference output invalidates the
comparison. A DLL rebuild with identical reference results is fine.

用 `--output` 保存差异种子，复测时以 `--baseline` 指定首轮报告。
两轮都要跑完。样本、页面设置、字体文件或顺序、容差、原版实测结果发生变化，
工具会拒绝比较。即使差异总数相同，也能查到具体修复和新增的差异。

For a guarded run, place both DLLs and the temporary reports in the same
managed task. Set `$old` and `$new` to the two Rust builds.

```powershell
$common = @('--reference', $ref, '--font', 'bindings/assets/NotoSans-Regular.ttf',
            '--font', 'C:/Windows/Fonts/msyh.ttc', '--first', '0', '--count', '3000')
$base = Join-Path $env:EXR_QA_DIR 'layout-old.json'
$out = Join-Path $env:EXR_REPORT_DIR 'layout-new.json'
python -B $tool @common --candidate $old --output $base
if (-not (Test-Path -LiteralPath $base)) { throw 'Missing layout baseline' }
python -B $tool @common --candidate $new --baseline $base --output $out
```

`matched_layouts` counts successful layouts only. `agreed_errors` counts
matching rejections. `reference_only` and `candidate_only` specify which
engine returned a layout. Losing a candidate layout is a regression even
when the reference also rejects that document. The command exits nonzero
for a regression or any outstanding difference, including a pre-existing one.

`matched_layouts` 只统计双方成功排版且结果一致的样本。双方返回相同错误的样本
归入 `agreed_errors`。`reference_only` 和 `candidate_only` 分别表示仅原版或仅候选版
能排版。候选版原先能排版、现在拒绝的样本计入回归，即使原版也拒绝这个样本。
存在回归或任何未消除的差异时，命令都返回非零退出码。
