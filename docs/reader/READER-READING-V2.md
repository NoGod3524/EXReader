# 阅读状态 v2：root 实施决定

决定采用 `READER-READING-STATE.md` 的版本化方向，补齐进度、点书签、无文字固定页、
完整文档的章节作用域和重复 spine 路径。Windows/Linux 的 v2 协议与 SDK 适配已验收。
SDK K、公开 ABI 和产品 schema1 保持；产品修订与适配模块独立升级。

## wire 契约

外层 `version:1` 与不可变修订、parents、全局 book_key、annotation_id 保持。
`location.anchor_version:2` 使用独立分支验证；anchor_version1 的字段及语义保持。

- `exact` 可为空，当且仅当 `start==end`。所有 v2 选择器均要求
  `end-start == exact` 的 UTF-8 字节数。进度必须是点；标注的点表示书签，非空范围表示高亮。
- `prefix/suffix` 各最多32标量、128字节，与冻结 SDK 的实际捕获相同。
  NUL、非法 UTF-8、越界整数、未知字段继续拒绝。
- `reflow_global` 的 selector 必填 `chapter`，值为原样非空路径或 null，保留真实作用域。
  该字段位置与研究探针实际输出的 selector.chapter 一致。
- `epub_chapter` 的 location 必填 `part` 与 `part_path`，接收端须同时匹配 spine 序号
  和路径，再进行公开 resolve。v1 继续只接受唯一路径路由。
- `fixed_page` 的 page_id 是路由身份，page 是受检提示。无文字页可用全空引文和
  `(0,0)` 点，仍须公开 resolve 为 FOUND。

旧 v1 字节不重写、不就地升级；v1 空引文等原反例继续拒绝。旧客户端对 v2 整份拒收，
不写入、不 ack，不把页号或偏移当作降级定位。旧端可因未知字段或未知 anchor_version
返回 FORMAT；具体错误文案取决于先触发的验证条件，不能只凭文案宣称兼容。

## 产品层持久化与全局身份

同步书签与标注以产品修订为事实来源，沿用全局 `book_key:annotation_id`。
SDK 负责原件、解析、布局与公开锚点解析；同步接收不创建或更新 SDK 本机笔记副本。
这样，进程重启后仍按同一全局 ID 查询、修改或删除，不需要用范围加文字认领本机 ID，
也不需要在两个数据库之间模拟原子笔记提交。

宿主列表、阅读页高亮和书签导航须消费产品记录。并发、缺父、删除后未显式恢复等状态
保留原历史并显示为待处理；只有 SAFE 且公开 resolve 得到 FOUND 才显示可定位结果。
未找到、歧义与旧式记录保留，不产生误定位写入。远端记录不改变当前正在阅读的位置。

既有 SDK 本机笔记仍保留。后续迁移是显式公开捕获→固定全局 ID→产品修订提交；
不删除旧笔记、不按近似文字静默匹配。现有 `reader_rs_store_*_note` 维持原有显式 API
范围，产品同步接入不调用它们生成远端副本。有界 EPUB 的点书签直接由产品记录承载。

## 必须跑通的出口

1. 现有 v1 协议59项、投影32项、类型命令33项及阅读探针121项逐项保留；新增 v2
   正反例、旧验证器真实拒收及 v1 字节不变。旧“未知版本”用例需使用仍未支持的版本，
   并另保留旧验证器对版本2的真实拒收证明。
2. TXT文首/多字节/文末点，EPUB章节进度、章首书签、重复spine，完整文档chapter，
   PDF/CBZ无文字页，经产品修订实际传输，在第二独立 SDK 库解析；零误定位。
3. 创建、编辑、并发、删除、显式恢复、乱序补父、重投、真实 kill/重开都按同一全局 ID
   保持唯一可见记录；不产生 SDK 笔记副本，不自动跳转活动阅读位置。
4. 真实 WebDAV 两端回路与四套原生壳分阶段接入；每个平台按实际证据授予。

当前已合入兼容性研究及两端探针交付，并实现 v2 验证、编解码与范围解析、EPUB 序号
路由，以及只写产品历史/outbox的完整头集合事务。首次候选由
`reader-reading-v2.yml` 在Windows/Linux运行：原有原生套件、旧版本真实拒收、28项
新协议/事务检查、原121项SDK检查及18项v2真实捕获往返，再由云端下载四份工件核对。
UI、真实WebDAV阅读状态传输和移动端仍未授予验收。

