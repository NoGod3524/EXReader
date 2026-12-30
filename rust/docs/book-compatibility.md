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
paths. Scratch files live under `CARGO_TARGET_DIR` during each managed run.
If unset, the tool falls back to `rust/target/`.

每条差异给出仓库样本名或输入用例名、差异总数和前 12 个不同字段。
章节和目录索引从零开始。正文按原始 UTF-8 字节计算 SHA-256。仅换行、
其他空白和内容变化分别标记，三类均计为差异。报告不含正文、引擎诊断原文或
本机路径。受管运行时，临时文件位于 `CARGO_TARGET_DIR` 下。未设置该变量时
工具使用 `rust/target/`。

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
when the reference also rejects that document. When both reports include
a Rust-only layout, the tool checks its exact projected text and page records
against the saved SHA-256 digest. Older reports without that digest can
only establish whether the document still opens. The command exits nonzero
for a regression or any outstanding difference, including a pre-existing one.

`matched_layouts` 只统计双方成功排版且结果一致的样本。双方返回相同错误的样本
归入 `agreed_errors`。`reference_only` 和 `candidate_only` 分别表示仅原版或仅候选版
能排版。候选版原先能排版、现在拒绝的样本计入回归，即使原版也拒绝这个样本。
对仅 Rust 能排版的文档，工具还会用 SHA-256 比较两次生成的正文和逐页记录。
旧报告缺少该摘要时，只能判断文档能否继续打开。存在回归或任何未消除的差异时，
命令都返回非零退出码。

### Whole-book and page-by-page checks · 整书与分页复测

Use the bundled Noto Sans followed by Microsoft YaHei, face 0, with all
generator features enabled. Run seeds 0–14999 in blocks of 3,000 and
15000–19999 in one further block. Run each block both with and without
`--paged`. Compare the status codes even when both libraries reject the
book. For seeds 519, 945, 1701, 3820, 9803, 10494, 15025, 15654, 16303
and 16691 the native SDK rejects the book and Rust produces pages. Keep
them visible in the report and compare the projected text, page boundaries,
lines, boxes and glyphs with the previous Rust SDK.

字体依次使用仓库提供的 Noto Sans 和微软雅黑第 0 号字面。启用生成器的全部特性，
种子 0～14999 每 3000 份一组，15000～19999 单独一组。每组各做一次整书和分页
对照。双方都拒绝时仍须核对错误码。上列 10 份原版拒绝的样本在 Rust 中应继续
可读。报告保留这 10 份差异，另与前一版 Rust 逐项核对投影正文、分页边界、行、
布局框和字形。

On Windows x64 release builds (`09b150a17e30` native reference vs `80e2aa977217`
Rust candidate), both whole-book and paged runs across seeds 0–19999 recorded
`8,719` `matched_layouts`, `11,271` `agreed_errors`, the `10` expected
`candidate_only` Rust layouts above, `0` differing error codes, and `0`
unexpected layout discrepancies (including vertical-lr table float bidi seed
1212). `compare_books.py` recorded `0` differing cases across all 412
publications, 60 documents and 44 input contracts, and `compare_extreme.py`
recorded `198` `matched_layouts`, `250` `agreed_errors`, `8` expected
`candidate_only` (>8,192-scalar unbroken words) and `0` failures.

### Extreme inputs and timing · 极端输入与耗时

Run these commands in the managed verification script at the repository root.
Use a fresh report path each time. The timing comparison adds Arial for the
Arabic and Hebrew runs.

以下命令在受管验证脚本中从仓库根目录执行。每次使用新的报告路径。
计时测试额外加入 Arial，供阿拉伯文和希伯来文使用。

```powershell
$tools = 'rust/crates/exreader-abi/tools'
$common = @('--reference', $ref, '--candidate', $new,
            '--font', 'bindings/assets/NotoSans-Regular.ttf',
            '--font', "$env:WINDIR/Fonts/msyh.ttc")
python -I -B "$tools/compare_extreme.py" @common --output "$env:EXR_QA_DIR/extreme.json"
python -I -B "$tools/benchmark_reflow.py" @common --font "$env:WINDIR/Fonts/arial.ttf" --runs 7 --output "$env:EXR_QA_DIR/reflow-ms.json"
python -I -B "$tools/benchmark_reflow.py" --reference $ref --candidate $new --font bindings/assets/NotoSans-Regular.ttf --chapter-windows --runs 5 --output "$env:EXR_QA_DIR/chapters.json"
```

`compare_extreme.py` compares whole layouts and individual pages for generated
EPUB and MOBI documents and the repository's MOBI and KF8/AZW3 fixtures.
It covers deep inline trees, raw and PalmDOC records split inside UTF-8
scalars, HUFF dictionaries and section boundaries. Each readable pair must
match on projected text, pages, lines, boxes and glyphs within 0.02 pixels.
Matching error codes are counted separately. For an unbroken Latin word
with or without U+2060 word joiners, Rust must return the original text
and glyphs. A Rust-only layout passes only when both engines return that
text and the reference reports `EXR_LIMIT` for a shaping segment longer
than its stated scalar limit. At 8,192 scalars, these eight results across
two formats and two modes stay in the report.

