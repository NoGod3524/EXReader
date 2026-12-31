# 当前支持矩阵

本表是**单一入口的当前状态**：只列现在能做什么、边界在哪、由哪套回归守着。
历史批次叙述、逐次验证记录与像素参考仍见 [NATIVE_VALIDATION.md](NATIVE_VALIDATION.md)、
[NATIVE_API.md](NATIVE_API.md) 与 [PERFORMANCE.md](PERFORMANCE.md)；本表随每批交付更新，
发行时以本表为准。

- 版本：**3.42.0 开发版**，ABI epoch **1**，书库 schema **7**（三者独立管理；版本见 `cmake/versions.cmake`，schema 见 `src/library.c` 的 `PRAGMA user_version`）
- 标记：**支持** = 有公开接口、边界与回归；**部分** = 有实现但覆盖/兼容未完整；**未支持** = 明确拒绝或不存在接口
- 回归：`ctest` 名称。3.40.0 的 Windows GCC 默认及关闭可选图像解码器配置（均含 fuzz）各169/169，Linux ASan/UBSan 配置159/159；测试数随组件、fuzz和参考工具配置变化，见 `docs/validation/2026-10-21-png-reliability.json`

本轮包集成同源验收见 `docs/PARALLEL-INTEGRATION.md`、`docs/validation/parallel-integration.json`；
受测源码为 `9e4b595ed7e10dcb2d78f5547e4e6a11a04ba3a1`。Windows/Linux 已有独立原生参考宿主；
macOS/iPhone模拟器/iPad模拟器保留最小阅读应用与自动自检。各宿主范围、生命周期、无障碍和真机验收分别记录。
历史平台、真实语料和性能结果见 `docs/validation/2026-10-20-native-hosts.json`、
`docs/validation/2026-10-20-corpus-performance.json`。本次兼容语料协议通过，新增登记真实语料为 `0/1710`。
整本检查范围及拒绝条件见 `docs/CORPUS_VALIDATION.md`。
普通水平Latin表格单TEXT内容在无OpenType塑形/位图字体等条件下复用一次有界宽度扫描；
其余内容保留通用算法。本批对照与分类见 `docs/validation/2026-10-20-wp6-compatibility.json`。

3.38.3章输入采用ZIP回调和每次最多32KiB的XML输入，仍创建完整DOM和正文投影。
32MiB单成员、128MiB累计展开上限及公开快照生命周期不变；这是原完整快照路径的限制。
分块不变性、取消/CRC清理、加载内存和失败复核见 `docs/validation/2026-10-20-wp6-input-stream.json`。

3.39.0集成WP7的八个声明脚本及固定800例口径；主线Linux sanitizer与Windows结果分别记录于
`docs/validation/2026-10-20-wp7-integration.json`，原分支Windows证据保留于 `docs/validation/wp7-windows.json`。

3.40.0独立章阅读的预算、查询、正文输出与验收入口见 `docs/WP6-BOUNDED-READER.md`。
当前实现与原生CI证据对应源码 `635225fe6ceb7759a948a1d8cede0ab18ea1cee9`。
WP6已验收，冻结 SDK 候选的 WP16 五项登记出口已闭合，同源四目标各24 CPU小时及严格云端汇总通过。
后续宿主和可选包独立验收，旧源码时长不转移。当前记录见 `docs/validation/2026-10-20-wp6-window-reader.json`、
`docs/validation/2026-10-21-png-reliability.json`、`docs/validation/2026-10-22-reliability-cloud.json`。

## 输入格式

