# EXReader 2.0 Apple 客户端（macOS / iOS / iPadOS）

## 目标与目录

Apple 2.0 客户端是一个真实原生应用工程，位于 `apps/reader/apple2`，使用 EXReader 3.42.0 公共 C SDK、公开产品模块和共享 C++20 产品核心 `apps/reader/clients2`（只读复用，无 Android 改动、无旧 Apple host/旧 workflow 改动）。正常界面为中文顾客版，不包含调试按钮、账号门槛、测试凭据或占位内容；默认完全不联网、不需要登录。

- `apps/reader/apple2/bridge/EXReader2Bridge.h/.mm`：Objective-C++ 桥接，直接调用 `exreader2::DataStore` / `StatsStore` / 主题 / 漫画跨页与裁边逻辑；不复制产品规则。
- `apps/reader/apple2/Sources/`：SwiftUI 原生界面、阅读器/会话模型、系统朗读、文件导入、统计、同步、设置与隐藏 CI 验证驱动。
- `apps/reader/apple2/Resources/`：macOS/iOS `Info.plist` 模板、App Sandbox entitlements、Privacy manifest。
- `apps/reader/apple2/tools/MakeIcons.swift`：构建时用原生 CoreGraphics 生成 macOS/iconset 与 iOS 1024 图标；macOS 用 `iconutil` 生成 `.icns`，iOS 用 `actool` 编译 `Assets.car`。
- `apps/reader/apple2/scripts/`：Bash 3 兼容构建/资源准备/真实验证/产物安全扫描脚本；不含新增 Python。
- `.github/workflows/exreader-2-apple.yml`：独立 Apple CI 工作流。
- 只读复用 `examples/apple` 的成熟底层桥接文件：`HostSDK.swift`、`HostCatalog.swift`、`HostSearch.swift`、`HostNavigation.swift`、`HostAccount.swift`、`SelectableText.swift` 和 `examples/apple/product/` 模块图。原 `examples/apple` host 及其旧测试/工作流未改动。

## 实现功能

