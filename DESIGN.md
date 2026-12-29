# EXReader 桌面阅读器设计规范

**范围**　Windows 10/11 x64 的 EXReader Desktop 2.0。已确认的书库风格适用于整个桌面版，包括首页、阅读器、统计、同步、书源和所有配套面板。

## 先理解阅读场景

EXReader 用同一套桌面界面打开本地 PDF、电子书、漫画和办公文档。固定页重视缩放、位置与批注，流式书重视排版与续读。无藏书时从首页打开文件，已有藏书时从书库进入。书库最频繁的动作是找书、确认进度、打开，管理操作居次。要能用键盘完成，也要适应笔记本分屏、外接显示器和系统缩放。

产品层在 `apps/reader/desktop2`，C++20 与 Win32 管窗口、键盘和原生编辑框，Direct2D 绘制，DirectWrite 排字，WIC 输出截图。EXReader SDK 负责文档。视觉改动留在界面层，沿用原来的一套 Action、查询、阅读位置、封面缓存和持久化。桌面应用与 SDK 版本分别管理。

原版宽窗把搜索、排序、导入和全部筛选压在两行，工具行中间有大片空白。筛选按钮按文字宽度依次排，放不下就跳过。长系列名可能挤走后面的标签和重置。封面下方的进度仅 10.8 DIP，第二排信息容易落到窗口外。

## 体系选择

