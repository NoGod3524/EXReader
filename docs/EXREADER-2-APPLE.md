# EXReader 2.0 Apple 客户端（macOS / iOS / iPadOS）

## 目标与目录

Apple 2.0 客户端是一个真实原生应用工程，位于 `apps/reader/apple2`，使用 EXReader 3.42.0 公共 C SDK、公开产品模块和共享 C++20 产品核心 `apps/reader/clients2`（只读复用；不改 C SDK ABI、不改旧 Apple host 行为或旧 workflow；仅对 `examples/apple/HostSDK.swift` 做向后兼容的 3.42 固定格式与别名支持扩展）。正常界面为中文顾客版，不包含调试按钮、账号门槛、测试凭据或占位内容；默认完全不联网、不需要登录。

- `apps/reader/apple2/bridge/EXReader2Bridge.h/.mm`：Objective-C++ 桥接，直接调用 `exreader2::DataStore` / `StatsStore` / 主题 / 漫画跨页与裁边逻辑，以及 `apps/reader/portable-sync2`（`exreader2_portable_sync_clients2`）跨设备阅读记录同步引擎（`captureDataStoreDraft` → 后台 `buildSnapshotFromDataStoreDraft` / `runFolderSync` / `runDavSync` / `parseSyncSnapshot` → 主线程 `applySnapshotToDataStore` + `store.save()`）；不复制产品规则，绝不用 `clients2` 整数 JSON 解析器解析设备快照。
- `apps/reader/apple2/Sources/`：SwiftUI 原生界面、阅读器/会话模型、跨设备同步凭据与无重定向 HTTPS WebDAV 传输（`PortableSync.swift`）、系统朗读、文件导入、统计、同步、设置与隐藏 CI 验证驱动。
- `apps/reader/apple2/Resources/`：macOS/iOS `Info.plist` 模板、App Sandbox entitlements、Privacy manifest。
- `apps/reader/apple2/tools/MakeIcons.swift`：构建时用原生 CoreGraphics 生成 macOS/iconset 与 iOS 1024 图标；macOS 用 `iconutil` 生成 `.icns`，iOS 用 `actool` 编译 `Assets.car`。
- `apps/reader/apple2/scripts/`：Bash 3 兼容构建/资源准备/真实验证/产物安全扫描脚本；不含新增 Python。
- `.github/workflows/exreader-2-apple.yml`：独立 Apple CI 工作流。
- 只读复用 `examples/apple` 的成熟底层桥接文件：`HostSDK.swift`、`HostCatalog.swift`、`HostSearch.swift`、`HostNavigation.swift`、`HostAccount.swift`、`SelectableText.swift` 和 `examples/apple/product/` 模块图。原 `examples/apple` host 及其旧测试/工作流未改动。

## 实现功能