- **真实格式与导入**：PDF / EPUB / CBZ / TXT / HTML / FB2 / DOCX / RTF / MOBI 共 9 种格式，单文件导入上限 32 MiB（共享核心 `kMaxImportBytes`）。iOS 通过系统文件选择器（`fileImporter`）和 Info.plist 文档类型支持 Files / Open in；macOS 支持文件选择、Finder 打开（`onOpenURL`）和窗口拖放。使用安全作用域 URL（security-scoped resource）与私有暂存校验副本，导入 SHA-256/字节数核对后同时写入 SDK 书库、产品目录与 C++ 核心；原始文件损坏或中断导入回滚。PDF 密码/权限由 SDK 报告错误，不绕过保护，不嵌入 Web View/PDFKit 替代渲染。
- **书架与组织**：自适应封面网格（iPhone 双列、iPad/桌面多列）；真实 SDK 封面（`exr_library_blob`）优先，缺失时显示由真实书名/格式生成的排版封面；搜索书名/作者/格式，全部/在读/收藏/已读完筛选，按最近阅读/最近添加/书名/进度升降序（筛选、排序、搜索均由 C++20 核心 `shelf()` 完成）；收藏、编辑书名/作者、导出原件、确认移除；显示进度/已读完状态。
- **原生阅读**：SDK 分页/固定页渲染（`exr_pager_*`、`exr_fixed_*`）直接转 `CGImage` 显示；流式 EPUB/TXT/HTML/FB2/DOCX/RTF/MOBI 与有界 EPUB 章节；PDF/CBZ 固定版式缩放（设置中的基础缩放 50–300% 与工具栏/双指/双击缩放叠加）；流式排版字号 12–34、行距 120–240%、段距 0–24pt、页边距 16–64pt，纸感/日间/护眼/夜间/跟随系统主题（颜色来自 C++ 核心 `themeColors()`），保留原书配色开关，从左到右/从右到左翻页方向。设置中的“保存阅读进度与阅读统计”关闭时不写入新的进度与统计（仍可显式保存书签/标注），与共享核心设置语义一致。
- **漫画**：CBZ 单页/双页跨页、封面单独、日式从右到左视觉顺序、基于像素分析的保守自动裁边（核心 `buildComicSpreads` / `visualSpreadOrder` / `analyzeComicCrop` / `effectiveComicCrop`）与原图对照开关（关闭/显示原图时核心不裁剪）。
- **阅读位置与恢复**：固定页用 SDK position，流式用 SDK anchor，`library.epub_progress` 保存有界 EPUB 章节+精确 selector；退出/切书/进后台保存，重新打开恢复；同时把页、总页数、千分比、已读完写回 C++ 核心书架进度。
- **目录与书内搜索**：复用产品 `reader_navigation` 与 `reader_search` 模块。目录支持子目录、上下批、歧义候选选择和“片段不存在只开章首”确认；搜索为 SDK 字面、区分大小写匹配，分批加载、取消与精确跳转。注意 `tests/fixtures` 中结构 EPUB 可搜索正文，CBZ 无可搜索文字。
- **选文、高亮、笔记与书签**：原生 `SelectableText`（iOS UITextView / macOS NSTextView）真实文本选择、复制、五色高亮/笔记、书签；C++ 核心保存可移植标注并生成 Markdown 与 JSON 导出，SDK 笔记保存精确锚点；支持列表定位、编辑笔记、删除，重新打开后仍可跳转；无正文/无文字页面不提供虚假选文。
- **统计**：C++ 核心 `StatsStore` 聚合今日/累计/最近 7 天/本月、翻页、连续天数、达标天数、每日目标、7 日柱状图、书目排行；支持修改目标、导出 Markdown/JSON、清空；只记录聚合数据，不含正文、批注、搜索词或本机路径。
- **TTS**：系统 `AVSpeechSynthesizer` 朗读当前页文字，自动选择中文/英文语音，支持暂停/继续/停止；音色取决于设备系统语音（无自建/在线 TTS）。
- **用户同意的安全同步**：默认离线。用户在“云盘同步”中填写 HTTPS WebDAV 地址、显式勾选同意并点击连接后，才用产品 `exr_webdav`（Foundation URLSession）与 `reader_session` 手动同步产品目录中的书库书目资料（书名、作者、格式、原件身份）与原件副本；授权可仅在内存或显式保存到系统钥匙串（`exr_credentials` / Apple Security）。同步完成后接收远端书目；云端独有书籍在书架下方显示，点击“下载并导入”会校验 SHA-256 后入库。阅读进度、书签与批注保存在本机 C++20 核心，本版本不上传、不接收也不合并它们。无后台同步、无定时任务、无自动上传、无测试云盘凭据。
- **系统与无障碍**：跟随系统深浅色（`跟随系统` 主题随 `colorScheme` 重新排版）；Dynamic Type 使用系统字体样式；主要工具/图标按钮提供约 44pt 触控区与中文辅助功能标签；原生文本与内置 Noto Sans CJK SC OFL 字体；macOS 启用 App Sandbox（用户选择文件读写 + 网络客户端 entitlement），iOS 系统沙盒与 Privacy manifest；支持横竖屏/iPad、灵动/多任务窗口尺寸重排（流式防抖重排并保留阅读位置）。

## 构建与 CI

工作流 `.github/workflows/exreader-2-apple.yml` 触发条件：推送到 `codex/desktop-2.0` 且改动相关路径，或手动 `workflow_dispatch`；权限仅 `contents: read`，checkout `persist-credentials: false`，无 secrets、自托管 runner、发布/部署、定时任务或自动提交，带并发组与超时。所有构建逻辑使用 Bash + CMake + 原生 Xcode 工具（`xcrun swiftc/clang++/actool/iconutil/lipo/codesign/simctl`），没有新增 Python 代码。

1. `portable`（ubuntu-latest）：校验 SDK 3.42.0、脚本 Bash 语法，CMake 构建并 `ctest` 运行共享 C++20 核心测试。
2. `macos`（macos-15）：CMake 分别构建 EXReader 3.42.0 SDK + 公开产品模块的 `arm64` 与 `x86_64` 独立前缀（`x86_64` 保持 `-DWEBP_ENABLE_SIMD=ON` 并传入 baseline `-msse2`，避免 `libwebp` v1.5.0 在 `WEBP_ENABLE_SIMD=OFF` 时附加 `-mno-sse2` 触发 Xcode 16.4 macOS SDK `math.h` 的 `_Float16` 报错，并校验构建文件不含 `-mno-sse2`；不改 SDK 源码也不禁用任何格式），使用 `lipo` 合并为 universal 前缀并逐库校验双架构；再构建 C++ 核心、Objective-C++ 桥和 Swift 双架构切片并 `lipo` 成 universal `.app`，App Sandbox ad-hoc 签名；校验图标/资源/字体/许可/全部切片动态依赖与 `LC_RPATH` / `LC_ID_DYLIB`；在真实 macOS 应用上执行两阶段验证。
3. `ios-sdk`（macos-15，矩阵 `iphonesimulator` / `iphoneos`）：CMake 交叉编译 arm64 iPhoneOS 或当前 runner 架构的 iOS Simulator SDK 与产品模块，作为内部 handoff artifact（保留 1 天）。
4. `ios-test`（macos-15，矩阵 `iphone` / `ipad`，依赖 `portable` + `ios-sdk`）：构建 iOS Simulator `.app`，启动对应 iPhone/iPad 模拟器并安装，执行两阶段真实应用验证，采集命名 PNG 截图与报告。
5. `ios-device`（macos-15，依赖 `ios-sdk`）：构建通用 arm64 `iphoneos` `.app`，生成未签名 `.ipa` 与 `.xcarchive`，校验结构、架构、Info.plist 与无 `_CodeSignature`。
6. `finalize`：汇总 macOS / iPhone / iPad / iPhoneOS / core 报告与包，安全扫描凭据类文件，生成 `SHA256SUMS`、`BUILD-CLASSIFICATION.txt`、`BUILD-INDEX.txt`，上传完整 bundle。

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

