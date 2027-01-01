# EXReader

EXReader 是采用 MIT 许可的 C11 原生 PDF 与 EPUB 阅读引擎，无需 WebView。打开 PDF 后，宿主可以直接取得页面的 RGBA 像素、文字与坐标。打开 EPUB 时，引擎按宿主给定的视口重新排版、分页。窗口、交互与存储都由应用控制。

[English](README_OSS_EN.md) · [离线项目首页](../showcase/landing.html) · [交互式实测图表](../showcase/evidence/charts.html)

![同一张矢量页面在 EXReader 原生 DLL 与浏览器 pdf.js 中的实际输出](../showcase/evidence/render-comparison.png)

## 拿自己的 PDF 试一次

Windows x64 安装 Python 3.10 或更高版本以及 Chrome 或 Edge 后，双击 **showcase/Start-Showcase.cmd**。仓库内附 Release DLL、PDF WebAssembly 模块、pdf.js、字体和三份 PDF，运行演示时可以断网。

1. 选择矢量图集、NIST 出版的技术文档或大内容流样本，也可以把自己的 PDF 拖入页面。
2. 选择 **Native DLL** 或 **WebAssembly**，点击 **Race EXReader vs pdf.js**。
3. 同步翻页，打开 **Pixel-diff overlay** 查看逐像素差异。WASM 模式下点击 **Extract page text** 可读取当前页的文字。

原生模式把文件字节发往本机回环地址，由独立 Python 进程通过 ctypes 调用 DLL。WASM 模式在浏览器里处理文件。引擎的内存输入上限为 128 MiB，最多 10,000 页，位图高度最多为 16,384 像素。工作台会显示各引擎的错误，原生或 WASM 任务超出两分钟后会终止。其他系统可用自己的共享库启动服务。[启动与构建](reports/SHOWCASE_REPORT.md)

~~~sh
python showcase/server.py --open --port 0 --library /path/to/libexreader.so
~~~

## 接入现有应用

| 宿主 | 从仓库根目录开始 |
| --- | --- |
| Python | python showcase/quickstart/pages.py showcase/samples/shs.pdf |
| Node 22+ | node showcase/quickstart/pages.mjs showcase/samples/shs.pdf |
| C11 | exr_fixed_open 打开文档，exr_fixed_pages 取得页数，exr_fixed_render 输出像素，使用完毕释放位图和文档。 |
| CMake | 通过 find_package(EXReader CONFIG REQUIRED COMPONENTS pdf) 找到已安装的 SDK，链接 EXReader::exr_pdf。 |

Python 示例默认加载随附的 Windows DLL，第二个参数可以指定其他共享库。Node 示例直接读取 WASM 模块并提取文字。项目首页的 CMake 选项卡给出了构建 C 示例的完整命令，首次源码构建会下载锁定版本的依赖。[可运行示例](../showcase/quickstart) · [C 接口](../include/exr/pdf.h) · [WASM 接口与构建](../wasm/README.md)

## 如何读实测数据

在 Intel Core Ultra 7 256V 上，以 640 像素宽度渲染 NIST 技术文档全部 36 页，原生 DLL 用时 **429.7 ms**，浏览器中的 pdf.js 用时 **957.6 ms**。按四次运行的中位数计算，EXReader 在这份文档上的全稿渲染加速为 **2.23 倍**。[逐次实测记录](../showcase/evidence/head-to-head.json)

两边从同一份内存数据开始，以相同目标宽度依次渲染全部页面。打开、首页渲染、全稿渲染分别计时。倍数是 pdf.js 的全稿耗时除以 EXReader 的耗时，小于 1 表示该次运行中 pdf.js 更快。原生内存记录 Python 与 DLL 所在进程的峰值工作集，浏览器内存按间隔采样整个专用浏览器进程树。JSON 保留逐页用时、画布尺寸、输入和首页图像的哈希。此前原生优化的前后对照单独绘图。[实测报告](reports/SHOWCASE_REPORT.md) · [原始数据](../showcase/evidence/head-to-head.json) · [原生优化数据](validation/audit-perf-20261210.json)

## 格式与边界

| 内容 | 当前范围 |
| --- | --- |
| PDF | 支持固定页面、图层、文字坐标和可选阅读顺序。替换字体可能改变外观。支持部分 AcroForm 计算、XFA 字段排版、预览和已有数据更新。分离式签名及文档时间戳可按宿主提供的证书和吊销列表离线验证。不执行文档脚本，不写入签名。[范围和样本](../tools/hell_corpus/wild/forms/README.md) |
| EPUB | 支持流式分页、章节导航及 CSS 子集。固定版面语义与媒体叠加的支持范围更窄。 |
| MOBI、DOCX | 可读无 DRM 的 MOBI/KF8，可重排 DOCX 的段落、表格与图片。Word 的完整打印版面和受保护的 Kindle 文件超出范围。 |
| 有声书 | 可选 PCM、MP3 解码。M4B 元数据读取与实际解码是独立能力。启用 FAAD2 AAC 解码会改变发行许可。 |
| WebAssembly | 本次 PDF 模块提供打开、页数、RGBA 与文字提取。PDF 密码认证、JPEG 2000、ICC 转换、编辑与音频模块未编入。 |

EXReader 自有代码使用 MIT 许可，随附组件保留各自的版权声明。原生集成无需浏览器运行时。MuPDF 提供 AGPL 和商业许可，PDFium 提供基于 C++ 实现的 C 接口，pdf.js 则可直接在浏览器绘制 PDF。[引擎对比与上游资料](../showcase/landing.html#compare) · [格式支持矩阵](CAPABILITY-MATRIX.md) · [第三方许可](../THIRD_PARTY_NOTICES.md) · [安全问题报告](../SECURITY.md)
