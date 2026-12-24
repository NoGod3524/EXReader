# EXReader Desktop 2.0

Windows 10/11 x64 原生阅读器，采用 C++20。支持文件选择、拖入和命令行传入路径。

- PDF 按需读取，PPT、PPTX 和 CBZ 保留固定页面。
- EPUB 按章节分页，MOBI、AZW、AZW3、KF8、PRC、FB2、FBZ 和包含 FB2 的 ZIP 走电子书解析器。
- DOCX、TXT、RTF、HTML、HTM 和 XHTML 按文字流分页。DOCX 采用阅读版式，HTML 禁用脚本和远程资源。
- 除 PDF 与 EPUB 外，整文件解码的输入上限为 128 MiB。支持情况取决于 SDK 构建选项和文档本身。此应用不自动改写 Windows 的文件关联。

本机版使用 EXReader 主分支 58a8c59e0 的发布引擎（SDK 3.42.0，ABI 1）。EPUB 采用原生排版，按章节生成稳定分页，支持目录、搜索、选字、书签和续读。首次打开长书需要分页。缩放沿用当前页布局，超大倍率下文字会受页面栅格精度限制。本版面向无保护的 EPUB，文档链接和交互式内容的支持有限。

此版本使用 C++20、Win32、Direct2D、DirectWrite 和 EXReader 原生引擎。无需安装运行环境、登录或联网。可以把任意受支持的文档、电子书、漫画或 Office 文件路径作为启动参数传入，路径有空格时加双引号。


```powershell
.\EXReader.exe ".\assets\EXReader 阅读指南.pdf"
```

## 封面书库

顶部导航栏可在 **首页** 与 **书库** 之间切换。书库非空时启动直接进入书库，支持多选文件导入（**Ctrl + I**）、文件夹递归导入及直接拖入多文件/文件夹；不自动扫描个人目录，也不上传任何数据。

- **封面与元数据**：后台线程按需提取/渲染真实首页或内嵌封面（PDF、EPUB、CBZ、DOCX、PPT/PPTX、MOBI、FB2、TXT、RTF、HTML），并缓存至 `data\covers`；自动模式对留白较多或纯文字首页使用高对比度排版封面，单本书可在右键菜单中切换 **自动 / 原图 / 排版**。
- **组织与检索**：支持按书名、作者、系列、标签、文件名搜索，按全部/收藏/在读/未读/已读/系列/标签筛选，按最近阅读、最近添加、书名、作者、系列与卷号、阅读进度排序（含自然数字序与升降序）。
- **单条操作与编辑**：右键或点击卡片右下角 `⋯`（或 **Shift + F10**）可打开阅读、收藏、编辑信息（**F2**）、刷新封面、在资源管理器中显示，以及从书库移除（**Delete**）。移除操作仅删除书库记录和缓存封面，保留原文件。
- **独立持久化**：书库索引保存在 `data\library.dat`，与阅读历史 `data\reading.dat` 独立。关闭“保存阅读记录”后，书库仍保留，但不会自动记录新的阅读位置与最近阅读时间。

## 流式排版与主题

打开 EPUB、MOBI/AZW/AZW3/KF8/PRC、FB2/FBZ、DOCX、TXT、RTF、HTML/HTM/XHTML 等流式书籍时，工具栏提供 **字号步进**、**排版与主题（Ctrl + T）** 与 **滚动 / 翻页模式（Ctrl + M）**，所有样式均通过 EXReader 原生排版引擎真实重排（非位图缩放），PDF/CBZ/PPT/PPTX 固定版式阅读保持原样。

- **字体与回退**：独立选择中文字体（微软雅黑、宋体、黑体、楷体、仿宋、等线等系统已安装字体）与西文字体（Georgia、Times New Roman、Palatino Linotype、Liberation Sans、Noto Sans、Roboto、Calibri、Consolas），自动回退补齐缺字及阿拉伯语/希伯来语等字符；内嵌 `@font-face` 与出版商 CSS 均可开关。
- **版式与主题**：支持字号（12–34 px）、行距（1.2–2.4）、段距（0–2.0 em）、上下/左右边距、段落对齐（原书/左对齐/两端对齐）、首行缩进（原书/无/1 字/2 字），以及 **纸感 / 日间 / 护眼 / 夜间 / 自定义** 五种主题。自定义模式提供原生 Win32 十六进制颜色输入框（`#RRGGBB`）与 WCAG 对比度提示。
- **位置与偏好持久化**：阅读进度与书签按 **章节 + UTF-8 文本偏移** 记录，在修改排版、切换主题、调整窗口大小、关闭重开后保持定位；支持 **全局 / 本书** 独立保存与一键 **恢复默认**，配置文件独立存储于 `data\typography.dat`。支持 RTL 页面翻页方向（← 前进、→ 后退）。
- **说明与限制**：暂不提供字间距（`letter-spacing`）滑块，因当前 SDK 样式引擎未启用该属性。自动搜索会在重排后自动重建页码索引；滚动与翻页模式共用同一排版快照，切换即时生效。