| 能力 | 状态 | 边界 | 回归 |
| --- | --- | --- | --- |
| TXT | 支持 | 编码探测、行/段落切分 | `native-text` |
| 严格 XHTML / HTML | 支持 | 只接受良构标记；**不做** HTML5 错误恢复 | `native-html-raw` |
| FB2 | 支持 | 命名空间、注释、内嵌图片 | `native-fb2` |
| EPUB 2/3 | 支持 | OPF/NCX/nav、资源、CFI；完整快照或独立有界章分页；CSS 为子集（见下） | `native-navigation`、`native-cfi`、`native-xml-input` |
| DOCX | 支持 | 段落/样式/表格/图片/关系；**不覆盖**完整 Word 打印版面 | `native-docx` |
| RTF | 支持 | 表格、列表、脚注、编号、fallback 字体 | `native-rtf`、`native-rtf-table`、`native-rtf-note` |
| MOBI / KF8 | 支持 | PalmDOC/Huff 解码、KF8 结构与资源 | `native-mobi`、`native-kf8` |
| CBZ | 支持 | PNG/JPEG/GIF/BMP 内置；WebP/TIFF/AVIF 为默认开启的构建选项。GIF/WebP/AVIF动画与多目录TIFF按原始页序展开（ID 为原名或原名`#N`），单图≤4096帧、整包≤10000页，不静默丢页；自然排序、ComicInfo、单页PNG/JPEG像素不变。编码/展开/页数预算见 [WP12A-FORMATS.md](WP12A-FORMATS.md) | `native-cbz`、`native-cbz-formats`、`native-image-formats` |
| PDF | 支持 | 见 PDF 各节；不支持的特性明确返回 `EXR_UNSUPPORTED`/`EXR_FORMAT` | `native-pdf-*` |

## 文本与字体

| 能力 | 状态 | 边界 | 回归 |
| --- | --- | --- | --- |
| Unicode 17 字素/断行 | 支持 | UAX #29 / UAX #14 默认规则，官方测试全量回归 | `native-line-boundary`、`native-case-reference` |
| 双向文字 | 支持 | UAX #9 段落分析 + L1/L2 重排；公开 `exr_bidi_*` 查询（含镜像与基级） | `native-bidi` |
| OpenType 塑形 | 支持 | GSUB/GPOS、连字、标记、字距、可变轴；阿拉伯预处理；Devanagari deva/dev2；Bengali/Tamil/Telugu/Kannada/Malayalam/Thai/Khmer/Myanmar 专用塑形 | `native-shaping`、`native-ot-variation`、`native-wp7` |
| 其他 Indic / 东南亚脚本 | 支持 | 仅声明 Bengali、Tamil、Telugu、Kannada、Malayalam、Thai、Khmer、Myanmar；每脚本真实字体50条+合成字体50条，共800例，HarfBuzz 14.6.0 对照；边界/已知差异见 [WP7-SCRIPTS.md](WP7-SCRIPTS.md) | `native-wp7` |
| 竖排 / 混轴 | 支持 | 统一页面竖排 + 横竖混排块续排 | `native-vertical`、`native-orthogonal` |
| Ruby | 支持 | 注音不参与 AUTO 方向快速判定 | `native-ruby` |
| 断词 | 支持 | C provider、词典可选、复合词、NOHYPHEN、大小写条件、拼写替换后再匹配、检查点 | `native-hyphen*` |
| COLR v0/CPAL、sbix、CBDT/CBLC、cmap 14 | 支持 | 层数/调色板/回退与位图 strike 规则保持；字形图像与调色板查询见 [text.h](../include/exr/text.h) | `native-font-color` |
| COLR v1 | 部分 | Paint 1–32 全部实现；paint 深度 64、节点 4096、stop 256、嵌套颜色字形 16 且拒绝环；单字形 8192 px/8 Mi 像素、共享工作预算与取消。复合仅支持 SRC_OVER 与 16 种混合模式，12 种 Porter-Duff 明确 `EXR_UNSUPPORTED`；可变 `PaintVar*` 由 FreeType 按当前设计坐标解析。矩阵与差异见 [WP8_COLR_V1.md](WP8_COLR_V1.md) | `native-font-color-v1` |
| SVG 字体 | 部分 | 冻结子集：`svg/g/defs/path/rect/circle/ellipse/line/polyline/polygon`、solid fill/stroke、transform、viewBox、组透明度、`currentColor`、gzip，以及 `id="glyph<gid>"` 选择；明确拒绝外部引用、脚本、image/use/text、渐变/pattern、mask/clipPath/filter、DTD/实体与 style 属性。边界见 [WP8_SVG_FONTS.md](WP8_SVG_FONTS.md) | `native-font-svg` |
| 宿主字体集 | 支持 | 1–32 个内存字体、整簇覆盖优先、逐标量回退；系统字体发现由宿主负责 | `native-font`、`native-book-font` |

## EPUB / 流式文档排版

