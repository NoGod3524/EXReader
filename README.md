# EXReader

**EXReader is a lightweight, MIT-licensed, cross-platform C11 document engine for native and WebAssembly applications.** Render a PDF to RGBA, place selectable text over it, or paginate an EPUB at the size of your window.

**EXReader 是一款轻量、跨平台的 C11 文档引擎，采用 MIT 许可，可用于原生和 WebAssembly 应用。** 它可以把 PDF 渲染成 RGBA 图像，在图上叠加可选文字，或根据窗口大小为 EPUB 分页。

[Documentation](docs/README.md) · [EXReader 2.0 apps (中文)](docs/EXREADER-2.md) · [Candidate review](docs/reports/PRODUCTION_READINESS_REPORT.md) · [Offline install checks](docs/RELEASE_READINESS.md) · [New PDF corpus](docs/validation/INDEPENDENT_ENGINE_BENCHMARK.md) · [Integration feedback](CONTRIBUTING.md)

[项目目录与文档](docs/README.md) · [EXReader 2.0 客户端上手指南](docs/EXREADER-2.md) · [候选版本评审](docs/reports/PRODUCTION_READINESS_REPORT.md) · [离线安装验证](docs/RELEASE_READINESS.md) · [新增 PDF 测试集](docs/validation/INDEPENDENT_ENGINE_BENCHMARK.md) · [接入反馈](CONTRIBUTING.md)

On the Windows candidate, 1,649 of 2,000 new PDFs rendered every page. Test your own documents and keep a fallback, especially for engineering drawings and textbooks. Earlier performance tables below describe their original builds and samples.

Windows 候选版在 2,000 份新增 PDF 中完整渲染了 1,649 份的所有页面。建议用自己的文档实测并保留备用方案，尤其要留意工程图纸和教材。下文较早的性能数据对应当时的构建和样本。

