# Performance baseline policy — E1 + E3

Owner 决定日期：2026-11-03（America/New_York）。跟踪：[issue #32](https://github.com/NoGod3524/EXReader/issues/32)。当前 SDK 真源 **3.42.0**、ABI epoch 1；同号不同源见 [VERSION-LINES](../VERSION-LINES.md)，refreeze 完成后统一升 3.43.0。

## E1: four switches

1. **Environment recording ON**：逐次采样记录 CPU 型号、核数、内存、OS、内核、实际编译器及编译 flags、runner label；保留源码 SHA、run/attempt、二进制及原始样本散列。缺失项明确记 unknown，不猜测或借用另一环境。
2. **Per-environment budgets ON**：预算按实测环境登记，不能把 EPYC 7763 / EPYC 9V45 / Xeon 8573C 视作同一环境或最近邻替代。
3. **Cross-environment hard gate OFF**：跨环境只作弱约束和诊断；同环境历史 p95 超过 1.5× 必须人工复核，不自动解释成通过或性能退化。复核记录环境、样本与判断依据。
4. **Raw-sample derivation ONLY**：预算必须由保管的原始样本经脚本导出，登记样本/导出器散列、命令、环境、统计方法和 run；禁止手填。沿用现有 export_reading_real_budgets.py / export_reading_cpu_baseline.py 的原始证据链，不改历史冻结对象。

## E3: advisory time box

performance 照跑照记，保留失败与原始样本；所有结果加 `advisory: true`、`accepted: false`，不得引用为“通过”、不得用于授予性能验收或发布信用。运行成功只证明采集/诊断命令完成，不代表预算获准。

非性能的 protocol / native / profiles / platforms / corpus 继续是硬门禁，由 reading-required-core 聚合。原 reading-required.yml 保留原逻辑，仅增加 advisory/不再必需的注释；它仍运行，其失败不阻塞合并。不能把协议、构建或产品失败改成 advisory。native 中的性能测量由显式 advisory 包裹记录真实退出码，其余命令仍 fail-fast。

恢复严格性能门禁必须同时满足：E1 四开关落地、P 与 F07 provider 后的实际候选完成一次严格复验、所有原始样本/环境/导出预算/源码/run 绑定完整，并由 owner 记录恢复决定。不得复用 95100501 或 21add50a 的证据冒充新树。

最长六周；硬截止 **2026-12-15 00:00 America/New_York**。到期未完成恢复条件，默认分支回退为只读发布：保留读取与证据归档，停止可写发布，不延长 advisory、不宣称通过。此处不切换默认分支；到期处置与严格复验由 issue #32 跟踪。

## Gate deployment and protected trees

新 `.github/workflows/reading-required-core.yml` 不包含 performance；必需检查由 reading-required 改为 reading-required-core（GitHub Actions app 15368），规则集的删除、非快进、PR、strict、bypass 等其余字段保持不变。

验收方式（owner 最新判定）：静态核对 + 第一次真实 PR 活体验证。reading-required-core.yml 的 pull_request 同时包含 codex/framework 与 ledger/base-20261103，五个非性能组齐全且无 performance。第一次真实 PR 再记录 core 检查注册、源码/run 与结果；当前 [skip ci] 的 P/C 不冒充已受活体 CI 验证。不再尝试 evaluate，也不为此打开一次性 PR 或运行完整矩阵；原工作流保留分支过滤。

reading-required.yml 与 reading-required-core.yml **均不在八项受保护树内**，native.yml 才在。因此门禁拆分本身不扩大 R 候选；native 的既有 P 变更已要求 R 候选在 P 之后。SDK 基线、预算数值和原有断言均不在此处修改。

## Current ruleset state (2026-11-03)

| 规则 | id | enforcement | required checks | 状态 |
|---|---|---|---|---|
| EXReader native reading delivery | 25700819 | active | reading-required-core (app 15368) | 原 ~DEFAULT_BRANCH 规则，仅替换检查名，其余字段相同 |
| EXReader staging core (ledger/base-20261103) | 未创建 | evaluate 被拒绝，方案停止 | 计划仅 reading-required-core | GitHub 422：当前套餐不支持 evaluate，需 Enterprise；未降级 active |

此前 staging 方案仅匹配 refs/heads/ledger/base-20261103，观察删除与非快进限制、core 检查；bypass 为空。当前 API 实查只有一条规则集，不能把创建失败的 staging 记为已存在。ledger/base 成为默认分支时必须删除 staging（若届时已创建），由原 ~DEFAULT_BRANCH 规则接管。

## Default-branch migration checklist (not executed)

- [ ] 旧默认分支失去 ~DEFAULT_BRANCH 保护后，明确留存与写入处置；若继续接受写入，先准备指向旧 ref 的独立保护，不能假定同名继承。
- [ ] 新默认分支保护生效后删除 staging 规则集（当前未创建，不存在可删除 id），保留迁移前后规则清单与返回。
- [ ] 同步分支过滤：reading-required.yml 的 push / pull_request 当前均为 codex/framework；native.yml 的 push 为 codex/framework，pull_request 当前无分支过滤。迁移时按最终分支名更新相应过滤，并再次核对，不在本步修改。

部署验收状态见 [SPLIT-STATUS](../../evidence/ci-packaging-20261103/SPLIT-STATUS.md)。原规则集检查名已调整，PR 分支与五组 job 静态核对通过；活体验证留给第一次真实 PR。evaluate 的 422 已被接受，不再重试。

## Owner decision update (2026-12-11)

Owner 选择 Option A。工作流 `.github/workflows/reading-perf-e1.yml` 在 Ubuntu 22.04 上安装 `reading-core` SDK 3.42.0（ABI 1），对 `real-v1.json` 的八份开放文档各启动五个固定 CPU 的新进程。四份政府 PDF 从出版方获取，三份 EPUB 从固定 Git 提交获取，Moby Dick 原件取自登记的输入归档 14673126884。收集时逐份校验长度、SHA-256 与当前许可。

首次手动运行 `freeze`，下载该 run/attempt 的原始 artifact ZIP（例如在 bash 中运行 `gh api repos/NoGod3524/EXReader/actions/artifacts/ARTIFACT_ID/zip > freeze.zip`），执行 `python3 tools/perf/e1_reading_gate.py register --artifact freeze.zip` 并提交 `tests/reading_real_e1/` 的变更。导入器向 GitHub 核实 run、job 和 ZIP 摘要，并从 40 份原始输出重算 nearest-rank p95、预算与页面签名。初始登记表为空。

随后独立运行 `check`。每个环境都必须通过确定性检查；同环境执行冻结预算，超过基线 p95 的 1.5 倍须人工复核。跨环境记录 `advisory: true`、`accepted: false`。Owner 须在 2026-12-15 00:00（America/New_York）前记录同环境严格复验的源码、run/attempt 和结果，再恢复必需检查 `reading-perf-e1` 并关闭 #32；到期处置沿用上文。

Owner 采用 Option 1 校准同环境延迟门禁。Xeon 8573C [同环境检查 48912147419](https://github.com/NoGod3524/EXReader/actions/runs/48912147419) 使用相同的 SDK 二进制，八本书的 RGBA、UTF-8 和位置签名全部一致，内存均为基线的 1.000×。GitHub 托管的共享 Ubuntu 虚拟机抖动使 10 项延迟落在基线的 1.25× 至 1.455× 之间。延迟超过冻结的 1.25× 预算且未超过硬上限 `max(baseline_p95 * 1.50, baseline_p95 + 1.0 ms)` 时仅记录非阻塞警告，超过硬上限则失败并标记 `human_review_required=true`。冻结文件、确定性签名、内存上限（1.05× + 1 MiB）、`oversize_fallbacks`、`explicit_snapshot_bytes` 及跨环境 advisory 规则均保持不变。

PR #291 合入完整 JBIG2 解码器、PDF.js 文本/渲染一致性改进（40/40 文本一致、像素误差降低 75.95%）与高阶阅读器接口后，真实 PDF 渲染与文本摘要按预期更新（性能/内存 0 越界，见 [check 48938499332](https://github.com/NoGod3524/EXReader/actions/runs/48938499332)），并在提交 `c545b7636` 上通过三次真实 CI `freeze`（[48938987152](https://github.com/NoGod3524/EXReader/actions/runs/48938987152)、[48938990712](https://github.com/NoGod3524/EXReader/actions/runs/48938990712)、[48938994525](https://github.com/NoGod3524/EXReader/actions/runs/48938994525)，分别覆盖 EPYC 9V45、Xeon 8370C、EPYC 7763）原样重冻登记新基线。

PR #292 合入 5 大堡垒（全量受损 PDF 恢复、31 组内置 CJK CMap 与 Standard-14 度量修复、缺失 `/AP` 批注合成与 Tiling Pattern、Range 按需流式分页与多 Worker 池、472 份地狱级对比基准）后，真实 PDF 页面签名按预期更新（性能/内存 0 越界 0 告警，见 [check 48959387200](https://github.com/NoGod3524/EXReader/actions/runs/48959387200)），并在提交 `dbd5fe45d` 上通过真实 CI `freeze`（[48961135961](https://github.com/NoGod3524/EXReader/actions/runs/48961135961) EPYC 7763、[48961148949](https://github.com/NoGod3524/EXReader/actions/runs/48961148949) Xeon 8573C）原样重冻登记新基线。

PR #293 合入 4 路加速与能力升级（Mesh 渐变 70× / 透明度组 38× 加速、Symbol/ZapfDingbats 矢量字形与小字号度量修复、2.32 MiB 定向 Asyncify 瘦身 WASM、OCG 图层与数字签名检查 API）后，真实 PDF 页面签名按预期更新（性能/内存 0 越界 0 告警，见 [check 49029496634](https://github.com/NoGod3524/EXReader/actions/runs/49029496634)），并在提交 `b498fcef8` 上通过真实 CI `freeze`（[49030129383](https://github.com/NoGod3524/EXReader/actions/runs/49030129383) Xeon 8573C、[49030136347](https://github.com/NoGod3524/EXReader/actions/runs/49030136347) EPYC 7763）原样重冻登记新基线。

## PR #294 的 NIST 图片预览与 E1 复核

[首次检查 49106984604](https://github.com/NoGod3524/EXReader/actions/runs/49106984604) 在 AMD EPYC 7763 上测试了 PR 提交 `b77428a8dd5cf652b60291df4d08c6354e2137aa` 的合并预览 `6d9d517363b2838c3ba1e34fcb6042c41539b0cd`。性能和内存均无越界，无警告。八份文档的 248 项页面记录中，仅 [NIST AI RMF](https://nvlpubs.nist.gov/nistpubs/ai/NIST.AI.100-1.pdf) 第 15、16 页的像素摘要改变。文本、位置及尺寸全部一致。

两页各有一幅超过 8 Mi 像素的 Flate 压缩 RGB 图和软遮罩。小尺寸预览在解码时先对连续样本取平均。用 [R2 留存的同一原件](https://github.com/NoGod3524/EXReader/actions/runs/49106984515/artifacts/16672863141)、门禁固定字体和 612 × 792 白底，在 Node 中重放主分支 `8a5b6a8e5` 与 PR `b77428a8d` 的 Web 模块，四个 FNV-1a 摘要均复现了门禁记录。下表为整页 RGB 通道的平均绝对误差，取值范围为 0 至 255。两版的 alpha 全部相同。

| 页码 | 改变的像素数 | 对比 PDF.js 6.5.438，原版 → 新版 | 对比 PyMuPDF 1.28.2，原版 → 新版 |
| --- | ---: | ---: | ---: |
| 15 | 4,920 | 0.858891 → 0.847569 | 2.553704 → 2.526796 |
| 16 | 36,510 | 2.810982 → 2.603795 | 4.601965 → 4.566340 |

在提交 [268d2b5ef39162b9c278dd3f223a63cb1118ccea](https://github.com/NoGod3524/EXReader/commit/268d2b5ef39162b9c278dd3f223a63cb1118ccea) 上独立采集三次。三次均从 40 份原始输出复算，页面签名与上述检查完全一致。每个不同环境通过 `e1_reading_gate.py register` 登记 GitHub 原始 ZIP，保留原有预算公式和门禁。

| 采集任务 | CPU | 处理 |
| --- | --- | --- |
| [49108248603](https://github.com/NoGod3524/EXReader/actions/runs/49108248603/attempts/1) | AMD EPYC 7763 64-Core Processor | 登记原始 ZIP |
| [49108250251](https://github.com/NoGod3524/EXReader/actions/runs/49108250251/attempts/1) | AMD EPYC 7763 64-Core Processor | 同环境复测，保留首次登记 |
| [49108252295](https://github.com/NoGod3524/EXReader/actions/runs/49108252295/attempts/1) | INTEL(R) XEON(R) PLATINUM 8573C | 登记原始 ZIP |

## PR #305 的 PDF 字形与选择范围复核

[首次完整检查 51215952768](https://github.com/NoGod3524/EXReader/actions/runs/51215952768/attempts/1) 对合并预览 `bbc92407fb46378482f00217448829989a9350e1` 运行了 40 个进程。复算确认 248 条页面记录中有 94 条发生变化，其中 82 条像素摘要和 29 条位置摘要改变，17 条两者都变。所有页面的文字、范围计数和尺寸都一致。四本 EPUB 的 132 条记录完全一致。

[逐页数据](pr305-e1-pages.csv) 比较 [原主分支](https://github.com/NoGod3524/EXReader/commit/c82d84150d04888b2c7b07f9a26be5c3051587a8) 和候选版。在 Windows x64 上用同一批原件和固定的 Noto 字体，以 1 倍比例、白底 RGBA 调用 `exr_fixed_render`，并读回每页的 UTF-8 与选区。两版各自精确复现 Linux Actions 的全部 116 条 PDF 记录。表中页码从 0 起，`e1=0` 标出另外复核的 12 页。哈希沿用 E1 口径，RGB 平均绝对误差使用 0 到 255 的尺度。Poppler 26.11.0 和 MuPDF 1.28.2 都按 72 dpi 渲染。只有原有 12 个参考页使用 [Poppler 误差上限](../../tests/reading_real/budgets.json)，全部在界内。

| 文档 | 页数 | 像素变化页 | 选区变化页 | 对 Poppler 的页均误差，原版 → 候选 | 对 MuPDF 的页均误差，原版 → 候选 |
| --- | ---: | ---: | ---: | ---: | ---: |
| IRS W-9 | 6 | 6 | 0 | 14.475 → 14.907 | 6.252 → 7.340 |
| NASA Solar System | 42 | 5 | 13 | 8.509 → 8.510 | 6.075 → 6.077 |
| NIST AI RMF | 48 | 48 | 0 | 6.000 → 6.094 | 3.337 → 2.762 |
| NIST CSF 2 | 32 | 32 | 17 | 6.329 → 6.356 | 3.195 → 2.644 |

Codex 对照查看了 W-9 的税号框和小字、NASA 第 20 页的图像与小标签、NIST AI RMF 第 13 页的正文和 CSF 第 27 页的列表圆点。W-9 的小字在取消小号内嵌字形的网格对齐后变浅，两种参考误差均上升。表线和内容位置保持稳定。检查像素发生变化页面上的非空白文字区域时，按外接矩形比较白底上的墨迹，未发现原先有墨迹的矩形变成全白。此项检查无法识别所有单字错误。

128 页文本逐字节相同。338,420 个选区中，144 个边界有变化。NASA 的 22 个空格和 5 个制表符中心最多移动 1.064 点。CSF 的 106 个圆点和 11 个空格中心不变，边界最多移动 4.206 点。变化的选区均在页内，字节范围和标志位不变。接受这些差异作为此次 E1 对照，保留 W-9 小字变浅的观察结果。

首次检查的 Ubuntu 22.04 编译器包从 `22.04.3` 更新为 `22.04.4`，旧预算只作跨环境参考。NASA 的峰值内存为 171,671,552 字节，高于两套旧上限 171,321,548 和 171,188,224 字节。其余指标未超过旧硬上限。原检查因页面签名变动失败。

在 [独立采集提交](https://github.com/NoGod3524/EXReader/commit/efc58f5b32fd31d3e97142a35decca807a5cda9f) 上重复采集。每次都使用相同的 SDK 消费程序（二进制 SHA-256 为 `2c3d0c23f95924753d1b7515e38206e711f2ad441a16144f8d674c09d755dec7`），从 40 个原始输出复算，248 条签名与已复核版本一致。每种环境通过 `e1_reading_gate.py register` 导入首个通过来源验证的 GitHub Actions 原始 ZIP，旧 ZIP 仍可按[历史登记表](https://github.com/NoGod3524/EXReader/blob/c82d84150d04888b2c7b07f9a26be5c3051587a8/tests/reading_real_e1/environments.json)查阅。保留原有的延迟、内存、超限回退和跨环境规则，独立检查由 PR 运行。

| 采集任务 | CPU | NASA 峰值内存（字节） | 处理 |
| --- | --- | ---: | --- |
| [51219179053](https://github.com/NoGod3524/EXReader/actions/runs/51219179053/attempts/1) | Intel(R) Xeon(R) Platinum 8370C CPU @ 2.80GHz | 171671552 | 登记原始 ZIP |
| [51219182965](https://github.com/NoGod3524/EXReader/actions/runs/51219182965/attempts/1) | INTEL(R) XEON(R) PLATINUM 8573C | 171540480 | 登记原始 ZIP |
| [51219186718](https://github.com/NoGod3524/EXReader/actions/runs/51219186718/attempts/1) | Intel(R) Xeon(R) 6973P-C | 171540480 | 登记原始 ZIP |
| [51219822563](https://github.com/NoGod3524/EXReader/actions/runs/51219822563/attempts/1) | AMD EPYC 9V74 80-Core Processor | 171671552 | 登记原始 ZIP |
| [51219826733](https://github.com/NoGod3524/EXReader/actions/runs/51219826733/attempts/1) | AMD EPYC 9V74 80-Core Processor | 171536384 | 同环境复测 |
| [51220420548](https://github.com/NoGod3524/EXReader/actions/runs/51220420548/attempts/1) | AMD EPYC 9V45 96-Core Processor | 171671552 | 登记原始 ZIP |
| [51220424524](https://github.com/NoGod3524/EXReader/actions/runs/51220424524/attempts/1) | AMD EPYC 9V45 96-Core Processor | 171667456 | 同环境复测 |

用首次登记的预算离线复算两次同环境重复采样，均未触及硬上限。9V45 上《爱丽丝》的连续阅读排版、渲染和总耗时分别为首次的 1.401、1.268 和 1.351 倍，产生三项延迟警告。七次采样中未分配到旧环境的 EPYC 7763。未登记的环境继续按跨环境规则记录。