- **真实格式与导入**：PDF / EPUB / CBZ / TXT / HTML（`.html`/`.htm`/`.xhtml`） / FB2（`.fb2`/`.fbz`） / DOCX / RTF / MOBI（`.mobi`/`.prc`/`.azw`/`.azw3`/`.kf8`） / PPT / PPTX 共 11 种格式，PDF 和 CBZ 上限 128 MiB，其他格式上限 32 MiB。iOS 通过系统文件选择器（`fileImporter`）和 Info.plist 文档类型（`CFBundleDocumentTypes` + 导入的 UTType 扩展名/MIME 标签）支持 Files / Open in；macOS 支持文件选择、Finder 打开（`onOpenURL`）和窗口拖放。使用安全作用域 URL（security-scoped resource）与私有暂存校验副本，导入 SHA-256/字节数核对后写入 SDK 书库与 C++ 核心；PPT/PPTX 由 `HostLibrary.importUnique(..., allowPresentations: true)` 调用真实 SDK `exr_library_import_unique` 校验并存储，32 MiB 上限在复制、读取、导入与导出各层强制，原始 ZIP 或泛用 OLE2 容器改名为 `.pptx`/`.ppt` 会被 SDK 解码器拒绝并回滚；原始文件损坏或中断导入回滚。PDF 密码/权限与 DRM 由 SDK 报告错误，不绕过保护，不嵌入 Web View/PDFKit 替代渲染。
- **PPT/PPTX 固定演示文稿（11 格式支持）**：共享核心 `supportedFormats()` 已包含 `Format::Ppt`（SDK 代码 10）与 `Format::Pptx`（SDK 代码 11），均为固定版式、不可流式重排、不可文字搜索。Apple 端由 `ReaderEngine` 通过真实 SDK `exr_library_fixed`（内部 `exr_fixed_open_memory`）打开、`exr_fixed_render`（`HostFixed.render`）逐页渲染为 RGBA `CGImage`；完整支持翻页导航、工具栏/双指/双击缩放与设置中的固定版式缩放（50–300%）、书签/页面笔记（clients2 标注）、关闭/切书/后台保存与精确页码恢复。SDK 3.42 对演示文稿不提供文字提供器，因此 `pageText` 始终为空，界面禁用/明确提示不支持文字搜索、目录与选字（`ReaderEngine` 返回明确中文诊断，绝不伪造选文或文字层）；TTS 同样禁用。`HostLibrary.generateAndStoreFirstPageCover` 在导入与启动时用真实 `exr_fixed_render` 生成首页 PNG 缩略图并写入私有 SDK `cover` 栏（≤8 MiB），重启后可从书架解码显示。
- **超过 32 MiB 的 PDF 与 CBZ** 使用 C++20 `large-docs2`。安全作用域文件先分块写入私有暂存目录，再核对长度和 SHA-256。PDF 导入使用磁盘快照，需要为暂存、快照和 SQLite 预留空间。打开后 PDF 按范围读取，CBZ 使用 SDK 流式读取。单页渲染，按需查询页面，目录每批 32 项。大 CBZ 保留裁边，采用单页模式。PDF 提取文字、搜索和原件导出检查复制权限，文字标注检查批注权限。进度、书签和标注保存在 2.0 客户端，翻页和退出均不更新 SDK 原件行。SDK 的解码、压缩包成员及内存限制仍适用。
- **大文件读取缓存** 仅用于超过 32 MiB 的 PDF 和 CBZ。SDK 书库存储原件，导入和启动时从 SDK 分块计算 SHA-256，读取及原件导出每次最多 4 MiB。应用在系统 Caches 下的私有目录保存副本，C++ 缓存总上限 256 MiB，超限按写入时间淘汰。打开时核对 SDK 书籍格式、原件长度及副本完整摘要。副本损坏时本次从 SDK 读取，下次缺失时直接从 SDK 重建，写入失败仍可读取原件。删除书籍时同步清理缓存。缓存不进入同步和导出目录。
- **旧版目录隔离与原件导出**：既有 9 格式 `reader-catalog.db` / `reader_commands` / `original-export` / 旧版云盘原件共享无法表示 PPT/PPTX，因此 Apple 2.0 将演示文稿只写入 SDK 私有书库与 `clients2::DataStore`：不调用 `HostCatalog.attach`/`searchSourceKey`/`repairMissing`，不进入旧版云盘同步页，不触发原件上传；旧版 9 格式书目与旧宿主路径保持原行为。演示文稿的“导出原件”走独立 `HostLibrary.exportDeckOriginal`，以有界 SDK `exr_library_source` 读取（32 MiB 上限）并核对产品 SHA-256/长度，字节一致后才写出，绝不绕过 SDK 校验或使用外部解析。
- **书架与组织**：自适应封面网格（iPhone 双列、iPad/桌面多列）；真实 SDK 封面（`exr_library_blob`）优先，PPT/PPTX 使用真实首页渲染缩略图，缺失时显示由真实书名/格式生成的排版封面；搜索书名/作者/格式，全部/在读/收藏/已读完筛选，按最近阅读/最近添加/书名/进度升降序（筛选、排序、搜索均由 C++20 核心 `shelf()` 完成）；收藏、编辑书名/作者、导出原件（演示文稿走有界 SDK 原件导出）、确认移除；显示进度/已读完状态。
- **原生阅读**：SDK 分页/固定页渲染（`exr_pager_*`、`exr_fixed_*`/`exr_fixed_render`）直接转 `CGImage` 显示；流式 EPUB/TXT/HTML/FB2/DOCX/RTF/MOBI 与有界 EPUB 章节；PDF/CBZ/PPT/PPTX 固定版式缩放（设置中的基础缩放 50–300% 与工具栏/双指/双击缩放叠加）；流式排版字号 12–34、行距 120–240%、段距 0–24pt、页边距 16–64pt，纸感/日间/护眼/夜间/跟随系统主题（颜色来自 C++ 核心 `themeColors()`），保留原书配色开关，从左到右/从右到左翻页方向。设置中的“保存阅读进度与阅读统计”关闭时不写入新的进度与统计（仍可显式保存书签/标注），与共享核心设置语义一致。
- **漫画**：CBZ 单页/双页跨页、封面单独、日式从右到左视觉顺序、基于像素分析的保守自动裁边（核心 `buildComicSpreads` / `visualSpreadOrder` / `analyzeComicCrop` / `effectiveComicCrop`）与原图对照开关（关闭/显示原图时核心不裁剪）。
- **阅读位置与恢复**：固定页用 SDK position，流式用 SDK anchor，`library.epub_progress` 保存有界 EPUB 章节+精确 selector；退出/切书/进后台保存，重新打开时比较同步时间戳 `readingUpdatedAt` 与本机 SDK 时间戳，同步更新则优先恢复 `flowPart`/`flowOffset` 或固定页（异常时回退到本机 SDK 记录并提示），同时把页、总页数、千分比、已读完与流式章节/偏移写回 C++ 核心书架进度。PPT/PPTX 页码恢复由 SDK 书库 position 与 clients2 `Book` 进度双写，并在自动化中对比恢复页的渲染像素摘要以验证精确恢复。
- **目录与书内搜索**：复用产品 `reader_navigation` 与 `reader_search` 模块。目录支持子目录、上下批、歧义候选选择和“片段不存在只开章首”确认；搜索为 SDK 字面、区分大小写匹配，分批加载、取消与精确跳转。注意 `tests/fixtures` 中结构 EPUB 可搜索正文，CBZ/PPT/PPTX 无可搜索文字；演示文稿调用搜索或目录时返回明确“不支持文字搜索/目录导航”诊断，UI 直接禁用对应按钮并显示说明。
- **选文、高亮、笔记与书签**：原生 `SelectableText`（iOS UITextView / macOS NSTextView）真实文本选择、复制、五色高亮/笔记、书签（流式书签为 `Bookmark` + `isFlow=true` + `part` + `byteStart==byteEnd==start==end`，标签存于 `note`）；C++ 核心保存可移植标注（含 `prefix`/`suffix`/`chapter`/`pageLabel`/`spans`/`rects` 微单位与单向粘性 `quoteRedacted` 脱敏标志）并生成 Markdown 与 JSON 导出，SDK 笔记保存精确锚点；支持列表定位（未脱敏标注优先按 SDK `exact + prefix + suffix + chapter` 匹配，再回退校验后的 `byteStart`；遵守 SDK 32 Unicode scalar / 128 字节上下文与 `SIZE_MAX` 偏移约束）、编辑笔记、单向脱敏、删除，重新打开后仍可跳转；无正文/无文字页面（含 PPT/PPTX）不提供虚假选文。
- **统计**：C++ 核心 `StatsStore` 聚合今日/累计/最近 7 天/本月、翻页、连续天数、达标天数、每日目标、7 日柱状图、书目排行；支持修改目标、导出 Markdown/JSON、清空；只记录聚合数据，不含正文、批注、搜索词或本机路径。
- **TTS**：系统 `AVSpeechSynthesizer` 朗读当前页文字，自动选择中文/英文语音，支持暂停/继续/停止；音色取决于设备系统语音（无自建/在线 TTS）。
- **跨设备阅读记录同步（Windows 2.0 兼容）与独立旧版云盘共享**：默认完全离线。
  - 主同步基于共享 C++20 `apps/reader/portable-sync2`（`schema = 2` 设备快照，兼容 Windows Desktop 2.0 与 Android 2.0），通过 `EXR2CoreBridge` 在所有构建切片（macOS universal、iPhone/iPad Simulator、arm64 `iphoneos`）中链接 `exreader2_portable_sync_clients2`、`exreader2_portable_sync` 与 `exreader2_core`。
  - 支持三种用户显式触发模式：1) **HTTPS WebDAV**（`PortableSyncDavTransport`，仅允许 HTTPS、默认严格 TLS 校验、拒绝所有 30x 重定向、ephemeral `URLSession` 无缓存/Cookie、严格同源与路径校验、4 MiB XML / 8 MiB JSON 流式有界读取、取消与进后台取消、凭据绑定 `endpoint + username + accountId` 存 Apple Keychain，不可用时自动回退内存并在断开/变更时擦除）；2) **离线 JSON 快照导入/导出**（系统文件选择器沙盒作用域读写，兼容 Windows 2.0 快照）；3) **用户选择的本地/共享文件夹同步**（安全作用域访问）。
  - 同步内容包括所有 11 种格式（含 PPT/PPTX）的固定页/流式阅读进度、视图微单位、固定/流式书签与删除墓碑、标题/作者/系列/卷号/标签/收藏/`metaEdited`、五色高亮/笔记/页面笔记、`spans`/`rects`/`prefix`/`suffix`/`chapter`、冲突记录（保留败者文本不静默丢弃）以及单向粘性 `quoteRedacted` 脱敏。**绝不上传**书籍原文件、本地路径、文件名、密码/令牌或已脱敏摘录；关闭“保存阅读进度与阅读统计”（`saveHistory == false`）时不导出也不合并阅读位置与书签，但元数据与批注仍可同步。
  - **独立旧版云盘书库与原件共享**：原 `exr_webdav` / `reader_session` 书库书目与原件共享保留在同步面板底部独立折叠区（默认关闭，手动触发），与跨设备阅读记录同步相互独立；该旧版通道仍严格限定 9 格式目录，**不会包含或上传 PPT/PPTX 书目或原件**。无后台定时同步、无测试云盘凭据。
