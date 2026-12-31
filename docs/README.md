# EXReader 文档与目录

[应用安装与使用](EXREADER-2.md) · [SDK 接入](INTEGRATION.md) · [C API](API.md) · [渲染演示](../showcase/landing.html) · [项目首页](../README.md)

## 找到要改的代码

| 任务 | 源码和说明 |
| --- | --- |
| 使用或开发阅读器 | [Windows 桌面版](../apps/reader/desktop2/README.md)、[Android](EXREADER-2-ANDROID.md)、[Apple](EXREADER-2-APPLE.md)、[Instant Reader](../apps/instant-reader/README.md) |
| 查看书架、批注、导入与同步 | [阅读器模块](../apps/reader/)、[功能与平台记录](reader/)、[桌面设计规范](../DESIGN.md) |
| 修改排版或渲染 | [公开头文件](../include/)、[C 引擎](../src/)、[架构](ARCHITECTURE.md)、[格式与渲染专题](engine/)、[格式覆盖](FORMAT-COVERAGE.md) |
| 在其他项目中使用 | [语言绑定](../bindings/README.md)、[WebAssembly](../wasm/README.md)、[原生示例](../examples/)、[可编译的文档示例](examples/)、[可选模块](../extras/) |
| 编译和打包 | [构建预设](../CMakePresets.json)、[CMake 模块](../cmake/)、[SDK 打包](../tools/release/README.md)、[包管理器配方](../packaging/)、[资源数据](../data/)、[第三方许可](../licenses/) |
| 运行测试和演示 | [测试与样本](../tests/)、[开发工具](../tools/)、[窗口采集](../ops/)、[本地演示](../showcase/)、[持续集成](../.github/workflows/) |

## 查阅验证结果

| 要查的问题 | 记录 |
| --- | --- |
| 候选版本有哪些已知限制？ | [发布评审](reports/PRODUCTION_READINESS_REPORT.md)、[离线安装验证](RELEASE_READINESS.md)、[平台验证](platforms/README.md) |
| PDF 的图像、文字和耗时表现如何？ | [PDF.js 对照](reports/PDFJS_PARITY_REPORT.md)、[浏览器测试](reports/SHOWCASE_REPORT.md)、[独立样本测试](validation/INDEPENDENT_ENGINE_BENCHMARK.md) |
| 原生引擎做过哪些性能优化？ | [性能和内存分析](reports/NATIVE_PERFORMANCE.md)、[原始测量数据](validation/audit-perf-20261210.json) |

各份报告对应文中注明的版本和样本。复查具体结果时，可从[验证数据](validation/)和[项目进度记录](reader-total-progress/)找到对应的构建和测试条件。

## 文件放在哪里

组件的用法放在组件自己的 README 中。引擎和阅读器的专题说明分别放在 [engine/](engine/) 和 [reader/](reader/)。需要长期引用的分析放在 [reports/](reports/)，原始数据放在 [validation/](validation/)。临时日志和构建产物留在忽略目录中。

[历史索引](../archive/)保留了旧分支和验收记录。早期的 [Windows 重排验收](https://github.com/NoGod3524/EXReader/tree/51116ec0df2694d3a37524803980bd1b4d1e7711/examples/windows/acceptance-step3) 和 [DOCX 导出复核](https://github.com/NoGod3524/EXReader/blob/51116ec0df2694d3a37524803980bd1b4d1e7711/tests/docx/RESULTS.md) 可在对应提交中查阅。
