# HTTP API

默认服务地址为 `http://127.0.0.1:9140`。启用访问令牌后，所有 `/api` 请求都需要 `Authorization: Bearer <token>`。请求和响应使用 JSON，流式对话使用 SSE。

## 接口

| 方法 | 路径 | 用途 |
| --- | --- | --- |
| GET | `/api/status` | 索引数量、任务与监听状态 |
| GET、PUT | `/api/config` | 读取或保存模型、RAG 与监听配置 |
| GET、POST | `/api/roots` | 列出或添加索引目录 |
| PATCH、DELETE | `/api/roots/{id}` | 修改监听状态或移除目录 |
| POST | `/api/roots/{id}/scan` | 安排内容核对 |
| GET | `/api/roots/{id}/entries?path=&offset=0&limit=200` | 浏览资料库中的文件夹和文件 |
| GET | `/api/jobs` | 最近的索引任务 |
| GET | `/api/browse?path=...&offset=0&limit=200` | 按名称排序并分页列出服务器目录中的子文件夹 |
| POST | `/api/search` | 经典、向量或混合检索 |
| GET | `/api/documents/{id}?offset=0&limit=50000` | 分页读取文档正文 |
| POST | `/api/providers/test` | 测试已保存模型的接口 |
| POST | `/api/embeddings/rebuild` | 重新生成默认 Embedding 模型的向量 |
| GET、POST | `/api/conversations` | 列出或建立对话 |
| GET、PATCH、DELETE | `/api/conversations/{id}` | 读取、重命名或删除对话 |
| POST | `/api/chat` | 检索资料并流式生成回答 |

服务器目录浏览接口的 `offset` 默认为 0，`limit` 默认为 2000，取值范围为 1 至 2000。响应包含 `path`、`parent`、`directories`、`total`、`offset` 和 `next_offset`。当 `next_offset` 不为 `null` 时，可以使用它读取下一页。

模型密钥在配置读取响应中显示为空字符串，`has_api_key` 表示是否已保存。保存模型时，空密钥保留已有值；`clear_api_key: true` 清除密钥。敏感请求头返回 `__SAVED_SECRET__`，再次保存该标记时保留原值。

配置读取响应包含 `revision`。保存配置时应提交读取时取得的版本标识；如果其他客户端已经修改配置，服务端返回 HTTP 409，客户端应重新读取配置后处理冲突。网页端可合并互不冲突的检索与索引设置；同一字段发生冲突或存在模型编辑时保留当前修改，等待用户处理。

## 添加目录

```json
{
  "path": "/documents/research",
  "name": "研究资料",
  "watch": true
}
```

响应返回目录 ID。后台索引自动开始，可通过 `/api/jobs` 与 `/api/status` 查询进度。

## 浏览资料库

`GET /api/roots/{id}/entries` 中的 `path` 是资料库内的相对路径，使用 `/` 分隔，空字符串表示根目录。接口返回 `root_id`、规范化后的 `path`、`parent`、`entries`、`total`、`offset`、`next_offset` 和 `snapshot_id`。根目录的 `parent` 为 `null`，最后一页的 `next_offset` 为 `null`。每页默认 200 项，最大 1,000 项。首次读取时，服务端为需要继续分页的目录生成有容量限制的快照；后续请求应同时传入 `next_offset` 和 `snapshot_id`，以保持同一次浏览中的目录顺序一致。快照空闲五分钟后失效，也可能因缓存容量限制而被清除。移除资料库时，其目录快照一并失效；重新添加同一路径后需要重新读取目录。快照失效时返回 HTTP 409，客户端应重新从第一页读取。对于超出快照容量的目录，`snapshot_id` 为 `null`，仍可按偏移量分页。

每个条目包含 `name`、相对 `path`、`absolute_path`、`kind`、`document_id`、`extension`、`size` 和 `modified_at`。`kind` 为 `directory` 或 `file`，文件夹排列在文件前面，然后按名称排序。文件夹的 `size` 为 `null`；尚未索引的文件的 `document_id` 为 `null`。使用有效的文档 ID 调用正文接口即可阅读内容。

