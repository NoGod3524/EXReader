# EXReader 2.0 上手指南

**在 Windows 上阅读本地文件**，下载便携包并完整解压到可写目录，运行 `EXReader.exe`，按 `Ctrl + O` 打开文件。在首页或书库按 `Ctrl + I` 可批量导入。阅读时用 `Ctrl + F` 搜索，`Ctrl + B` 添加书签，`Ctrl + W` 关闭当前书籍，`F1` 查看快捷键。

**在 Android 或 Apple 设备上阅读**，从书架点「导入书籍」或「导入」，选择文件后点封面。Android 也可从其他应用分享文件，iPhone 和 iPad 可从「文件」打开，macOS 支持从 Finder 拖入窗口。

## 选择下载包

下表链接通往 GitHub Actions。选择所需分支和提交对应的成功运行，在 **Artifacts** 下载应用构建，解压外层归档后核对随附的 SHA-256。各平台提供开发或测试包，尚无商店安装入口。

| 平台与工作流 | 选择与安装条件 |
| --- | --- |
| [Windows 10/11 x64](https://github.com/NoGod3524/EXReader/actions/workflows/exreader-2-windows.yml) | 在 `exreader-2-windows-dev-unsigned-*` 中找到 `EXReader-Desktop-2.0.0-Windows-x64.zip`。程序未签名，运行时保留同级 DLL、资源和许可目录。文件关联由用户在系统中选择。 |
| [Android 8.0 及以上](https://github.com/NoGod3524/EXReader/actions/workflows/exreader-2-android.yml) | 常见 64 位 ARM 设备选择 `exreader2-arm64-v8a-debug.apk`，x86_64 模拟器选择对应 debug APK。CI 使用临时调试密钥，不同构建可能无法覆盖安装。更换签名前先导出数据。ARM64 的 `release-unsigned.apk` 需要发布方自行签名。 |
| [macOS 12 及以上](https://github.com/NoGod3524/EXReader/actions/workflows/exreader-2-apple.yml) | Apple 完整包中的 `EXReader2-macOS-universal-adhoc.zip` 支持 Apple 芯片和 Intel。开发版使用 ad hoc 签名，未用 Developer ID 签名，未经公证。 |
| [iOS / iPadOS 15 及以上](https://github.com/NoGod3524/EXReader/actions/workflows/exreader-2-apple.yml) | Simulator 包只供架构匹配的模拟器使用。真机的 arm64 IPA 和 xcarchive 未签名，须用自己的 Apple Developer 团队、证书和描述文件完成签名后安装。 |

## 九项常用操作

| 操作 | Windows 桌面版 | Android 与 Apple 客户端 |
| --- | --- | --- |
| 打开与定位 | 拖入文件，阅读时按 `Ctrl + L` 显示文档目录，`Ctrl + G` 跳页，`Alt + ←` 返回跳转前的位置 | 从阅读工具栏打开目录或搜索。可用操作取决于文档类型与文字层。 |
| 整理书库 | 按系列、作者或标签查找，选中书籍按 `F3` 自定义封面 | 在书架筛选、排序、收藏或编辑书籍信息，可按权限导出原件。 |
| 浏览在线书源 | 首页或书库按 `Ctrl + Shift + B`，填入 HTTPS 的 OPDS 1 或 2 目录地址，点「浏览目录」 | 当前使用本地导入，未提供 Windows 的 OPDS 面板。 |
| 调整排版 | 流式书按 `Ctrl + T` 调字号、主题或开启竖排，`Ctrl + M` 切换滚动与翻页。竖排默认关闭，开启后列从右向左，按 ← 前进。 | 可设置字号、行距、主题和翻页方向，暂不支持竖排书写。 |
| 高亮与笔记 | 选文后按 `Ctrl + H` 高亮、`Ctrl + N` 写笔记，`Ctrl + Shift + N` 查看批注 | 选文后添加高亮或笔记，从批注列表跳回原文。三端均可导出 Markdown 和 JSON。 |
| 阅读漫画 | `Ctrl + Shift + O` 打开漫画压缩包，`Ctrl + Shift + M` 选单页、双页或条漫，`C` 裁边，`O` 对照原图 | CBZ 支持翻向、双页和自动裁边。Apple 上超过 32 MiB 的 CBZ 采用单页模式。 |
| 查看统计 | `Ctrl + Shift + S` 查看日历、热力图和阅读目标 | 「统计」查看近七天、累计时长和目标完成情况。统计保存在本机。 |
| 同步阅读记录 | `Ctrl + Shift + Y` 选择本地或 NAS 文件夹、HTTPS WebDAV | 在同步页明确启用后手动同步，可用 HTTPS WebDAV、本地文件夹或离线快照。 |
| 朗读、翻译与增强 | `Ctrl + Shift + R` 朗读选区、当前页或全书，`Ctrl + Shift + T` 翻译，`Ctrl + Shift + E` 调整扫描页或漫画图像 | 使用系统语音朗读当前页，音色取决于设备。选区与整页翻译、扫描增强面板目前仅在 Windows 提供。 |

## 哪些文件可以打开

三端支持 **11 类格式**。PDF、CBZ、PPT、PPTX 按固定页面显示。EPUB、TXT、DOCX、RTF、HTML（含 HTM、XHTML）、FB2（含 FBZ）、MOBI（含 PRC、AZW、AZW3、KF8）按文字流重排。请使用无 DRM 的电子书。扫描页没有文字层时无法直接检索、选字或朗读，图像增强不提供 OCR。演示文稿可翻页、缩放和添加页面笔记，暂不支持文字搜索和选字。

- **Windows 本地文件**支持额外的纯图片 7Z、CB7 和图片 ZIP。图片 ZIP 需从漫画入口打开，常规打开 ZIP 按 FB2 处理。压缩包须无加密，具体压缩方式和解码上限见[桌面版说明](../apps/reader/desktop2/README.md)。除 PDF、EPUB 外，整文件解码的输入上限为 128 MiB。
- **Android 与 Apple** 的 PDF 和 CBZ 最大 128 MiB，其他格式最大 32 MiB。只有超过 32 MiB 的 PDF 和 CBZ 使用大文档读取路径。导入大 PDF 时要为暂存文件、磁盘快照和 SDK 书库预留空间。
- **Android 与 Apple 的大文档缓存**合计上限为每台设备 256 MiB，SDK 书库保留原件。冷启动后首次读取需校验 SDK 原件，每次命中缓存还要完整核对副本长度和 SHA-256。文件越大，校验需要读取的数据越多，可能延长打开时间。按需读取和逐页渲染可减少后续翻页时的书库读取。缓存丢失或损坏时可从原件恢复。SDK 的解码、压缩包成员和内存限制仍然适用。

## 哪些内容会离开设备

本地阅读默认离线，无需登录。阅读记录默认开启，可以在设置或 Windows「更多」中关闭。联网操作由用户主动触发。

- **书源**仅访问同一 HTTPS 主机和端口，拒绝重定向。输入关键词仅筛选本页。书源提供内联搜索模板时，点击「书源搜索」或按 `Ctrl + Enter` 才会提交关键词。「加入书库并打开」获取公开或直接授权的 EPUB、PDF、CBZ，单本最多 96 MiB。关闭面板清除登录信息。
- **翻译**默认使用离线中英词典，未收录的词会保留原文。打开面板后，在输入框外按 `S` 获取选区，按 `P` 获取当前页可复制的文字，用左右键切换段落。在线模式要自行配置 LibreTranslate 兼容服务。逐段核对目标地址和原文，滚动至末尾确认后只发送当前段。取消无法撤回已发出的内容。
- **跨设备同步**先在两端导入内容完全相同的文件，再在第一台设备同步，随后在第二台设备同步。系统按文件 SHA-256 匹配书籍。阅读快照可能包含进度、书签、书籍信息、笔记和允许复制的摘录，请选用可信目录或服务。快照不含原书。Android 和 Apple 的旧版云盘原件共享需要单独操作，范围不含 PPT 和 PPTX。

## 升级前备份

**Windows** 先退出应用，备份整个 `data` 目录和书库所引用的本地原文件。在线书源下载的原件位于 `data/books`。移动本地文件会影响按路径保存的记录。向他人分享便携版时请排除 `data`。

**Android 和 Apple** 在卸载、更换签名或删除书籍前，先导出允许复制的原件、批注和阅读快照。Android 从书架移除会清除该书的书架记录、书签和批注，保留应用私有原件。Apple 删除书籍会同时删除本机导入的原件、进度和批注。

## 已验证的构建

- [Windows · `a58199f59`](https://github.com/NoGod3524/EXReader/actions/runs/51695903190) 的便携包通过 22 个文档输入的 924 项检查，已核对压缩包 SHA-256 和验收报告。
- [Android · `b10793c7d`](https://github.com/NoGod3524/EXReader/actions/runs/51694862975) 在 API 34 的 x86_64 模拟器上通过 19 项契约测试和 14 项界面测试，已核对含 32 张截图的测试制品。另完成 arm64 构建。
- [Apple · `b10793c7d`](https://github.com/NoGod3524/EXReader/actions/runs/51694862885) 在 macOS、iPhone 模拟器和 iPad 模拟器上均通过导航、重启恢复和演示文稿测试，各留存 13 张截图。真机版本仅完成归档构建。

Android 模拟器、iPhone 和 iPad 模拟器以及 macOS 均成功导入并阅读了自动生成的 PDF 和 CBZ 样本，每份约 36 MiB、12 页。128 MiB、42 页的边界样本仅在本地原生模块测试中验证。

## 版本与实现

**EXReader Desktop 2.0.0** 是 Windows 应用版本，随附的 **EXReader 3.42.0** 是 C11 文档引擎与 SDK。Windows 使用 C++20、Win32、Direct2D 和 DirectWrite。[Android 客户端](EXREADER-2-ANDROID.md)通过 Java 和 JNI 接入，[Apple 客户端](EXREADER-2-APPLE.md)使用 SwiftUI 和 Objective-C++ 桥接。两者共享 C++20 客户端核心和跨设备同步逻辑，由原生界面处理文件选择、语音与系统凭据。