- **系统与无障碍**：跟随系统深浅色（`跟随系统` 主题随 `colorScheme` 重新排版）；Dynamic Type 使用系统字体样式；主要工具/图标按钮提供约 44pt 触控区与中文辅助功能标签；原生文本与内置 Noto Sans CJK SC OFL 字体；macOS 启用 App Sandbox（用户选择文件读写 + 网络客户端 entitlement），iOS 系统沙盒与 Privacy manifest；支持横竖屏/iPad、灵动/多任务窗口尺寸重排（流式防抖重排并保留阅读位置）。

## 构建与 CI

工作流 `.github/workflows/exreader-2-apple.yml` 触发条件：推送到 `codex/desktop-2.0` 且改动相关路径，或手动 `workflow_dispatch`；权限仅 `contents: read`，checkout `persist-credentials: false`，无 secrets、自托管 runner、发布/部署、定时任务或自动提交，带并发组与超时。所有构建逻辑使用 Bash + CMake + 原生 Xcode 工具（`xcrun swiftc/clang++/actool/iconutil/lipo/codesign/simctl`），没有新增 Python 代码。

1. `portable`（ubuntu-latest）：校验 SDK 3.42.0、脚本 Bash 语法，CMake 构建并 `ctest` 运行共享 C++20 核心（`apps/reader/clients2`）与便携同步库（`apps/reader/portable-sync2`）测试。触发路径已包含 `apps/reader/portable-sync2/**`。
2. `macos`（macos-15）：CMake 分别构建 EXReader 3.42.0 SDK + 公开产品模块的 `arm64` 与 `x86_64` 独立前缀（`x86_64` 保持 `-DWEBP_ENABLE_SIMD=ON` 并传入 baseline `-msse2`，避免 `libwebp` v1.5.0 在 `WEBP_ENABLE_SIMD=OFF` 时附加 `-mno-sse2` 触发 Xcode 16.4 macOS SDK `math.h` 的 `_Float16` 报错，并校验构建文件不含 `-mno-sse2`；不改 SDK 源码也不禁用任何格式），使用 `lipo` 合并为 universal 前缀并逐库校验双架构；再构建 C++ 核心、Objective-C++ 桥和 Swift 双架构切片并 `lipo` 成 universal `.app`，App Sandbox ad-hoc 签名；校验图标/资源/字体/许可/全部切片动态依赖与 `LC_RPATH` / `LC_ID_DYLIB`；在真实 macOS 应用上执行旧两阶段 + 独立演示文稿两阶段验证与证据门禁。
3. `ios-sdk`（macos-15，矩阵 `iphonesimulator` / `iphoneos`）：CMake 交叉编译 arm64 iPhoneOS 或当前 runner 架构的 iOS Simulator SDK 与产品模块，作为内部 handoff artifact（保留 1 天）。
4. `ios-test`（macos-15，矩阵 `iphone` / `ipad`，依赖 `portable` + `ios-sdk`）：构建 iOS Simulator `.app`，启动对应 iPhone/iPad 模拟器并安装，执行旧两阶段 + 独立演示文稿两阶段真实应用验证，采集命名 PNG 截图、报告与 `decks-evidence.txt`（含导出原件 SHA-256 门禁）。
5. `ios-device`（macos-15，依赖 `ios-sdk`）：构建通用 arm64 `iphoneos` `.app`，生成未签名 `.ipa` 与 `.xcarchive`，校验结构、架构、Info.plist 与无 `_CodeSignature`。
6. `finalize`：汇总 macOS / iPhone / iPad / iPhoneOS / core 报告与包，断言三平台 `validation/decks-evidence.txt` 含 PPT/PPTX 导出原件 SHA-256，安全扫描凭据类文件，生成 `SHA256SUMS`、`BUILD-CLASSIFICATION.txt`、`BUILD-INDEX.txt`，上传完整 bundle。