浏览范围限定在指定资料库内，不跟随符号链接。绝对路径、上级目录组件和反斜线分隔符会返回参数错误。

## 搜索

```json
{
  "query": "中文文档检索方案",
  "mode": "hybrid",
  "top_k": 8,
  "root_ids": [],
  "directory": {
    "root_id": "library-id",
    "path": "研究/检索方案",
    "recursive": false
  },
  "extensions": ["md", "pdf"],
  "rerank": false,
  "embedding_model_id": null,
  "reranker_model_id": null
}
```

`mode` 可选 `keyword`、`vector`、`hybrid`。`top_k` 为 1 至 50。空的目录或扩展名数组表示不按该条件过滤。未指定模型 ID 时，使用已保存的默认模型。

`directory` 可省略或设为 `null`。指定时，`root_id` 表示资料库，`path` 表示相对目录；`recursive` 默认 `false`，只检索直接位于该目录中的文件。设为 `true` 后包含各级子目录。`directory`、`root_ids` 与 `extensions` 取交集；三种检索模式均在选择前若干结果之前应用目录条件。当前目录中的文件尚未索引时，搜索结果为空。

响应包含 `results`、`mode`、`took_ms` 和 `warnings`。每个结果包含 `document_id`、`chunk_id`、目录 ID、路径、文件名、正文片段、分段位置，以及全文、向量、重排和最终排序分数。

## 正文分页

`offset` 与 `limit` 按 Unicode 字符计算。默认每页 50,000 个字符，上限 100,000。响应包含文档信息、当前页 `content`、`offset`、`total_characters`、`next_offset` 和 `revision`。`next_offset: null` 表示已到文档末尾。继续分页时可以传入首次读取返回的 `revision`；如果正文已更新，服务端返回 HTTP 409，客户端应从第一页重新读取。MCP 的 `read_document` 同样支持可选的 `revision` 参数。

## 对话历史

`GET /api/conversations` 支持 `q`、`offset` 和 `limit` 参数，默认返回最近 100 条对话，单页最多 500 条。`q` 可按标题和消息正文搜索历史对话。

`GET /api/conversations/{id}` 默认返回最近 50 条消息，`limit` 最大为 100。响应中的 `has_older_messages` 表示是否还有更早的消息；将当前最早消息的 ID 作为 `before` 参数，可继续读取更早的消息。消息按时间顺序返回。

## 流式对话

```json
{
  "conversation_id": null,
  "message": "总结资料中的索引方案，并引用来源。",
  "model_id": "my-llm",
  "mode": "hybrid",
  "root_ids": [],
  "directory": {
    "root_id": "library-id",
    "path": "研究/检索方案",
    "recursive": false
  },
  "rerank": false,
  "parameters": {
    "reasoning_effort": "high"
  }
}
```

`conversation_id` 为空时创建对话。对同一对话的生成请求串行处理；已有生成任务时返回 HTTP 409。

`directory` 的格式与搜索接口相同，用于限定本次对话检索的文档范围，并随对话保存。继续已有对话时，省略该字段会沿用已保存的范围，显式传入 `null` 会清除范围。对话列表和详情均返回 `directory`，客户端可在打开历史时恢复范围设置。`root_ids` 也随对话保存；继续已有对话时，省略该字段会沿用已保存的资料库范围，显式传入空数组则取消资料库筛选。

| SSE 事件 | 数据 |
| --- | --- |
| `start` | `{"conversation_id":"..."}` |
| `sources` | 与搜索响应相同，包含本次引用来源 |
| `delta` | `{"content":"新增正文"}` |
| `reasoning` | `{"content":"服务商返回的思考内容"}` |
| `done` | `{"message":{...}}`，包含保存后的回答与来源 |
| `error` | `{"error":"错误说明"}` |

客户端通过 `reasoning` 事件累计服务商提供的思考内容，通过 `delta` 累计正文，二者在 `done.message` 中分别保存为 `reasoning` 和 `content`。只有收到正式回答才能成功结束生成。对话参数中的 `reasoning_effort` 可跨协议使用，后端会转换为相应服务商的请求字段。