| 能力 | 状态 | 边界 | 回归 |
| --- | --- | --- | --- |
| CSS 子集 | 部分 | 块/行内、字体、颜色、边距、对齐；完整 CSS 未冻结 | `native-complex-layout` |
| 表格 | 支持 | 指定/auto/fixed/百分比 列宽、top/middle/bottom/baseline、border-collapse（solid/dashed/dotted/double 线型）、rowspan、跨页续排、分页时重复 `<thead>` | `native-table-*` |
| 边框 | 支持 | 四边独立 width/style/color；`border` 与 `border-top` 等简写、1–4 值 `border-width`/`border-color`/`border-style`；块级、separate 单元格与 collapse 网格 | `native-border-edges` |
| 表格间距 | 支持 | `border-spacing` 接受 1–2 个非负长度（一值两轴共用，两值为水平/垂直），支持 `inherit`/`initial`/`unset` 与相对单位；百分比、`auto`、负值和多余记号作废该声明。`separate` 模型在外缘与轨道间保留间距，跨列/跨行单元格包含其跨越的间隙，竖排时物理轴互换；`collapse` 表格保留计算值但按 0 间距排列。见 [WP5 记录](WP5_BORDER_SPACING.md) | `native-table-spacing` |
| 浮动与绕排 | 支持 | float/clear、逐行绕排、长浮动/嵌套续排 | `native-float`、`native-table-fragments` |
| 分页与检查点 | 支持 | 页级续排、LRU 1–64 段、缓存字节/页预算、checkpoint 恢复 | `native-pager`、`native-page-cache`、`native-checkpoints` |
| 定位与命中 | 支持 | UTF-8 源偏移、CFI、TextQuote 锚点、改版后重定位 | `native-cfi-text`、`native-anchor` |
| 章内有界阅读 | 支持 | EPUB 独立入口；紧凑全局索引 + 字符串窗口；原子单元超预算拒绝；快照语义不变 | `native-chapter-*`、`native-style-budget` |

## PDF 阅读与绘制

