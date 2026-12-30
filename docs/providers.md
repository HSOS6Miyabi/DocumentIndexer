# 模型接口配置

## 模型配置项

每个模型独立保存名称、类型、协议、完整操作地址、服务商模型标识、密钥、请求头、超时和参数。可以添加多个对话模型，然后在对话界面切换。

请求头以 JSON 对象填写，例如：

```json
{
  "X-Project-Id": "my-project"
}
```

密钥默认按接口协议加入认证头。Anthropic 使用 `x-api-key`，OpenAI 兼容接口使用 Bearer 认证。特殊认证方式可以配置自定义请求头。密钥中的 `env:MY_API_KEY` 表示从后端环境变量 `MY_API_KEY` 读取。

## 生成参数

各模型接受的参数由其服务商决定。模型编辑器中留空的可选参数不保存；当前对话参数留空时沿用已保存的模型设置。临时对话参数按模型分别保存，切换模型时使用该模型的参数。

后端分别将模型设置和本次对话参数转换为所选协议的字段，再进行合并。本次对话参数优先；原生字段中的其他配置继续保留。例如，Responses 中已有的 `max_output_tokens` 可以被本次对话的 `max_tokens` 覆盖，Ollama 中保存的 `think` 可以被本次对话的 `reasoning_effort` 覆盖。HTTP 调用方可以用 `null` 清除对应参数。

### 思考强度与思考内容

模型设置中可以选择默认思考强度；对话输入区、模型连接测试和视觉模型测试可以单独设置本次请求的强度。默认选项沿用模型设置。

| 界面选项 | OpenAI Chat Completions | OpenAI Responses |
| --- | --- | --- |
| 关闭 | `reasoning_effort: "none"` | `reasoning.effort: "none"` |
| 低 | `reasoning_effort: "low"` | `reasoning.effort: "low"` |
| 高 | `reasoning_effort: "high"` | `reasoning.effort: "high"` |
| 极高 | `reasoning_effort: "xhigh"` | `reasoning.effort: "xhigh"` |

部分模型只接受其中一部分取值。对于不支持思考参数的模型，可使用服务端默认值；其他服务商支持的 `minimal`、`medium`、`max` 等取值也可以按需选择。

DeepSeek 官方接口（`api.deepseek.com`）将界面的极高强度转换为 `max`，Chat Completions 的输出长度转换为 `max_tokens`。对于已配置 `thinking.type` 为 `enabled` 或 `disabled` 的 Chat Completions 兼容接口，本次请求的思考强度会同步更新思考开关。请求中显式传入的 `thinking` 优先。

在模型编辑器中切换 Chat Completions 与 Responses 时，思考强度和输出长度会转换为目标协议的字段。采用标准接口路径的地址会同步切换路径；其他地址可以手动修改。临时生成参数按模型及接口配置分别保留。

设置 Responses 的非关闭思考强度时，后端默认请求 `reasoning.summary: "auto"`。OpenAI 官方 GPT-5.5、GPT-5.6 与 GPT-6 系列已知推理模型采用默认思考强度时，也请求思考摘要。高级接口配置中可显式设置 `summary` 为 `concise`、`detailed` 或 `null`；`null` 不请求摘要。OpenAI 官方接口只提供公开的思考摘要。兼容服务返回的 `reasoning_content`、`reasoning`、`thinking`、`reasoning_details` 及正文流中的 `<think>`、`<thinking>` 标签均单独解析；加密的思考内容不展示。

使用 OpenAI 官方接口时，启用思考的请求会省略不兼容的 `temperature`、`top_p` 和 `top_logprobs`，以及相应的概率输出设置。模型设置和本次对话中仍保留原采样参数，选择支持关闭思考的模型并关闭思考后即可使用。GPT-6 Astra、GPT-6.1 Sol、GPT-6.2 Astra 和 GPT-6.2 Sol 的思考强度选项会标明不支持的取值。其他兼容接口保留服务商自己的参数处理规则。

对话历史分别保存正文与思考内容，复制回答、后续对话及图片语义索引仅使用正文。界面默认折叠思考区域。没有返回可见思考文本的模型仍可展示生成状态。

### OpenAI Chat Completions

```json
{
  "reasoning_effort": "high",
  "max_completion_tokens": 8192
}
```

普通采样模型可以另外设置 `temperature`、`top_p`、`frequency_penalty` 或 `presence_penalty`。

### OpenAI Responses

```json
{
  "reasoning": {
    "effort": "high",
    "summary": "auto"
  },
  "max_output_tokens": 8192
}
```

### Anthropic Messages