产物保留 30 天（内部 SDK handoff 1 天）。工作流不生成商店签名包，不含也不要求任何签名证书/描述文件/密钥。

### 产物与签名说明

- `EXReader2-macOS-universal-adhoc.zip`：ad-hoc 签名、启用 App Sandbox 开发者构建，适合本机测试；**不是** Developer ID 签名，**未 notarize**，首次运行可能需右键打开/移除 quarantine。
- `EXReader2-iOS-Simulator-adhoc.zip` 与 `simulator/EXReader2.app`：对应架构模拟器开发者构建，不能安装到真机或上架。
- `EXReader2-iOS-Device-unsigned.ipa` / `EXReader2-iOS-Device-unsigned.xcarchive.zip`：未签名 arm64 设备归档。真机安装/分发前必须由拥有者解压归档，用自己的 Apple Developer Team 证书、对应 provisioning profile 与所需 entitlements 对 `.app` 及其内嵌库重签，再重新打包 IPA 或通过自己的 Xcode 工程导出；仓库/CI 不包含也不使用这些私有材料。

### 本地 macOS 构建命令（需 macOS + Xcode）

```bash
bash apps/reader/apple2/scripts/prepare_assets.sh "$PWD/build/apple2/fixtures" "$PWD/build/apple2/font"
bash apps/reader/apple2/scripts/build_sdk_apple2.sh macos "$PWD/build/apple2/prefix-macos" "$PWD/build/apple2/sdk-build-macos"
bash apps/reader/apple2/scripts/build_apple2.sh \
  --platform macos --prefix "$PWD/build/apple2/prefix-macos" --output "$PWD/build/apple2/macos" \
  --archs "arm64 x86_64" --fixtures "$PWD/build/apple2/fixtures" --font "$PWD/build/apple2/font" \
  --source-sha "$(git rev-parse HEAD)" --entitlements "$PWD/apps/reader/apple2/Resources/EXReader2.entitlements"
bash apps/reader/apple2/scripts/run_macos_validation.sh \
  "$PWD/build/apple2/macos/EXReader2.app" "$PWD/build/apple2/validation/macos" "$(git rev-parse HEAD)"
```

