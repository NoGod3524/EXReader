# EXReader 2.0 便携同步核心 (`portable-sync2`) 接入说明

本文档说明 `apps/reader/portable-sync2/` 提供的 C++20 跨平台同步与兼容库接口、数据迁移范围、安全约束及 Android / Apple 客户端集成注意点。

## 1. 协议兼容性（对齐 Windows Desktop 2.0）

- 协议版本：`schema = 2`（`exreader2::sync::kSyncSchemaVersion`）
- 远端目录布局：`exreader-sync-v2/devices/<deviceId>/snapshot.json`
- 本机状态文件（与 Windows 一致，**绝不写入密码/令牌**）：
  - `sync.json`：非敏感配置（`enabled`、`backend`、`folderPath`、`webdavUrl`、`username`、`accountId`、`deviceId`、`hasStoredCredential`、`seq`、`lastSyncAt`、`lastSummary`）
  - `sync_state.json`：冲突记录（`conflicts`）
  - `sync_snapshot.json`：上次合并后的完整基线快照（保留 Windows 独有字段，防止移动端回写丢失）
- 编码：严格 UTF-8 JSON（支持有限浮点数与 `uint64_t`），单快照上限 8 MiB，最大设备数 64，最大书籍数 2000，每本书最多 4096 条批注与 4096 个书签。
- 书籍标识：`sha256:<64位小写十六进制>`，由宿主平台按文件内容计算后传入（`formatBookId()`），与文件名和本地路径无关。
- **不上传**：书籍原文件字节、本地文件路径、文件名、凭据/密码/令牌、受限复制文档的 `quote` / `prefix` / `suffix`。

## 2. CMake 目标与主要 API

### 2.1 `exreader2_portable_sync`（无第三方依赖，仅 C++20 STL）

头文件：[`include/exreader2/portable_sync.h`](include/exreader2/portable_sync.h)

- **校验与标识**：`formatBookId` / `extractSha256Hex` / `isValidBookId` / `isValidDeviceId` / `isValidSyncNoteId` / `isValidUuidLower` / `isReservedWindowsName` / `isValidUtf8Strict` / `randomHexId` / `randomUuidLower` / `clampUtf16Units`
- **URL 与 WebDAV XML 安全辅助**：
  - `validateWebDavUrl(rawUrl, allowLoopbackHttp, normalizedOut, errorOut)`：强制非回环使用 `https://`，拒绝内嵌账号密码、`?`、`#`、`..`、双编码、空目录段
  - `redactUrlForDisplay(rawUrl)`：脱敏 URL 中的凭据
  - `parseDavMultiStatusDeviceIds(xml, normalizedRootUrl, allowLoopbackHttp, deviceIds, skippedOut, errorOut)`：严格解析 `PROPFIND` `multistatus`，禁止 DTD/XXE/未知实体，拒绝跨域 `href`、路径穿越、编码分隔符与 Windows 保留名
- **序列化 / 解析 / 合并**：
  - `serializeSyncSnapshot(snap, includeHistory)`
  - `parseSyncSnapshot(json, out, errorOut)`
  - `mergeSyncSnapshot(target, incoming, baseline, conflicts, includeHistory, nowMs)`（确定性、可交换、幂等、冲突保留败者文本、墓碑防复活、`quoteRedacted` 单向粘性脱敏）
- **文件夹传输**：`syncFolderTest` / `syncFolderListDevices` / `syncFolderReadSnapshot` / `syncFolderWriteSnapshot`（拒绝符号链接/重解析点、原子写入、有界读取）
- **WebDAV 回调接口**：实现 `DavTransport`（`listDevices`、`readSnapshot`、`writeSnapshot`）供 Android (`OkHttp`/`HttpsURLConnection`) 与 Apple (`URLSession`) 注入网络层
- **持久化存储与执行**：`PortableSyncStore`（`load` / `saveConfig` / `saveState` / `ensureIdentity` / `disconnectAndForget` / `runFolderSync` / `runDavSync`）

### 2.2 `exreader2_portable_sync_clients2`（桥接 `clients2::DataStore`）

头文件：[`include/exreader2/clients2_sync_adapter.h`](include/exreader2/clients2_sync_adapter.h)

- `captureDataStoreDraft(store, nowMs, redactedAnnotationIds, editedMetaBookKeys)`：在 UI 线程轻量捕获同步前状态（无哈希与磁盘 I/O）；未收藏且未在 `editedMetaBookKeys` 标记的新导入书籍不会在首次同步时覆盖远端已编辑的标题/作者
- `buildSnapshotFromDataStoreDraft(draft, baseline, deviceId)`：生成出站 Windows v2 快照，保留 `baseline` 中的全部 Windows 独有字段，且**不会**为本机不存在的远端书籍生成误删墓碑
- `applySnapshotToDataStore(store, merged, preSyncDraft, includeHistory, nowMs)`：写回合并结果，自动保护同步期间的并发本地修改，且**不会**为远端独有书籍创建幽灵条目

## 3. 可同步内容与互通矩阵