正常 UI 不显示任何测试控件；仅有启动参数 `--exreader2-automation phase1|phase2` 时启用隐藏验证驱动。CI 不使用模拟数据或仅编译检查，而是在实际 `.app` 中：

- 导入仓库真实 fixture：`tests/fixtures/pdf-reader-text.pdf`（重命名 `EXReader2-Guide.pdf`）、`tests/fixtures/pdf-hybrid-real/word-5.pdf`（5 页真实 Word 混合 xref PDF，重命名 `EXReader2-Pages.pdf`）、`tests/fixtures/pdf-pages.pdf`（低层页树/异常内容流夹具，重命名 `EXReader2-PagesParser.pdf`，仅作隔离渲染错误上报与空页恢复回归）、`tests/fixtures/pdf-hybrid-real/image-only.pdf`（纯图 PDF，重命名 `EXReader2-ImageOnly.pdf`，验证无文字页渲染与空文本无告警）、`tests/fixtures/structure.epub`（多章节有界 EPUB，含 “Alpha bold 中文”）、`tests/fixtures/comic.cbz`（4 页 CBZ）、`tests/fixtures/sample.txt`（中英文流式 TXT）。
- Phase 1：校验 C++ 核心（版本、9 格式、主题、漫画跨页/顺序、默认设置）；导入 5 本真实书（Guide、Pages、Story、Comic、Text）；打开 1 页 PDF 读取并搜索 `EXReader`、跳转、加书签并截图；打开 5 页 PDF 校验第 1 页画面与文字、翻到第 2 页校验画面与文字、加书签并截图；在临时隔离书库执行 PDF 回归（校验 `ReaderEngine.optionalFixedTextPolicy` 窄范围可选文本策略；确认 `pdf-pages.pdf` 第 0 页仍如实报 `EXR_FORMAT` / `Tj` 渲染错误、第 1 页仍报 `EXR_FORMAT` 且不隐藏错误、第 2 页空页仍可恢复渲染且无错误提示；确认 `image-only.pdf` 正常渲染且无文字不报警告）；打开结构 EPUB 搜索 `Alpha`、跳转、保存高亮和书签、翻到下一章并记录章节/路径/偏移、页面索引与文字前缀；打开 CBZ 切换双页跨页并确认两张页面图、截图；打开 TXT 应用字号 28/行距 180/护眼主题、翻页并截图；关闭后校验 C++ 导出（Markdown/JSON）与统计翻页/书目数；写 `phase1.json`。
- Phase 2（新进程、同一持久化数据）：校验重启后 5 本书、设置、高亮/书签；打开 5 页 PDF 验证恢复到第 2 页（含画面与文字）；打开 EPUB 对比 phase1 记录的章节/路径/字节偏移验证精确恢复（页索引同时记录，允许字号变化导致的换页差异），定位高亮回到 “Alpha” 并截图；调用系统 TTS 路径并停止；确认默认离线/未配置同步；校验统计持久化与导出；回到书架截图；写 `report.json`。
- 命名截图：`01-library.png`、`02-pdf-reader.png`、`03-pdf-page2.png`、`04-epub-reader.png`、`05-comic-spread.png`、`06-txt-reader.png`、`07-epub-restored.png`、`08-library.png`。应用内通过真实 `UIWindow`（UIKit）或 `NSWindow.contentView`（AppKit）渲染实际界面为 PNG；主机脚本验证每个文件存在、>1000 字节且 PNG 签名正确。
- 任一步失败、超时、缺失资源/截图、构建或签名校验失败，工作流以非零退出失败，不生成虚假通过报告。

## 本轮本地实际检查（Windows）

本轮在本机 Windows 上执行可行检查，临时文件全部位于独立 QA 根的 `apple-check/09bf3` 目录：