客户端断开 SSE 请求或服务正常关闭时，会取消生成并保存已经接收到的回答。达到服务商输出长度限制时，保留最后收到的文字并发送说明。未完整生成的消息的 `interrupted` 字段为 `true`。

### 模型测试

`POST /api/providers/test` 接受 `id`、可选的 `vision` 和 `parameters`。例如 `{"id":"my-llm","parameters":{"reasoning_effort":"high"}}`。对话模型测试在 `details.details` 中返回独立的 `content` 和 `reasoning`；视觉测试（`vision: true`）在响应中分别返回 `description` 与 `reasoning`。模型测试完整接收回答后才报告连接成功。

## 向量生成状态

`GET /api/status` 的 `embedded_chunks` 仅统计当前默认 Embedding 模型的向量；`embedding_pending` 表示尚待处理的分段数量，`embedding_running` 表示正在处理嵌入请求，`embedding_rebuilding` 表示正在清除需要重新生成的向量。模型请求失败时，`last_error` 包含错误说明。MCP 的 `get_index_status` 返回相同字段。

`POST /api/embeddings/rebuild` 接受 `{}` 或 `{"model_id":"当前默认模型 ID"}`。服务取消当前嵌入请求，清除该模型的已保存向量，然后返回 `{"accepted":true}`。后台随后重新生成向量。切换所选 Embedding 模型或更改其接口配置也会立即取消旧请求。

## MCP

`/mcp` 使用官方 MCP SDK 处理 JSON-RPC。支持的工具及客户端配置参见项目 README。

## OCR

`GET /api/ocr/capabilities` 返回 `image_ocr`、`pdf_ocr`、`languages` 和 `error`。在应用配置的 `indexing.ocr` 中设置：

```json
{"enabled":true,"languages":"chi_sim+eng","max_pages":30,"pdf_all_pages":false}
```

启用前检查 Tesseract 及所选语言是否可用；扫描 PDF 需要 Poppler。修改 OCR 参数会安排资料库重新扫描。

## 文件管理

文件操作使用资料库 ID 和相对路径，适用于已注册的资料库。原始文件内容由服务器所在文件系统读写。

| 方法 | 地址 | 用途 |
|---|---|---|
| POST | /api/roots/{id}/operations | 创建、重命名、批量复制、移动、删除 |
| GET | /api/roots/{id}/file?path=... | 下载原始文件；目录下载为 ZIP，空 path 下载资料库根目录 |
| PUT | /api/roots/{id}/file?path=... | 上传原始字节；replace=true 时显式替换普通文件 |
| POST | /api/roots/{id}/download-ticket | 创建短期单次下载凭据，JSON 参数 paths；[""] 下载当前资料库 |
| POST | /api/roots/{id}/archive | 将多个文件或目录打包为 ZIP，JSON 参数 paths |
| GET | /api/roots/{id}/text?path=... | 读取 UTF-8 原始文本及内容版本 |
| PUT | /api/roots/{id}/text | 保存 UTF-8 文本，JSON 参数 path、revision、content |

下载 ZIP 时保留目录名称、层次和空目录。下载根目录仍检查资料库授权，拒绝包含应用数据、程序临时文件、符号链接或特殊文件的目录。根目录只开放读取；移动、删除、重命名和替换根目录仍被拒绝。下载凭据失效或资料库移除后，客户端需要重新发起下载请求。

operations 请求示例：

```json
{"action":"create","directory":"项目","name":"新建.md","folder":false}
```
```json
{"action":"rename","path":"项目/新建.md","name":"方案.md"}
```
```json
{"action":"transfer","paths":["项目/方案.md"],"destination_root":"目标资料库 ID","directory":"归档","move_files":false}
```
```json
{"action":"delete","paths":["项目/方案.md"]}
```