| 数据项 | Windows ↔ `portable-sync2` 协议层 | 与 `clients2::DataStore` 双向互通 | 说明 |
| --- | --- | --- | --- |
| 书籍内容 ID（SHA-256） | ✅ 完全一致 | ✅ 映射 `<format>:<sha>` ↔ `sha256:<sha>` | 需宿主按文件内容计算 SHA-256 |
| 固定页阅读进度（`page` / `pages`） | ✅ | ✅ | 受 `saveHistory` / `includeHistory` 控制，使用真实 `readingUpdatedAt` |
| 固定页视图参数（`rotation`/`fraction`/`ratio`/`pan`/`zoom`） | ✅ | ✅ | `client-state.json` 以整数微单位（`fractionMicros`/`ratioMicros`/`panMicros`）无损持久化，`DataStore` 提供 `updateFixedViewState` |
| 流式阅读进度（`isFlow`/`flowPart`/`flowOffset`） | ✅ | ✅ | 精确章节索引 + UTF-8 字节偏移；Android 通过 `BoundedEpub.seekFlowOffset` 恢复位置；无有效 `readingUpdatedAt` 的旧书籍保留回退逻辑 |
| 流式书签（`flowMarks` + 删除墓碑） | ✅ | ✅ 映射为 `AnnotationKind::Bookmark`（`isFlow=true, part>=0`） | 按 `<part>:<offset>` 匹配，保留书签标签与删除墓碑，受 `saveHistory` 控制 |
| 固定页书签（`fixedMarks` + 墓碑） | ✅ | ✅ 映射为 `AnnotationKind::Bookmark`（`isFlow=false`） | 支持增删同步，受 `saveHistory` 控制 |
| 标题、作者、收藏（`favorite`） | ✅ | ✅ | 与 `saveHistory` 无关，使用真实 `metaUpdatedAt` |
| 系列、卷号、标签、`metaEdited` | ✅ | ✅ | `DataStore` 提供 `updateBookDetails`，并支持书架搜索匹配系列与标签；未编辑的新导入书籍不会覆盖远端已编辑元数据 |
| 高亮 / 笔记 / 页面笔记（ID、颜色、正文、引用） | ✅ | ✅ | 颜色 `0..4` 一一对应；`Note` 导出为 `highlight` 保留正文 |
| 跨章节多段 `spans` / `rects` / `prefix` / `suffix` / `chapter` / `pageLabel` / `endPage` | ✅ | ✅ | 完整写入 `DataStore` 并在 `client-state.json` 以整数微单位持久化；Android 跳转优先按 SDK `nativeResolve` 匹配引用及上下文（区分章节内重复引用） |
| `quoteRedacted`（受限复制摘录脱敏） | ✅ | ✅ | 已持久化到 `DataStore::Annotation::quoteRedacted`，单向粘性脱敏并清空 `quote`/`prefix`/`suffix`；兼容迁移旧版 `sync-local-meta.txt` |
| 冲突记录（`conflicts`）与删除墓碑 | ✅ | ✅ 持久化在 `sync_state.json` / `sync_snapshot.json` | 保留败者文本与墓碑防复活 |
| `saveHistory == false` 退出历史同步 | ✅ | ✅ | 不上传/不合并固定与流式 `reading`、固定书签与流式书签 |
| 旧版 `client-state.json`（缺失新字段） | ✅ | ✅ | 自动按安全默认值加载迁移，不丢失既有书籍与批注 |

> 注：对于 Android 尚未开放编辑 UI 的固定页旋转/缩放锚点（`rotation`/`fraction`/`pan`）或跨段几何 `spans`/`rects`，`DataStore` 会完整接收、持久化并在回写快照时原样保留，供 Windows 与后续 Apple 端无损互通。

## 4. Android (JNI) / Apple (ObjC++) 接入要点与常见问题

1. **JSON 解析器不可混用**：`apps/reader/clients2/src/json.cpp` 仅支持整数，**会拒绝**快照中的浮点数（`fraction`、`ratio`、`pan`、`rects`）。必须使用 `portable-sync2` 自身的解析器，不要复用 `clients2::json::parse`。
2. **bookKey 格式不同**：`clients2` 使用 `<format>:<64hex>`，Windows 使用 `sha256:<64hex>`。务必通过适配器或 `formatBookId()` 转换。
3. **凭据存储与 TLS 安全**：`DavTransport` 宿主实现必须校验证书、**拒绝**所有 30x HTTP 重定向、仅向校验后的 `rootUrl` 发送 `Authorization` 头，密码/令牌仅存 Android Keystore 或 Apple Keychain，绝不写入 `sync.json` 或日志。
4. **线程与并发安全**：在 UI 线程调用 `captureDataStoreDraft()`，在后台线程执行文件 SHA-256 计算与 `runFolderSync` / `runDavSync`，回到 UI 线程后调用 `applySnapshotToDataStore()` 并保存。
5. **字符串长度单位**：Windows 按 UTF-16 代码单元截断，本库使用 `clampUtf16Units()` 对齐，避免拆分 emoji 代理对或导致 Windows 侧解析失败。
6. **避免误删远端书籍批注**：`buildSnapshotFromDataStoreDraft()` 仅对本机 `draft.books` 中存在的书籍生成墓碑。宿主必须保留完整的 `sync_snapshot.json` 基线。
7. **Windows 保留目录名**：`CON`、`PRN`、`AUX`、`NUL`、`COM1..9`、`LPT1..9` 在目录列表与校验中一律拒绝，确保跨平台互通安全。
8. **仅本机回环允许 HTTP**：生产环境必须调用 `validateWebDavUrl(url, false, ...)` / `runDavSync(..., allowLoopbackHttp = false)`。

## 5. 本地构建与测试

```sh
cmake -S apps/reader/portable-sync2 -B <build-dir> -DCMAKE_BUILD_TYPE=Release
cmake --build <build-dir>
ctest --test-dir <build-dir> --output-on-failure
```

- 在 Windows 且存在 `../desktop2/src/{sync.cpp,notes.cpp}` 与 SDK 头文件 `../../../include/exr/pdf.h` 时，CMake 会自动注册并运行 `exreader2-win-interop-tests`（与 Windows 生产同步代码执行双向互通校验）。
- 可通过 `-DCMAKE_BUILD_TYPE=Release` 或直接向 `exreader2-portable-sync-tests` 传入 `--win-fixture <snapshot.json>` 额外校验外部快照文件。
