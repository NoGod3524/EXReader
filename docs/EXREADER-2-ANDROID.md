# EXReader 2.0 Android 客户端

## 目标与边界

`ExReader2Activity` 是正式 Android 入口（中文界面、本地书库、阅读、排版、批注、统计、同步、TTS、导出）。旧 `MainActivity` 与既有 host/uitest/contract 测试保持原样，仍可通过显式组件启动；只有 `ExReader2Activity` 声明 LAUNCHER / VIEW / SEND / SEND_MULTIPLE。

所有产品状态（设置、书架元数据、书签/批注、阅读统计、漫画跨页/裁边决策、标注与统计导出格式）由 `apps/reader/clients2` 下的可移植 C++20 核心 `exreader2_core` 拥有；Android 通过 `v2_jni.cpp`（`libexreader2_client.so`）调用。SDK 3.42.0 和既有 `exreader_host` / `exreader_product` 仍负责文档打开、渲染、存储、搜索、目录、阅读定位、批注模块与同步。

## 功能

- 11 种格式：PDF / EPUB / CBZ / TXT / HTML（`.htm`/`.xhtml`） / FB2（`.fbz`） / DOCX / RTF / MOBI（`.prc`/`.azw`/`.azw3`/`.kf8`） / PPT / PPTX；PDF 和 CBZ 单文件上限为 128 MiB，其他格式为 32 MiB，SAF 选择与 VIEW/SEND/SEND_MULTIPLE 入口均复用 `ImportEntry` 有界复制与严格格式校验（不关联未识别的原始 `.zip` 或泛用 OLE2 容器，不绕过 DRM）。
- 书架：两列封面卡片、封面缓存、搜索、全部/在读/收藏/已读完筛选、最近阅读/最近添加/书名/进度及升降序、收藏、编辑元数据、导出原件、移除。
- 阅读：PDF/CBZ/PPT/PPTX 固定版式缩放与平移（PPT/PPTX 通过应用内 `NativeFixed` / `ppt_renderer_jni.inc` 调用 SDK 3.42 `exr_fixed_open_memory` 与 `exr_fixed_render`，支持翻页、进度持久化与书签/页面笔记），EPUB/TXT 流式重排；目录、书内搜索；CBZ 单页/双页跨页、左右翻向、首页单独、保守自动裁边与原图对照（几何决策来自 C++ 核心）。
- 排版：纸感/日间/护眼/夜间/跟随系统，TXT/EPUB 整页主题（SDK 3.41/3.42），字号、行距、段距、页边距、翻页方向、原始配色、保存阅读历史开关；流式设置切换通过 SDK reading capture/resolve 保持精确位置。
- 选字与批注：ReaderView 真实文本层选择、复制、五色高亮、笔记、书签、页面笔记、批注列表跳转/删除、Markdown 与 JSON 导出（先写私有文件，再通过系统 CREATE_DOCUMENT 另存）。
- 统计：本地聚合今日/累计/最近 7 天/翻页/连续天数/达标与每日目标、7 日柱状图、Markdown/JSON 导出、清空；统计不含正文、批注、搜索词或路径。
- 同步与隐私：默认完全离线。跨设备阅读记录同步（`V2SyncDialog` / `V2DavTransport` / `V2SyncCredentials`）直连可移植 C++20 `apps/reader/portable-sync2` 核心，兼容 Windows Desktop 2.0 设备快照协议（`schema = 2`）：
  - 需明确勾选同意后才启用；非回环端点强制 HTTPS、禁用重定向/代理/Cookie/自动重试，凭据严格绑定 `(endpoint, username)` 并经 Android Keystore（`CredentialStore`）保存或仅本次内存使用；
  - 支持固定页进度与视图参数（`rotation`/`fraction`/`ratio`/`pan`/`zoom`）、流式阅读位置与书签（`flowPart`/`flowOffset`/`flowMarks`）、元数据（`title`/`author`/`series`/`seriesIndex`/`tags`/`favorite`/`metaEdited`）、高亮/笔记/页面笔记、跨章节 `spans`/`rects`/上下文（`prefix`/`suffix`/`chapter`/`pageLabel`）、删除墓碑、重复引用锚点、受限复制摘录单向粘性脱敏（`quoteRedacted`）、`saveHistory=false` 历史退出、真实本地编辑时间戳、并发编辑保护、取消、冲突保留与断开清除；
  - Android 端打开同步 EPUB 时通过 `BoundedEpub.seekFlowOffset` 恢复精确章节与 UTF-8 字节偏移，跳转批注/书签时通过 `BoundedEpub.seekFlowLocation` 优先调用 SDK `nativeResolve` 匹配引用及上下文（区分章节内重复引用），旧版无 `readingUpdatedAt` 的书籍自动回退原本地进度；书籍信息对话框支持编辑系列/卷号/标签；
  - 提供完全离线的 SAF 快照导出/导入与本地文件夹同步；旧版云盘书库/原件共享保持为独立可选入口（“旧版云盘书库（可选）”）。
  - 绝不上传书籍原文件、本地路径、文件名或密码；debug 构建的 `src/debug/res/xml/network_security_config.xml` 仅对 `127.0.0.1` / `localhost` 允许本地回环测试夹具，release 构建无此例外。