| 能力 | 状态 | 边界 | 回归 |
| --- | --- | --- | --- |
| 对象与流解码 | 支持 | 交叉引用/对象流/压缩流，嵌套与长度上限 | `native-pdf-objects` |
| 原生书签与标签 | 部分 | 提供 XYZ 和七种 Fit 视图的页码、坐标与参数标志。结构元素保留原始标签，另提供 RoleMap、继承语言、ActualText 和 MCID 锚点 | `native-pdf-navigation`、[导航快照](API.md#exr_pdf_navigation_snapshot_read) |
| 字符映射继承 | 部分 | ToUnicode 可继承基流或 Adobe GB1、Japan1、CNS1、Korea1 的 UCS2 映射。子映射优先，编码空间须一致，递归链最多 8 层。嵌入 Encoding 可复用 GBK2K 或 UniJIS-UTF8 的横排、竖排表并局部覆盖 CID | `native-pdf-cmap`、`native-pdf-font`、`native-pdf-cjk-fonts` |
| 缺少 Unicode 映射的拉丁文字 | 部分支持 | 对失去字形名的符号 TrueType 子集，先保留显式映射。仅在 Calibri 6.27 常规或粗体参考表能验证全部字形轮廓、字宽和原始字形顺序时恢复可唯一确定的 ASCII 文字与连字。歧义保留为缺字。TeX CMSY 的独立版权圆环按组合圆圈 U+20DD 提取 | `native-pdf-cjk-fonts`、`tools/generate_pdf_latin.py` |
| 字体 | 支持 | Type1/TrueType/Type0/Type3、CID、编码表和字形名。GBK2K-H/V 支持单字节、双字节和四字节编码。UniJIS-UTF8-H/V 逐字符解码并保留 ToUnicode 所需的原始字节。竖排字形使用对应 CID，提取保留原文，并优先使用显式 ToUnicode | `native-pdf-font`、`native-pdf-cjk-fonts`、`native-pdf-cmap`、`native-pdf-type3` |
| JPEG 2000 内嵌透明度 | 部分 | 开启 JPX 时支持 `SMaskInData` 1 和 2，使用一个共用透明度通道。模式 2 在颜色转换前还原预混颜色。缺失的灰度或 RGB 声明可从 JP2 头读取。暂不支持逐色通道透明度或索引图的内嵌透明度 | `native-pdf-jpx`、`native-pdf-image` |
| 路径/图像/内联图 | 部分 | 常见图像过滤器、平铺与渐变图案。支持范围受颜色空间、绘制预算和图案类型限制 | `native-pdf-graphics`、`native-pdf-image`、`native-pdf-inline`、[图案复测](../tests/check_pdf_gradients.py) |
| 渐变与网格 | 部分 | 二维函数/轴向/径向及Domain映射、网格类型 **4/5/6/7**（Gouraud 三角/晶格、Coons、张量积），32 位坐标与最多 4 个颜色分量；采样计入共享工作预算。支持临时BBox裁剪和径向有效最大根；各分量函数数组共享 1 MiB、16 层和 1,024 个节点的上限。同一函数树内重复引用同一 Type 0 采样流只存储一份样本，仍逐节点验证并计算求值工作量；原生轴向/径向按实际裁剪区四点采样，使用 512 项色表并支持完整 Extend。径向渐变以首圆圆心为基准判定坐标范围，超限时按通用四点路径求值；旧宿主未提供paint时仍走有限位图外推；Type1使用512×512采样，自适应采样待实现；sh按规范忽略Background | `native-pdf-shading`、`native-pdf-shading-mesh`、`native-pdf-shading-mesh7`、`native-pdf-raster` |
| 文字几何/搜索/选择 | 支持 | 文字位置、搜索、选择、命中。可选词序支持横排最多八栏、跨栏标题和同一行中的双向文字。保留原始 UTF-8 偏移。复杂表格和缺字见[文字复测](../tools/hell_corpus/wild/unicode/compose.md) | `native-pdf-text`、`native-reader-layer`、`native-bidi` |
| 可选内容 | 部分 | 支持图层的临时开关、互斥组、锁定层、OCMD 策略与嵌套 `/VE` 表达式。切换影响页面、瓦片、标注和链接，隐藏图层的文字仍可提取 | `native-pdf-ocg-sigs`、[可见性契约](API.md#exr_pdf_set_layer_visibility) |
| 元数据 | 支持 | Info/XMP 读取与增量写回 | `native-pdf-metadata-write`、`native-metadata` |
| 认证 | 部分 | Standard R2–R6、RC4/AES、Crypt filter；**证书 PubSec、EFOpen、加密写回未支持** | `native-pdf-crypto` |
| 色彩 | 部分 | 支持 Device、Indexed、CalGray、CalRGB、Lab、ICCBased v2/v4→sRGB、Separation、All、None、DeviceN 和 Type 0 函数。按资源字典解析 DefaultGray、DefaultRGB、DefaultCMYK。匹配尺寸的软蒙版在 ICC 转换前还原 Matte，蒙版透明度独立于 DefaultGray。默认 DeviceCMYK 使用内嵌的 Argyll ICC，关闭 ICC 时使用朴素换算。**尚未支持 OutputIntent** | `native-pdf-color`、`native-pdf-calculator`、`native-render-audit` |
| 合成 | 部分 | 16 种混合模式，支持 RGB、Gray、CMYK，隔离与非隔离组、页面和子组挖空、区域缓冲。隔离 Gray 和 CMYK 组可双向嵌套。DeviceCMYK 路径、图像和 1–7 型渐变保留原生墨色。零不透明度仍保留形状。ICCBased 和 DeviceN 到组空间的转换仍有限制 | `native-blend`、`native-zero-opacity`、`native-nested-groups`、`native-inks`、[扫描、色彩与混合测试](../tools/hell_corpus/wild/full/visual.md) |
| 图形状态传递函数 | 部分 | 8 位显示支持 TR 与优先级更高的 TR2。支持单函数、四通道、Identity、TR2 Default 和 q/Q。独立 RGB 表面的隔离组在组内合成后映射。外部回调和没有独立 RGB 表面的组按绘制源映射，非线性曲线在嵌套组中可能有差异 | `native-pdf-ap-synthesis`、`native-mask-functions` |
| 图形状态软遮罩 | 部分 | Alpha/Luminosity、BC、Identity 及 Type 0/2/3/4 TR。CalRGB 软遮罩组在显示 RGB 中合成，显式背景色按白点、Gamma 和矩阵转换。支持精确变换BBox、K/I、q/Q/None和单次整组提交；活跃mask聚合64MiB，嵌套共享工作预算。原41场景+8拒绝、作用域27+3、新函数/图像/几何72+8。AIS及图片内在shape/opacity已接入，新增166场景+4拒绝值与192个画布组合；外部参考差异逐项记录 | `native-pdf-groupcs`、`native-pdf-ap-synthesis`、`native-mask-scope`、`native-mask-functions`、`native-pdf-raster`；[对照口径](MASK_SEMANTICS.md) |
| 标注 | 部分 | 原生 SDK 可增删改 Text、Highlight、Underline、StrikeOut、Squiggly、Ink、FreeText 和 Stamp 并生成外观。自由文本及命名印章支持从左到右排版。图章也可使用非预乘 RGBA 位图 | `native-pdf-markup`、`native-pdf-appearance`、`native-pdf-write` |
| AcroForm 表单 | 部分 | 支持带继承的字段快照和文本、勾选、单选、选择控件的原子增量写回。`exr_pdf_form_write_ex` 增加多行文本、分格文本及可编辑单选下拉框。计算接口支持 `AFSimple_Calculate` 和 `AFRange_Validate`。不执行任意脚本，不写入双向文本外观或签名 | `native-pdf-form`、`native-pdf-form-dynamic`、[接口](../include/exr/pdf_edit.h) |
| XFA | 部分 | 支持简单数据、重复组、字段定位、预览和部分算术计算。只修改符合条件的未签名、未加密文件中的既有数据。动态表单已核对分页和控件数，尚未验证整页像素 | `native-pdf-form-dynamic`、[200 份公开表单](../tools/hell_corpus/wild/forms/README.md) |
| 数字签名 | 部分 | 支持单签名者分离式 CMS、RSA、RSA-PSS、ECDSA 与 RFC 3161 文档时间戳。离线信任策略由宿主指定时间和信任锚。缺少有效 CRL 时吊销状态为未知。后续修订需单独核对覆盖范围 | `native-pdf-signature-verify`、[离线策略](API.md#exr_pdf_signature_verify_ex) |
| 安全 redaction | 未支持 | 现有增量删除保留历史原文，不能充当擦除 | — |
| OCR | 部分 | 独立可选 Tesseract 5 适配器，不进入默认 SDK；清晰数字印刷中英/混排、显式旋转、文字/置信度/字框与页坐标映射已验收；真实扫描、高精度字框、自动方向检测、PDF文字层写回及搜索/选文/标注闭环未完成 | `docs/validation/wp11-ocr-adapter.json` |

## 书库、转换与音频

| 能力 | 状态 | 边界 | 回归 |
| --- | --- | --- | --- |
| 书库 | 支持 | SQLite、元数据/封面、标签/收藏/已读、文本与固定页进度、标注、音频书签、精确去重、事务备份；CBZ 原书支持 64 KiB 分块流式导入/去重与 blob 随机读取；PDF 通过只读文件映射解析元数据、匿名映射回读存储原书（单条≤2 GiB−1字节）。64 KiB是单次I/O缓冲；1 GiB CBZ原始实测新增私有峰值4,657,152字节，见 `docs/validation/wp12a-streaming.json` | `native-library-unique`、`native-library-stream`、`native-progress-library`、`native-page-annotations` |
| 旧 UI 数据迁移 | 部分 | 旧 IndexedDB v1 只读导出器及旧备份 ZIP→迁移包→独立 CLI→schema6书库；事务发布、重复/冲突、取消与重开复核已验收；未定位标注保留在账本，音频原件不入库；新宿主一键入口、真实 Tauri 窗口、macOS和真实用户库未验收，原件上限128MiB | `docs/validation/wp12-migration-review.json` |
| 转换/导出 | 部分 | 六种正文格式 36 向互转及 MOBI/KF8 输入→六目标（text profile，仅声明正文/段落/顺序/Unicode，非无损）；EPUB/XHTML→EPUB/HTML 资源包 preserve profile；**完整 WP12 高保真全格式往返、批注/复杂样式未覆盖；旧 UI 数据迁移由独立工具提供，见上一行**；MOBI/KF8/PDF/CBZ 写回未支持。契约见 [CONVERSION.md](CONVERSION.md) | `native-export-epub`、`native-export-html`、`native-export-xml`、`native-convert`、`native-convert-cli`、`native-convert-benchmark` |
| 音频 | 支持 | WAV/FLAC、可选 MP3/AAC/M4A/M4B、PCM、WSOLA 变速、六平台输出；随机读取源在 1 GiB WAV 上验证，WAV 读取使用 4 KiB 栈缓冲且不整文件驻留 | `native-audio`、`native-wave`、`native-flac`、`native-mp3`、`native-aac`、`native-stretch` |
| 移动音频会话 | 未支持 | 打断/后台/真机未验收 | — |

## SDK 与平台

| 能力 | 状态 | 边界 | 回归 |
| --- | --- | --- | --- |
| C SDK | 支持 | 默认完整包324个公开命名函数导出（原316个全部保留，章阅读新增8个）；组件裁剪按包内目标消费，`struct_size` 前缀兼容 | `native-abi`、`native-core`；导出证据见 `docs/validation/2026-10-20-wp6-window-reader.json` |
| C++ / Swift / JNI 适配 | 支持 | 安装后消费示例与 `-Xcheck:jni` | `native-fixed-example`、`native-wave-example` |
| 安装与包配置 | 支持 | `find_package(EXReader 3.42.0 EXACT CONFIG REQUIRED)` | CI 安装作业 |
| 桌面三平台 | 支持 | Windows/Linux/macOS 全量 CTest + 安装消费 | CI `desktop` |
| Android / iOS / iPadOS | 部分 | 库交叉编译、Swift适配、iPhone/iPad模拟器阅读自检；真机安装暂缓 | CI `android`、`apple-mobile` |
| 原生参考阅读 App | 部分 | Windows宿主覆盖书架、重排/固定页、选文标注、进度恢复及后台任务，但未接有界大章入口；Linux GTK宿主覆盖≤8MiB原书的重排阅读、书架、标注与恢复；macOS/iPhone/iPad仍为最小参考应用；完整跨平台生命周期、无障碍和移动真机验收未完成 | `docs/validation/wp13-windows-worker-review.json`、`docs/validation/wp13-windows-evidence-review.json`、`docs/validation/wp13-linux-review.json`；Apple自检见 `docs/validation/parallel-integration.json` |
| OPDS | 部分 | 独立 OPDS1/2 客户端与安装SDK消费者，Linux/Windows目录、搜索、分页、认证、获取及原子发布已验收；默认SDK不引入网络运行时；宿主UI未接入，参考传输仅HTTP，HTTPS需宿主TLS；facets、indirect acquisition、借阅/支付/LCP未实现 | `docs/validation/wp15-opds-review.json` |
| LCP EPUB | 部分 | Basic Profile：宿主口令、内存资源解密、日期与错误码；生产 profile、签名/证书校验、LSD 回收及 ADEPT 未支持，见 [DRM.md](DRM.md) | `native-lcp-*`；`evidence/drm-lcp-20261109/acceptance.json` |
| 可嵌入平台阅读视图 / TTS / 无障碍 | 未支持 | 可嵌入平台组件与这些服务尚未验收；目标见 [VERSIONING.md](VERSIONING.md) | — |

## 质量口径

| 项 | 当前值 |
| --- | --- |
| 桌面 CTest | 同源包集成的原生CI及七组包验收已通过严格云端汇总，见 `validation/parallel-integration.json`；引擎原验收见 `validation/2026-10-20-wp6-window-reader.json`、`validation/2026-10-21-png-reliability.json`；3.39.0联合记录保留于 `validation/2026-10-20-parallel-integration.json` |
| Sanitizer | 3.40.0源码的Linux ASan/UBSan 159/159见 `validation/2026-10-21-png-reliability.json`；当前源码普通CI不替代WP16长测 |
| 编译器门槛 | `-Wall -Wextra -Wpedantic -Werror` |
| Fuzz | 原生CI短测与四目标各24 CPU小时长测分开验收；固定引擎源码 `635225fe6ceb7759a948a1d8cede0ab18ea1cee9` 的长测及严格汇总通过，98/98作业、99份同源工件；见 [FUZZING.md](FUZZING.md) 与 `validation/2026-10-22-reliability-cloud.json` |
| 依赖 | 14 个第三方组件，全部 SHA-256 固定；WebP/TIFF/AVIF 为默认开启的可选构建项 |

## 更新规则

- 本表每交付一批更新一次；**状态变更必须同时有接口、文档与回归**，否则只记录为「部分」。
- 新增「支持」条目需给出边界与拒绝行为；删除条目需保留历史记录链接。
- 版本号按 [VERSIONING.md](VERSIONING.md) 分配：功能批升次版本，缺陷修复升补丁版本，ABI/schema 变更单独声明。