`compare_extreme.py` 对生成的 EPUB、MOBI 和仓库内的 MOBI、KF8/AZW3 样本做
整书与逐页对照，覆盖深层内联标签、跨原始记录或 PalmDOC 记录的 UTF-8 字符、
HUFF 字典和分章边界。双方可读时核对投影正文、页、行、框和字形，坐标容差为
0.02 像素。双方返回相同错误码的样本单独统计。连续拉丁字母组成的长词，无论
有无 U+2060 连接符，Rust 都必须返回原文和字形。只有双方正文都与原文一致，
且原版明确因文本超出其报告的塑形标量数上限而返回 `EXR_LIMIT` 时，才允许
仅 Rust 排版成功。原版上限为 8,192 个 Unicode 标量时，两种格式、两种模式
下的这八项结果仍保留在差异表内。

`benchmark_reflow.py` alternates library order and reports a timing ratio
only when page records and counts agree. The two `-first` cases stop after
one page. The `large-cell` case reads four pages of the large fixed-table
fixture. The remaining cases produce the full layout. These timings
exclude rendering. The chapter window check below uses a separate API.

`benchmark_reflow.py` 交替运行两个库，确认分页记录和数量一致后才计算耗时比。
两项以 `-first` 结尾的测试只排第一页，`large-cell` 排大表格样本的前四页，
其余测试排完整本。计时不含绘制。下文的章节窗口测试使用独立接口。

### Chapter window reuse · 章节窗口复用

`benchmark_reflow.py --chapter-windows` compared Windows x64 release builds of
SDK 3.42.0 in two independent runs. The Rust candidate reuses a projected text
node and shapes ordinary ASCII prose in smaller batches. The DLL SHA-256
prefixes were `21e5d7cc4b8d` for the candidate, `760a4e70cc69` for the native
reference and `e3eddbaa29f6` for Rust before these changes.

在 Windows x64 上使用 `benchmark_reflow.py --chapter-windows` 分两次对照
SDK 3.42.0 的发布构建。Rust 候选版复用已投影的正文节点，并分小批处理普通
ASCII 文段的字形。三个 DLL 的 SHA-256 前 12 位分别为候选版 `21e5d7cc4b8d`、
原版 `760a4e70cc69` 和改动前的 Rust 版 `e3eddbaa29f6`。

Each EPUB contains one paragraph with `p{margin:0}`. Repeat
`The river was clear and the wind was mild.` followed by one space and truncate
to the input size. Use Noto Sans Regular, a 480 × 700 page, 16 px margins,
17 px type, 1.45 line spacing and 4 px paragraph spacing. Open the publication
before timing. Start at `exr_publication_pager_create` with default chapter options
and call `exr_pager_next` through the end of the chapter.

每个 EPUB 只有一个段落，设置 `p{margin:0}`。将上面的英文句子连同末尾一个空格
重复并按输入字节数截断。使用 Noto Sans Regular，页面 480 × 700，页边距
16 像素，字号 17 像素，行距 1.45 倍，段距 4 像素。先打开出版物，再从使用默认
章节选项的 `exr_publication_pager_create` 开始计时，调用 `exr_pager_next` 直到读完。

| Baseline → candidate 基准版 → 候选版 | Input 原文 | Pages 页数 | Median ms 耗时中位数 | Peak workspace bytes 工作区峰值字节数 |
| --- | ---: | ---: | ---: | ---: |
| Native → Rust | 64 KiB | 46 | 46.5 → 30.8 | 431,945 → 407,728 |
| Native → Rust | 128 KiB | 91 | 101.3 → 57.3 | 759,625 → 473,265 |
| Native → Rust | 256 KiB | 181 | 203.2 → 127.7 | 1,414,985 → 663,083 |
| Earlier Rust → Rust | 64 KiB | 46 | 56.1 → 19.9 | 736,689 → 407,728 |
| Earlier Rust → Rust | 128 KiB | 91 | 143.6 → 44.7 | 802,225 → 473,265 |
| Earlier Rust → Rust | 256 KiB | 181 | 386.2 → 70.5 | 933,297 → 663,083 |

Compare times within each row. After one warm-up per build, the benchmark
alternated the order over three timed runs. It reports the median elapsed time
and the largest `peak_parse_workspace_bytes` from `exr_pager_chapter_statistics`.
The Rust workspace estimate includes reserved decoding and shaping space.
All builds matched on page records and projected sizes of 65,535, 131,072
and 262,144 bytes. No pager created a full chapter snapshot.

耗时按行比较。每个构建预热一次，再交替计时三轮。表中取耗时中位数，以及
`exr_pager_chapter_statistics` 返回的 `peak_parse_workspace_bytes` 最大值。
Rust 工作区估算包含为解码和字形处理预留的空间。三个构建的逐页记录一致，
投影正文依次为 65,535、131,072 和 262,144 字节，均未创建完整章节快照。