首轮源码 `9eca7944dc53015eff9ea1b822c422be0a918d54`、run `40057446587` 的四个
运行作业均成功（两平台原生原套件+28、旧SDK121与v2真实18）。严格汇总因下载助手需要
操作系统文件描述符而拒绝 `BytesIO`，记录 `accepted=false, problems=["fileno"]`，
整包未获验收。汇总器改用临时文件；首轮结果及工件保留，不拼接下一轮结果。

## 同源云端验收

受测源码 `818e362972a993b1c4a0a3ae1700cb1fd27fe7aa`，run `40057866028`，
attempt1，五作业全部成功。Windows/Linux 各保留全部原生原套件并通过28项新增
协议/事务检查；各运行真实旧修订实现的121项SDK检查和18项v2捕获往返，
17项FOUND、1项预期AMBIGUOUS、零误定位、零SDK笔记副本。

严格汇总作业 `120765626670` 在云端下载并校验同run四份ZIP的大小和SHA-256，
绑定源码、run、attempt、作业及报告身份，比较跨平台捕获结果，得到
`accepted=true, problems=[]`。五份工件均非空、未过期，身份见
[reader-reading-v2.json](../validation/reader-reading-v2.json)。SDK和产品schema1未改。

## 按书读取标注与书签

`reader_revision_annotations_page` 按全局book_key查询，annotation_id作为双向keyset游标，
每页1..100项，复用schema1的修订实体索引。每个ID只返回一次，包含删除和未解决历史；
SAFE给出精确原始wire及元数据，缺父、并发、隐式复活只给出状态和图计数。
宿主复制回调记录后再编辑或导航；回调内重入及跨worker调用拒绝。

整页使用一个读事务，即使其他连接在回调期间提交恢复，当前页仍保持原快照。
新增235实体、双向跨页、独立书籍隔离、状态、停止回调、输入拒绝、所有权、
只读索引范围与真实第二连接并发提交共10项检查。

受测源码 `4e59a0b87a7f36c011f9fb77522cad0cf1e1e970`，run `40058607905`，
attempt1，五作业全部成功。两平台各通过新增10项及全部原28项协议/事务检查、
121项旧SDK探针和18项v2真实捕获。严格作业 `120767921696` 实算四份上游ZIP，
核对本页新增报告与原有全部报告，得到 `accepted=true, problems=[]`。
此前 `818e3629` 的验收身份及首轮失败保留在同一记录；本次结果只归属 `4e59a0b8`。

## 原件导出与真实HTTPS接续

新增独立安装后消费者，复用侧载导出、原生WebDAV/sync和公开SDK。
A先从SDK导出四格式原书，经条件PUT和回读核验发布；B初始只有无关占位书，
从网络缓存实际导入原书，再在自身SDK实例解析A捕获的18份v2阅读修订。
原来的直接修订往返、旧SDK121及所有协议/分页/导出检查另行保留执行。

云端HTTPS夹具以独立Python服务提供DAV响应，消费者使用生产原生TLS实现。
核对原件字节、22份不可变修订、请求记录、If-None-Match/Depth、outbox仅在回读验证
之后清空、第二SDK真实导入、17个FOUND/1个预期AMBIGUOUS/零误定位，以及远端
不改当前进度和不创建SDK笔记副本。账号后台会话原20项也在同次原生作业保留。
受测源码 `f7e911c85e5fb27191159a3f3e084e5a4067c167`，run `40060616599`，
attempt1，五作业全部成功。Windows/Linux各4份实际导出/下载/导入原件、22份修订
条件发布/回读/ack、18个真实捕获、17 FOUND/1预期AMBIGUOUS/零误定位。
Windows记录380次原生请求，Linux377次；每端实际pull41次，含幂等重读。
后台session20及所有原source/protocol/sync/projection/commands/metadata检查同次通过。

严格作业 `120774100108` 实算四份上游ZIP并核对原SDK、导出、分页、账号会话与
HTTPS报告及跨平台定位结果，`accepted=true, webdav_roundtrip_accepted=true,
problems=[]`。身份见[真实阅读HTTPS验收](../validation/reader-reading-webdav.json)。
范围是原生HTTPS夹具及两个SDK库；真实用户云盘、平台账号UI和六目标仍待验收。