- 无障碍与系统集成：ReaderView 原有虚拟文本节点；全屏沉浸模式；系统 TTS 朗读当前页；跟随系统深色。

## 构建与 CI

新工作流：`.github/workflows/exreader-2-android.yml`，触发分支 `codex/desktop-2.0` 或手动 `workflow_dispatch`，无 secrets、权限仅 `contents: read`。

1. 使用 SDK 源码 `3.42.0`（`tools/sdk_version.py` 校验），分别交叉编译并安装 `x86_64` 与 `arm64-v8a` 的 SDK 与产品模块；规范化 `libexreader.so` SONAME/NEEDED 后打包进 `jniLibs`。
2. Gradle 8.9 / JDK 17 / AGP 8.6.1 / compileSdk 35 / minSdk 26：
   - `x86_64` debug app + `app-debug-androidTest.apk`（含 `ExReader2ContractTest`）+ `client2test` UI 测试模块；
   - `arm64-v8a` debug APK 与 unsigned release APK。
3. 新增 `-PexrClient2Only=true` 只跳过旧 host 测试 source set（默认 false，旧工作流/旧测试不变）；`-PexrClient2Tests=true` 注入新的核心 JNI 合约测试。
4. 验证 APK 内仅含目标 ABI 的 5 个 native 库；工作流同时确认 `examples/android/app/src/main/assets` 下的 catalog 资源、固定字体与许可证在构建前已生成且非空。
5. API 34 x86_64 模拟器上由版本化脚本 `tests/reader_client2_android/run_emulator_validation.sh` 执行；工作流仅传单行 `script: bash tests/reader_client2_android/run_emulator_validation.sh`，因为 `reactivecircus/android-emulator-runner@v2` 会把内联 `script` 的每一行分别交给 `sh -c` 执行，变量、循环、函数与 heredoc 不能写在内联脚本文本里。
   - 先检查 `x86_64` debug APK 内确实打包了运行期资源 `assets/reader-catalog-v1.json`、`assets/Reader.otf`、`assets/OFL.txt`；等待模拟器启动与 `/sdcard/Download` 共享存储就绪（含写入探测、诊断及重启恢复重试）；先将仓库 fixtures（`EXReader-Guide.pdf` / `EXReader-Story.epub` / `EXReader-Comic.cbz` / `EXReader-Text.txt` / `EXReader-Slides.ppt` / `EXReader-Deck.pptx`）推送到 `/sdcard/Download` 并逐文件校验设备端 SHA-256。
   - 用 `adb install -r -t` 安装 production app 与契约测试 APK，并用 `pm path` / `pm list instrumentation` 确认两个包以及 `org.exreader.host.test/org.exreader.host.ExReader2ContractTest` instrumentation 真正注册；随后先跑 `org.exreader.host.ExReader2ContractTest`（真实 JNI、11 格式与别名校验、PPT/PPTX 原生渲染与持久化、损坏备份、统计隐私、漫画裁边/跨页与跨设备同步），拉取契约报告（外部目录拉取失败时回退 `run-as` 读取应用内部私有报告）。
   - 安装 `client2test` UI 驱动与测试 APK，同样确认包和 `AndroidJUnitRunner` 注册；清空应用数据。
   - 再跑 `org.exreader.host.client2test.ExReader2WalkthroughTest`，真实系统文件选择器导入 4 类既有夹具与 PPT/PPTX 20 页演示文稿，驱动阅读、搜索、目录、主题、选字、高亮、笔记、导出（含 `.pdf`/`.ppt`/`.pptx` 原件导出）、漫画跨页、统计/同步/说明对话框、强制停止后恢复页面（含 PPT 第 2 页），并保存截图；传入本次运行的 `GITHUB_SHA` / `GITHUB_RUN_ID` / `GITHUB_RUN_ATTEMPT` 绑定报告来源。
   - 校验全部使用 Bash + jq（不新增 Python 校验代码）：instrumentation 退出码与 `INSTRUMENTATION_CODE: -1`；契约报告 `passed=true`、`failedCount=0`、`checks>=19`（含 11 格式契约、PPT/PPTX 原生渲染/持久化与 8 项跨设备同步/回环 WebDAV/Windows 快照互通/冲突/脱敏/取消/断开测试）且全部通过；UI 报告 `passed=true`、`failed=0`、`total>=13`、`passed==total`、13 个必需 case 全通过、API 34 模拟器以及 source/run/attempt 与当前 GitHub 运行一致；至少 11 张有效 PNG 截图（大于 1000 字节且 PNG 签名正确，报告列出的截图均存在）；私有 Markdown/JSON 批注导出和原件导出（含 `.pdf`/`.ppt`/`.pptx`）内容。任一门禁失败即非零退出。

