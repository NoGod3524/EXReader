# 多段全文索引的原子更新实验

2026-12-24 · Windows x64 · 基于 [58a8c59e0](https://github.com/NoGod3524/EXReader/commit/58a8c59e0b251ee76054b0b3e5bbcad11528d7fa)

在已有的 1,000 段索引中改 3 段，每段 1 KiB。宿主提供完整编辑清单和已确认的旧快照时，从更新开始到返回首个新命中的中位耗时从 214.19 ms 缩短到 **6.80 ms**，少等 207.39 ms（96.8%，31.5 倍）。《白鲸》EPUB 改三个阅读单元时，从 491.26 ms 缩短到 **141.32 ms**，少等约 350 ms（71.2%，3.5 倍）。

**建议合入测试、基准和证据，发布库保持原样。** 现有 SDK 用户没有获得自动增量更新。完整替换与实验批次在提交前取消都会留下完整旧版。逐次 `put` 已提交的项会保留，无法提供这项保证。

## 宿主能证明什么

- 检索了公开头、源码、应用、绑定、工具和示例。[搜索示例](../../../examples/search.c)把文件路径用作 source，按出版物目录中 `in_reading_order` 的顺序加载章节，以原目录序号生成 `part-%zu`，逐章交给 `replace`。[SDK 示例](../../examples/textindex.c)只展示一次 `put`。两者都没有保存可供下次使用的版本和编辑事件。仓库中未找到能为这个 SQLite 索引提供稳定页 ID 和完整变更通知的 PDF 宿主。[旧搜索基准](../../../tools/search_index_bench.py)走 `exr_publication_*` 的出版物搜索，不能作为这里的写入基线。
- 真实输入来自仓库的 [Moby-Dick](../../../tests/reading_real_e1/inputs/pg2701.epub)，来源见 [real-v1.json](../../../tools/reading_corpus/real-v1.json)。脚本充当可控编辑器，按 OPF 阅读顺序给所选 XHTML 的正文末尾增加一个段落，记录槽位和版本文件摘要。只在临时目录生成修改版。新旧目录的 ID、路径、顺序和阅读标志必须相符。计时结束后再提取整份新书，核实事件清单与实际变化完全相符。这个核实用来判定试验是否有效。线上若需要全文提取来发现变化，应看 `scan`。
- 同一输入路径依次放入原书、修改版、原书，用安装包编译的原始 `examples/search.c` 在基线和新 DLL 上均得到 0 → 3 → 0 次命中。三个位置为 `part-2 [122491,122499)`、`part-6 [117223,117231)`、`part-10 [120038,120046)`。交换 OPF 内两个线性章节后，实验宿主在写入前拒绝，主数据库文件 SHA-256 不变，重开核验写页数为 0。

## 现有接口与比较对象

[公开契约](../../../include/exr/textindex.h)和[实际实现](../../../src/text_index.c)均以宿主提供的 UTF-8 原文为准。source 必须非空，ID 上限 4,096 字节，正文上限 64 MiB 减 1 字节，`replace` 至多 100,000 段。单段 `put` 可新增，`remove` 可删除单段或整源。它们各自负责一次写事务。整源替换先撤销全部旧 postings 并删行，逐项取值、校验、写表和 FTS，最后一次性提交。提供的内存只借用到下一次回调或操作返回。

每个句柄只能保留一个查询，查询持有索引引用，关闭索引后仍能读到查询释放。命中内容只借用到下一次读取或释放。至少三个码点且不含 NUL 的查询可用 trigram 筛选，再合入正文含 NUL 的行。短词和含 NUL 查询走字节查找。最终按行号和 UTF-8 字节偏移返回，包括重叠命中。查询出错后需要释放，不能从错误位置续读。写入期间不允许回调重入。`SQLITE_INTERRUPT` 映射到 `EXR_CANCELLED`，一般锁竞争或提交失败为 `EXR_DATABASE`。

### 比较对象

| 方法 | 输入与成本 | 事务及顺序 |
| --- | --- | --- |
| `replace` | 旧接口，完整提供 N 段，先清源再重插。空输入清源 | 一次提交。保留提供顺序，可能改变与其他源的相对位置 |
| `put` | 已知 K 段，使用公开单段插入或更新 | K 次独立提交，性能参考。中途失败会保留已提交的部分 |
| `batch` | 私有原型，已知 K 个已有 ID 和位置，核实保存的整个源。合成空批直接返回，EPUB 仍打开新版并核对目录 | 非空批次一次提交，原 rowid 不动 |
| `scan` | 完整新内容，逐段提取、比较、复制有变化的部分，再调用原型。没有变化也校验原库 | 发现变化在事务外，核对旧值及写入在事务内，旧版本不符即失败 |

[私有实验入口](../../../tests/text_index_atomic/lab.c)只在两个原生测试可执行文件内各编译一次原实现，复用其内部校验、SQL、错误映射、进度与事务清理。[CMake](../../../cmake/component_tests.cmake)在启用测试、已构建索引且启用 FTS5 时注册，跳过交叉编译，基准须显式构建。未改 [公共头](../../../include/exr/textindex.h)、[产品实现](../../../src/text_index.c)、ABI、SQLite 格式或依赖。没有新增公共 API。

构建条件见 [顶层开关](../../../CMakeLists.txt)、[组件依赖](../../../cmake/modules.cmake)和 [FTS5 编译定义](../../../cmake/deps.cmake)。`EXR_BUILD_TEXT_INDEX` 决定有无索引组件，`EXR_ENABLE_TEXT_INDEX` 决定该路径是否编入 FTS5，`EXR_BUILD_TESTS` 控制测试目标。全功能套件与独立组件套件注册的原测试不同，均按名称核实。

### 旧值与提交边界

1. 导入成功时宿主保留源名、按行号严格递增的每个 rowid、part ID 和原始正文。基准从空库导入单源，核对了 1 到 N 的行号，后续每轮从该库的同字节副本开始。异源交错测试单独保留真实的非连续行号。不能在收到补丁后从当前库临时取一份旧值充当依据。
2. 在同一 `BEGIN IMMEDIATE` 下枚举此源的所有行，逐行按 rowid 在有序快照里二分查找，核对 ID、正文长度与每个字节、类型、`has_zero` 和总行数。主键唯一、快照有序且行数相同，因而能发现未列行被改、插删、换行号和旧值错误。重复 ID、错位、无效 UTF-8、越界和回调失败都回滚。缺少非空批次所需的依据返回 `EXR_ARGUMENT`，库与依据不符返回 `EXR_DATABASE`。
3. 先用旧 rowid 和旧正文向外部内容 FTS5 发送 `delete`，更新原行正文和 `has_zero`，确认恰好一行受影响，再写新 postings。相同正文完成校验后跳过写入。最终进度回调和提交前轮询均允许取消。没有循环调用公开 `put`，没有全库 FTS 重建。空 part ID 合法，`NULL,0` 表示空正文，空指针配正长度报错。删除整源仍由原来的 `remove(source,NULL)` 或空 `replace` 表达。
4. 该证据只证明数据库中的可观察状态。完全相同的内容与行号被恢复后不能区分中间版本，数据库外部的资源变化和漏报编辑也无法仅从旧值推断。只允许掌握完整编辑记录的受控写者使用。插删、调序、重排、共享资源影响范围不清或版本冲突时应停止稀疏操作，取得最新完整输入并解决版本冲突后才能调用 `replace`。部分清单绝不能作为完整输入。

### 为什么没有修改原接口

核实需要读取整个源，复杂度约为正文总字节数加 N log N 次行号比较。宿主额外常驻旧正文、ID 和行号，非空批次另用 N 字节去重。没有新持久化表。全量扫描还需 N 项槽位和片段描述，加上全部变化正文的副本。输入未变时可利用上次成功验证过的字节，变化内容仍经原有 UTF-8 检查。原有流式示例只需持有当前章节。扫描方案改变了持锁时机、进度与错误时点、内存上限及跨源顺序。

例如按 A1、B1、A2、B2 交错插入，原地改 A 后次序不变，完整替换 A 后 B1、B2 先于 A 的两行。即便 A 的字节完全相同，跳过旧接口的重插也会改变可见顺序。下一步建议先让真实编辑宿主提供稳定 ID、完整编辑清单和已确认的基线，再单独评审带预期版本的批量接口、冲突返回和各写入口的版本更新规则。

## 实测

主试验共 1,152 次独立观测，含 144 次预热。时间单位为 ms，除特别注明外均为七轮中位数。扫描的“发现”已包含提取，不能再相加。

### 1,000 段中改 3 段

| 方案 | 打开新版 | 发现 | 提取 | 写入 | 更新 | 首查 | 更新到首条命中 | 含打开索引 | 输入回调 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `replace` | 0.0002 | 0 | 0 | 213.64 | 213.64 | 0.55 | 214.19 | 217.77 | 1001 |
| `put` | 0.0002 | 0 | 0 | 4.45 | 4.45 | 0.68 | 5.36 | 6.78 | 3 |
| `batch` | 0.0003 | 0 | 0 | 6.03 | 6.03 | 0.95 | 6.80 | 9.69 | 4 |
| `scan` | 0.0002 | 0.14 | 0 | 5.63 | 5.78 | 0.98 | 6.76 | 9.33 | 1001 |

计入首条命中，批次在 7/7 轮快于整源替换，3/7 轮快于三次独立提交。全量扫描再批量写入比整源替换节省 207.44 ms（96.8%）。

| 方法 | SQLite 峰值 KiB | 进程峰值 MiB | 进程写入 KiB | WAL 净增 KiB | 缓存写页 |
| --- | ---: | ---: | ---: | ---: | ---: |
| `replace` | 2,273.2 | 9.0 | 15,767.8 | 4,969.0 | 1374 |
| `put` | 490.4 | 6.8 | 132.8 | 132.8 | 33 |
| `batch` | 1,912.8 | 8.5 | 68.4 | 68.4 | 17 |
| `scan` | 1,912.8 | 8.5 | 68.4 | 68.4 | 17 |

七次“更新到首条命中”按运行轮次排列，单位 ms。

| 方法 | 1 | 2 | 3 | 4 | 5 | 6 | 7 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `replace` | 365.13 | 205.62 | 184.51 | 370.60 | 163.16 | 292.89 | 214.19 |
| `put` | 10.47 | 5.36 | 4.29 | 5.47 | 4.12 | 8.38 | 4.02 |
| `batch` | 14.23 | 4.34 | 4.12 | 7.54 | 4.77 | 7.79 | 6.80 |
| `scan` | 6.76 | 6.37 | 6.24 | 9.17 | 4.67 | 8.64 | 7.23 |

### 《白鲸》13 个阅读单元中改 3 个

| 方案 | 打开新版 | 发现 | 提取 | 写入 | 更新 | 首查 | 更新到首条命中 | 含打开索引 | 输入回调 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `replace` | 0.33 | 0 | 32.89 | 447.89 | 490.14 | 1.12 | 491.26 | 493.72 | 14 |
| `put` | 0.36 | 0 | 10.17 | 105.64 | 116.17 | 0.95 | 117.42 | 119.83 | 3 |
| `batch` | 0.37 | 0 | 10.82 | 128.34 | 140.02 | 1.29 | 141.32 | 144.12 | 4 |
| `scan` | 0.40 | 33.76 | 33.46 | 110.40 | 142.96 | 1.23 | 144.30 | 147.33 | 14 |

计入首条命中，批次在 7/7 轮快于整源替换，1/7 轮快于三次独立提交。全量扫描再批量写入比整源替换节省 346.95 ms（70.6%）。

原书提取正文 1,248,747 字节。在第 3、7、11 个阅读单元分别增加一个标记段落，共增加 27 字节，需重写的三个单元合计 359,776 字节。单元长度不一，空白封面加入第一个段落只增加 8 字节。

若从已确认的旧书重新准备快照，批次另需 40.09 ms。按轮相加后，中位数为 186.27 ms，扫描方案为 182.25 ms。没有可确认的旧书时不能假定该成本为零。

### 变化比例与更新时间

下表只看更新阶段的中位数（ms）。“批次节省”按两组中位数之比计算，正数表示耗时减少。“批次胜出”逐轮比较批次和整源替换的耗时。全部 36 组的首查与各阶段数据见[中位数表](results/medians.csv)。

| 片段数 | 变化数 | 变化比例 | replace | put | batch | scan | 批次节省 | 批次胜出 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 100 | 0 | 0% | 19.07 | 0.0009 | 0.0013 | 0.27 | 空批 | 7/7 |
| 100 | 1 | 1% | 19.27 | 2.92 | 2.32 | 2.79 | 87.9% | 7/7 |
| 100 | 3 | 3% | 16.43 | 5.37 | 3.76 | 3.74 | 77.1% | 7/7 |
| 100 | 10 | 10% | 22.26 | 13.87 | 5.35 | 5.22 | 76.0% | 7/7 |
| 100 | 25 | 25% | 20.38 | 29.35 | 9.31 | 10.19 | 54.3% | 7/7 |
| 100 | 50 | 50% | 21.98 | 59.49 | 16.84 | 16.29 | 23.4% | 7/7 |
| 100 | 75 | 75% | 20.24 | 82.76 | 18.86 | 20.07 | 6.8% | 5/7 |
| 100 | 90 | 90% | 22.55 | 106.97 | 26.91 | 28.73 | -19.4% | 0/7 |
| 100 | 100 | 100% | 21.86 | 118.28 | 28.27 | 30.33 | -29.3% | 1/7 |
| 1,000 | 0 | 0% | 293.64 | 0.0008 | 0.0014 | 3.20 | 空批 | 7/7 |
| 1,000 | 1 | 0.1% | 260.37 | 3.18 | 4.73 | 5.31 | 98.2% | 7/7 |
| 1,000 | 3 | 0.3% | 213.64 | 4.45 | 6.03 | 5.78 | 97.2% | 7/7 |
| 1,000 | 100 | 10% | 281.53 | 136.91 | 49.30 | 51.18 | 82.5% | 7/7 |
| 1,000 | 250 | 25% | 246.07 | 261.79 | 89.79 | 85.38 | 63.5% | 7/7 |
| 1,000 | 500 | 50% | 250.43 | 493.62 | 145.14 | 144.34 | 42.0% | 7/7 |
| 1,000 | 750 | 75% | 265.03 | 804.71 | 236.41 | 230.96 | 10.8% | 6/7 |
| 1,000 | 900 | 90% | 288.38 | 930.00 | 259.84 | 264.04 | 9.9% | 6/7 |
| 1,000 | 950 | 95% | 247.19 | 896.93 | 219.70 | 245.75 | 11.1% | 4/7 |
| 1,000 | 990 | 99% | 321.76 | 1212.69 | 313.68 | 308.37 | 2.5% | 3/7 |
| 1,000 | 1,000 | 100% | 264.49 | 975.31 | 252.13 | 234.06 | 4.7% | 2/7 |
| 10,000 | 0 | 0% | 2666.84 | 0.0009 | 0.0012 | 23.18 | 空批 | 7/7 |
| 10,000 | 1 | 0.01% | 3054.53 | 2.64 | 27.68 | 31.56 | 99.1% | 7/7 |
| 10,000 | 3 | 0.03% | 2755.52 | 4.25 | 29.79 | 29.61 | 98.9% | 7/7 |
| 10,000 | 1,000 | 10% | 3139.47 | 1130.15 | 378.17 | 377.51 | 88.0% | 7/7 |
| 10,000 | 2,500 | 25% | 2843.16 | 2794.47 | 912.10 | 853.23 | 67.9% | 7/7 |
| 10,000 | 5,000 | 50% | 2470.17 | 4843.07 | 1690.51 | 1835.05 | 31.6% | 6/7 |
| 10,000 | 7,500 | 75% | 2797.38 | 7035.69 | 2452.59 | 2505.20 | 12.3% | 6/7 |
| 10,000 | 9,000 | 90% | 2694.47 | 10044.50 | 3030.74 | 2909.48 | -12.5% | 2/7 |
| 10,000 | 10,000 | 100% | 2822.25 | 9523.08 | 2432.09 | 3098.08 | 13.8% | 3/7 |
| EPUB 13 | 0 | 0% | 351.61 | 0.34 | 0.35 | 32.51 | 空批 | 7/7 |
| EPUB 13 | 1 | 7.69% | 352.16 | 34.79 | 37.68 | 69.21 | 89.3% | 7/7 |
| EPUB 13 | 3 | 23.08% | 490.14 | 116.17 | 140.02 | 142.96 | 71.4% | 7/7 |
| EPUB 13 | 6 | 46.15% | 422.09 | 229.94 | 201.39 | 222.25 | 52.3% | 7/7 |
| EPUB 13 | 10 | 76.92% | 466.77 | 302.27 | 359.44 | 340.39 | 23.0% | 6/7 |
| EPUB 13 | 12 | 92.31% | 310.69 | 360.25 | 399.60 | 301.37 | -28.6% | 4/7 |
| EPUB 13 | 13 | 100% | 442.57 | 481.24 | 448.92 | 437.33 | -1.4% | 2/7 |

### 什么时候用全量替换

- 对 100 段，改 75% 时批次还略快，改 90% 后整源替换在两个密集档都更划算。对 1,000 段，改 90% 的批次仍在 6/7 轮更快。到 95%、99%、100% 时，批次只赢 4、3、2 轮。100% 档单看中位数仍偏向批次，逐轮比较却偏向整源替换。
- 对 10,000 段，改 75% 时批次更快，90% 档整源替换快，100% 档两种统计方向再次分歧。《白鲸》改 10/13 时批次明显获益，改 12/13 和全部时整源替换的中位数更低。密集修改的时间受运行波动和章节长度影响，不宜设置统一的自动切换百分比。
- 千段改三段的首查只花约 1 ms，节省的约 207 ms 主要来自写入。已有完整输入时，扫描再写和直接接收清单的耗时相近。没有可信的旧快照就不能走这两条试验路径。三次独立提交也很快，但允许混合版本。万段只改三段时，核实整源让批次写入耗时达到 29.79 ms，逐次提交只需 4.25 ms。
- 对需要同步等待的用户，减少数百毫秒可能感受到。现有宿主无法提供这些前提，未测交互延迟、任意 PDF 的自动变更检测或用户主观感受。当前需要整批原子性时，应准备完整输入并调用现有的 `replace`。

### 独立复测

更换种子后，合成正文和运行顺序改变，EPUB 各次修订的文件摘要相同。仍使用同一个 Release 可执行文件。9 组各预热一轮再测 15 轮，新增 576 条原始观测，保持与主试验分开。下表改为“更新至首个新命中或 EOF”的中位数，单位 ms。最后两列是单事务逐轮胜出的次数。

| 复测样本 | 整体替换 | 独立提交 | 单事务 | 先扫描 | 单事务节省 | 快于整源 | 快于独立提交 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 1,000 段改 0 | 186.79 | 0.59 | 0.62 | 2.83 | 99.7% | 15/15 | 5/15 |
| 1,000 段改 1 | 176.08 | 2.40 | 5.68 | 5.87 | 96.8% | 15/15 | 0/15 |
| 1,000 段改 3 | 178.48 | 4.66 | 6.35 | 6.22 | 96.4% | 15/15 | 2/15 |
| 1,000 段改 100 | 206.30 | 105.02 | 34.78 | 35.93 | 83.1% | 15/15 | 15/15 |
| 1,000 段改 1000 | 190.96 | 730.53 | 175.96 | 175.42 | 7.9% | 7/15 | 15/15 |
| EPUB 改 0 | 296.37 | 0.52 | 0.57 | 29.48 | 99.8% | 15/15 | 9/15 |
| EPUB 改 1 | 266.41 | 30.51 | 34.77 | 54.12 | 86.9% | 15/15 | 5/15 |
| EPUB 改 3 | 253.60 | 75.96 | 76.96 | 93.97 | 69.7% | 15/15 | 5/15 |
| EPUB 改 13 | 259.98 | 300.48 | 271.86 | 257.93 | -4.6% | 1/15 | 11/15 |

两个改三段的案例各有 22 轮，批次每轮都比整源替换快。合成案例两次节省 96.8% 和 96.4%，EPUB 节省 71.2% 和 69.7%。两次的绝对时间有波动，不宜把某一个毫秒数当作延迟承诺。与三次独立提交相比，单事务没有稳定的速度优势。复测把 13 个阅读单元全部修改时，整源替换有 14/15 轮快于批次。

[复测环境](repeat/run.json) · [复测原始记录](repeat/trials.csv) · [复测中位数](repeat/medians.csv)

## 实验条件与计时

- 使用原仓库的独立工作树 `codex/atomic-text-index`，从已核对的 `origin/main` 起步。原工作区 `codex/pdf-raster-hotspots` 停在 `90398d930`，有一个本地提交以及 `tools/production_corpus/check_native_ab.py`、`tools/production_corpus/check_second_regression.py` 的未提交修改，均原样保留。
- Windows 11 x64，Core Ultra 7 256V，8 个逻辑处理器，16 GB RAM。MinGW-w64 UCRT GCC 16.2.0，C11 Release，CMake 4.4.2，Ninja 1.13.2，Python 3.14.7 负责编排。依赖按 [仓库锁定值](../../../cmake/deps.cmake)校验后用本地 FetchContent 镜像构建。SQLite 3.54.0 来自 [官方 amalgamation](https://www.sqlite.org/2026/sqlite-amalgamation-3540000.zip)，压缩包 SHA-256 `68e913b0fe8ec6b4e5f391c594a28872884e80d6cd042a1e50c957be46b5aa4d`。实际编译并调用 FTS5 大小写敏感 trigram，schema 1，WAL，synchronous 2（FULL），4,096 字节页，3,000 ms 锁等待，外键和 defensive 开启，trusted_schema 关闭。
- 每个合成片段 1,024 字节，在近似等距的位置把固定标记 `EXRprior` 换成等长 `EXRdelta`。合成数据只测已提供文本时的索引开销。每组都是同一个原生程序、同一关闭并完成检查点的数据库文件副本。每轮复制后校验 SHA-256，新进程、新 SQLite 连接，操作系统文件缓存经复制与读取预热，没有清系统缓存或强制冷盘。先打乱场景顺序，再在每组内打乱方法顺序，种子 29017。第 0 轮预热，1 至 7 轮取中位数，不报告 P95。各指标分别取中位数，合计按每次实际时间取中位数。
- `total_ms` 从现有索引连接可用开始，含打开新版出版物和核对目录（`open_ms`）、发现与提取、提交和本次借用文档的释放。合成文本事先备好。编辑操作、最早的导入以及事后正确性检查不在窗口内。`retain_ms` 是试验中为模拟已保留的快照而重新准备旧输入的时间，另列 `index_open_ms`。所有方法使用同一准备过程，实际流式替换不必保存旧书。
- `discover_ms` 只在 scan 统计，包含提取、比较、排队及复制。`extract_ms` 为加载章节、取得正文和释放快照的总时间，在 scan 中是发现耗时的子集。`write_ms` 含校验、旧值比对、回调框架和提交，扣除了交错执行的章节提取。scan 已先完成整轮发现。已知编辑路径的发现时间为 0，仅表示编辑器直接给出清单。对合成数据无需格式解析。
- `first_ms` 从更新完成至 `EXRdelta` 首次查询返回首条命中或 EOF，含建查询。`visible_ms` 是同轮更新加首查，`reopen_visible_ms` 还包含打开已有索引。随后在计时外穷举命中、重读新正文与每个行号，对比实际编辑槽位，并执行 FTS5 外部内容 `integrity-check`（rank 1）。任何一项出错都不输出该次观测。
- `calls` 统计输入提供方调用，含流式 EOF。scan 另有向批次回送差异的 K+1 次轻量回调（K=0 时为 0）。`queued` 只计复制的变化正文。`io_bytes` 是更新至首查的 Windows 进程写入量，`wal_bytes` 是 WAL 文件长度净变化，自动检查点可复用文件。两者均不能换算为物理介质写入量。`cache_writes` 是 SQLite 缓存页写出计数。`sqlite_peak` 是重置高水位后至首查的 SQLite 内存峰值，`peak_rss` 是进程到此时的峰值工作集，含统一的试验输入和旧快照。非 Windows 进程指标以 -1 表示不可用。

## 正确性和回归

[测试代码](../../../tests/text_index_atomic/test.c)的两个负对照先证明检查器有效。第一次公开写入成功，第二次输入非法 UTF-8，查询同时命中一个新段和一个旧段。另一份临时库只改正文，短词仍能查到新内容，长词漏报，FTS 还持有旧 postings，rank 1 检查明确报错。后面的正确性用例使用独立数据库。

- 两个源交错写入，单批修改四段，提交钩子只触发一次。覆盖空 ID、空正文与有无 NUL 的相互转换、中文、日文、emoji、引号、重叠匹配及不变段。旧基线重播失败，换用已确认的新基线重播不产生写入。独立字节遍历逐个比对文字、来源、ID、起止偏移和次序。固定种子 `0x5eed1234` 的 64 轮随机更新都用完整替换的参考库检查源内结果。两库的全局查询分别对照各自应有的顺序，没有对命中排序。
- 文件库双读者在写入各阶段只看到完整旧版。先读出第一条的游标跨提交继续读完旧版，提交后新查询看到完整新版。同一索引上的未释放查询（含已到 EOF）和回调重入都阻止写入。单连接事务内核对源的全部内容，能拒绝另一写者改动未列行的情况。
- 首项、次项、提交前和 SQLite 虚拟机运行中取消。再覆盖回调返回错误、错误对象单独报错、重复使用并覆盖临时缓冲区、缺项、多项、非法 ID 与正文、超限、第二次写入中止或被忽略、延迟外键导致提交失败、另一写者持锁。失败后检查自动提交状态、活动语句、遗留回调、同柄读写、重开和 FTS 一致性。故障由临时表、触发器及测试回调制造。
- 子进程确认第一段在未提交事务中已经变化，调用 `sqlite3_db_cacheflush` 后以 73 退出，不运行清理或正常关闭。父进程重开核验完整旧版。覆盖进程中断，不涵盖硬件断电、存储介质损坏或文件系统失效。

| 配置 | 改动前通过 / 注册 | 改动后通过 / 注册 |
| --- | ---: | ---: |
| Release 完整 | 607 / 607 | 608 / 608 |
| 独立组件，关闭共享兼容库和馆藏等功能 | 31 / 31 | 32 / 32 |
| 保留索引组件，关闭 FTS5 | 607 / 607 | 607 / 607 |
| 独立组件，再移除文本索引目标 | 未测 | 30 / 30 |

先执行 `ctest -N`，对照实际通过名称集合。前两行仅增加 `native-text-index-atomic`，共 41,798 次断言。重点 5/5 通过，包括 `native-text-source` 139 次检查、`native-text-index` 343 次、`native-textindex-component` 和 `native-abi` 9 次。关闭 FTS5 后重点 4/4，`native-text-source` 打印 disabled 后返回，另外两项索引测试检查禁用行为。移除组件的配置没有 SQLite 或实验目标。详见 [验收记录和符号差异](validation.json)。

**严格导出检查仍失败。** 基线、修改后和全新关闭测试的 Release DLL，各自的 SDK 文档检查均为 532/532。按 [ABI 文档](../../ABI.md)执行严格检查，以实际 [contract.json](../../../tools/abi/contract.json) 为准。三次均为 396/396 必需符号、缺失 0、多出 136，退出码 1。三份实际 DLL 的导出集合和 PE `.text` 段 SHA-256 一致，完整文件哈希各自记录。没有调整白名单或使用 `--allow-extra`。安装目录和无测试发布构建均不含实验入口。GCC 静态分析在三个实验 C 文件上无诊断。Cppcheck 2.21.0 在基线和新目标中均提示 [原有可变参数 NULL](../../../src/text_index.c#L45) 的可移植性问题。未验证 MSVC 全功能构建、其他操作系统或交叉编译。

另用 MSVC 19.44 x64、RelWithDebInfo 和 AddressSanitizer 对改动后的独立组件执行了 32/32 测试，名称与 GCC 配置相同。复测了原子更新和组件两项，以及包含预热的 72 次快速观测。已核实两个新程序都链接了 ASan 运行时，未发现地址错误。编译时有 31 条警告指向未修改的 `src` 文件，未在实验目录发现警告。此配置不参与性能比较。

## 复跑

从仓库根目录运行。示例使用 MinGW 的动态库文件名。基线在起始提交上单独执行了相同的检查。严格导出检查在本轮环境下会以 1 退出，请单独记录结果。正式测量前先跑完构建和回归，输出目录必须是新目录。

```powershell
$cfg = @('-G','Ninja','-DCMAKE_BUILD_TYPE=Release','-DEXR_BUILD_TESTS=ON')
cmake -S . -B build/index @cfg -DEXR_BUILD_TOOLS=ON
ctest --test-dir build/index -N
cmake --build build/index --parallel 4
cmake --build build/index --target exreader-text-index-bench
ctest --test-dir build/index -N
ctest --test-dir build/index --no-tests=error -V -R '^native-(text-source|text-index|text-index-atomic|textindex-component|abi)$'
ctest --test-dir build/index --no-tests=error --output-on-failure --parallel 1
python tools/check_sdk_docs.py --binary build/index/libexreader.dll
python tools/abi/check_exports.py build/index/libexreader.dll --output build/index/strict.json
python tools/abi/test_check_exports.py

$slim = @('BUILD_SHARED_COMPAT','ENABLE_LIBRARY','ENABLE_PDF','ENABLE_PDF_EDIT',
  'ENABLE_PDF_JPX','ENABLE_PDF_CRYPTO','ENABLE_AUDIO','ENABLE_MP3','ENABLE_POWERPOINT',
  'ENABLE_LCP','ENABLE_OPDS','ENABLE_DOCX_EDIT','ENABLE_DOCUMENT_EXPORT','ENABLE_SEVENZ',
  'ENABLE_ICC','ENABLE_IMAGE_AVIF','ENABLE_IMAGE_TIFF','ENABLE_IMAGE_WEBP',
  'BUILD_INSTANT_READER','BUILD_TOOLS','INSTALL_EXAMPLES') | ForEach-Object { "-DEXR_$_=OFF" }
cmake -S . -B build/component @cfg @slim
cmake -S . -B build/absent @cfg @slim -DEXR_BUILD_TEXT_INDEX=OFF
cmake -S . -B build/nofts @cfg -DEXR_BUILD_TEXT_INDEX=ON -DEXR_ENABLE_TEXT_INDEX=OFF -DEXR_BUILD_TOOLS=ON
foreach ($dir in 'build/component','build/absent','build/nofts') {
  ctest --test-dir $dir -N
  cmake --build $dir --parallel 4
  ctest --test-dir $dir --no-tests=error --output-on-failure --parallel 1
}
cmake -S . -B build/shipping -G Ninja -DCMAKE_BUILD_TYPE=Release -DEXR_BUILD_TESTS=OFF -DEXR_BUILD_TOOLS=OFF -DEXR_BUILD_INSTANT_READER=OFF
cmake --build build/shipping --target exreader --parallel 3
python tools/check_sdk_docs.py --binary build/shipping/libexreader.dll
python tools/abi/check_exports.py build/shipping/libexreader.dll --output build/shipping/strict.json

python tools/text_index_update_bench.py --binary build/index/exreader-text-index-bench.exe --out build/index/new-results --rounds 7 --seed 29017
python tools/text_index_update_bench.py --out build/index/new-results --check
python tools/text_index_update_bench.py --out docs/validation/text-index-atomic/results --check
```

网络可用时 CMake 默认下载固定依赖。本次先按固定摘要校验 14 份源包，传入 `-DFETCHCONTENT_FULLY_DISCONNECTED=ON`、各包的 `-DFETCHCONTENT_SOURCE_DIR_<大写包名>=<解压目录>` 和 `-DCMAKE_EXPORT_COMPILE_COMMANDS=ON`。需要快速验证时在新目录用 `--smoke`，只跑千段及 EPUB 子集各一轮预热、一轮测量。脚本只在专用临时目录操作数据库，请勿把实际索引传给底层测试程序。

### MSVC 内存检查

在 Visual Studio 2022 的 x64 开发者 PowerShell 中，从仓库根目录使用前面的 `$slim` 开关。使用编译器的 AddressSanitizer，完成之后再运行单独的 Release 计时。

```powershell
cmake -S . -B build/ms-asan -G Ninja @slim -DEXR_BUILD_TESTS=ON -DCMAKE_BUILD_TYPE=RelWithDebInfo -DCMAKE_C_COMPILER=cl -DCMAKE_C_FLAGS=/fsanitize=address -DCMAKE_EXE_LINKER_FLAGS=/INCREMENTAL:NO
ctest --test-dir build/ms-asan -N
cmake --build build/ms-asan --parallel 3
ctest --test-dir build/ms-asan -N
ctest --test-dir build/ms-asan --no-tests=error -V -R '^native-(text-index-atomic|textindex-component)$'
ctest --test-dir build/ms-asan --no-tests=error --output-on-failure --parallel 1
cmake --build build/ms-asan --target exreader-text-index-bench
python -B tools/text_index_update_bench.py --binary build/ms-asan/exreader-text-index-bench.exe --out build/ms-asan/smoke --smoke
python -B tools/text_index_update_bench.py --out build/ms-asan/smoke --check
```

### 用另一组文本和顺序复测

保持二进制和书的版本不变，换种子 29018，使用同一驱动的快速子集，预热一轮再测 15 轮。命令行的 `--smoke` 固定只测一轮，以下复测直接调用驱动以保留 15 轮。

```powershell
@'
from pathlib import Path
from tempfile import TemporaryDirectory
import csv
from tools.text_index_update_bench import run, summarize

build = Path("build/index")
out = build / "repeat"
out.mkdir()
with TemporaryDirectory(prefix="exr-index-") as tmp:
    run((build / "exreader-text-index-bench.exe").resolve(), out, Path(tmp), 15, 29018, True)
with (out / "medians.csv").open("x", newline="", encoding="utf-8") as f:
    csv.writer(f, lineterminator="\n").writerows(summarize(out))
'@ | python -B -
python -B tools/text_index_update_bench.py --out build/index/repeat --check
python -B tools/text_index_update_bench.py --out docs/validation/text-index-atomic/repeat --check
```

### 复测现有 EPUB 调用方

用前面的 Release 目录安装到独立目录，并针对同一路径连续导入三个版本。在干净的 Windows 工作目录执行，输出应依次为 `hits_shown=0`、`hits_shown=3`、`hits_shown=0`。

```powershell
$sdk = Join-Path $PWD 'build/index/sdk'
$work = Join-Path $PWD 'build/index/real-search'
cmake --install build/index --prefix $sdk
cmake -S examples -B $work -G Ninja -DCMAKE_BUILD_TYPE=Release "-DEXR_SDK=$sdk"
cmake --build $work --target exreader-search-example
Copy-Item -LiteralPath "$sdk/bin/libexreader.dll" -Destination $work
python -B -c "from tools.text_index_update_bench import BOOK,revise,Path;print(revise(BOOK,Path('build/index/real-search/new.epub'),3))"
$book = 'tests/reading_real_e1/inputs/pg2701.epub'
foreach ($src in $book,"$work/new.epub",$book) {
  Copy-Item -LiteralPath $src -Destination "$work/book.epub" -Force
  & "$work/exreader-search-example.exe" "$work/book.epub" "$work/index.sqlite" EXRdelta
}
```

### 实验文件

[原生驱动](../../../tests/text_index_atomic/bench.c) · [运行和复算脚本](../../../tools/text_index_update_bench.py) · [环境与快照摘要](results/run.json) · [全部原始记录](results/trials.csv) · [各组中位数](results/medians.csv)

[首次直测](pilot.csv)和[旧值核实对照](proof-pilot.csv)为实现期间的独立预跑，各有一次预热和三轮交错观测，有并行构建负载，不并入正式成绩。千段改三段，原接口 `replace` / 逐段 `put` 的更新中位数为 368.56 / 11.85 ms，说明有必要研究事务边界。万段改三段时，最初的 `trial` 查询对整份旧正文执行 `ORDER BY id`，`lookup` 去掉排序、按 rowid 在已排序的快照内查找。四轮各自写入量均为 10,511,212 / 82,432 字节，WAL 都为 82,432 字节。正式实验使用后者。