## 高亮、笔记与导出

在 PDF、EPUB（含中文与多章节）以及 TXT/RTF/HTML/DOCX/MOBI/FB2 等流式文档中，支持原生非破坏性批注体验，所有操作均不修改原始文档。

- **高亮与多色标注**：拖选文字后，可在右键菜单直接选择 **琥珀黄 / 青柠绿 / 天空蓝 / 珊瑚粉 / 薰衣草** 五种配色添加高亮（或按 **Ctrl + H**），高亮在缩放（含分块）与旋转 90°/180°/270° 后仍贴合真实字形边界；深色与夜间主题自动调整对比度与透明度。
- **多行 Unicode 笔记与页面笔记**：选中文字按 **Ctrl + N** 可高亮并打开多行批注编辑器（支持中文、日韩文、Emoji 与换行，IME 组合态下回车与 Esc 不误触，**Ctrl + Enter** 保存）。未选中文字时按 **Ctrl + N**（或在批注面板点击 **+ 页注**）可添加 **页面笔记**，适用于纯图像/扫描页或无文字层页面，页面右上角显示可点击的便签角标。
- **浏览、筛选、改色与撤销**：侧栏 **批注** 标签页（**Ctrl + Shift + N** 或宽屏工具栏按钮）支持关键词搜索（忽略大小写与全角差异）、按颜色与页注类型筛选、一键精确跳转、内联改色、编辑与带确认弹窗的删除，并支持 **Ctrl + Z** 或点击 **撤销** 恢复删除。
- **稳定锚点与重复引文**：流式文档按 **章节索引 + UTF-8 字节偏移** 保存锚点，在修改字号、行距、主题、滚动/翻页模式、调整窗口、退出重开以及书签操作后均保持定位，多章出现完全相同的重复引文时也能跳转回原始章节；失效或越界锚点会安全标记为 `锚点已失效` 而不崩溃。
- **独立存储与权限**：批注以原子写入方式独立保存于 `data\annotations.json`（含 UUID、修订号 `revision` 与 UTC 时间戳，便于后续同步），与阅读历史 `data\reading.dat` 独立——关闭“保存阅读记录”或清空历史后，显式批注仍完整保留。加载空文件或损坏/深层嵌套 JSON 时安全回退且不覆盖原文件。遵循 PDF 权限标志：受 `EXR_PDF_PERMIT_ANNOTATE` 限制的文档禁止增删改批注；受 `EXR_PDF_PERMIT_COPY` 限制的文档不记录或导出原文摘录。
- **UTF-8 导出**：在批注面板点击 **导出** 或在“更多”菜单选择 **导出批注…**，通过系统保存对话框导出为 UTF-8 **Markdown（.md）** 或 **JSON（.json）** 文件，正确转义引号、反斜杠、控制字符、CJK 与多行引用块，并拒绝覆盖当前原始文档。
- **说明与限制**：暂不支持在 PDF 内部嵌入标准 `/Annots` 对象写回原文件（保持只读与非破坏性设计）。流式文档支持单条批注跨章节连续拖选（按每章 UTF-8 字节范围多段锚定）；若中间章节页面尚未载入文字缓存，仍保存完整高亮范围并以省略号标注缺失摘录片段。

## 阅读操作

| 操作 | 快捷键 |
| --- | --- |
| 打开、返回首页 | Ctrl + O、Ctrl + W |
| 前一页、后一页、首页、末页 | ←、→、Home、End |
| 上下滚动 | 滚轮、PgUp / PgDn、空格 / Shift + 空格 |
| 指定页码、回到上次跳转的位置 | Ctrl + G、Alt + ← |
| 搜索、下一项、上一项、退出 | Ctrl + F、F3、Shift + F3、Esc |
| 切换侧栏、打开目录、增删书签 | F4、Ctrl + L、Ctrl + B |
| 缩放、原始大小 | Ctrl + 滚轮或加减键、Ctrl + 0 |
| 适合页面、适合宽度、顺时针旋转 | Ctrl + 1、Ctrl + 2、Ctrl + R |
| 选择当前页文字、复制选中文字 | Ctrl + A、Ctrl + C |
| 高亮选中文字、添加/编辑笔记、打开批注面板 | Ctrl + H、Ctrl + N、Ctrl + Shift + N |
| 保存多行笔记、撤销删除批注 | Ctrl + Enter、Ctrl + Z |
| 查看文档信息、全屏、快捷键一览 | Ctrl + D、F11、F1 |