字体来自 Noto CJK 固定提交 `f8d157532fbfaeda587e826d4cd5b21a49186f7c` 的 `NotoSansCJKsc-Regular.otf`，脚本按固定 SHA-256 校验；`OFL.txt` 一并打包进应用 `NotoSansCJK-OFL.txt`，SDK 第三方许可位于应用 `licenses/`。

## 真实应用自动化验证

正常 UI 不显示任何测试控件；仅有启动参数 `--exreader2-automation phase1|phase2|decks1|decks2`（演示文稿阶段另用 `--exreader2-reset` 开启独立工作区）时启用隐藏验证驱动。CI 不使用模拟数据或仅编译检查，而是在实际 `.app` 中：

- 导入仓库真实 fixture：`tests/fixtures/pdf-reader-text.pdf`（重命名 `EXReader2-Guide.pdf`）、`tests/fixtures/pdf-hybrid-real/word-5.pdf`（5 页真实 Word 混合 xref PDF，重命名 `EXReader2-Pages.pdf`）、`tests/fixtures/pdf-pages.pdf`（低层页树/异常内容流夹具，重命名 `EXReader2-PagesParser.pdf`，仅作隔离渲染错误上报与空页恢复回归）、`tests/fixtures/pdf-hybrid-real/image-only.pdf`（纯图 PDF，重命名 `EXReader2-ImageOnly.pdf`，验证无文字页渲染与空文本无告警）、`tests/fixtures/structure.epub`（多章节有界 EPUB，含 “Alpha bold 中文”）、`tests/fixtures/comic.cbz`（4 页 CBZ）、`tests/fixtures/sample.txt`（中英文流式 TXT）。
- Phase 1：校验 C++ 核心（版本、11 格式目录含 PPT/PPTX 与新旧别名、主题、漫画跨页/顺序、默认设置）；导入 5 本真实书（Guide、Pages、Story、Comic、Text）；打开 1 页 PDF 读取并搜索 `EXReader`、跳转、加书签并截图；打开 5 页 PDF 校验第 1 页画面与文字、翻到第 2 页校验画面与文字、加书签并截图；在临时隔离书库执行 PDF 回归（校验 `ReaderEngine.optionalFixedTextPolicy` 窄范围可选文本策略；确认 `pdf-pages.pdf` 第 0 页仍如实报 `EXR_FORMAT` / `Tj` 渲染错误、第 1 页仍报 `EXR_FORMAT` 且不隐藏错误、第 2 页空页仍可恢复渲染且无错误提示；确认 `image-only.pdf` 正常渲染且无文字不报警告）；打开结构 EPUB 搜索 `Alpha`、跳转、保存高亮和书签、翻到下一章并记录章节/路径/偏移、页面索引与文字前缀；打开 CBZ 切换双页跨页并确认两张页面图、截图；打开 TXT 应用字号 28/行距 180/护眼主题、翻页并截图；关闭后校验 C++ 导出（Markdown/JSON）与统计翻页/书目数；写 `phase1.json`。
- Phase 2（新进程、同一持久化数据）：校验重启后 5 本书、设置、高亮/书签；打开 5 页 PDF 验证恢复到第 2 页（含画面与文字）；打开 EPUB 对比 phase1 记录的章节/路径/字节偏移验证精确恢复（页索引同时记录，允许字号变化导致的换页差异），定位高亮回到 “Alpha” 并截图；调用系统 TTS 路径并停止；确认默认离线/未配置同步；校验统计持久化与导出；回到书架截图；写 `report.json`。
- 跨设备阅读同步验证（`phase1PortableSyncValidation`，隔离临时目录 + 真实导入的 `EXReader2-Pages.pdf` 与 `EXReader2-Story.epub`）：校验 HTTPS-only URL 策略（拒绝 HTTP/userinfo/traversal/query）；校验 `SyncCredentialStore` 端点+用户名绑定与清除；先断言默认未启用时文件夹同步被拒绝（`同步尚未启用。`），再显式调用 `syncConfigure(enabled: true, backend: folder, ...)`；构造双设备合成 Windows 2.0 `schema: 2` 快照（含浮点 `fraction`/`ratio`/`pan`/`rects`、系列/卷号/标签/`metaEdited`、对齐 UTF-8 边界的流式章节偏移与书签），严格按主线程 `beginSyncDraft` → 后台 `runFolderSync` → 主线程 `applySyncResult` 运行，断言：并发编辑冲突保留败者文本、删除墓碑不复活、`quoteRedacted` 单向粘性脱敏且不泄露敏感/本地路径、通过生产导入流程核对 SDK、产品书库与 C++ 存储的身份映射，验证 `ReaderEngine` 同步恢复 PDF 后正常翻页、有界 EPUB 页内偏移写回 SDK 后仅凭本地记录重开仍精确恢复（含 `exact + prefix + suffix + chapter` 上下文定位与 `byteStart` 回退）、幂等重复同步、离线快照导入/坏快照拒绝、以及 `saveHistory == false` 退出历史同步（仍保留元数据同步）；失败详情输出阶段名与无凭据错误原因；完成后清理临时目录且不影响主书库默认离线校验与 8 张命名截图。`run_macos_validation.sh` 与 `run_ios_validation.sh` 均断言 `phase1.json` 包含 `sync.catalog.mapping` 和 `sync.sdk.epub_resume` 且无失败检查。
- 在第一阶段完成后，验证脚本用 C++20 生成 12 页的 PDF 和 CBZ（各约 36 MiB），放入应用私有目录，不打进安装包。第二阶段以独立书库调用实际导入与阅读流程，断言首末页色块反转、逐页翻阅、页码目录、PDF 文字搜索、客户端进度重载、SDK 原件行进度不变和导出后重新导入去重。查看 `phase2/report.json` 的 `large.pdf` 与 `large.cbz`。其中 `peakRSSBytes` 依次记录导入前、导入后、读完后、重新导入后的进程历史峰值，单位为字节。该值包含应用其他操作，不能当作单个文件的内存增量。另记录 `peakRSSDeltaBytes`（导入、首屏、读完、重开、后续验证各阶段的历史峰值增量）。缓存验证覆盖首次打开和重开命中、等长损坏后回退、缺失重建和删除清理。`openMs` 统计打开固定版式句柄，`firstMs` 统计含打开在内的首屏时间，`lastMs` 统计从倒数第二页翻至末页，`reopenMs` 统计恢复末页，`fallbackMs` 与 `rebuildMs` 分别统计损坏回退和缺失重建至显示末页的时间，单位均为毫秒。
- 新增独立演示文稿阶段（`--exreader2-automation decks1 --exreader2-reset` 与 `decks2`，使用重置后的独立工作区，因此不改变原 5 本/2 阶段书目数与旧截图/报告）：导入真实 `tests/fixtures/ppt-real/wide-16x9/wide-16x9.ppt`（`EXReader2-Slides.ppt`，20 页、720×405）与 `tests/fixtures/pptx-real/twenty/twenty.pptx`（`EXReader2-Deck.pptx`，20 页、960×540）。验证 11 格式目录与别名/原始 ZIP/OLE2 拒绝、宿主扩展映射、SDK 存储 SHA-256/字节一致、旧版目录隔离、真实首页缩略图、32 MiB 上限拒绝超限、固定缩放设置持久化、PPT/PPTX 非空可见渲染（像素墨迹与摘要）、翻页导航、书签/标注持久化与导出、原件导出 SHA-256 字节一致、clients2 本地快照/同步快照隐私、搜索/目录/选字明确拒绝且无虚假选文，以及跨进程精确页码恢复（校验恢复页像素摘要与书签跳转）。`decks2` 在同一工作区重启后验证 2 本演示文稿、设置、书签、PPT 第 2 页与 PPTX 第 3 页精确恢复。命名截图新增：`09-decks-library.png`、`10-ppt-slide2.png`、`11-pptx-slide3.png`、`12-pptx-restored.png`、`13-ppt-restored.png`。
- 旧阶段命名截图保持：`01-library.png`、`02-pdf-reader.png`、`03-pdf-page2.png`、`04-epub-reader.png`、`05-comic-spread.png`、`06-txt-reader.png`、`07-epub-restored.png`、`08-library.png`。应用内通过真实 `UIWindow`（UIKit）或 `NSWindow.contentView`（AppKit）渲染实际界面为 PNG；主机脚本验证旧 8 张与演示文稿 5 张截图存在、>1000 字节且 PNG 签名正确，并从 macOS/iPhone/iPad 验证产物提取 `decks-evidence.txt`（夹具与导出原件 SHA-256、报告与截图校验值）、强制断言导出原件与仓库 PPT/PPTX 夹具 SHA-256 一致、检查所有必需检查名且无失败检查。
- 任一步失败、超时、缺失资源/截图、构建或签名校验失败，工作流以非零退出失败，不生成虚假通过报告。