复制或移动支持多个路径。单个文件或目录可附带 name 指定目标名称。普通上传、创建、复制和移动遇到同名目标时报告冲突；显式替换文件使用 PUT 的 replace 参数，并检查上传开始至提交期间目标文件的标识及内容。创建目录时可设置 exist_ok: true，以便继续使用资料库中已经存在的普通目录；不影响同名文件的冲突检查。文本保存必须提供读取时得到的 revision，防止使用过期内容覆盖文件。

修改接口返回 items 数组（每项含 path 和 error，成功时 error 为 null）及 index_errors 数组。文件操作后更新所有包含受影响文件的资料库索引；关闭监听时也会更新。批量操作逐项报告结果。删除为永久删除。服务器文件系统的权限仍然有效，符号链接可以作为条目管理，不能通过符号链接访问目标；特殊文件和应用数据目录不参与文件管理。内置文本编辑器处理不超过 2 MiB 的 UTF-8、带 BOM 的 UTF-16 和 GB18030 普通文本；其他文件可以下载、上传和替换原始内容。

### 回收站、链接及权限

GET /api/roots/{id}/trash 返回回收站条目（id、original_path、original_name、kind、deleted_at）。GET /api/roots/{id}/properties?path=... 返回元数据和系统支持的访问控制列表。操作接口支持以下 JSON：

```json
{"action":"recycle","paths":["项目/方案.md"]}
{"action":"restore","ids":["回收站条目 UUID"],"directory":null}
{"action":"purge","ids":["回收站条目 UUID"]}
{"action":"link","directory":"项目","name":"链接.md","target":"项目/方案.md","hard":false}
{"action":"permissions","path":"项目/方案.md","readonly":true}
{"action":"permissions","path":"项目/方案.md","mode":384}
{"action":"permissions","path":"项目/方案.md","acl":"系统原生 ACL 文本"}
```

恢复时省略 directory 或传入 null 表示原目录，传入空字符串表示资料库根目录。权限操作每次仅修改一种属性。mode 为 Unix 权限位的十进制整数（384 对应八进制 0600）。Windows ACL 使用 D: 开头的 DACL SDDL，Linux 使用 POSIX ACL，macOS 使用原生 ACE 列表。编辑时返回原始文本编码及内容版本；保存使用原编码。

### 批量重命名与 ZIP 文件

```json
{"action":"batch_rename","entries":[{"path":"项目/旧方案.md","name":"新方案.md"}]}
{"action":"compress","paths":["项目/方案.md"],"directory":"项目","name":"资料.zip"}
{"action":"extract_archive","path":"项目/资料.zip","directory":"项目","name":"解压后的资料"}
```

ZIP 解压需要新建目标文件夹，拒绝绝对路径、父目录路径、符号链接和特殊文件；最多处理 100000 个条目和 8 GiB 解压数据。文件名冲突时保留已有文件。

## Office 预览

- GET /api/roots/{id}/office?path=项目/报告.doc：直接读取指定资料库中的 Office 原文件，不依赖索引。
- GET /api/documents/{id}/office：通过索引文档 ID 找到原文件并生成预览。

两者均遵循访问令牌、资料库路径边界及符号链接限制。响应包含 kind（word、workbook 或 slides）、format、revision（原文件内容哈希）、title、author、warnings、sections、sheets、sheet、formatted_available 和 formatted_section。

工作簿接口接受 sheet（从 0 开始的工作表序号）、row、column（从 0 开始的行列位置）。每次返回最多 80 行、24 列，包含实际位置、使用范围及单元格值、类型、公式。formatted=true 时尝试返回带格式的工作表结构。可传 revision 检查文件是否在切换工作表期间发生变化；变化时需重新读取。

## PDF 和版式预览

- GET /api/preview/capabilities：返回 pdf、office_layout 和 max_file_size_mb。
- POST /api/roots/{id}/layout?path=... 或 POST /api/documents/{id}/layout：准备 PDF 或转换 Office 文件，返回 id、length、revision。
- GET /api/layout/{id}：读取经过认证的 PDF 内容，支持单一 HTTP Range（bytes=start-end、bytes=start-、bytes=-suffix），越界返回 416。
- DELETE /api/layout/{id}：撤销当前窗口的预览标识。重复调用不影响其他窗口，已撤销的标识返回 410。