拖选文字，双击可选取词组。按住中键拖动页面，或切换到手形工具。放大时使用 Shift + 滚轮横向移动。搜索忽略大小写、空白和换行，最多列出 5,000 个结果。扫描件没有文字层时无法直接搜索或复制。复制操作遵循文档权限。

遇到复杂透明图层而超出渲染上限时，阅读器会自动分块重试。分块保持页面缩放比例。放大查看含超大图片的页面时，阅读器可以逐行解码符合条件的图片。文字和矢量图形按原比例绘制，超大位图会按像素面积缩小，放大后可能看不到部分细节。切换页面或快速缩放会中断已移出视野的绘制任务。页面仍过于复杂时，可按 Ctrl 和减号缩小后重试。

## 本机数据

阅读器以只读方式打开 PDF。文档中的网页链接仅在确认后由默认浏览器打开。应用不修改默认文件关联。字体优先使用文档内嵌字体。阅读器还会按需匹配随附的 Noto Sans 与可选字体集（CMake 的 EXR_DESKTOP_FONTS，包含字体授权文件），并可使用 Windows 已安装的中文、数学和其他字体。缺少字符映射的 PDF 仍可能显示替换字符。

历史记录保存在程序目录的 `data\reading.dat`，包括最近 48 份文档的路径、进度、视图和书签。密码不写入记录。可在首页移除单条记录、清空全部记录，或在“更多”中关闭“保存阅读记录”。移除记录也会删除相应的本机书签，原 PDF 会保留。移动程序时请保留同级的 `libexreader.dll`、`assets` 和 `licenses`。希望保留进度时一并移动 `data`，共享给他人时请排除该目录。

## 重新构建

先在仓库根目录构建同一提交的引擎动态库，再用本目录的 CMake 工程链接。需要 Windows x64 MinGW-w64 GCC、CMake 和 Ninja。

```powershell
cmake -S . -B dev/sdk -G Ninja -DCMAKE_BUILD_TYPE=Release -DEXR_BUILD_SHARED_COMPAT=ON -DEXR_BUILD_TESTS=OFF -DEXR_BUILD_TOOLS=OFF
cmake --build dev/sdk --target exreader --parallel 3
$dll = (Get-ChildItem -Path dev/sdk -Recurse -Filter libexreader.dll -File | Select-Object -First 1).FullName
cmake -S apps/reader/desktop2 -B dev/build -G Ninja -DCMAKE_BUILD_TYPE=Release -DCMAKE_CXX_COMPILER=g++ -DCMAKE_RC_COMPILER=windres "-DEXR_DESKTOP_SDK=$dll"
cmake --build dev/build --parallel 3
objdump -p dev/build/bin/EXReader.exe | Select-String "DLL Name:"
```

可按需追加 `-DEXR_DESKTOP_FONTS="<字体目录>"` 和 `-DEXR_DESKTOP_LICENSES="<许可目录>"`，与程序一同暂存到 `bin`。检查导入表中的 `libexreader.dll` 与相邻文件同名。应用与 SDK 的许可见 `licenses`，字体许可在 `assets\fonts`。

## 无界面验收

以下命令在本机执行。输出目录包含结果 `report.txt`、界面截图和隔离的测试记录。退出码 0 表示全部通过。测试使用不可见的窗口和预设文件选择结果，不显示系统文件对话框，也不接触系统剪贴板。

```powershell
$run = Start-Process -FilePath .\EXReader.exe -ArgumentList '--self-test --output "dev\check"' -WindowStyle Hidden -PassThru -Wait
$run.ExitCode
Get-Content -Encoding utf8 dev\check\report.txt
```

可在参数末尾加一份或多份受支持文档的带引号路径，抽查首、中、末页、非空白渲染和搜索。完整格式矩阵可通过 `acceptance.ps1` 运行（需指定全新的输出目录）：

```powershell
.\apps\reader\desktop2\acceptance.ps1 -Bin dev\build\bin -Output dev\check-all-formats
```

附加文件的截图可能包含文档内容，请只使用适合测试的文件。拥有 EXReader SDK 测试语料时，可加 `--fixtures "测试目录\fixtures"` 验证密码重试、无页面树文件、损坏输入（含非 FB2 ZIP）回退与保留当前 PDF、损坏页恢复及带透明蒙版的 CMYK 图像分块。

附加 `--tile-check 15 "样本.pdf"` 可单独指定第 15 页测试分块。页码从 1 开始。测试比较不同分块方式的输出像素，并保存约 1,200 和 2,000 像素页宽及连续缩放至 800% 后的窗口截图。像素对照测试会将样本读入内存，请使用不超过 128 MiB 的未加密文档。日常阅读按需读取文件。