## 本轮本地实际检查（Windows）

本轮（09g2）在本机 Windows 上执行可行检查，临时构建/探针目录位于独立 QA 根的 `apple-check/09g2` 目录（`core`、`portable-sync2`、`probe`），未自行删除：

- CMake/Ninja + MinGW g++ 构建并运行 `apps/reader/clients2`（含 11 格式与别名/PPT/PPTX 检测）与 `apps/reader/portable-sync2` CTests。
- 使用既有 Windows EXReader 3.42.0 `libexreader.dll` 编译运行只读探针，验证真实 SDK `exr_library_import_unique`/`exr_library_fixed`/`exr_fixed_render` 可渲染两份演示文稿夹具：PPT 20 页/720×405/墨迹像素 3480，PPTX 20 页/960×540、前两页墨迹 102886/96561 且页间像素摘要不同，原始 ZIP/OLE2 被 SDK 拒绝（`EXR_FORMAT`，未写入书库）。
- 用 Git for Windows `bash -n` 校验 `apps/reader/apple2/scripts/*.sh` 全部通过；PowerShell 解析 `Info-*.plist` XML 通过；核对 workflow YAML 路径/验证门禁与 Bash 3 兼容写法。
- 未在本机编译 Swift/Objective-C++ 或运行 Apple 应用（无 macOS/Xcode/Apple SDK/模拟器）。因此 macOS universal、iPhone/iPad Simulator、arm64 `iphoneos` 的实际编译、链接、签名、打包、缩略图/渲染/导出/恢复自动化与证据门禁，仍需协调者推送后由 GitHub Actions 工作流证明；未证明前不应声称 Apple 构建或测试已通过。