### 大文件读取与验证

Android 2.0 使用 SDK 3.42.0。超过 32 MiB 的 PDF 和 CBZ 从应用私有暂存文件进入 `large-docs2`。SDK 持有原件，导入完成后释放暂存文件。PDF 导入期间使用磁盘快照，CBZ 分块写入。首次读取时以 4 MiB 为上限分块核对 SDK 原件 SHA-256。会话内只在同一 SDK 原件句柄依然有效且书籍 ID、格式、长度和哈希全部一致时复用校验结果。封面和正文均按页获取尺寸并渲染。大文件目录按钮支持按页码跳转。获得复制权限且存在文字层时，PDF 支持按页搜索、选字和朗读。单次返回最多 32 个搜索结果，选字和朗读仅处理 4 MiB、65,536 个文字区域以内的页面。PDF 原件导出和页面笔记分别检查复制及批注权限。书名、作者、标签和进度保存在客户端记录中，翻页时不重写 SDK 原件所在的数据库行。

导入或同步提交后，应用可在私有缓存目录保存一份经过校验的只读副本。PDF 和 CBZ 合计最多 256 MiB，按写入时间淘汰旧文件。每次打开都重新核对缓存长度及 SHA-256。缺失或损坏时回退到 SDK 原件并尝试重建。移除书籍时同步清理读缓存。完整扫描缓存会增加 PDF 初次打开耗时，但可减少翻到后半部分页面时的书库读取。

CI 在临时工作区生成两份各约 36 MiB、12 页的有效文档。模拟器通过系统文件选择器导入，验证第二页、PDF 选字和跨页搜索、末页跳转、强制停止后恢复、封面缓存及原件导出哈希。报告分别记录选择文件到入架、打开首页、下一页、跳到末页和冷启动恢复的界面耗时，并附截图和内存采样。生成的文档不进入 APK 或上传的证据包。PPT 和 PPTX 的原生测试使用经哈希核对的私有测试副本，界面测试仍使用系统文件选择器。

### 产物与签名

- `exreader2-x86_64-debug.apk`、`exreader2-client2test-debug*.apk` 为 Gradle 临时 debug keystore 签名，仅用于测试/旁载。
- `exreader2-arm64-v8a-debug.apk` 为 Gradle debug 签名。
- `exreader2-arm64-v8a-release-unsigned.apk` 故意保持 unsigned，由发布方自行持有 release keystore 签名；CI 不含/不上传任何 release 密钥或凭据。
- 工作流不产生已签名的发布版/商店版 APK；上述 debug APK 是开发者/测试构建，`exreader2-arm64-v8a-release-unsigned.apk` 在发布方签名前不是可交付的商店包。
- 上传前安全步骤会检查待上传目录并拒绝 `.jks` / `.keystore` / `.p12` / `.pfx` / `.pem` / `.key` / SSH 私钥 / `.env` 等凭据或私钥类文件；上传路径同时以 `!` 模式排除这些文件。上传内容仅包含 APK、`SIGNING.txt`、`SHA256SUMS`、契约与 UI 报告、截图、fixtures 校验和及构建日志，保留 14 天。

