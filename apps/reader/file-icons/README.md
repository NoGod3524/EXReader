# EXReader 文件图标

[PDF 图标](ico/pdf.ico) · [EPUB 图标](ico/epub.ico) · [SVG 源图](svg) · [Windows 图标](ico)

![40 个文件图标。第一行从 PDF 和 EPUB 开始，最后一行为音频和字体。](preview.png)

每个扩展名有自己的图案、颜色和字标。红色 PDF 使用 EXReader 的折纸书，绿色 EPUB 使用带书签的展开书页。16 和 20 像素版本放大图案并省略字标。24 像素起显示扩展名，所有字形均为矢量路径。

## 覆盖范围

| 类别 | 扩展名 | 用途 |
| --- | --- | --- |
| 文档、图书及漫画 | PDF、EPUB、DOCX、PPT、PPTX、TXT、RTF、HTML、FB2、MOBI、CBZ | 11 类 SDK 格式，实际支持取决于宿主和编译选项 |
| 其他扩展名 | HTM、XHTML、AZW、AZW3、KF8、PRC、FBZ、ZIP | ZIP 仅指含 FB2 的电子书 |
| 压缩容器 | 7Z | 独立只读容器接口 |
| 图片 | PNG、JPG、JPEG、GIF、BMP、WEBP、TIF、TIFF、AVIF、SVG | 漫画页及嵌入资源，SVG 仅支持部分特性 |
| 音频 | WAV、FLAC、MP3、AAC、M4A、M4B | 音频读取及可选解码器 |
| 字体 | TTF、OTF、TTC、OTC | 字体管理器及字体集合 |

按 [格式枚举](../../../include/exr/base.h)、[文件扩展名](../../../src/formats.c)、[出版物](../../../src/publication.c)、[固定版式文档](../../../src/pdf_document.c)、[容器](../../../include/exr/formats.h)、[漫画页格式](../../../docs/WP12A-FORMATS.md)、[音频接口](../../../include/exr/audio.h)和[字体管理器](../../../include/exr/font_manager.h)划分。只为宿主实际支持的文件类型选择图标。请勿将普通 ZIP 包统一关联到 FB2 阅读器。

## 使用

- `svg/<扩展名>.svg` 是自包含的矢量原图，画布为 256 × 256。网页中使用独立的 `<img>` 元素，避免内联多个 SVG 时渐变标识符重名。
- `ico/<扩展名>.ico` 含 16、20、24、28、32、40、48、56、64、96、128、256 像素共 12 个尺寸。小尺寸采用 32 位 BGRA 位图与透明掩码，大尺寸采用无损 PNG。
- 生成的图标包还包含 512 × 512 透明 PNG、三张总览、格式清单及可单独打开的离线 `index.html`。页面支持搜索、深浅背景、尺寸切换和单个图标保存。

## 生成与检查

在本目录使用 Node.js 20.9 或更新版本。图形工具只在生成和测试时使用。EXReader 运行时无需 Node.js。

```sh
npm ci --ignore-scripts
npm run build
npm test
```

默认输出到 `dist/`。也可分别运行 `node build.mjs <输出目录>` 和 `node verify.mjs <输出目录>`。生成器仅写入指定输出目录，使用图标包不会改变系统文件关联。重新生成后，将 `dist/svg`、`dist/ico` 和 `dist/preview.png` 同步到本目录。

测试会比对 SVG 与 512 像素 PNG、ICO 的目录和像素、DIB 透明掩码、不同尺寸的唯一性、离线预览的全部图层与下载内容。在 Windows 上可用 MinGW-w64 额外检查系统能否读出每个尺寸及透明通道。

```powershell
g++ -std=c++20 -O2 -municode windows-check.cpp -o dist/windows-check.exe -lgdi32 -luser32
.\dist\windows-check.exe .\dist\ico
```

图形和生成代码遵循项目的 [MIT 许可](../../../LICENSE)。