PDF 原始内容或版式转换结果保存在有限容量的内存缓存中。资料库移除后不可读取相关预览。缓存最多 8 项、384 MiB，每个缓存项最多 64 个独立预览标识。后台每 30 秒清理闲置超过 15 分钟的缓存及标识。转换任务并发数为 1，单个任务最多 90 秒。管理员通过 DOCUMENT_INDEXER_OFFICE_RENDERER 配置可选转换程序，客户端不能修改其路径。


### 异常写入恢复备份

`GET /api/recovery` 返回 `entries` 数组及 `unreadable` 数量。每项包含 `id`、`original_path`、`original_name`、`size`、`created_at`。`GET /api/recovery/{id}` 校验备份 BLAKE3 摘要后下载原始内容。两个接口均受现有服务认证限制；不会修改原文件或删除备份。

### 文件发布与下载

复制、上传新文件、压缩和解压的目标在内容写入完成后才发布，目标已存在时返回冲突。以 `.document-indexer-` 开头的路径由程序保留，不能作为资料库或通过普通文件管理接口访问。文件下载使用请求开始时的长度，文件变短导致读取不完整时返回流错误。

### 内嵌图片原始内容

`GET /api/documents/{id}/image?chunk={chunk_id}` 根据指定文档中的图片语义片段读取对应的内嵌图片。`chunk_id` 来自搜索结果的 `chunk_id` 字段。服务端根据片段查找完整资源路径，并检查片段是否属于当前文档；片段失效时返回错误，请重新检索。也可以使用 `asset` 查询参数直接指定图片资源路径。两个参数不得同时使用。独立图片不需要指定资源路径。

## 文件历史与 Synology 只读资料库

下表为 #26 的路由契约（具体合入提交、验收记录与平台边界见[维护交接](maintainer-handoff.zh-CN.md)）。

| 方法与路径 | 输入和结果 |
| --- | --- |
| GET `/api/roots/{id}/history` | 查询参数 `path`；返回该文件历史版本列表 |
| GET `/api/roots/{id}/history/content` | 查询参数 `path`、`version_id`；返回 `version` 与 UTF-8 `content`（最大 2 MiB） |
| POST `/api/roots/{id}/history/restore` | JSON `path`、`version_id`；返回文件操作报告，真实替换后触发索引更新 |
| DELETE `/api/roots/{id}/history` | JSON `path`、`version_id`；成功 204 |
| GET `/api/synology/local-connections` | 本机已配置连接的导入信息；这是敏感响应，需预先获得用户授权，禁止回显、记录或交付实际会话值 |
| POST `/api/synology/shares` | 通过已授权且受验证的连接取得共享列表 |
| GET / POST `/api/synology/sources` | 列出或添加只读资料库；新增包含已授权连接、`view_id`、`remote_path`、`local_path`、`name` |
| POST `/api/synology/sources/{id}/sync` | 同步报告包含 `source_id`、`downloaded`、`skipped`、`moved`、`removed`、`warnings`、`completed_at` |
| DELETE `/api/synology/sources/{id}` | 撤销资料库注册，保留本地缓存文件 |

历史恢复/删除和所有文件写操作拒绝只读资料库；文件操作报告新增 `history_errors`，它与 `index_errors` 及各 item 的错误独立，不能只检查 HTTP 200。历史捕获为尽力保存；捕获失败会报告 history_errors，但文件替换仍可能成功，因此不能仅凭替换成功推断旧版本已保留。只读资料库的增删应走 Synology 专用入口。缩略图响应不能以文件签名代替完整解码验证，格式/尺寸/解码不合格不得进入持久化缓存。完整的接口字段以同提交的 `backend/src/app.rs`、`file_manager.rs`、`synology.rs` 与 `frontend/src/types.ts` 为准；真实账户测试、原生快照和发布范围不能由路由定义推断。