```json
{
  "max_tokens": 8192,
  "thinking": {
    "type": "adaptive"
  },
  "output_config": {
    "effort": "high"
  }
}
```

使用手动思考预算的模型，可以按服务商说明设置 `thinking.type` 与 `thinking.budget_tokens`。界面接受完整 JSON 对象。

### Ollama

```json
{
  "think": true,
  "options": {
    "temperature": 0.3,
    "num_predict": 4096
  }
}
```

## Embedding

OpenAI Embeddings 使用 `input` 数组，返回 `data` 数组中的 `embedding`。程序按 `index` 还原原始顺序，并检查数量、维度和向量数值。

Ollama `/api/embed` 返回 `embeddings` 数组。支持通过模型参数设置 `dimensions` 等接口参数。

后台每次处理一批待生成的分段，失败后延时重试。修改文件会使其旧分段向量失效，未变化的文件保留已有向量。更改所选 Embedding 模型或重新生成向量时，正在等待的旧请求会被取消；服务正常关闭时同样会取消请求。

## Reranker

Cohere 和 Jina 协议使用 `query`、`documents`、`model` 和 `top_n`，从响应的 `results` 读取 `index` 与 `relevance_score`。程序检查索引范围、重复项和分数。重排关闭时不会调用 Reranker。

## 自定义 JSON 接口

选择自定义 JSON 接口（`custom`）后，填写请求模板和响应 JSON Pointer。占位符必须占据整个 JSON 字符串值，替换后保留其原始类型。例如 `"{{input}}"` 会成为文本数组。

| 占位符 | 值 |
| --- | --- |
| `{{model}}` | 模型标识 |
| `{{input}}` | Embedding 输入文本数组 |
| `{{query}}` | 重排查询字符串 |
| `{{documents}}` | 重排候选文本数组 |
| `{{messages}}` | 对话消息数组，包含 `role` 和 `content` |

### 自定义 Embedding

请求模板：

```json
{
  "deployment": "{{model}}",
  "texts": "{{input}}"
}
```

响应示例：

```json
{
  "result": {
    "vectors": [[0.1, 0.2], [0.3, 0.4]]
  }
}
```

响应路径：`/result/vectors`。二维数组的顺序必须与请求文本顺序一致。

### 自定义 Reranker

请求模板：

```json
{
  "model": "{{model}}",
  "query": "{{query}}",
  "passages": "{{documents}}"
}
```

响应示例：

```json
{
  "ranked": [
    {"index": 1, "relevance_score": 0.95},
    {"index": 0, "relevance_score": 0.72}
  ]
}
```

响应路径：`/ranked`。

### 自定义 LLM

请求模板：

```json
{
  "deployment": "{{model}}",
  "conversation": "{{messages}}"
}
```

响应示例：

```json
{
  "result": {
    "answer": "根据文件内容，…… [1]"
  }
}
```

响应路径：`/result/answer`。自定义 LLM 使用普通 JSON 响应，返回值应为字符串。内置 OpenAI、Responses、Anthropic 和 Ollama 协议支持流式回答。

## 官方接口资料

- [OpenAI Reasoning](https://developers.openai.com/api/docs/guides/reasoning)
- [OpenAI API deployment checklist](https://developers.openai.com/api/docs/guides/deployment-checklist)
- [OpenAI Responses](https://developers.openai.com/api/reference/resources/responses/methods/create)
- [DeepSeek 思考模式](https://api-docs.deepseek.com/zh-cn/guides/thinking_mode/)
- [DeepSeek Chat Completions](https://api-docs.deepseek.com/zh-cn/api/create-chat-completion/)
- [Anthropic Thinking](https://platform.claude.com/docs/en/build-with-claude/thinking-steering-and-cost)
- [Ollama Embedding](https://docs.ollama.com/api/embed)
- [Ollama OpenAI Compatibility](https://docs.ollama.com/api/openai-compatibility)
- [Cohere Rerank](https://docs.cohere.com/v2/reference/rerank)

### 自定义视觉模型接口

在多模态语义索引中，可选择使用 `{{messages}}` 占位符的自定义 LLM。视觉分析请求中的 `messages` 为 OpenAI 风格的多模态消息数组，包含文字提示及 `image_url` 对象，其 URL 为 Base64 Data URI。通过响应 JSON Pointer 提取描述字符串。接口必须支持这种消息结构。

## 维护文档索引

模型接口、认证配置和历史响应兼容仍以本页及对应源码测试为准。跨模块运行、索引、发布和验证状态见[详细维护交接](maintainer-handoff.zh-CN.md)；修改模型契约时同步更新本页、API、验证文档和根AGENTS.md。
