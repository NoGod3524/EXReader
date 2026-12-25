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