## 已知限制

- iOS 设备归档未签名，真机安装/商店分发需要拥有者自己的 Apple 签名；CI 不验证真机安装、TestFlight/App Store 提交、notarization 或 Developer ID 签名。
- macOS 构建为 ad-hoc 签名开发者包（App Sandbox 启用、未 notarize），不是商店或可公开下载的正式发行包；第一次启动可能被 Gatekeeper 要求右键打开。
- 跨设备阅读记录同步为显式手动触发（HTTPS WebDAV 拒绝重定向、离线 JSON 快照、用户选择文件夹），无后台定时同步；CI 使用隔离临时目录与双设备合成 Windows 兼容快照验证端到端同步与真实 SDK 恢复，不连接外部公共云盘或真实账号；Google Drive/iCloud 等未集成。钥匙串在无签名/受限环境可能不可用，此时授权自动回退为仅当前运行内存使用。
- 仅支持核心规定的 11 种格式（含 PPT/PPTX 与 `.htm/.xhtml/.fbz/.prc/.azw/.azw3/.kf8` 别名），单文件 32 MiB 上限；不关联原始 `.zip` 或未识别的 OLE2 容器，不绕过 DRM/加密/受保护 PDF；扫描版 PDF OCR、CBZ/PPT/PPTX 文字搜索与选字、目录、TTS、竖排书写未实现（UI 与引擎明确说明）；PDF/CBZ/PPT/PPTX 保留原书颜色不做整页主题重排。
- PPT/PPTX 仅支持 SDK 3.42 固定版式渲染能力：不提供文字提供器，所以没有虚假选字/搜索；不进入旧版 9 格式目录与旧版云盘原件共享；其本地书库、缩略图、书签/标注、阅读进度与原件导出由 SDK 私有书库 + clients2 完整支持，并与 portable-sync2 跨设备阅读记录同步兼容。
- 流式“从左到右/从右到左”翻页方向仅影响阅读方向逻辑与固定版式跨页顺序；图书自身 CSS 方向仍由 SDK 处理。有界 EPUB 进度百分比按本章估算，核心书架仍保存章节 selector 与进度千分比；跨章节的整书百分比未计算。
- TTS 只调用系统 `AVSpeechSynthesizer` 朗读当前页（自动中/英语言），未在 CI 中人工试听音频输出；无后台音频播放模式。
- 标注在有 SDK 笔记时优先精确恢复；缺失 SDK 笔记且未脱敏时按 SDK `exact + prefix + suffix + chapter` 匹配，最后回退校验后的 `byteStart`。
- 自动化验证覆盖 macOS、booted iPhone 模拟器与 booted iPad 模拟器；真机 UI、真实 iCloud/Files 提供器、外部 WebDAV 服务器、辅助功能 VoiceOver 实机走查与 Dynamic Type 全档截图仍需后续人工/设备验证。