以 [Microsoft Fluent 2](https://fluent2.microsoft.design/layout) 为唯一视觉基准，结合 Windows 的原生控件与有效像素规则。它直接覆盖本产品的窗口尺寸、鼠标反馈、键盘焦点和浅深外观。保留 EXReader 书本标志、暖红品牌色与真实封面，不引入新的界面框架。

| 对照来源 | 适用范围与选择依据 |
| --- | --- |
| [Apple HIG · Layout](https://developer.apple.com/design/human-interface-guidelines/layout) | 安全区、内容对齐和窗口变化具有参考价值。平台组件行为以 Windows 为准。 |
| [Fluent 2 · Layout](https://fluent2.microsoft.design/layout) | 4 单位节奏、可变间距、按可用空间重排。适合桌面命令和密集书目并存，选为主体系。 |
| [Primer React](https://github.com/primer/react) 与 [PageLayout](https://primer.style/product/components/page-layout/) | 主区和侧栏分工清楚。组件面向 React，当前原生绘制层不加载它。 |
| [Material 3 · 原入口](https://m3.material.io/foundations/layout/canonical-examples/overview)、[现行布局](https://m3.material.io/foundations/layout/canonical-layouts)与 [官方实现说明](https://developer.android.com/develop/ui/compose/layouts/adaptive/canonical-layouts) | 包括内容流、列表与详情、辅助面板。书库以浏览封面为主，不增加详情层。 |
| [Ant Design · Grid](https://ant.design/components/grid/) | 24 栏与响应式间隔适合复杂业务页，图书列数由可读宽度和实际窗口决定。 |
| [Carbon · Spacing](https://www.carbondesignsystem.com/building-blocks/foundations/spacing/overview) | 通过间距层级区分组内和组间关系。本项目只维护 Fluent 对应的一套变量。 |

## 设计变量

以桌面源码 `apps/reader/desktop2/src/design.h` 的 `desk::ui` 为准。按[语义变量](https://fluent2.microsoft.design/design-tokens)组织。颜色用 `ui::theme(settings.dark)` 取值。以下具体色号、书架密度和阈值属于本项目决定。各页面与原生编辑框的颜色经 `Palette::withTheme` 映射为同一套语义色。画布、纸张、书页、批注、封面和统计图中的数据颜色保留各自含义。

### 配色与对比

遵循 [Fluent 配色](https://fluent2.microsoft.design/color)和[可访问性](https://fluent2.microsoft.design/accessibility)。中性色支撑阅读，品牌色标出主操作、选中与焦点。成功与异常同时配文字或图标。避免为原书封面叠加无关标签，书目状态放在封面下。

| 语义 | 浅色 | 深色 |
| --- | --- | --- |
| 主区 / 侧栏 `surface / pane` | #FFFFFF / #F6F6F5 | #23262C / #1C1F24 |
| 正文 / 辅助 `ink / secondary` | #20242B / #565D67 | #F4F4F5 / #BFC4CD |
| 分隔 / 轮廓 `edge / outline` | #E5E5E3 / #BABDC2 | #3B4047 / #686F79 |
| 悬停 / 按下 `hover / pressed` | #F0EFEE / #E5E4E2 | #343940 / #404650 |
| 选中前景 / 底色 `accent / selected` | #AD3823 / #FBE6DE | #FFA68E / #4B302B |
| 主操作 / 文字 `action / onAction` | #BD4028 / #FFFFFF | #FF9C80 / #321911 |
| 主操作悬停 / 按下 `actionHover / actionPressed` | #A93420 / #902B19 | #FFB39D / #F18A70 |
| 错误 / 成功 `danger / success` | #A52C24 / #227458 | #FFAAA2 / #76CFAD |

普通文本目标至少 4.5∶1，关键图形和焦点至少 3∶1。浅色和深色主按钮文字对比分别为 5.35∶1、8.04∶1，选中项为 5.19∶1、6.32∶1。改色后按实际相邻背景复核，封面焦点增加隔离描边。

### 字体、间距与形状

- [字体层级](https://fluent2.microsoft.design/typography)采用首页标题 28、分区标题 20/26、正文及书名 14/20、元数据 12/16，单位为 DIP，数值依次表示字号和推荐行高。对应 `title / subtitle / body / caption`，常规 400、强调 600。沿用 DirectWrite 的 Microsoft YaHei UI 与原生编辑框的系统字体回退。阅读正文字体归排版设置管理。
- `xs / sm / md / lg / xl / xxl` 分别为 4、8、12、16、24、32 DIP。图标与文字给 8，组合内给 12 或 16，独立区域给 24 或 32。相邻控件应按文字基线和图标中心对齐。
- [Windows 几何](https://learn.microsoft.com/en-us/windows/apps/design/signature-experiences/geometry)对应常驻控件圆角 4、浮层 8。书封单独保留 6，避免裁掉书页边角。仅头像、状态点等圆形图元使用整圆。

### 布局、层级与响应

按 [Windows 有效宽度](https://learn.microsoft.com/en-us/windows/apps/design/layout/screen-sizes-and-breakpoints-for-responsive-design)安排布局。取客户区 `W / H`，不能再乘缩放系数。原生编辑框定位和截图输出才换成物理像素。按容器可读宽度排版，保留当前查询、排序、选书与滚动语义。

1. 全局导航在顶端，书库导航负责筛选，主区依次放查找和导入、封面、书名、作者或系列、进度和标签，状态放底部。保留原菜单和快捷键。封面应比装饰、边框和状态提示更突出。
2. 宽度至少 1008 且高度至少 560 时，使用 200 DIP 侧栏，主区边距和列间距 24，行间距 32。其余用紧凑横排，间距 16。宽度小于 920 时，“导入”菜单继续提供文件和文件夹两种操作。紧凑模式优先保留动作，再保留数字。
3. 列数由可用宽度、列距及最小书宽推导。封面下预留 72 给元数据，底部状态栏 32。矮窗首行要露出完整操作，最后一行可滚至完全可见。长书名通过 DirectWrite 省略，完整内容可悬停查看。先预留标签与重置操作，再量系列名。
4. 当前桌面窗口存在最小宽高，验收从 770 DIP 客户区开始。折叠状态下仍保留清除搜索、系列、标签和重置。空库提示如何导入，无结果时给出恢复全部图书的操作。

### 共享页面规则

- 首页、书库和统计复用顶栏。首页的打开或续读操作保持在首屏，最近列表随窗口伸缩，用可见行区域计算点击位置。统计按剩余宽度将日历和明细改为上下排列。
- 阅读区保留 56 DIP 顶栏，底部状态栏高 32。常用翻页、缩放、搜索命令优先显示。命令较多且高度不足时，“更多”改为两列，每行至少 32。目录、书签和选中页用色块和位置标记提示。
- 复用 `control`、`action`、`fieldSurface`、`panelSurface` 和 `dimBackground`。只有阻止操作底层内容的弹窗才遮暗背景。排版、漫画、批注、朗读、翻译、图像增强、书源与同步面板保留各自的快捷键和滚动方式。
- 矮窗口中的 WebDAV 表单将用户名、密码放在同一行。窄窗工具条按命令组折叠，分段选项同时标明选中态与文字。核对缩放后原生输入框、触发区与绘制区域是否一致。

### 交互反馈

对照 [Windows 视觉反馈](https://learn.microsoft.com/en-us/windows/apps/develop/input/guidelines-for-visualfeedback)。区分静止、悬停、按下、选中、焦点与不可用。选中项同时用位置标记和强调色，搜索框聚焦后底线加粗。键盘选书时显示 2 DIP 焦点描边，方向键移动，Enter 打开，Shift + F10 进入该书菜单。禁用项不响应输入。常规命令高 36，书库图标命中区域至少 32 × 32。画面与命中测试共享同一矩形，滚动裁切后不可点击隐藏区域。浮层从真实按钮定位，限制在当前窗口内。

首页动效使用 `src/design.h` 的时长。主按钮和快捷卡片悬停用 `hoverMs`（140 毫秒），箭头最多移动 4 DIP。首页、书库与统计间的选中线用 `tabMs`（200 毫秒）。进入首页时，书页沿书脊展开，进度条同步到已读位置，使用 `bookMs`（380 毫秒）。文字和点击区域保持原位，按下立即反馈，连续操作从当前画面接续。跟随 Windows 动画设置，关闭动画时直接显示最终状态。动效结束、窗口最小化或离开主界面时停止动画计时。

## 开发与验收

开发或修改任何页面前先读本文、目标代码和项目级指令。用 `$exreader-design` 进行界面设计或审查。修改共享控件时检查所有使用该控件的页面。新值优先复用变量，确有新语义时同步补本文、变量和相应状态检查。

- 在项目守卫内实际运行应用。使用隔离的测试书、设置和书库，保存修改前后的同尺寸 PNG。不得截取个人文件、路径或凭据。
- 必看 810 × 520、1336 × 838、1698 × 1062（150%，实际 1132 × 708 DIP），检查亮暗主题、空态、有内容、搜索无结果、长文本和高缩放。调整断点时补查断点两侧。
- 检查文字、焦点、图标、书封比例、首末行、菜单与实际点击区。复测键盘、筛选、清除、开书和滚动，修正后重跑。如有失败，同环境复现基线并列出差异，界面问题修复后再交付。构建时将桌面程序与同次源码的 SDK 配套验证，同版本号的旧 DLL 也需通过大插图往返翻页检查。
- 桌面工作树的 `docs/design/desktop/index.html` 提供全界面对照，`docs/design/shelf/index.html` 保留最初的书库试点对照。其他分支若不含桌面源码，应先定位 `apps/reader/desktop2` 所在工作树。
