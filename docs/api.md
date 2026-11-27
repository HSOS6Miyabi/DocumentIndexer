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
| GET | `/api/jobs` | 最近的索引任务 |
| GET | `/api/browse?path=...` | 列出服务器目录中的子文件夹 |
| POST | `/api/search` | 经典、向量或混合检索 |
| GET | `/api/documents/{id}?offset=0&limit=50000` | 分页读取文档正文 |
| POST | `/api/providers/test` | 测试已保存模型的接口 |
| POST | `/api/embeddings/rebuild` | 重新生成默认 Embedding 模型的向量 |
| GET、POST | `/api/conversations` | 列出或建立对话 |
| GET、PATCH、DELETE | `/api/conversations/{id}` | 读取、重命名或删除对话 |
| POST | `/api/chat` | 检索资料并流式生成回答 |

模型密钥在配置读取响应中显示为空字符串，`has_api_key` 表示是否已保存。保存模型时，空密钥保留已有值；`clear_api_key: true` 清除密钥。敏感请求头返回 `__SAVED_SECRET__`，再次保存该标记时保留原值。

## 添加目录

```json
{
  "path": "/documents/research",
  "name": "研究资料",
  "watch": true
}
```

响应返回目录 ID。后台索引自动开始，可通过 `/api/jobs` 与 `/api/status` 查询进度。

## 搜索

```json
{
  "query": "中文文档检索方案",
  "mode": "hybrid",
  "top_k": 8,
  "root_ids": [],
  "extensions": ["md", "pdf"],
  "rerank": false,
  "embedding_model_id": null,
  "reranker_model_id": null
}
```

`mode` 可选 `keyword`、`vector`、`hybrid`。`top_k` 为 1 至 50。空的目录或扩展名数组表示不按该条件过滤。未指定模型 ID 时，使用已保存的默认模型。

响应包含 `results`、`mode`、`took_ms` 和 `warnings`。每个结果包含 `document_id`、`chunk_id`、目录 ID、路径、文件名、正文片段、分段位置，以及全文、向量、重排和最终排序分数。

## 正文分页

`offset` 与 `limit` 按 Unicode 字符计算。默认每页 50,000 个字符，上限 100,000。响应包含文档信息、当前页 `content`、`offset`、`total_characters` 和 `next_offset`。`next_offset: null` 表示已到文档末尾。

## 流式对话

```json
{
  "conversation_id": null,
  "message": "总结资料中的索引方案，并引用来源。",
  "model_id": "my-llm",
  "mode": "hybrid",
  "root_ids": [],
  "rerank": false,
  "parameters": {
    "reasoning_effort": "high"
  }
}
```

`conversation_id` 为空时创建对话。对同一对话的生成请求串行处理；已有生成任务时返回 HTTP 409。

| SSE 事件 | 数据 |
| --- | --- |
| `start` | `{"conversation_id":"..."}` |
| `sources` | 与搜索响应相同，包含本次引用来源 |
| `delta` | `{"content":"新增正文"}` |
| `reasoning` | `{"content":"服务商返回的思考内容"}` |
| `done` | `{"message":{...}}`，包含保存后的回答与来源 |
| `error` | `{"error":"错误说明"}` |

客户端断开 SSE 请求后，服务会取消生成，并保存已经接收到的回答。该消息的 `interrupted` 字段为 `true`。

## MCP

`/mcp` 使用官方 MCP SDK 处理 JSON-RPC。支持的工具及客户端配置参见项目 README。
