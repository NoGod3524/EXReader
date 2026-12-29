---
name: exreader-design
description: 设计、实现或审查 EXReader 阅读器界面时使用。先核对 DESIGN.md 与桌面原生设计变量，运行真实界面并比较不同 DPI、窗口大小、主题和输入状态的截图。适用于书库、首页、阅读区、面板和弹窗。纯引擎、解析和性能工作不触发。
---

# EXReader 界面工作流

1. 先读当前工作树根目录的 `AGENTS.md` 和 [DESIGN.md](../../../DESIGN.md)。桌面版全局采用已确认的书库风格。改共享绘制函数或颜色时，列出受影响的页面并一起验收。保留原书色彩、排版主题和批注含义。
2. 区分桌面产品、Instant Reader 和网页演示。Windows 2.0 的源码是 `apps/reader/desktop2`。若目录缺失，从有守卫的仓库根运行受管只读检查 `git worktree list` 定位它。检查目标工作树的指令和未提交改动。找不到产品源码时先说明缺口。
3. 改前运行应用，留同一批合成书目、视口和主题的截图。追踪页面绘制、命中矩形、原生编辑框、弹层定位和键盘路径。优先使用 `src/design.h` 中的 `desk::ui`，保持 DIP 计算。禁止借视觉迭代改变查询、打开、同步、存储或阅读进度。
4. 书库用 `src/shelf.cpp` 与 `src/check.cpp`。其他页面按实际入口找绘制函数和自测。验证宽窄切换、暗色、缩放、长字符串、焦点、滚动和空态。若自测没覆盖目标画面，先在现有离屏截图路径中补场景。人工查看 PNG，不能用测试通过代替。
5. 从含 `tools/exr_guard.py` 的根目录运行下方命令。传入桌面源码路径和独立的原始截图目录。默认构建同工作树的 SDK。可用 `-Sdk` 指定已从同一修订编出的 DLL，版本号相同也要复测相邻大图往返翻页。编译和验证必须留在同一轮，使用继承的 `EXR_QA_DIR`。正式对照图保存到文档区，构建缓存、日志、书库和测试夹具不随图交付。守卫清理或限额检查失败先停止。
6. 对照前后截图定位异常，修复后复跑。交付截图链接、实际检查结果和仍有的限制。

```powershell
python -I -B tools/exr_guard.py run --agent reader-design -- pwsh -NoProfile -File <Desktop2目录>/ci/check-shelf.ps1 -AllViews -Evidence <独立截图目录>
```

此处 Desktop2 目录指 `apps/reader/desktop2`。可选参数 `-Fonts` 和 `-Licenses` 应与对照版本相同。书库自测包含 810 × 520、1336 × 838、1698 × 1062（150%）。除内置自测，还要针对改动核对实际功能与键盘可达性。`-AllViews` 导出全界面场景，省略时只导出原书库的八张图。参考 `docs/design/desktop/index.html` 做同尺寸对照，不覆盖已经验收的基线。