- 使用本机 Git Bash `bash -n` 检查 `apps/reader/apple2/scripts/*.sh` 全部 6 个脚本语法。
- 解析 `.github/workflows/exreader-2-apple.yml` YAML 并校验全部 `run` 块 Bash 语法（替换 GitHub 表达式后 `bash -n`），校验 4 个 plist/entitlements/privacy XML 文件。
- 固定夹具诊断：确认 `tests/fixtures/pdf-pages.pdf` 为低层页树/内容流拼接夹具（第 0 页 `(hello) Tj` 缺少 `BT`/`ET` 与字体，第 1 页为未闭合字符串 `(hel`，第 2 页为 `null`），`src/pdf_content.c:1599-1600` 对渲染与提字路径均会返回 `EXR_FORMAT: Invalid or unsupported PDF content operator 'Tj'`；确认 `tests/fixtures/pdf-hybrid-real/word-5.pdf` 为 5 页可渲染 Word 混合 xref PDF（ToUnicode CMap 映射 `Hybrid Word acceptance page 1..5` 与表格），`tests/fixtures/pdf-hybrid-real/image-only.pdf` 为 1 页无字体纯图 PDF。
- `ReaderEngine.loadOptionalFixedText` 与 `ReaderModel` 静态检查：渲染错误继续抛出不隐藏，仅在渲染成功后的可选提字阶段对 `EXR_NO_TEXT_LAYER` 静默回退为空文本、对 `EXR_FORMAT`/`EXR_UNSUPPORTED`/`EXR_ENCODING`/`EXR_LIMIT`/`EXR_FONT` 保留画面并显示非阻塞提示，其余错误（如 `EXR_CANCELLED`/`EXR_MEMORY`/`EXR_IO`/`EXR_ARGUMENT`）原样抛出；`cleanupAfterClose()` 清空 `errorText` 防止跨书残留。

**未在本机编译或运行**：本机无 macOS/Xcode/Swift/Apple SDK 与模拟器，且沙盒无外网无法下载 `freetype` 依赖以在 Windows 编出完整 PDF SDK；因此 macOS、iPhone Simulator、iPad Simulator、iphoneos 的编译、签名、打包、真实应用验证与回归断言必须由协调者推送后运行 GitHub Actions 工作流来证明。未证明前不应声称 Apple 构建或测试已通过。

## 已知限制

- iOS 设备归档未签名，真机安装/商店分发需要拥有者自己的 Apple 签名；CI 不验证真机安装、TestFlight/App Store 提交、notarization 或 Developer ID 签名。
- macOS 构建为 ad-hoc 签名开发者包（App Sandbox 启用、未 notarize），不是商店或可公开下载的正式发行包；第一次启动可能被 Gatekeeper 要求右键打开。
- 同步为显式手动 HTTPS WebDAV，仅同步产品目录书目资料与原件副本；本地编辑书名/作者或收藏会同步更新本机产品目录，但首次同步之后不会自动生成新的远端元数据修订，接收远端时也不会覆盖本地编辑；不含阅读进度/批注云同步或合并、后台自动同步、云盘冲突自动合并或本地删除向远端传播；CI 不连接真实云盘；Google Drive/iCloud 等未集成。钥匙串在无签名/受限环境可能不可用，此时授权仅保留当前运行。
- 仅支持核心规定的 9 种格式（不含 PPT/PPTX），单文件 32 MiB 上限；加密/受保护 PDF 仅显示 SDK 错误，不绕过权限；扫描版 PDF OCR、CBZ 文字搜索/选字、竖排书写未实现（UI 明确说明）；PDF/漫画保留原书颜色不做整页主题重排。
- 流式“从左到右/从右到左”翻页方向仅影响阅读方向逻辑与固定版式跨页顺序；图书自身 CSS 方向仍由 SDK 处理。有界 EPUB 进度百分比按本章估算，核心书架仍保存章节 selector 与进度千分比；跨章节的整书百分比未计算。
- TTS 只调用系统 `AVSpeechSynthesizer` 朗读当前页（自动中/英语言），未在 CI 中人工试听音频输出；无后台音频播放模式。
- 标注的 SDK 精确定位依赖 SDK notes 与核心记录同时存在；极端情况 SDK 笔记缺失时会退回页/偏移定位。
- 自动化验证覆盖 macOS、booted iPhone 模拟器与 booted iPad 模拟器；真机 UI、真实 iCloud/Files 提供器、外部 WebDAV 服务器、辅助功能 VoiceOver 实机走查与 Dynamic Type 全档截图仍需后续人工/设备验证。