[Try the lab](#try-the-render-lab) · [Measurements](#measured-results) · [Quickstarts](#quickstarts) · [C API](docs/API.md) · [WebAssembly](wasm/README.md) · [Native SDK reference](#native-sdk-reference) · [MIT](LICENSE)

[体验渲染实验室](#try-the-render-lab) · [实测结果](#measured-results) · [快速开始](#quickstarts) · [C 接口](docs/API.md) · [WebAssembly](wasm/README.md) · [原生 SDK 技术参考](#native-sdk-reference) · [MIT 许可](LICENSE)

<a id="try-the-render-lab"></a>

## Try the render lab · 体验渲染实验室

From the checkout, run the Python 3.10+ server and open the loopback URL it prints.

在仓库根目录用 Python 3.10 或更高版本启动服务器，打开终端输出的本地回环地址。

```sh
python showcase/server.py --port 0
```

The checkout includes both renderers, Workers, fonts and PDFs. No build, CDN or internet connection is needed. On Windows x64, [Start-Showcase.cmd](showcase/Start-Showcase.cmd) also opens a dedicated browser for process-tree memory sampling. The [overview](showcase/landing.html) opens directly from disk. The interactive reader uses HTTP for module Workers.

仓库自带两个渲染器、Worker、字体和 PDF，无需构建、CDN 或网络连接。Windows x64 用户也可以运行 [Start-Showcase.cmd](showcase/Start-Showcase.cmd) 打开独立浏览器，采样整个进程树的内存占用。[概览页](showcase/landing.html)可直接从磁盘打开。交互式阅读器通过 HTTP 加载模块 Worker。

![EXReader rendering the vector atlas in a WebAssembly Worker, with page geometry and extracted text available in the inspector · EXReader 在 WebAssembly Worker 中渲染矢量图集，检查器中可查看页面几何信息和提取的文字](showcase/reader.png)

- **Read** the vector atlas or drop your own PDF. Zoom with the toolbar or Ctrl/⌘ + wheel. Select text, jump to bookmarks and inspect page bounds, rotation, links and metadata.<br>
  **阅读（Read）** 可打开矢量图集，也可拖入自己的 PDF。用工具栏或 Ctrl/⌘ + 滚轮缩放，选中文字，跳到书签，查看页面边界、旋转角度、链接和元数据。
- **Try a form** opens [Field notes](showcase/samples/interactive/field-notes.pdf). Change the station, tide or checkbox, click **Apply**, then **Save copy**. The file keeps the original bytes and appends an incremental revision.<br>
  **试填表单（Try a form）** 会打开[野外记录表](showcase/samples/interactive/field-notes.pdf)。修改站点、潮汐或复选框后，依次点 **Apply（应用）** 和 **Save copy（保存副本）**。副本保留原文件字节，并在末尾追加增量修订。
- **Compare with PDF.js** runs both engines on the same bytes at 640 px, with synchronized previews, a pixel-difference overlay, timings and a downloadable JSON record. Browser memory counters are labeled by scope. Files you choose and edits stay in the tab. Only the three original bundled samples can use the optional loopback DLL, by sample name.<br>
  **与 PDF.js 对比（Compare with PDF.js）** 使用相同的文件数据和 640 px 渲染宽度，提供同步预览、像素差异叠图、耗时和可下载的 JSON 记录。浏览器内存指标会标出统计范围。自选文件和编辑内容都留在当前标签页。只有三个原装示例可以按样本名调用可选的本地回环 DLL。

To produce a self-contained static site, run `python showcase/build_pages.py` and serve `build/pages-showcase/` over localhost or HTTPS. No native library is required.

运行 `python showcase/build_pages.py` 可生成独立静态站点。通过 localhost 或 HTTPS 提供 `build/pages-showcase/` 目录即可，无需原生库。

<a id="measured-results"></a>

## Measured results · 实测结果

The [1,000-document comparison](#exreader-and-pdfjs) covers every page in the public sample. The [zoom checks](tools/hell_corpus/wild/zoom.md) cover cropped views of large figures. The three bundled examples below use a previous module and time the first page only.

[千份文档对比](#exreader-and-pdfjs)覆盖公开样本的全部页面。[缩放测试](tools/hell_corpus/wild/zoom.md)检查大型图形的局部视图。下方三个自带示例使用早期模块，仅计时到首屏渲染完成。

Across the three bundled PDFs, PDF.js 6.5.438 took **2.18×–7.13×** as long as EXReader WASM to open the file and render page one at 640 px. Totals and ratios use the sum of the open and first-render medians before rounding. The [30 raw measurements](showcase/evidence/web-bench.json) cover five interleaved pairs per sample, recorded on 2026-12-12 UTC.

在这三份 PDF 上，PDF.js 6.5.438 打开文件并以 640 px 渲染首页的耗时是 EXReader WASM 的 **2.18–7.13 倍**。总耗时和倍数按打开与首屏渲染两项中位数之和计算，最后四舍五入。[30 条原始记录](showcase/evidence/web-bench.json)来自每个样本五组交错测试，时间为 2026 年 12 月 12 日（UTC）。

| Sample<br>样本 | EXReader WASM open + render<br>打开与渲染 | PDF.js 6.5.438 open + render<br>打开与渲染 | Time ratio<br>耗时比 | Peak RSS, EXReader / PDF.js<br>峰值常驻内存 |
| --- | ---: | ---: | ---: | ---: |
| [Vector atlas](showcase/samples/atlas.pdf) · 16 pages<br>矢量图集，16 页 | 4.39 + 85.26 ms | 73.99 + 121.61 ms | 2.18× | 81.1 / 102.2 MiB |
| [NIST standard](showcase/samples/shs.pdf) · 36 pages<br>NIST 标准，36 页 | 10.43 + 71.68 ms | 106.31 + 205.03 ms | 3.79× | 91.9 / 106.3 MiB |
| [Interference field](showcase/samples/stream.pdf) · 1 page<br>干涉场，1 页 | 11.21 + 277.36 ms | 101.09 + 1956.25 ms | 7.13× | 87.3 / 297.6 MiB |

Each measurement used a fresh Node 24.19.0 process on Windows 11 x64 with an Intel Core Ultra 7 256V. CPU utilization on this shared host averaged 99.9% in the five seconds before the run and 100% in the five seconds after it. The [December 11 parity study](https://github.com/NoGod3524/EXReader/blob/f9ec4f5a532eacf902a9b61d7b4d953c23f1e08c/PDFJS_PARITY_REPORT.md#web-delivery-and-performance) measured 2.30×–7.58× on the same inputs.

每次测量都在搭载 Intel Core Ultra 7 256V 的 Windows 11 x64 电脑上启动新的 Node 24.19.0 进程。这台共享主机在测试前后各五秒的平均 CPU 利用率分别为 99.9% 和 100%。[12 月 11 日的对照测试](https://github.com/NoGod3524/EXReader/blob/f9ec4f5a532eacf902a9b61d7b4d953c23f1e08c/PDFJS_PARITY_REPORT.md#web-delivery-and-performance)在同一组文件上测得 2.30–7.58 倍的耗时比。

Timing starts after imports and initialization. PDF.js includes page acquisition and `@napi-rs/canvas` 1.0.13 readback. Peak RSS includes Node and its libraries. The browser lab measures a fresh full-document run on your machine.

导入和初始化后开始计时。PDF.js 的计时包含获取页面和用 `@napi-rs/canvas` 1.0.13 回读像素。峰值常驻内存（RSS）包含 Node 及其依赖库。浏览器实验室会在你的设备上重新测试整份文档。

[Reproduce the Node study](wasm/README.md#reproduce-the-node-benchmark) · [Benchmark source](tools/pdf_web_bench.mjs) · [Earlier browser study on a different build](docs/reports/SHOWCASE_REPORT.md)

[复现 Node 测试](wasm/README.md#reproduce-the-node-benchmark) · [基准测试源码](tools/pdf_web_bench.mjs) · [其他构建的早期浏览器测试](docs/reports/SHOWCASE_REPORT.md)

The table below records the earlier [parity build](https://github.com/NoGod3524/EXReader/blob/f9ec4f5a532eacf902a9b61d7b4d953c23f1e08c/PDFJS_PARITY_REPORT.md). The [follow-up](docs/reports/PDFJS_PARITY_REPORT.md#first-page-comparison) matched normalized text on all 40 pages, including 36 without text, and matched every pixel on 34. For the current module size and corpus checks, see [Web delivery](wasm/README.md#size-and-streaming-checks) and [EXReader and PDF.js](#exreader-and-pdfjs).

下表记录[早期对照构建](https://github.com/NoGod3524/EXReader/blob/f9ec4f5a532eacf902a9b61d7b4d953c23f1e08c/PDFJS_PARITY_REPORT.md)的结果。[后续复测](docs/reports/PDFJS_PARITY_REPORT.md#first-page-comparison)中，40 页的归一化文字全部一致，其中 36 页没有文字， 34 页逐像素一致。当前模块大小和测试集验证见 [Web 分发](wasm/README.md#size-and-streaming-checks)和 [EXReader 与 PDF.js 对比](#exreader-and-pdfjs)。

| Check<br>测试项 | Verified scope<br>已验证范围 |
| --- | --- |
| [Web delivery](https://github.com/NoGod3524/EXReader/blob/f9ec4f5a532eacf902a9b61d7b4d953c23f1e08c/PDFJS_PARITY_REPORT.md#web-delivery-and-performance)<br>Web 分发 | **831,780 bytes Brotli** (831.78 kB), 2,234,743 raw WASM bytes. Includes mbedTLS PDF crypto, LittleCMS ICC, OpenJPEG JPX and AcroForm editing. JS and fonts are separate.<br>Brotli 压缩后 **831,780 字节**（831.78 kB），原始 WASM 为 2,234,743 字节。包括 mbedTLS PDF 加密支持、LittleCMS ICC、OpenJPEG JPX 和 AcroForm 编辑。JS 和字体单独提供。 |
| [Visual and text comparison](https://github.com/NoGod3524/EXReader/blob/f9ec4f5a532eacf902a9b61d7b4d953c23f1e08c/PDFJS_PARITY_REPORT.md#measured-compatibility)<br>图像与文字对照 | Native and WASM both rendered **40/40** first pages at 320 px. **38/40** normalized text matches, mean page SSIM **0.993323**, **482,510 / 2,779,840** unequal RGB pixels. The set includes 32 generated documents.<br>原生版与 WASM 均以 320 px 渲染了 **40/40** 个首页。归一化文字 **38/40** 一致，平均页面 SSIM 为 **0.993323**，RGB 像素中有 **482,510 / 2,779,840** 不一致。样本含 32 份生成文档。 |
| [Native validation](https://github.com/NoGod3524/EXReader/blob/f9ec4f5a532eacf902a9b61d7b4d953c23f1e08c/PDFJS_PARITY_REPORT.md#build-and-robustness-evidence)<br>原生验证 | **601/601** Windows x64 Release CTests with fuzz targets enabled and AVIF off. **84/84** targeted MSVC AddressSanitizer tests passed.<br>Windows x64 Release 开启模糊测试目标、关闭 AVIF，CTest 通过 **601/601**，MSVC AddressSanitizer 专项通过 **84/84**。 |
| [SDK contract](https://github.com/NoGod3524/EXReader/blob/f9ec4f5a532eacf902a9b61d7b4d953c23f1e08c/PDFJS_PARITY_REPORT.md#build-and-robustness-evidence)<br>SDK 接口契约 | **502/502** public C APIs matched documentation, declarations and binary exports. **396/396** frozen ABI names passed the compatibility check.<br>**502/502** 个公开 C 接口的文档、声明和二进制导出一致。**396/396** 个已冻结的 ABI 名称通过兼容检查。 |

<a id="environment-bound-ci"></a>

### Environment-bound CI · 按运行环境核验的持续集成

The [E1 reading gate](.github/workflows/reading-perf-e1.yml) measures the installed native SDK on eight verified documents in five fresh processes each. It checks page, text and position signatures and applies frozen latency and memory budgets on [registered runner environments](tests/reading_real_e1/environments.json). Unmatched environments are advisory. [Baseline run 48910474259](https://github.com/NoGod3524/EXReader/actions/runs/48910474259) · [Same-environment calibration run 48912147419](https://github.com/NoGod3524/EXReader/actions/runs/48912147419) · [Budget and review rules](docs/validation/PERF-BASELINE-POLICY.md#owner-decision-update-2026-12-11)

[E1 阅读性能检查](.github/workflows/reading-perf-e1.yml)在安装后的原生 SDK 上测试 8 份已验证文档，每份启动 5 个独立进程。检查页面、文字和位置签名，并对[已登记的运行环境](tests/reading_real_e1/environments.json)执行固定的延迟与内存预算。其他环境的结果仅供参考。[基线记录 48910474259](https://github.com/NoGod3524/EXReader/actions/runs/48910474259) · [同环境校准 48912147419](https://github.com/NoGod3524/EXReader/actions/runs/48912147419) · [预算与评审规则](docs/validation/PERF-BASELINE-POLICY.md#owner-decision-update-2026-12-11)

<a id="architecture"></a>

## Architecture · 架构

```mermaid
flowchart LR
    PDF["PDF bytes · PDF 数据"] --> Fixed["C11 fixed pages · C11 固定页<br/>exr_pdf"]
    PDF --> Edit["exr_pdf_edit<br/>Incremental revisions · 增量修订"]
    Books["EPUB · HTML · TXT"] --> Reflow["C11 layout and pagination · 排版分页<br/>exr_core"]
    Fixed --> API["Native C API · 原生 C 接口"]
    Edit --> API
    Reflow --> API
    API --> Hosts["C / C++ · Swift · JNI"]
    Fixed --> Bridge["PDF WASM bridge · WASM 桥接"]
    Edit --> Bridge
    Bridge --> JS["ES module · ES 模块<br/>Direct or Worker · 直接调用或 Worker"]
    JS --> Web["Canvas · DOM layers（文档图层） · Node"]
```

The [native SDK](docs/ARCHITECTURE.md) can be linked as individual static components or a shared library. Windows, Linux and Apple desktop builds use the same public C interface. The [platform record](docs/READING-PLATFORMS.md) distinguishes installed SDK checks from host and device coverage.

[原生 SDK](docs/ARCHITECTURE.md)可按需链接独立静态组件，也可链接共享库。Windows、Linux 和 Apple 桌面端使用相同的公开 C 接口。[平台记录](docs/READING-PLATFORMS.md)分开列出安装后 SDK、宿主和设备的验证范围。

<a id="exreader-and-pdfjs"></a>

## EXReader and PDF.js · EXReader 与 PDF.js 对比

The [integrated comparison](tools/hell_corpus/wild/integration/README.md) covers **1,000 public PDFs and all 13,550 pages**. Native, Node WASM, Chrome and Firefox returned matching page pixels and normalized text across the six EXReader configurations. The [raw text audit](tools/hell_corpus/wild/unicode/compose.md) found 811 replacement characters with Liberation Sans alone, 74 with five reference faces and 41 with seven. The seven-face run had no NUL characters. All fonts were supplied explicitly. The [original blind sample](tools/hell_corpus/wild/tables.md#next-500-pdfs-blind-sample) and the separate [472-file benchmark](docs/validation/PDFJS_200_BENCHMARK.md) report their own inputs and failures.

[综合对比](tools/hell_corpus/wild/integration/README.md)覆盖 **1,000 份公开 PDF 的全部 13,550 页**。EXReader 在原生版、Node WASM、Chrome 和 Firefox 共六种配置下，页面像素与归一化文字均一致。[原始文字检查](tools/hell_corpus/wild/unicode/compose.md)发现，仅用 Liberation Sans 时有 811 个替换字符，改用五款参考字体后降至 74 个，七款时为 41 个。使用七款字体时没有 NUL 字符。所有字体都显式提供。[最初的盲测样本](tools/hell_corpus/wild/tables.md#next-500-pdfs-blind-sample)与[另一次 472 份文件的测试](docs/validation/PDFJS_200_BENCHMARK.md)各自列出输入和失败记录。

The [browser results](tools/hell_corpus/wild/integration/README.md#full-browser-runs) measure direct WASM, a dedicated Worker and PDF.js in Chrome and Firefox. Across the 999 public files with complete trials in all modes, median open and full-document render times were **180.41 / 180.54 / 357.30 ms** in Chrome and **185.22 / 193.18 / 336.26 ms** in Firefox, respectively. All EXReader trials were stable. Chrome PDF.js returned varying pixels on 141 files and failed the white-background check on one page. The report also gives paired results for the 858 files stable in every configuration. See the separate [56-file study](tools/hell_corpus/wild/integration/README.md#paint-controls) for gradients, vectors, CMYK mesh and function shading, and the [earlier browser run](tools/hell_corpus/wild/browser/README.md) for historical measurements.

[浏览器对比](tools/hell_corpus/wild/integration/README.md#full-browser-runs)在 Chrome 和 Firefox 中依次测试直接调用 WASM、独立 Worker 和 PDF.js。999 份完成全部模式测试的公开文件中，打开并渲染全文的耗时中位数在 Chrome 上依次为 **180.41 / 180.54 / 357.30 ms**，在 Firefox 上为 **185.22 / 193.18 / 336.26 ms**。EXReader 各次结果稳定。Chrome 下的 PDF.js 有 141 份文件多次渲染的像素不同，另有 1 页未通过白底检查。报告还对全部配置均稳定的 858 份文件做了配对比较。渐变、矢量、CMYK 网格和函数着色见[另一次 56 份文件的测试](tools/hell_corpus/wild/integration/README.md#paint-controls)，历史记录见[早期浏览器测试](tools/hell_corpus/wild/browser/README.md)。

| Capability<br>能力 | EXReader | PDF.js 6.5.438 |
| --- | --- | --- |
| Host<br>宿主 | C11 SDK, Swift/JNI bridges, PDF WASM for browser or Node<br>C11 SDK、Swift/JNI 桥接，可在浏览器或 Node 中运行的 PDF WASM | JavaScript PDF library, browser Worker and canvas, Node with a canvas backend<br>JavaScript PDF 库，浏览器使用 Worker 和画布，Node 搭配画布后端 |
| Rendering<br>渲染 | RGBA pages or native viewport tiles. Host supplies fallback fonts.<br>RGBA 页面或原生视口分块。后备字体由宿主提供。 | Page viewport and canvas render tasks. The lab uses the packaged fonts and codecs.<br>页面视口和画布渲染任务。实验室使用随包字体与编解码器。 |
| Text and navigation<br>文字与导航 | UTF-8 ranges, glyph and word quads, optional column and bidirectional reading order, links and outlines<br>UTF-8 范围、字形和单词四边形、可选的分栏与双向阅读顺序、链接和大纲 | Text content and DOM layers, annotations, outline and page-label APIs<br>文字内容与 DOM 图层、标注、大纲和页码标签接口 |
| Forms<br>表单 | Incremental text, checkbox, radio and choice edits, selected calculations, XFA field layout, previews and updates to existing data<br>增量编辑文本、复选框、单选和选项字段，支持部分计算及 XFA 字段布局、预览和已有数据更新 | Annotation storage, form widgets and `saveDocument()`<br>标注存储、表单控件和 `saveDocument()` |
| Reflowable books<br>可重排电子书 | Native EPUB pagination and CSS subset. The web build exposes PDF.<br>原生 EPUB 分页和 CSS 子集，Web 版提供 PDF 接口 | PDF-focused<br>专注于 PDF |
| Distribution<br>分发 | [MIT](LICENSE) project code with [dependency notices](THIRD_PARTY_NOTICES.md)<br>项目代码采用 [MIT 许可](LICENSE)，另见[依赖许可说明](THIRD_PARTY_NOTICES.md) | [Apache-2.0](https://github.com/mozilla/pdf.js/blob/master/LICENSE) with separate asset notices<br>采用 [Apache-2.0 许可](https://github.com/mozilla/pdf.js/blob/master/LICENSE)，资源另有许可说明 |

**Current limits.** Fonts, colour profiles and blending can change the rendered pixels. The [JBIG2 decoder](src/pdf_jbig2.c) accepts sequential PDF streams within memory and work limits. [Reading order](tools/hell_corpus/wild/unicode/compose.md) preserves source offsets and supports up to eight horizontal columns. Complex tables can still require application-specific ordering.

**当前限制。** 字体、色彩配置和混合方式都可能改变像素。[JBIG2 解码器](src/pdf_jbig2.c)在内存和处理量限制内接受顺序组织的 PDF 数据流。[阅读顺序](tools/hell_corpus/wild/unicode/compose.md)保留源偏移，支持最多八栏横排文字。复杂表格仍可能需要应用自行确定顺序。

[Form edits](wasm/README.md#calculations-and-xfa-datasets) require eligible unsigned, unencrypted documents. Incremental updates preserve earlier revisions and cannot redact data. [XFA previews](wasm/README.md#preview-a-dynamic-form) cover a subset of field layouts and calculations. The reader does not execute arbitrary scripts or create signatures. [Signature and timestamp verification](docs/API.md#exr_pdf_signature_verify_ex) can check a chain offline with caller-supplied trust anchors, a validation time and revocation lists. Missing or stale lists leave revocation status unknown. [Layer, form and signature checks](tools/hell_corpus/wild/forms/README.md) · [Format matrix](docs/CAPABILITY-MATRIX.md)

[编辑表单](wasm/README.md#calculations-and-xfa-datasets)需要符合条件、未签名且未加密的文档。增量更新会保留历史版本，无法彻底移除敏感信息。[XFA 预览](wasm/README.md#preview-a-dynamic-form)支持部分字段布局和计算。阅读器不执行任意脚本，也不生成签名。[签名与时间戳验证](docs/API.md#exr_pdf_signature_verify_ex)可用调用方提供的信任锚、验证时间和证书吊销列表离线检查证书链。吊销列表缺失或过期时，吊销状态为未知。[图层、表单和签名检查](tools/hell_corpus/wild/forms/README.md) · [格式矩阵](docs/CAPABILITY-MATRIX.md)

<a id="quickstarts"></a>

## Quickstarts · 快速开始

### C11

Use the [installed SDK consumer](showcase/quickstart/CMakeLists.txt) to link `EXReader::exr_pdf`. This is the core of [pages.c](showcase/quickstart/pages.c).

参照[安装后接入示例](showcase/quickstart/CMakeLists.txt)链接 `EXReader::exr_pdf`。下方是 [pages.c](showcase/quickstart/pages.c) 的核心代码。

```c
#include <exr/pdf.h>
#include <stdio.h>

int main(void) {
    exr_fixed_document *doc = NULL;
    exr_error error = {0};
    size_t count = 0;
    if (exr_fixed_open("showcase/samples/shs.pdf", NULL, &doc, &error) != EXR_OK) {
        fprintf(stderr, "%s\n", error.message);
        return 1;
    }
    exr_fixed_pages(doc, &count);
    printf("%zu pages\n", count);
    exr_fixed_free(doc);
    return 0;
}
```

With CMake 3.24+, Ninja, a C11 toolchain and Perl for AVIF, build the [reading preset](#阅读-sdk-preset) and example from the repository root. First configuration downloads pinned dependencies.

准备好 CMake 3.24+、Ninja、C11 工具链和 AVIF 所需的 Perl，在仓库根目录构建[阅读预设](#阅读-sdk-preset)和示例。首次配置会下载固定版本的依赖。

```sh
cmake --preset reading-core
cmake --build --preset reading-core
cmake --install build/reading-core
cmake -S showcase/quickstart -B build/pages -G Ninja -DCMAKE_PREFIX_PATH="$PWD/build/reading-core/stage"
cmake --build build/pages
./build/pages/pages showcase/samples/shs.pdf
```

### Node ESM

Run `node showcase/quickstart/pages.mjs` or save this as an `.mjs` file at the repository root. The bundled WASM works without npm dependencies.

运行 `node showcase/quickstart/pages.mjs`，或将下列代码保存为仓库根目录的 `.mjs` 文件。随附的 WASM 无需安装 npm 依赖。

```js
import { readFile } from "node:fs/promises";
import { createPDFEngine } from "./wasm/pdf.mjs";

const pdf = await createPDFEngine();
try {
  pdf.open(await readFile("showcase/samples/shs.pdf"));
  console.log(pdf.pageCount, pdf.text(0).slice(0, 160));
} finally {
  pdf.destroy();
}
```

<a id="browser-worker"></a>

### Browser Worker · 浏览器 Worker

Serve the [WASM module files](wasm/README.md#ship-the-module) together. Save this helper as `preview.mjs` next to the `wasm/` directory. It uses the lab’s local Liberation Sans fallback for PDFs with unembedded fonts. If you host it separately, provide the font at the same relative URL or adjust the path.

一起部署 [WASM 模块文件](wasm/README.md#ship-the-module)。将下面的辅助函数保存为 `preview.mjs`，与 `wasm/` 目录同级。PDF 未嵌入字体时，它会用实验室本地的 Liberation Sans。如果单独部署，请在相同相对地址提供字体或修改路径。

```js
import { createPDFWorkerEngine } from "./wasm/pdf.mjs";

export async function firstPage(file) {
  const font = await fetch("./pdfjs/standard_fonts/LiberationSans-Regular.ttf");
  if (!font.ok) throw new Error("Missing fallback font");
  const pdf = await createPDFWorkerEngine({ fallback: await font.arrayBuffer() });
  try {
    await pdf.open(await file.arrayBuffer());
    const { width, height, rgba } = await pdf.render(0, 640);
    return new ImageData(rgba, width, height);
  } finally {
    await pdf.destroy();
  }
}
```

### React

Pass a browser `File` to this client component. For a bundler, leave the WASM module directory intact as described in the [web integration guide](wasm/README.md#react-and-bundlers). Each preview owns its Worker. A stale render cannot replace the next file.

将浏览器的 `File` 对象传给这个客户端组件。使用打包工具时，按 [Web 接入指南](wasm/README.md#react-and-bundlers)保留 WASM 目录结构。每个预览有独立的 Worker，旧文件迟到的渲染结果不会覆盖新文件。

```jsx
import { useEffect, useRef, useState } from "react";
import { firstPage } from "./preview.mjs";

export function Preview({ file }) {
  const ref = useRef(null);
  const [error, setError] = useState("");
  useEffect(() => {
    let active = true;
    const canvas = ref.current;
    canvas.width = 0;
    setError("");
    if (!file) return;
    firstPage(file).then(image => {
      if (!active) return;
      canvas.width = image.width;
      canvas.height = image.height;
      canvas.getContext("2d").putImageData(image, 0, 0);
    }).catch(e => { if (active) setError(e.message); });
    return () => { active = false; };
  }, [file]);
  return <><canvas ref={ref} aria-label="First page" />{error && <p role="alert">{error}</p>}</>;
}
```

[Worker deployment and API](wasm/README.md) · [Interactive viewer source](showcase/reader.mjs) · [SDK integration](docs/INTEGRATION.md) · [Security policy](SECURITY.md) · [Changelog](CHANGELOG.md)

[Worker 部署与接口](wasm/README.md) · [交互式阅读器源码](showcase/reader.mjs) · [SDK 接入](docs/INTEGRATION.md) · [安全政策](SECURITY.md) · [更新日志](CHANGELOG.md)

<a id="native-sdk-reference"></a>

<details>
<summary>Native SDK reference · 原生 SDK 技术参考</summary>

See the [SDK quickstart](tools/release/README.md) for shared libraries and minimal integration commands for three platforms.

共享库发布包与三平台最小接入命令见 [SDK 快速开始](tools/release/README.md)。

The default branch is `main`. The pre-SDK archive `codex/framework` is closed to new commits. Follow the [progress ledger](docs/reader-total-progress/) and [PDF comparison report](docs/reports/PDFJS_PARITY_REPORT.md) for supporting evidence.

默认分支为 `main`；`codex/framework` 为 SDK 化之前的归档历史，不再接受新提交。台账与证据入口见 [docs/reader-total-progress/](docs/reader-total-progress/) 与 [PDF 对照报告](docs/reports/PDFJS_PARITY_REPORT.md)。

EXReader is a **native C11 reading engine and embeddable SDK** for desktop and mobile apps. The current development version is **3.42.0**, with ABI epoch 1 and library schema 7. The MIT-licensed core builds as static components or a DLL, SO or dylib. C/C++, Swift and JNI hosts use its C interface.

EXReader 是面向桌面和移动阅读应用的 **C11 原生阅读引擎与可嵌入 SDK**，当前为 **3.42.0 开发版**，ABI epoch 1、书库 schema 7。核心自有代码使用 MIT 协议，可构建静态组件或 DLL / SO / dylib，以 C 接口供 C/C++、Swift 和 JNI 宿主调用。

The project prioritizes **multiple document formats, its own PDF renderer, a small footprint and fast reading**. Common documents should open reliably, render correctly and show the first and subsequent pages quickly within memory limits. Established engines such as MuPDF serve as references for differential and performance tests. The project has retired its former goal of outperforming them across the board. Editing, OCR, networking and platform services advance independently as needed. Performance budgets apply to specific devices, corpora and builds. See [priorities and trade-offs](docs/PROJECT_OVERVIEW.md#项目定位与优先级).

项目以**多格式阅读、自有 PDF 渲染核心、轻量与高性能**为主线：优先做好常用文档的可靠打开、正确显示、快速首屏/翻页和有界内存。成熟引擎用于差分与性能参照，撤销“全面领先 MuPDF 等引擎”的总目标。可选编辑、OCR、网络和平台服务按实际需求独立推进；性能按固定设备、语料与构建的实测预算验收，具体取舍见 [项目定位与优先级](docs/PROJECT_OVERVIEW.md#项目定位与优先级)。

**The native reader runs without a WebView or browser runtime.** The C core parses, lays out and draws HTML and EPUB. PDF uses its own native renderer. Reference hosts connect to the SDK through native controls and graphics APIs.

**不依赖 WebView 或浏览器运行时。** HTML/EPUB 由 C 核解析、排版和绘制，PDF 使用自有原生渲染核心；参考宿主通过原生控件与绘图接口接入 SDK。

This repository develops the C11 engine and SDK. **The six-platform reader is a separate project** awaiting a repository and maintainer. Windows and GTK have supported examples. Android, macOS, iPhone and iPad are build-only targets with no product acceptance tests. See the [SDK scope](docs/PROJECT-POSITIONING.md) and [original product plan](docs/READER-PRODUCT-PLAN.md) for historical context.

本仓库定位为 C11 引擎与 SDK，**不在本仓库推进六端阅读器产品**；六端阅读器是独立项目，目标仓库与接收人待指定。
受支持示例为 Windows + GTK；Android / macOS / iPhone / iPad 为 build-only，只保证编译、不做产品验收。见
[SDK 定位](docs/PROJECT-POSITIONING.md)；早期产品规划保留在[首版产品计划](docs/READER-PRODUCT-PLAN.md)，不是本仓库当前目标。

Reference hosts for Windows (`examples/reader.c`), Linux GTK (`examples/linux/`) and macOS, iPhone and iPad (`examples/apple/`) implement bookshelf, import, reading, selection annotations and progress restoration within their respective scopes. The Android host passed joint checks on an API 34 x86_64 emulator at shared revision S. Each host has its own format, file size, lifecycle and device limits. There is no universal 32 MiB limit. For iPhone, iPad and Android, simulator or emulator results are recorded separately from physical-device checks.

原生参考宿主覆盖 Windows（`examples/reader.c`）、Linux GTK（`examples/linux/`）与
macOS/iPhone/iPad（`examples/apple/`），提供各自声明范围内的书架、导入、阅读、选文标注和进度恢复。
Android 宿主已在共同源码 S 完成 API34 x86_64 模拟器联合验收。各宿主的格式、文件大小、生命周期与设备限制分别记录，
不使用统一的“32 MiB”口径。iPhone/iPad 和 Android 的模拟器结果与真机验收分开登记。

The [project overview](docs/PROJECT_OVERVIEW.md) tracks scope, deliveries, quality goals and components awaiting integration. Individual component results cover only that component. See the [support matrix](docs/SUPPORT_MATRIX.md) for format and feature limits, the [native reading roadmap](docs/CORE-ROADMAP.md) for six upcoming work packages and how they can run in parallel, the [version history](docs/VERSIONING.md#后续兼容目标与验收顺序) for earlier backlog items and the [reading presets](#阅读-sdk-preset) for lightweight builds.

项目定位、当前交付状态与质量目标见 [项目概述](docs/PROJECT_OVERVIEW.md)。格式和功能的详细边界见
[支持矩阵](docs/SUPPORT_MATRIX.md)；新增独立包的验收与待集成状态另见项目概述，不将单包通过视为产品整体完成。
下一版的六个工作包与并行边界见 [原生阅读核心路线](docs/CORE-ROADMAP.md)；历史能力积压见 [版本路线记录](docs/VERSIONING.md#后续兼容目标与验收顺序)。
轻量阅读 SDK 的构建命令见 [阅读 SDK preset](#阅读-sdk-preset)。

Host developers can start with the [API reference](docs/API.md), [integration guide and sequence diagrams](docs/INTEGRATION.md), [format capabilities](docs/CAPABILITY-MATRIX.md) or [buildable C examples and build logs](docs/examples/README.md).

宿主开发入口：[完整 API 参考](docs/API.md)、[接入指南与时序图](docs/INTEGRATION.md)、
[格式能力矩阵](docs/CAPABILITY-MATRIX.md)、[可编译 C 示例与编译记录](docs/examples/README.md)。

Major, minor and patch numbers track large changes, medium changes and small fixes. A major or minor bump resets the following numbers. Earlier entries have been renumbered under the same rules. See the [full changelog](CHANGELOG.md) and [versioning policy](docs/VERSIONING.md).

版本按更新规模递增：超大更新升主版本，中等更新升次版本，小 bug 修复升补丁版本；升级前两段时，后续段归零。全部历史已按此规则重编，见 [完整更新日志](CHANGELOG.md)；编号口径见 [版本规则](docs/VERSIONING.md)。

Version 2.4.1 (formerly 0.12.1) fixes seven issues found in the repository audit. They cover shaping long combining sequences, repeated chapter annotations, note length, XML export, shaping across lines, RTF fallback and HTML script/style elements. Each fix has its own commit and regression test. The [validation record](docs/NATIVE_VALIDATION.md#0121-audit-fixes) lists coverage and resource limits.

2.4.1（原编号0.12.1）修复全库审计确认的七项缺陷，覆盖长附标塑形、重复章节标注、备注长度、XML 导出、跨行塑形、RTF fallback 和 HTML script/style。每项有独立回归测试与提交；[验证记录](docs/NATIVE_VALIDATION.md#0121-audit-fixes) 列出覆盖范围与资源上限。

The project implements decoding, parsing, the document model, a CSS subset, grapheme boundaries, bidirectional text, OpenType substitution and positioning, line breaks, pagination, text positions, hit testing and page composition in C. It uses FreeType, Expat and miniz. Components and build flags select the SQLite library, extra image decoders, audio and PDF cryptography. PDF password authentication adds no network runtime to the default SDK. OPDS and OCR are optional modules. Notices cover third-party components, fonts and optional GPL dependencies separately.

文本解码、格式解析、文档模型、CSS 子集、字素边界、双向文字、OpenType 替换与定位、换行、分页、文字位置、命中测试和页面合成都由项目的 C 代码实现。底层使用 FreeType、Expat、miniz 等组件；SQLite 书库、扩展图像解码、音频和 PDF 密码学按组件与构建开关选择。PDF 密码认证不为默认 SDK 引入网络运行时；OPDS 与 OCR 作为独立可选模块提供。第三方组件、字体及可选 GPL 依赖的许可分别记录。

Hosts can supply a document tree and resources from their own parser and inspect the tree, resources, glyphs, lines, images and cell coordinates. They can override styles, disable book CSS, replace image decoders or draw layouts themselves. Construction, parsing and layout work independently of the SQLite library. The host controls the UI, accounts, sync and platform events.

框架面向通用宿主：宿主可以直接构造文档树和资源，将自己的解析结果交给引擎；文档树、资源、字形、行、图片和单元格坐标均可读取。宿主可以覆盖样式、关闭书内 CSS、替换图片解码器，或直接使用布局数据自行绘制。文档构造、解析和排版可独立于 SQLite 书库使用，UI、账号、同步和平台事件由宿主决定。

<a id="组件选择"></a>

## Choosing components · 组件选择

Pass an EPUB passphrase to `exr_publication_open_ex` to decode LCP Basic Profile resources in memory on demand. Production LCP profiles and Adobe ADEPT remain unsupported. See the [DRM notes](docs/DRM.md) for error codes, trust boundaries and sample reproduction.

EPUB 可通过 `exr_publication_open_ex` 传入口令，按需在内存中解码 LCP Basic Profile 资源。生产 LCP profile 和 Adobe ADEPT 尚未支持；错误码、信任边界及样本复现见 [DRM 说明](docs/DRM.md)。

Use `#include <exr/core.h>` and `EXReader::exr_core` for the document model, text analysis, layout, pagination, coordinates, hit testing and rendering. To use only the model or text analysis, link `exr_doc` or `exr_text` directly. `exreader.h` and the default combined library preserve the original entry points.

核心接入使用 `#include <exr/core.h>` 和 `EXReader::exr_core`，包含文档模型、文字分析、排版分页、坐标/命中与绘制接口。需要单独模型或文字分析时，也可直接链接 `exr_doc`、`exr_text`。`exreader.h` 和默认总库继续兼容原入口。

| Optional component<br>可选组件 | CMake target<br>CMake 目标 | Build flag<br>构建开关 |
| --- | --- | --- |
| Fixed-layout PDF and CBZ reading<br>PDF/CBZ 固定格式读取 | `exr_pdf` | `EXR_ENABLE_PDF` |
| PDF annotations, metadata and basic AcroForm editing<br>PDF 标注、元数据与基础 AcroForm 编辑 | `exr_pdf_edit` | `EXR_ENABLE_PDF_EDIT` |
| Audiobooks, PCM, AAC/M4B and audio output<br>有声书、PCM、AAC/M4B 与设备输出 | `exr_audio` | `EXR_ENABLE_AUDIO` |
| SQLite library, progress and notes<br>SQLite 书库、进度和笔记存储 | `exr_library` | `EXR_ENABLE_LIBRARY` |
| Standalone full-text index<br>独立全文索引 | `exr_textindex` | `EXR_BUILD_TEXT_INDEX` |

`cmake/versions.cmake` tracks components separately. Core is 3.40.0, PDF reading 3.38.3, the library 3.34.0, other components 3.33.0 and the full SDK 3.42.0. With PDF off, the library accepts reflowable books and reports fixed-layout import as unavailable. With audio off, it can still save host playback positions. Disabling the library and full-text index removes the SQLite download and link. AAC defaults to off. FAAD2 affects builds linked with audio. Core code remains under MIT, and binaries including FAAD2 must comply with the GPL.

各组件有独立版本字段（`cmake/versions.cmake`），核心为3.40.0，PDF读取为3.38.3，书库为3.34.0，其余组件为3.33.0；总SDK版本为3.42.0。关闭PDF后书库仍支持重排文档；固定格式导入明确返回不可用。关闭音频不影响书库保存宿主提供的续播数据。关闭书库和全文索引后不下载或链接SQLite。AAC默认关闭；启用FAAD2只影响链接音频组件的组合产物，核心代码仍是MIT，包含FAAD2的最终二进制需要遵守GPL。

To build only the static core, run the following commands.

纯核心静态构建：

```sh
cmake -S . -B build/core -DEXR_ENABLE_AUDIO=OFF -DEXR_ENABLE_LIBRARY=OFF -DEXR_BUILD_TEXT_INDEX=OFF -DEXR_ENABLE_PDF=OFF -DEXR_ENABLE_PDF_EDIT=OFF -DEXR_BUILD_SHARED_COMPAT=OFF -DEXR_BUILD_TOOLS=OFF -DEXR_BUILD_JNI=OFF
cmake --build build/core --parallel 4
ctest --test-dir build/core --output-on-failure
```

`EXR_BUILD_SHARED_COMPAT=OFF` disables the legacy combined DLL. The linker selects the required static components. Turning off `EXR_ENABLE_ICC` uses the documented basic device-colour conversion. The [architecture guide](docs/ARCHITECTURE.md) covers component dependencies and installation.

`EXR_BUILD_SHARED_COMPAT=OFF`关闭旧总DLL；静态组件按调用需求由链接器选取。ICC转换另有`EXR_ENABLE_ICC`开关，关闭时采用已声明的朴素设备色转换。组件依赖与安装示例见 [架构说明](docs/ARCHITECTURE.md)。

<a id="阅读-sdk-preset"></a>

### Reading SDK presets · 阅读 SDK preset

`CMakePresets.json` defines two static Release builds for reading.

`CMakePresets.json` 提供两个 Release 静态阅读 SDK 配置：

| preset | Use case<br>用途 | Components<br>组件 |
| --- | --- | --- |
| `reading-core` | Reflowable formats and native PDF/CBZ pages without a library<br>多格式重排阅读与自有 PDF/CBZ 固定页，不带书库 | Keeps export, PDF password authentication, ICC and WebP/TIFF/AVIF. Omits audio, the library, full-text indexing, PDF and DOCX editing, OPDS, PPT/PPTX, 7z, the legacy shared library, tools, tests, fuzzing and JNI.<br>保留文档导出、PDF 密码认证、ICC 及 WebP/TIFF/AVIF。关闭音频、书库、全文索引、PDF 和 DOCX 编辑、OPDS、PPT/PPTX、7z、旧共享总库、工具、测试、fuzz 和 JNI |
| `reading-library` | Hosts needing a SQLite bookshelf, progress and notes<br>需要 SQLite 书架、进度与笔记的宿主 | Extends `reading-core` with `EXR_ENABLE_LIBRARY=ON`.<br>继承 `reading-core`，只增加 `EXR_ENABLE_LIBRARY=ON` |

The default build retains all these document features. Reading presets let you enable `EXR_ENABLE_DOCX_EDIT`, `EXR_ENABLE_OPDS`, `EXR_ENABLE_POWERPOINT` and `EXR_ENABLE_SEVENZ` individually. For read-only use, `EXR_ENABLE_DOCUMENT_EXPORT=OFF` also omits the conversion CLI.

默认构建保留所有这些文档功能。阅读配置可分别打开 `EXR_ENABLE_DOCX_EDIT`、
`EXR_ENABLE_OPDS`、`EXR_ENABLE_POWERPOINT` 和 `EXR_ENABLE_SEVENZ`。
只需读取文档时可设 `EXR_ENABLE_DOCUMENT_EXPORT=OFF`，同时裁掉转换 CLI。

```sh
cmake --preset reading-core
cmake --build --preset reading-core
cmake --install build/reading-core
```

Installation goes to `build/<preset>/stage`. Substitute `reading-library` in the commands to use the second preset. Put CMake 3.24+, Ninja and a C11 compiler on `PATH`. Both presets require Ninja. On Windows, use a shell with MSVC loaded. AVIF also requires Perl. Initial configuration downloads hash-pinned dependencies.

安装前缀为 `build/<preset>/stage`；`reading-library` 将命令中的名称替换即可。前置条件：CMake 3.24+、Ninja、C11 编译器在 `PATH` 中可用（preset 固定 Ninja 生成器，Windows 需在已加载 MSVC 环境的命令行中运行），AVIF 开启时还需 Perl；首次配置需联网下载固定散列的依赖。
Presets select components only. PDF and image capabilities stay the same, and performance needs separate testing. Enable PDF editing, audio or full-text indexing with the default build or individual options. GitHub Linux (ubuntu-22.04) checks passed. On Windows (windows-2022/MSVC) and macOS (macos-15/ARM64), revision `9b968a16` passed 4/4 jobs across both presets in [run 39854485070](https://github.com/NoGod3524/EXReader/actions/runs/39854485070). Each covered build, install, an installed SDK consumer and nine synthetic formats. See the [H1 record](https://github.com/NoGod3524/EXReader/blob/2e8e981b6dd44d855a23931480fe5e0d5c791762/docs/READING-PLATFORMS.md). Performance and size budgets were outside scope. [H6](https://github.com/NoGod3524/EXReader/blob/62ab38e8223e42f1562fda7137cd41b4d87620f1/docs/handoffs/reading-H6-platform-gate.md) tracks stricter evidence checks.

这两个配置只是组件裁剪，不增加 PDF 或图像能力，也不表示性能已达标；PDF 编辑、音频和全文索引仍可用默认构建或单独开关启用。GitHub Linux（ubuntu-22.04）已完成验证；Windows（windows-2022/MSVC）与 macOS（macos-15/ARM64）在受测源码 `9b968a16` 的 run [39854485070](https://github.com/NoGod3524/EXReader/actions/runs/39854485070) 中两 preset 共 4/4 作业完成构建、安装、安装后消费者与九格式合成 smoke，见 [H1 平台记录](https://github.com/NoGod3524/EXReader/blob/2e8e981b6dd44d855a23931480fe5e0d5c791762/docs/READING-PLATFORMS.md)。该结果不含性能或体积预算，证据门禁加固另由 [H6](https://github.com/NoGod3524/EXReader/blob/62ab38e8223e42f1562fda7137cd41b4d87620f1/docs/handoffs/reading-H6-platform-gate.md) 跟踪。

<a id="当前实现"></a>

## Current implementation · 当前实现

The [full-page validation](tools/hell_corpus/wild/integration/README.md) covered 13,550 pages from 1,000 public PDFs. Native, Node WASM, and both direct and Worker modes in Chrome and Firefox returned identical page pixels and normalized text. With seven reference fonts, 41 characters in three documents still lacked reliable mappings. See [browser measurements](tools/hell_corpus/wild/integration/README.md#full-browser-runs) and [gradients, vectors and CMYK](tools/hell_corpus/wild/integration/README.md#paint-controls).

[全页验证报告](tools/hell_corpus/wild/integration/README.md)覆盖 1,000 份公开 PDF 的 13,550 页。原生版、Node WASM、Chrome 和 Firefox 的主线程及 Worker 共六种配置得到了相同的页面像素和归一化文本。使用七款参考字体时，仍有三份文档共 41 个字符缺少可靠映射。另见[浏览器实测](tools/hell_corpus/wild/integration/README.md#full-browser-runs)和[渐变、矢量与 CMYK 对比](tools/hell_corpus/wild/integration/README.md#paint-controls)。

| Module<br>模块 | Implemented capabilities<br>当前能力 |
| --- | --- |
| Fixed-layout construction<br>固定版面构造 | `exr_layout_create_positioned()` retains positioned glyphs, images, colour blocks and source ranges. `exr_fixed_create()` accepts page directories and on-demand renderers for arbitrary formats.<br>`exr_layout_create_positioned()` 保留定位字形、图片/色块和源范围；`exr_fixed_create()` 接收任意格式的页目录和按需绘制提供者 |
| Native C PDF<br>C 原生 PDF | `exr_fixed_open()` and `exr_fixed_open_memory(EXR_PDF,...)` open the page directory. `exr_fixed_render()` draws pages and `exr_fixed_load_text()` returns semantic text and character boxes in source coordinates. C handles objects, streams, fonts, text, paths, forms, JPEG, palettes, masks, axial and radial gradients, and mesh shading types 4–7. Supports four-component Decode/ICC conversion for CMYK/YCCK JPEG, optional R2–R6 password authentication and RC4/AES reading.<br>`exr_fixed_open()` / `exr_fixed_open_memory(EXR_PDF,...)` 打开页目录，`exr_fixed_render()` 按页绘制，`exr_fixed_load_text()` 返回语义文字与源坐标字格；对象/流、字体、文字、路径、Form、JPEG、调色板、图像遮罩、轴向/径向渐变与网格着色（类型 4–7）由 C 核处理；支持 CMYK/YCCK JPEG 的四分量 Decode/ICC 转换，以及可选 R2–R6 密码认证与 RC4/AES 读取 |
| SDK compatibility<br>SDK 兼容 | Runtime ABI epoch 1 queries, installed CMake target `EXReader::exreader`, standalone host examples and documented layout and ownership rules.<br>ABI epoch 1 运行时查询；安装后可通过 CMake `EXReader::exreader` 接入，含独立宿主示例与明确的布局/所有权约定 |
| JNI<br>JNI 接入 | Optional Java/Android bridge with serialized AutoCloseable handles for reflowable documents, EPUB chapters, paging, PDF, WAV and PCM. Exposes node, glyph, line, box, font and image snapshots.<br>可选 Java/Android 桥接库，提供串行 AutoCloseable 重排文档、EPUB 分章加载、分页、PDF/WAV/PCM 句柄；开放节点、字形/行/框、字体与图片快照 |
| Swift<br>Swift 接入 | C module map and ARC wrappers for documents, EPUB chapters, paging, fonts, PDF and WAV/PCM. Layout records, fonts and images can be copied independently.<br>SDK 内置 C 模块映射，提供 ARC 通用文档、EPUB 分章加载、分页、字体、PDF 和 WAV/PCM 封装；布局记录、字体与图片可独立复制 |
| Audiobooks<br>有声书模型 | Host tracks, a millisecond timeline, nested chapters and two-way text/image sync. Host playback supports speed and track changes and resumes by stable ID. WAV/FLAC/MP3 decode on demand, with a PCM provider interface, native waveOut/AudioQueue/OpenSL ES/ALSA output and backups of playback positions and time bookmarks.<br>宿主轨道、毫秒时间线、嵌套章节、双向图文同步；可接宿主播放/倍速/跨轨后端并按稳定 ID 续播，WAV/FLAC/MP3 按需解码，开放 PCM 提供者；原生 waveOut/AudioQueue/OpenSL ES/ALSA 声音输出，续播与时间书签可保存、备份 |
| M4B metadata<br>M4B 容器信息 | Reads iTunes/freeform/mdta text, PNG/JPEG covers, Nero chpl and QuickTime text chapters on demand without AAC decoding. Independent snapshots retain unknown text keys. Includes timeline integration and Swift/Java wrappers.<br>无需 AAC 解码器即可按需读取 iTunes/freeform/mdta 文本元数据、PNG/JPEG 封面、Nero chpl 与 QuickTime 文本章节；保留未知文本键，返回独立快照，可接通用有声书时间线，附 Swift/Java 包装 |
| PDF library<br>PDF 书库 | Stores original files, Info/XMP titles and authors, progress and fixed-page notes. Supports NUL in quotations, stable anchors, backup, restore and transactional migration.<br>保存原书、Info/XMP 标题/作者、页进度与固定页备注，支持 NUL 引用、稳定锚点、备份恢复和旧库事务迁移 |
| Fixed-page interaction<br>固定页交互 | Semantic text snapshots, linear exact search, character selection, source-coordinate hits, native PDF annotations and stable anchors using page IDs, quotes and context. Supports host-defined fixed formats.<br>语义文字快照、线性精确搜索、字格选择、源坐标命中、PDF 原生标注数据读取、页 ID 与引用/上下文稳定标注锚点，支持宿主固定格式 |
| PDF annotation edits<br>PDF 标注编辑 | Create or update Text, Highlight, Underline, StrikeOut and Squiggly by page and NM. Delete annotations and same-page popups. Appended revisions retain original bytes and return a full PDF. Renders existing and new normal Form appearances. Hosts explicitly sync SDK library notes.<br>按页和 NM 新增、更新 Text/Highlight/Underline/StrikeOut/Squiggly，删除标注及同页 Popup；追加修订并返回完整 PDF，保留原字节；绘制已有与新写入的 normal Form 外观，SDK 书库备注由宿主显式同步 |
| Layers and reading order<br>PDF 图层与阅读顺序 | Temporary visibility, mutually exclusive layers, OCMD expressions and optional column and bidirectional word order preserve source offsets. See the [text extraction retest](tools/hell_corpus/wild/unicode/compose.md).<br>支持临时显隐、互斥图层、OCMD 可见性表达式，以及可选的分栏和双向词序。原始文字偏移保持不变。见[文字提取复测](tools/hell_corpus/wild/unicode/compose.md) |
| PDF forms<br>PDF 表单 | AcroForm snapshots, selected calculations and incremental widget updates, plus partial XFA layout, previews and existing data updates. See [200 public forms](tools/hell_corpus/wild/forms/README.md) and the [early AcroForm delivery](https://github.com/NoGod3524/EXReader/blob/8c25d2f67c5846b548a2aafa0060f06036c1d364/docs/handoffs/2026-10-22-AB-delivered.md).<br>支持 AcroForm 字段快照、部分计算与控件的增量写回，以及部分 XFA 字段排版、预览和已有数据更新。见[200 份公开表单验证](tools/hell_corpus/wild/forms/README.md)和[早期 AcroForm 交付记录](https://github.com/NoGod3524/EXReader/blob/8c25d2f67c5846b548a2aafa0060f06036c1d364/docs/handoffs/2026-10-22-AB-delivered.md) |
| PDF signatures<br>PDF 签名 | [Offline verification](docs/API.md#exr_pdf_signature_verify_ex) of detached CMS signatures and document timestamps uses host-provided trust anchors, time and revocation lists. Check later revisions separately.<br>支持分离式 CMS 签名和文档时间戳的[离线验证](docs/API.md#exr_pdf_signature_verify_ex)。信任锚、校验时间和证书吊销列表由宿主提供。后续修订的内容需单独核对 |
| Drawing API<br>通用绘制接口 | Bézier glyph outlines, paths, strokes, image layers, clipping, forward and inverse viewport transforms and streaming callbacks. Choose the C canvas or a host backend.<br>开放 Bézier 字形轮廓、路径/描边、分层图片、裁切、正逆视口矩阵和流式绘制回调；可用内置 C 画布或宿主绘制后端 |
| Document input<br>文档输入 | TXT (UTF-8 or UTF-16 with BOM), HTML, FB2, EPUB spine, DOCX structure, RTF text, MOBI/PalmDOC/HUFF-CDIC, KF8 chapters, CSS, images and fonts.<br>TXT（UTF-8、带 BOM 的 UTF-16）、HTML、FB2、EPUB spine、DOCX 结构、RTF 正文、MOBI / PalmDOC / HUFF-CDIC、KF8 章节、CSS、图片与字体 |
| Host document construction<br>宿主文档构造 | `exr_document_create()` copies nodes, chapters and resource bytes and normalizes text. Host parsers can use search, layout, rendering and text export without registration.<br>`exr_document_create()` 接收通用节点、章节和资源字节，复制输入并生成规范化正文；宿主解析器无需注册，可直接接入现有搜索、布局、渲染和正文导出 |
| Operation control<br>操作控制 | Cooperative cancellation and progress callbacks cover random reads, styles, pagination, OpenType shaping and rendering. Cancelling a page cache miss preserves cached pages. Clear cancellation to resume.<br>随机读取、样式、分页、OpenType 塑形和绘制的协作取消与进度回调；取消未命中页面时保留已有缓存，可清除取消后恢复 |
| Random access<br>随机读取源 | A file or host `read_at` callback reads EPUB directories, chapters and resources on demand without keeping a full archive copy. The source remains shared until the last chapter is released.<br>文件或宿主 read_at 回调按需读取 EPUB 目录、章节和资源，不常驻复制整个压缩文件；共享源保持到最后一个章节释放 |
| Lazy loading<br>分段按需加载 | A generic publication/loader interface indexes EPUB on open, then parses and lays out each chapter on access. Sessions keep 1–64 parts in an LRU cache.<br>通用 publication / loader 接口；内置 EPUB 打开时只索引，访问某章时才解析和排版；session 以 LRU 保留 1–64 个分段 |
| Bounded EPUB reading<br>有界 EPUB 章阅读 | `exr_publication_pager_create()` uses chapter indexes, a window and resumable paging. A fixed revision passed 50/100 MiB chapter, memory growth and random-resume checks. Full-document snapshots keep their semantics. See the [bounded reading contract](docs/WP6-BOUNDED-READER.md).<br>`exr_publication_pager_create()` 使用章索引、窗口与可恢复分页状态；50/100 MiB 单章、内存增量和随机恢复已在固定源码验收，完整文档快照 API 保留原语义，见 [有界阅读契约](docs/WP6-BOUNDED-READER.md) |
| Paging checkpoints<br>分页检查点 | Borrowed pages use periodic, count- and byte-bounded checkpoints for source lines, bidirectional paragraphs and table groups. Resume an uncached page from the closest checkpoint. Supports statistics and opt-out.<br>借用页模式按间隔保存有数量/字节预算的恢复点，支持原始行、双向段落和表格组；未命中旧页从最近检查点续排，可关闭并查询统计 |
| Page-by-page layout<br>页级续排 | `exr_pager` pauses at page boundaries, advances long paragraphs by grapheme, measures table groups linked by rowspan and returns independent page layouts.<br>`exr_pager` 在页边界暂停；长段落逐字素推进，表格逐 rowspan 连通组测量；输出独立单页布局 |
| Cache budgets<br>缓存字节预算 | Page and chapter LRU caches limit item counts and payload bytes. Oversized items leave the old cache intact. Usage is queryable.<br>页缓存与章节 session 均支持 LRU 数量/载荷字节双限制；超限的新页或章节保留旧缓存；可查询计量值 |
| Navigation<br>通用导航目录 | Copies host outlines and lazily parses and caches EPUB 3 nav and EPUB 2 NCX. Retains hierarchy, target parts, relative URIs and roles. Ambiguous duplicate paths remain unresolved.<br>可复制宿主目录；EPUB 3 nav / EPUB 2 NCX 按需解析、缓存，保留父子关系、目标分段、相对 URI 和开放 role；重复路径不猜测目标 |
| EPUB structure<br>EPUB 文档结构 | XHTML trees retain chapters, headings, inline elements, nested lists, images, tables, footnotes, attributes and decoded source text. Retains EPUB 3 navigation, nonlinear chapters and supplementary XHTML.<br>XHTML 文档树保留章节、标题、内联元素、嵌套列表、图片、表格、脚注、全部属性与原始解码文本；保留 EPUB 3 导航树、非线性章节和辅助 XHTML |
| EPUB resources and links<br>EPUB 资源与链接 | Manifest resources including images, CSS and fonts decompress on demand. Supports chapter-relative paths, Unicode, percent escapes and fragment IDs.<br>manifest 资源清单、图片 / CSS / 字体等资源按需解压；支持章节相对路径、Unicode / 百分号转义与片段 ID 定位 |
| Layout<br>自有排版 | Uses measured advances and kerning, paragraphs, heading sizes, wrapping, grapheme protection, Chinese punctuation and nonbreaking spaces. Adjust page dimensions, type size, line and paragraph spacing and margins.<br>字体实际 advance / kerning、段落、标题字号、自动换行、Unicode 字素簇保护、中文标点与不换行空格约束、分页；页面宽高、字号、行距、段间距、页边距可调 |
| Text boundaries<br>开放文字边界 | `exr_text_analyze()` exposes UTF-8 byte offsets for Unicode 17.0 extended grapheme boundaries, default UAX #14 breaks, mandatory breaks and emergency-break restrictions, independently of documents, fonts and the library.<br>`exr_text_analyze()` 输出按 UTF-8 字节索引的 Unicode 17.0 扩展字素边界、Unicode 17 默认 UAX #14 换行机会、强制换行和禁止紧急换行标志；无需文档、字体或书库 |
| Bidirectional text<br>双向文字 | Native Unicode 17 UAX #9 analysis and visual line reordering with embeddings, isolates, paired brackets and mirroring. Covers all 861,948 official direction cases and exposes a standalone bidi API.<br>原生 Unicode 17 UAX #9 分析与逐行视觉重排，支持嵌入、隔离、括号配对和镜像；完整 861,948 个官方方向用例回归；提供独立 bidi API |
| OpenType shaping<br>OpenType 塑形 | Native GSUB 1–8 and GPOS 1–9 lookups, Latin ligatures, Arabic joining and lam-alef, kerning, mark and cursive positioning. Exposes script, language, features and glyph offsets.<br>原生 GSUB 1–8 / GPOS 1–9 lookup 引擎，拉丁连字、阿拉伯连接形与 lam-alef、字偶距、附标与连写定位；开放 script / language / feature 和字形偏移 |
| Vertical text<br>竖排 | Page-wide vertical-rl and vertical-lr, Unicode 17 orientation, vert/vrt2/vkrn and vmtx, mixed upright and sideways text, horizontal, vertical and reversed-column block contexts, physical hit testing, pagination and checkpoints.<br>统一页面 vertical-rl / vertical-lr、Unicode 17 字形朝向、vert / vrt2 / vkrn 与 vmtx、混合直立/侧排、横竖/反向列块上下文、物理命中、分页和检查点 |
| Variable fonts<br>可变字体 | Read-only axis queries, independent coordinates by tag and face, gvar/HVAR/VVAR, avar, native GDEF VariationIndex and conditional GSUB/GPOS feature substitutions.<br>只读轴查询、按 tag/face 创建独立坐标实例；gvar/HVAR/VVAR、avar、原生 GDEF VariationIndex 与 GSUB/GPOS 条件特征替换 |
| CSS subset<br>CSS 子集 | Chapter, embedded and inline styles. Element, class, ID, descendant and child selectors, specificity and inheritance. Mixed sizes, bold, italic, colour, direction, alignment, indentation, margins, backgrounds, solid borders and forced breaks.<br>章节样式表、内嵌和内联样式；元素 / 类 / ID / 后代 / 子选择器，优先级和继承；混合字号、粗斜体、颜色、段落方向、对齐、缩进、边距、背景、实线边框和强制分页 |
| Images and tables<br>图片与表格 | PNG/JPEG, alpha blending and proportional scaling. Automatic or fixed CSS columns, cell alignment and baselines, solid/dashed/dotted/double borders per edge in collapse or separate mode, repeating `<thead>`, float/clear, line wrapping, colspan, rowspan and pagination by row group.<br>PNG/JPEG 解码、透明合成和等比缩放；按内容自动列宽或 CSS 固定列宽、单元格垂直对齐/基线、逐边边框（solid/dashed/dotted/double，collapse 与 separate）、分页重复 `<thead>`、float/clear 与逐行绕排、换行、colspan / rowspan、按行组跨页 |
| Font fallback<br>字体回退 | Hosts supply ordered font bytes and collection face indices. Coverage prefers whole grapheme clusters, falling back per scalar when needed. Query cmap coverage and inspect font indices and missing glyphs.<br>宿主提供有序字体字节和集合 face index；优先整字素簇覆盖，必要时逐标量回退；可查询 cmap 覆盖，布局输出字体索引与缺字标记 |
| Embedded fonts<br>书内字体与匹配 | Local `@font-face` TTF/OTF, CSS `font-family` lists and escapes, bold and italic face selection, chapter scope and host opt-out. Layouts retain the effective font set and expose encoded bytes for custom drawing.<br>本地 `@font-face` TTF/OTF、CSS `font-family` 列表与转义、粗斜体选脸、章节作用域与宿主禁用开关；布局保留有效字体集，可读取编码字节自行绘制 |
| Native rendering<br>原生渲染 | FreeType rasterization and C composition into grayscale or RGBA. BMP and PNG output without GUI dependencies.<br>FreeType 字形栅格化，C 合成灰度或 RGBA 像素；BMP / PNG 输出，无图形界面依赖 |
| Text positions<br>文字定位 | UTF-8 byte positions, full-text search, grapheme hit tests, page lookup and glyph cluster ranges. Relocate after changing page width or type size.<br>UTF-8 字节位置、全文查找、按字素簇命中测试、按位置查页；字形输出保留簇范围；改变页宽和字号后可重新定位 |
| EPUB CFI | Generates and resolves positions and cross-chapter ranges using the original OPF spine and XML trees. Lazy access loads only the target chapter. Preserves repeated spine entries, ID correction, UTF-16 offsets, context assertions and side bias. Chapter paths can stand alone.<br>按原始 OPF spine 和章节 XML 树生成/解析整书位置与跨章范围，按需入口只加载目标章，保留重复 spine、ID 修正、UTF-16 偏移、前后文断言与 side bias；也可独立使用章节内容路径 |
| Stable text anchors<br>稳定文本锚点 | Save selections, context and optional chapter paths. Relocate after earlier edits and report ambiguous or missing matches. Point bookmarks work independently of the library.<br>保存选文、前后文和可选章节路径；正文前方增删后可重新查找范围，重复或失配明确报告；支持点书签，可独立于书库使用 |
| Full-text index<br>全文索引 | Optional SQLite FTS5 trigram candidates with exact C matching by host source and part. Supports short Chinese queries, NUL, overlaps, streamed results and atomic per-source rebuilds, independent of library format.<br>可选 SQLite FTS5 trigram 候选索引与 C 精确匹配；按宿主 source/part 接入，支持中文短查询、NUL、重叠命中、流式结果与按来源原子分段重建，不自动绑定书库格式 |
| Native library<br>原生书库 | One SQLite file stores books, titles, authors, tags, favourites, read status, positions, covers and notes. Supports context-aware progress, transactional relocation of notes and progress, optional exact deduplication by format and bytes, cascading annotation deletion and transactional backups.<br>SQLite 单文件保存原书、书名、作者、标签、收藏、已读状态、阅读位置、封面和笔记、带上下文的阅读进度与事务式标注/进度重定位；可选择按格式与原文件字节精确去重导入；删除书籍时级联删除标注；事务备份 |
| Structured export<br>结构导出 | Exports EPUB or HTML resource ZIPs with navigation. Preserves trees, attributes, images, CSS, fonts, links, nested outlines and original resource bytes. Checks paths, missing resources and XML validity.<br>新接口输出 EPUB 或带目录入口的 HTML 资源 ZIP，保留章节树、属性、图片、CSS、字体、链接、嵌套目录及资源原字节；校验路径、缺失资源和 XML 合法性 |
| Source metadata<br>原文件元数据 | Incremental PDF Info/XMP updates and EPUB Dublin Core metadata and PNG/JPEG cover edits. Unchanged chapters and resources retain their compressed bytes.<br>PDF Info/XMP 同步增量写回；EPUB 书名等 DC 元数据及 PNG/JPEG 封面写回，保留未改章节与资源的压缩字节 |
| Text conversion<br>文字转换 | C exports TXT, HTML, FB2, RTF, EPUB and DOCX. Unicode and escaped text round-trip. Complex layout and images are omitted.<br>C 输出 TXT、HTML、FB2、RTF、EPUB、DOCX；覆盖 Unicode 与文本转义往返，不保留复杂排版和图片 |
| Tools and optional modules<br>工具与可选模块 | `exreader-convert` converts text and preserves supported packaged resources. Separate tools cover legacy UI migration, OPDS 1/2 and Tesseract OCR. Full-fidelity conversion, end-to-end OCR text layers and host service integration remain open.<br>`exreader-convert` 提供轻量正文转换和声明范围的资源包 preserve；旧 UI 迁移、OPDS1/2、Tesseract OCR 分别提供独立工具或模块，完整高保真转换、OCR 文字层闭环及宿主服务接入仍待推进 |

Text and fonts cover Unicode 17 graphemes, line breaking and bidi, Latin, CJK, Arabic, Hebrew and selected Indic and Southeast Asian scripts. The engine supports vertical writing, ruby, fallback and variable fonts. See [WP7](docs/WP7-SCRIPTS.md) for additional scripts and the tested subsets for [COLR v1](docs/WP8_COLR_V1.md) and [SVG fonts](docs/WP8_SVG_FONTS.md). CSS and script coverage remain incomplete.

文字与字体覆盖 Unicode 17 字素/断行/双向分析、拉丁/中日韩/阿拉伯/希伯来及声明的 Indic/东南亚脚本，支持竖排、ruby、字体回退和可变字体。新增脚本见 [WP7](docs/WP7-SCRIPTS.md)，彩色字体的已测范围见 [COLR v1](docs/WP8_COLR_V1.md) 和 [SVG 字体](docs/WP8_SVG_FONTS.md)；完整 CSS 和所有文字脚本仍有未覆盖项。

PDF supports fixed-page rendering, text geometry, search and selection, standard password authentication, annotations, metadata and selected form edits. [Coverage](docs/SUPPORT_MATRIX.md) varies by colour, transparency group, image filter and edit type. Incremental updates preserve history and cannot remove sensitive data permanently. See [WP12A](docs/WP12A-FORMATS.md) and the [streaming notes](docs/WP12A-STREAMING.md) for additional CBZ images and streaming original files.

PDF 支持固定页绘制、文字几何、搜索选择、标准密码认证、标注、元数据和部分表单编辑。颜色、透明组合、图像过滤器和编辑类型的[支持范围](docs/SUPPORT_MATRIX.md)各有差异。增量更新保留历史原文，无法彻底移除敏感信息。CBZ 的扩展图像和原书流式读取见 [WP12A](docs/WP12A-FORMATS.md) 与 [存储专项](docs/WP12A-STREAMING.md)。

Lightweight conversion covers text and specified EPUB/HTML resources. OCR is an optional adapter. Writing PDF text layers and completing the interactive workflow remain open. Full-document snapshots and bounded chapter reading use separate entry points, with host and memory budgets defined per package. See [API ownership and limits](docs/NATIVE_API.md) and the [interface history](CHANGELOG.md).

轻量转换只承诺正文与声明范围的 EPUB/HTML 资源 preserve；OCR 为独立可选适配器，PDF 文字层写回与完整交互闭环仍待完成。完整文档快照和有界 EPUB 章阅读使用不同入口，宿主接入与内存预算见各包契约。接口、所有权与限界见 [NATIVE_API.md](docs/NATIVE_API.md)；接口演进历史保留于 [更新日志](CHANGELOG.md)。

<a id="工程质量与当前进展"></a>

## Engineering quality and progress · 工程质量与当前进展

Quality goals cover required CI and trusted builds on the default branch, EPUB timeouts and PDF opening and rendering failures, differential, pixel and performance tests against established engines, memory, long chapters, hostile inputs, and consistent licensing and releases. Required checks are active. Cloud runs verified release preparation for six original packages. Gaps remain in real-world document coverage. The [project overview](docs/PROJECT_OVERVIEW.md#五项工程质量目标) tracks each goal and its evidence.

当前质量目标是：默认分支强制 CI 与可信构建基线、EPUB 超时/PDF 打开绘制失败闭环、成熟引擎差分与像素/性能回归、内存/长章节/恶意输入专项，以及许可证和版本发布流程统一。默认分支必需检查已实际启用，六份原包发布准备已在云端验证；真实兼容语料仍有未覆盖范围，逐项现状与证据见 [项目概述](docs/PROJECT_OVERVIEW.md#五项工程质量目标)。

Four targets each passed 24 CPU hours of testing with strict cloud aggregation on the frozen SDK revision. A/B/C passed together on shared revision S = `686ce2fe` with 35 upstream jobs across 12 groups. [Run 39850404743](https://github.com/NoGod3524/EXReader/actions/runs/39850404743) confirmed acceptance. The SDK baseline K2 is `d46ff370`. See the [joint acceptance record](https://github.com/NoGod3524/EXReader/blob/8c25d2f67c5846b548a2aafa0060f06036c1d364/docs/handoffs/2026-10-22-ABC-accepted.md) for package scopes. Later checks on eight real documents and the core performance budgets appear below.

冻结 SDK 源码的四目标各 24 CPU 小时长测与严格云端汇总已通过，该结果只绑定其源码。A/B/C 已联合收口：共同源码 S=`686ce2fe`，12 组 35 个上游作业同源成功，严格汇总 run [39850404743](https://github.com/NoGod3524/EXReader/actions/runs/39850404743) 确认 accepted；SDK 基线 K2=`d46ff370`，详见 [联合验收登记](https://github.com/NoGod3524/EXReader/blob/8c25d2f67c5846b548a2aafa0060f06036c1d364/docs/handoffs/2026-10-22-ABC-accepted.md)。该轮只覆盖各包声明范围；后继真实八份语料与核心性能预算见下表。

The native reading roadmap started on `codex/r1-reading-core`. Each result applies to the revision tested.

原生阅读核心路线已在 `codex/r1-reading-core` 启动，状态按受测源码分开登记：

| Status<br>状态 | Scope<br>范围 |
| --- | --- |
| Complete<br>已完成 | At `54d8c592`, [run 39853356309](https://github.com/NoGod3524/EXReader/actions/runs/39853356309) passed 2/2 Linux jobs covering build, installation, installed consumers, nine synthetic formats and component checks for `reading-core` and `reading-library`, plus an initial 1 MiB TXT sample with 32 page turns. The earlier mock self-test failure at `61aa183` remains in run `39852907619`.<br>受测源码 `54d8c592`，run [39853356309](https://github.com/NoGod3524/EXReader/actions/runs/39853356309) 2/2 作业成功：Linux 上 `reading-core`、`reading-library` 的构建、安装、安装后消费者、九格式合成 smoke、组成判定与 1 MiB TXT/32 次翻页初始采样。前一源码 `61aa183` 的 run `39852907619` 因测量自验 mock 失败，记录保留 |
| Complete<br>已完成 | H1 at `9b968a16` passed 4/4 Windows and macOS jobs for both presets in [run 39854485070](https://github.com/NoGod3524/EXReader/actions/runs/39854485070), covering build, install, consumers (3/3 or 4/4) and smoke tests (9/9). H6 tracks stricter checks.<br>H1：Windows/macOS 两 preset，受测源码 `9b968a16`，run [39854485070](https://github.com/NoGod3524/EXReader/actions/runs/39854485070) 4/4 作业成功（构建、安装、消费者 3/3 或 4/4、smoke 9/9）；门禁加固由 H6 另行跟踪 |
| Complete<br>已完成 | R3 began with a one-page PDF and four-page CBZ at `3cd7bdf1` in [run 39855093753](https://github.com/NoGod3524/EXReader/actions/runs/39855093753). At `4b6f562c`, [run 39856195765](https://github.com/NoGod3524/EXReader/actions/runs/39856195765) added distinct pages in a three-page PDF and four-page CBZ, with 240 renders in 12 processes. A read-only check on 2026-10-22 confirmed success. See the [R3 record](https://github.com/NoGod3524/EXReader/blob/ea3d4d1a24c0febd8d14f110594b7226e2527c82/docs/READING-PDF-PERFORMANCE.md).<br>R3 初始 PDF/CBZ 测量（合成）：源码 `3cd7bdf1` 的 run [39855093753](https://github.com/NoGod3524/EXReader/actions/runs/39855093753) 测 1 页 PDF 与 4 页 CBZ 极小 fixture；可区分页面候选 `4b6f562c` 的 run [39856195765](https://github.com/NoGod3524/EXReader/actions/runs/39856195765) 加入 3 页 PDF/4 页 CBZ 合成文档，12 进程/240 次绘制，2026-10-22 只读核对为 success，见 [R3 记录](https://github.com/NoGod3524/EXReader/blob/ea3d4d1a24c0febd8d14f110594b7226e2527c82/docs/READING-PDF-PERFORMANCE.md) |
| Verified<br>已验证 | At `9854061`, six groups passed with 18 jobs and 30 artifacts from one revision, including cache, CMap/anchor, PDF rendering and bounded JPX fixes. See the [SDK freeze](docs/R5-SDK-FREEZE.md).<br>阅读SDK固定`9854061`：六组18执行作业/30工件同源通过，含缓存、CMap/anchor、PDF绘制和受限JPX修复。见[SDK冻结记录](docs/R5-SDK-FREEZE.md) |
| Verified<br>已验证 | R2 at `da1c183` passed three jobs in [run 39899523839](https://github.com/NoGod3524/EXReader/actions/runs/39899523839), including 8/8 complete books, 8/8 reopen checks and 24 JPX checks each for ON, ASan and OFF. See the [corpus](docs/R2-REAL-CORPUS.md) and [R4 fixes](docs/R4-CORE-HOTSPOTS.md).<br>R2固定八份真实文档与JPX专项：源码`da1c183`、run [39899523839](https://github.com/NoGod3524/EXReader/actions/runs/39899523839)三作业成功，整本8/8、重开定位8/8、ON/ASan/OFF各24项通过。见[语料记录](docs/R2-REAL-CORPUS.md)及[R4修复](docs/R4-CORE-HOTSPOTS.md) |
| Accepted<br>已验收 | H8–H11 at `5bc805a` passed on Windows, Linux, Apple and Android with 11 jobs and 11 required artifacts from the same revision. The [joint record](docs/R5-SDK-FREEZE.md) retains previous failures.<br>H8–H11四宿主共同源码`5bc805a`：Windows、Linux、Apple、Android四组11作业与11份必需工件同源通过，见[共同验收记录](docs/R5-SDK-FREEZE.md)；旧失败保留 |
| Accepted<br>已验收 | R3/R6 candidate `fa54027` passed 17/17 jobs in [run 39902467216](https://github.com/NoGod3524/EXReader/actions/runs/39902467216) with strict `accepted=true`. Six packages on three platforms, eight documents, 40 processes, 12 reference pages and frozen budgets passed together. See [R6](docs/R6-READING-RELEASE.md).<br>R3/R6 SDK候选：`fa54027`的run [39902467216](https://github.com/NoGod3524/EXReader/actions/runs/39902467216)17/17作业成功，严格accepted=true；三平台六包、八份语料、40进程与12参考页及冻结预算同次通过，见[R6记录](docs/R6-READING-RELEASE.md) |
| Active<br>已启用 | PR #2 merged. On 2026-11-03, `reading-required-core` became required for protocol, native, profiles, platforms and corpus (publisher 15368, strict, no bypass). E3 treated performance as advisory. The later [E1 workflow](.github/workflows/reading-perf-e1.yml) enforces frozen budgets on registered environments and reports other environments for reference. See the [performance policy](docs/validation/PERF-BASELINE-POLICY.md) and [issue #32](https://github.com/NoGod3524/EXReader/issues/32). Release preparation verified and exported all six packages. See [R6](docs/R6-READING-RELEASE.md).<br>PR #2已合入。2026-11-03起必需检查改为`reading-required-core`（protocol/native/profiles/platforms/corpus五组，发布者15368，strict，无bypass）。当时 E3 将性能检查列为 advisory。后续 [E1 工作流](.github/workflows/reading-perf-e1.yml) 对已登记环境执行冻结预算，跨环境仅提供参考。见[性能政策](docs/validation/PERF-BASELINE-POLICY.md)及 [issue #32](https://github.com/NoGod3524/EXReader/issues/32)。发布准备已原样核验并导出六包，见[R6记录](docs/R6-READING-RELEASE.md) |
| Open<br>后续范围 | The earlier collection of 1,710 documents remains unavailable. These eight are counted separately. Cross-platform performance, physical devices and screen readers need their own acceptance tests.<br>历史1710份库存仍未恢复，本批八份独立计数；跨平台性能、真机与读屏仍待各自验收 |

The first TXT and PDF/CBZ runs checked the measurement process on tiny synthetic inputs. Real-world coverage and performance budgets need independent testing. Zero RSS growth means the process stayed below its previous peak even if allocations occurred. New profiles require their own acceptance and endurance runs. See the [initial record](docs/READING-CORE-START.md) and [release criteria](docs/READING-CORE-GATE.md). Builds, tests and evidence aggregation run in GitHub Actions.

初始 TXT 与 PDF/CBZ 采样只针对极小合成工作负载，证明测量流程可运行，不是成熟性能基线，也不代表真实语料或任何性能预算已达标；RSS 增量为 0 只表示未超过进程先前高水位，不表示没有分配。新 profile 也不继承 S 的联合验收或旧源码长测。详见 [首轮启动记录](docs/READING-CORE-START.md) 与 [发布门槛映射](docs/READING-CORE-GATE.md)。所有构建、测试及证据汇总在 GitHub Actions 执行。

<a id="构建"></a>

## Building · 构建

Use a C11 compiler and CMake 3.24+. Initial configuration downloads pinned native dependencies for the enabled components and verifies SHA-256. Later builds reuse the cache.

需要 C11 编译器与 CMake 3.24+。首次配置联网下载启用组件的固定版本原生依赖，并验证 SHA-256；后续复用构建缓存。

Unicode property tables are compiled into C. Regular builds require neither Python nor a Unicode download. [Third-party notices](THIRD_PARTY_NOTICES.md) give the pinned tables and official tests, SHA-256 values, reproduction commands and Unicode-3.0 data licence. The SDK includes the licence text.

Unicode 属性表已编入 C，普通构建无需 Python，也不下载 Unicode 数据。表和官方测试的固定来源、SHA-256、重现命令与 Unicode-3.0 数据许可见 [第三方许可](THIRD_PARTY_NOTICES.md)；SDK 同时附带许可文本。

```sh
cmake -S . -B build/native -DCMAKE_BUILD_TYPE=Release
cmake --build build/native --config Release --parallel 4
ctest --test-dir build/native -C Release --output-on-failure
cmake --install build/native --config Release --prefix stage
```

On Windows, use the Visual Studio C toolchain. Some MinGW Ninja distributions require an ASCII directory junction for paths containing Chinese characters. MSVC uses a static CRT. Release library allocations with the corresponding `exr_*_free()` functions.

Windows 推荐 Visual Studio C 工具链；MinGW 的部分 Ninja 发行版无法处理中文构建路径，需要通过 ASCII 路径的目录联接配置工程。MSVC 使用静态 CRT；所有库分配的内存由对应的 `exr_*_free()` 释放。

Set `-DEXR_BUILD_TOOLS=OFF -DEXR_BUILD_TESTS=OFF` to build libraries only. On Linux, `-DEXR_SANITIZE=ON` enables AddressSanitizer and UndefinedBehaviorSanitizer. Android, iOS and iPadOS use their respective CMake toolchains and produce engine libraries only. See [cross-platform validation](docs/NATIVE_VALIDATION.md).

配置 `-DEXR_BUILD_TOOLS=OFF -DEXR_BUILD_TESTS=OFF` 只构建库。Linux 可用 `-DEXR_SANITIZE=ON` 启用 AddressSanitizer / UndefinedBehaviorSanitizer。Android、iOS 和 iPadOS 使用 CMake 对应工具链编译；该工程输出引擎库，不输出手机阅读器安装包。跨平台验证状态见 [验证记录](docs/NATIVE_VALIDATION.md)。

<a id="直接运行"></a>

## Running the renderer · 直接运行

```sh
exreader-render book.epub /path/to/font.ttf page.png 0 720 1040
```

On Windows, use this command.

Windows 的示例：

```powershell
.\stage\bin\exreader-render.exe tests/fixtures/sample.txt C:/Windows/Fonts/msyh.ttc page.png
```

The host or user supplies fonts. System fonts are distributed separately. The CLI accepts UTF-8 and Unicode paths and converts Windows arguments through a wide-character entry point.

字体由宿主或用户提供，系统字体文件不随项目分发。命令行可使用 UTF-8 / Unicode 路径；Windows 参数通过宽字符入口转换。

The C engine rendered this page.

这是 C 引擎实际生成的页面：

![Native C styles, images and table rendering · C 原生引擎渲染的样式、图片和表格](docs/styled-page.png)

<a id="性能基准"></a>

## Benchmarks · 性能基准

The default tools include `exreader-benchmark`. It reports JSON timings for opening, first-chapter parsing and layout, first paint, per-page layout, rendering and complete page turns (p50/p95), plus peak process RSS. Running it directly requires no Python.

默认工具构建同时生成 `exreader-benchmark`，输出打开、首章解析排版、首画、逐页续排 / 渲染 / 完整翻页 p50 / p95 和进程峰值 RSS 的 JSON；直接运行不需要 Python。

```sh
stage/bin/exreader-benchmark book.epub /path/to/font.ttf --max-pages 64
stage/bin/exreader-benchmark book.epub /path/to/font.ttf --max-pages 64 --paging
python tools/run_benchmarks.py stage/bin/exreader-benchmark /path/to/font.ttf build/benchmarks --runs 3
```

On Windows, use `stage/bin/exreader-benchmark.exe`. The Python runner generates fixed short, long single-paragraph and multi-chapter EPUBs, starts a fresh process per run and saves details and summaries. See the [performance record](docs/PERFORMANCE.md) for metrics, reproduction and archived 0.10, 0.11 and 0.12 results.

Windows 使用 `stage/bin/exreader-benchmark.exe`。Python runner 生成固定的短书、单段长章和多章 EPUB，每轮启动新进程并保存明细与汇总。测量口径、复现方法和已归档的 0.10 / 0.11 / 0.12 实测结果见 [性能记录](docs/PERFORMANCE.md)。

The installed `exreader-check-document` renders and extracts every part and page. `tools/check_corpus.py` isolates processes and saves successes, errors and timeouts. The [whole-document checks](docs/CORPUS_VALIDATION.md) list inputs, full and limited coverage and rejection criteria.

整本兼容检查使用安装包中的 `exreader-check-document`，逐部分、逐页绘制和提取；
`tools/check_corpus.py`隔离进程并保存成功、错误及超时证据。输入清单、完整/受限覆盖和拒绝条件见
[整本兼容验证](docs/CORPUS_VALIDATION.md)。

<a id="c-接入"></a>

## C integration · C 接入

```c
#include <exreader.h>

exr_document *doc = NULL;
exr_font *font = NULL;
exr_layout *layout = NULL;
exr_bitmap image = {0};
exr_error error = {0};
exr_status status;

status = exr_document_open("book.epub", &doc, &error);
if (status == EXR_OK) status = exr_font_open("font.ttf", &font, &error);
if (status == EXR_OK) status = exr_layout_create(doc, font, NULL, &layout, &error);
if (status == EXR_OK) status = exr_render_page_color(layout, font, 0, &image, &error);
if (status == EXR_OK) status = exr_bitmap_write_png(&image, "page.png", &error);

exr_bitmap_free(&image);
exr_layout_free(layout);
exr_font_free(font);
exr_document_free(doc);
```

To integrate a parser, put its output in a preorder node array and call the constructor.

接入自己的解析器时，将解析结果写入前序节点数组，再调用构造入口：

```c
exr_node_input nodes[] = {
    {EXR_NODE_DOCUMENT, SIZE_MAX, NULL, NULL, NULL, 0},
    {EXR_NODE_CHAPTER, 0, NULL, NULL, NULL, 0},
    {EXR_NODE_PARAGRAPH, 1, NULL, NULL, NULL, 0},
    {EXR_NODE_TEXT, 2, NULL, "Hello from a host parser.", NULL, 0}
};
exr_chapter_input chapter = {"main", "chapters/main", 1, 1};
exr_document_input input = {"Host document", nodes, 4, &chapter, 1, NULL, 0};
exr_document *doc = NULL;
exr_error error = {0};
exr_status status = exr_document_create(&input, &doc, &error);
/* On success, doc owns copies; pass it to the same layout/search/export APIs. */
exr_document_free(doc);
```

The result has format `EXR_CUSTOM`. Arrays, strings and resource bytes may be freed on return. No global parser registry is required. Structured persistence for custom documents is still pending. SQLite imports use original file bytes.

创建后的文档格式为 `EXR_CUSTOM`，输入数组、字符串和资源字节可在调用返回后释放。此入口不需要全局解析器注册表。自定义文档尚未提供结构化持久化；SQLite 书库仍按原文件字节导入。

Build complete host examples using only installed headers and libraries.

SDK 附带完整宿主示例，可只使用安装后的头文件和库编译：

```sh
cmake -S stage/examples -B build/host -DEXR_SDK=/absolute/path/to/stage -DCMAKE_BUILD_TYPE=Release
cmake --build build/host --config Release
```

Run `exreader-construct-example` with a font file and output PNG path to lay out a custom document. `exreader-anchor-example` saves and relocates a selection after an insertion without fonts or arguments. See the [API guide](docs/NATIVE_API.md) for constructor node names and XHTML conventions.

运行生成的 `exreader-construct-example`，传入字体文件和输出 PNG 路径，即可将自建文档排版为页面。`exreader-anchor-example` 无需字体和参数，演示保存选文并在正文插入内容后重新定位。构造接口的节点命名与 XHTML 行为约定见 [接口文档](docs/NATIVE_API.md)。

`exreader-lazy-example` creates three host parts and requests only index 1 by default. Pass an EPUB and zero-based part index to use its built-in EPUB index.

`exreader-lazy-example` 演示分段加载；默认创建三个宿主分段，只请求索引 1。提供 EPUB 和从 0 开始的分段索引时，改用内置 EPUB 索引：

```sh
exreader-lazy-example font.ttf host-part.png
exreader-lazy-example font.ttf epub-part.png book.epub 0
```

`exreader-text-example` demonstrates the standalone text boundary API without arguments or fonts. A 25-byte sample with combining characters, a ZWJ emoji, a flag and Chinese text produces four grapheme clusters and their UTF-8 ranges.

`exreader-text-example` 无需参数或字体，演示独立文字边界 API。示例验证 25 字节的组合字符、emoji ZWJ、旗帜和中文输入，输出 4 个字素簇及其 UTF-8 范围。

`exreader-font-example primary.ttf fallback.ttf output.png` creates a font set from host bytes, lists each character’s selected font and draws a page. The SDK includes small rectangular-glyph test fonts in `examples/fonts` for fallback checks. Hosts supply reading fonts.

`exreader-font-example primary.ttf fallback.ttf output.png` 演示从宿主字节创建字体集、打印每个字符所选字体并输出页面。SDK 的 `examples/fonts` 附带小型测试字体，使用矩形字形验证回退；实际阅读字体由宿主提供。

`exreader-page-example book.epub font.ttf output.png [page] [part]` shows chapter loading, resumable page layout, a three-page / 8 MiB payload budget and independent drawing. Page and chapter indices start at zero.

`exreader-page-example book.epub font.ttf output.png [page] [part]` 演示按章节索引加载、页级续排、三页 / 8 MiB 载荷预算以及独立绘制；页和章节索引从 0 开始。

[Public header](include/exreader.h) · [API and memory rules](docs/NATIVE_API.md) · [Third-party notices](THIRD_PARTY_NOTICES.md)

[公开头文件](include/exreader.h) · [接口与内存约定](docs/NATIVE_API.md) · [第三方许可](THIRD_PARTY_NOTICES.md)

<a id="版本保留"></a>

## Version history · 版本保留

The current C reader runs independently of a WebView or browser. The [JavaScript framework](https://github.com/NoGod3524/EXReader/commit/4533185), [reader UI](https://github.com/NoGod3524/EXReader/tree/codex/reader-app) and [MIT 0.1.1](https://github.com/NoGod3524/EXReader/tree/codex/reader-0.1.1) are historical archives. A [standalone migration tool](docs/WP12-MIGRATION-REVIEW.md) moves old IndexedDB data and backups to the native library. One-click migration in new hosts remains open. Historical release attachments describe earlier builds.

当前开发线使用 C 工程，阅读路径不依赖 WebView 或浏览器运行时。此前基于 JavaScript/WebView 的方案仅作历史保留，不再作为当前架构或发布目标： [JavaScript 框架](https://github.com/NoGod3524/EXReader/commit/4533185)、[带 UI 的阅读器](https://github.com/NoGod3524/EXReader/tree/codex/reader-app) 和 [MIT 版 0.1.1](https://github.com/NoGod3524/EXReader/tree/codex/reader-0.1.1) 保留为历史版本。旧 IndexedDB/备份到原生书库已有 [独立迁移工具](docs/WP12-MIGRATION-REVIEW.md)，新宿主的一键迁移入口仍待接入。历史发行附件不代表当前原生 SDK 的发布状态。

Copyright (c) 2026 EXReader contributors.

Original code and test assets use the [MIT licence](LICENSE), which permits commercial use, changes and redistribution. Third-party components retain their licences. Default builds and CI disable FAAD2. Binaries linked with FAAD2 via `EXR_ENABLE_AAC=ON` must comply with the GPL.

自有代码和原创测试资源使用 [MIT 协议](LICENSE)，允许商用、修改和再分发；第三方组件保留原许可。默认构建与 CI 关闭 GPL 依赖 FAAD2；手动启用 `EXR_ENABLE_AAC=ON` 的链接产物需遵守 GPL。


This fixed-page example uses only the public SDK.

固定页面宿主示例（仅使用公开 SDK）：

```sh
exreader-fixed-example book.pdf page.png 0
# 未嵌入字体的 PDF 可显式提供宿主字体：
exreader-fixed-example book.pdf page.png 0 fallback.ttf
```

This entry point uses the fixed-page model. For reflowable documents, continue to use `exr_document_open` and the layout and pager APIs.

该入口使用固定页面模型；重排文档仍使用 `exr_document_open` 和 layout/pager 接口。

See the [handoff](docs/HANDOFF.md) for progress, acceptance targets, reproducible builds and next steps.

当前进度、量化验收目标、构建复现和待办顺序见 [交接文档](docs/HANDOFF.md)。

</details>