## 本地验证

本地 Windows 无 Android SDK/NDK/模拟器，因此未在本机执行 Android 编译、打包或模拟器测试。本次 pre-push 审查实际执行的本地检查：

- 使用 Git Bash 对 `tests/reader_client2_android/run_emulator_validation.sh` 及从工作流提取的全部 Bash 片段执行 `bash -n` 语法检查，全部通过；
- 解析 `.github/workflows/exreader-2-android.yml` YAML，确认结构有效且模拟器步骤为单行 `script` 调用；
- 扫描工作流、新脚本与本文档，无硬编码个人路径、密钥或凭据；新校验逻辑均为 Bash + jq，未新增 Python 代码。

本轮之前已有的本地验证结果保留如下（本轮未重新执行 Android 构建）：

- C++20 核心 CMake/CTest：`exreader2-core-tests` 通过（132 checks）。
- `v2_jni.cpp` 使用本机 JDK 21 JNI 头与 MinGW g++ 在 `-std=c++20 -Wall -Wextra -Wpedantic -Werror` 下语法/类型检查通过。
- 新 Java 源通过 JDK 编译器 parser 语法检查；Android XML 解析通过。
- 旧 `tools/check_android_host.py` 在本分支基线上原先存在两处与本任务无关的静态问题（`MainActivity lacks takePersistableUriPermission` 与 `abiFilters exrAbi` 非字面量），未改动旧 MainActivity/构建契约；旧 host 测试布局保持原样。

尚未在本机验证：Android NDK/CMake 交叉编译、Gradle 打包、APK native 库与资产校验，以及 API 34 x86_64 模拟器上的契约与 UI 走查。这些需要在协调者推送后由 GitHub-hosted `ubuntu-latest` 运行 `.github/workflows/exreader-2-android.yml` 验证；CI 通过前不能声称 Android 构建或测试已通过。

## 已知限制

- 受保护/加密文档、扫描版 PDF 的 OCR、CBZ/PPT/PPTX 文字搜索与选字、PDF/CBZ/PPT/PPTX 整页主题重排：不支持；界面会给出中文说明。
- 既有 `apps/reader/store`、`apps/reader/commands`、`apps/reader/original-export` 与 `extras/sideload` 模块仍保持 9 格式白名单（不在本轮修改范围）：因此 PPT/PPTX 在 Android 2.0 中通过 `clients2::DataStore`、`NativeLibrary`（SDK 3.42.0）、`NativeFixed` 与 `ExReader2Activity.exportVerifiedSdkOriginal` 完成导入、渲染、翻页、进度持久化与原件导出，暂不进入旧版 `CatalogStore` 与旧版云盘书库（可选）；EXReader 2.0 的 `portable-sync2` 跨设备同步完全支持全部 11 种格式。
- 旧 `MainActivity` 的书架/设置不自动迁移到 2.0 书架；2.0 导入的书籍由 2.0 入口管理。
- 同步为显式手动授权：支持 Windows 2.0 兼容的 HTTPS WebDAV 设备快照、本地文件夹同步与完全离线 SAF 快照导入/导出；CI 不连接真实云盘，仅验证本地 `127.0.0.1` 回环 WebDAV 夹具（含重定向与 XXE 拒绝）、双隔离档案文件夹互通、Windows 快照字段保留及离线对话框。
- 受限复制摘录脱敏已直接持久化在 `clients2::DataStore`（`Annotation::quoteRedacted`）并兼容迁移旧版 `sync-local-meta.txt`；固定页视图参数（`rotation`/`fraction`/`pan`）与 `spans`/`rects` 已写入 `DataStore` 并在回写时无损保留，但 Android UI 暂不提供 PDF 旋转/自定义页眉标签编辑入口。
- 朗读依赖设备系统 TTS 引擎；无引擎时给出“系统朗读引擎不可用”状态而不崩溃。
- CI 仅验证 x86_64 模拟器运行；arm64 产物验证 ABI 打包与 native 库存在，真机运行需发布方签名后验证。
