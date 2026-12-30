# 真实模型 MRAG 验证

## 执行方式

`scripts/verify_real_mrag.py` 启动独立的 DocumentIndexer 进程和本地推理服务，使用预训练视觉模型生成图片描述，再用多语言嵌入模型建立向量索引。模型服务仅监听 `127.0.0.1`，测试资料和应用数据使用临时目录。

| 用途 | 模型 | 固定版本 |
| --- | --- | --- |
| 图片描述 | `Salesforce/blip-image-captioning-base` | `82a37760796d32b1411fe092ab5d4e227313294b` |
| 文本嵌入 | `sentence-transformers/paraphrase-multilingual-MiniLM-L12-v2` | `e8f8c211226b894fcb81acc59f3b34ba3efd5f42` |

图片描述使用 CPU 推理和确定性解码。文本嵌入使用注意力掩码均值池化及 L2 归一化。首次执行时从 Hugging Face 下载上述版本的模型；后续执行可以使用本机缓存。

本地服务分别处理 OpenAI Chat Completions、OpenAI Responses、Anthropic Messages、Ollama 和自定义 JSON 模板的图像请求格式，并将模型推理结果写入对应的响应结构。

## 测试资料与检查项目

测试使用 scikit-image 的 `chelsea`、`coffee` 和 `rocket` 三张图片。每张图片分别保存为 PNG、JPEG、WebP、GIF，并嵌入 DOCX、PPTX、XLSX、PDF、ODT 和 EPUB，共生成 30 份文件。文件采用 `sample-01` 等编号名称，文档正文采用统一的 `Visual sample`。PDF 第一页为空白页，图片位于第二页。

固定中文查询为“一只猫”“一杯咖啡”“一枚正在发射的火箭”。每种格式分别执行向量检索和混合检索，共检查 60 次排序结果。每次检索都要求第一条结果对应预期图片，并包含图像来源位置。

其他检查包括：

- 27 个独立图片及内嵌图片下载结果与源文件字节一致，PDF 检索结果记录第二页。自 v0.1.14 起，还检查每份 PDF 的视觉索引只包含有图的第二页。
- 390 和 1440 像素宽度下的浅色、深色界面，完成中文搜索、原始图片预览及 Word 内嵌图片预览，保存 12 张截图。v0.1.15 起增加 EPUB 长资源路径及内嵌图片预览，另保存 8 张截图。
- 再次扫描未修改的文件时复用视觉索引；重启后仍可检索，且无需重新请求视觉模型。
- 关闭视觉索引后，检查十种格式均无残留的图片语义结果，并确认 Word 原有正文仍可检索。

## 本地运行

需要 Linux、Python 3.12、Node.js 24，以及已构建的 DocumentIndexer 可执行文件。在仓库根目录执行：

```bash
python3.12 -m venv .venv-real-mrag
. .venv-real-mrag/bin/activate
python -m pip install torch==2.10.0 --index-url https://download.pytorch.org/whl/cpu
python -m pip install -r scripts/requirements-real-mrag.txt
sudo apt-get install -y poppler-utils
npm --prefix frontend ci
(cd frontend && npx playwright install --with-deps chromium)
python -m unittest discover -s scripts -p test_real_mrag.py
python scripts/verify_real_mrag.py \
  --binary /absolute/path/to/document-indexer \
  --output real-mrag-results \
  --ui-script frontend/scripts/check-real-mrag.mjs
```

每次运行使用新的输出目录。省略 `--ui-script` 时，只执行模型、索引及 HTTP 接口检查。Python 和模型依赖仅用于测试，正式程序的运行环境保持不变。

## GitHub Actions

`Real-model MRAG verification` 工作流默认下载并运行当前提交通过 `Build and test` 生成的 Linux 构建产物。主分支完成构建后自动执行；从 Actions 页面手动运行时，默认使用所选提交最近一次成功的构建。指定 `release_tag` 时，下载对应正式发行包并校验 SHA-256。

运行结束后，`real-mrag-results` 构建产物包含：

| 文件 | 内容 |
| --- | --- |
| `report.json` | 可执行文件版本和 SHA-256、模型版本、样本摘要、模型描述、检索结果及检查结果 |
| `browser.json` | 四种屏幕宽度与主题组合的浏览器检查结果 |
| `screenshots/` | 检索页面、独立图片及内嵌图片预览 |
| `samples/` | 本次生成的 30 份测试文件 |
| `application.log` | 测试程序运行日志 |

## Ollama 图表检索

图表检索可以使用独立的视觉模型配置，使描述包含指标、坐标轴、数据及实际变化趋势。测试使用两张包含相同年份、不同趋势的折线图，分别执行中文向量检索和混合检索。

### 配置本地模型

安装并启动 Ollama。以下命令会下载视觉模型及嵌入模型，并使用仓库中的 Modelfile 创建专用于图像语义检索的视觉模型：

```bash
ollama pull qwen2.5vl:3b
ollama pull qwen3-embedding:0.6b
ollama create docindexer-vision -f scripts/ollama-vision.Modelfile
```

在模型设置中添加以下两个模型：

| 配置 | 视觉模型 | 嵌入模型 |
| --- | --- | --- |
| 类型 | LLM | Embedding |
| 协议 | Ollama | OpenAI Embeddings |
| 模型标识 | `docindexer-vision` | `qwen3-embedding:0.6b` |
| 接口地址 | `http://127.0.0.1:11434/api/chat` | `http://127.0.0.1:11434/v1/embeddings` |
| 超时 | 240 秒 | 240 秒 |

视觉模型的参数可填写：

```json
{"options":{"temperature":0,"num_predict":240,"num_ctx":4096,"seed":931}}
```

将两个模型分别设为多模态语义索引模型及默认 Embedding 模型，保存并重新扫描资料库。远程部署时，接口地址应从 DocumentIndexer 服务所在的主机或容器访问。

### 执行测试

在 Linux 环境中安装 Python、Pillow 和 DejaVu Sans 字体，确保上述模型服务监听本机 11434 端口。在仓库根目录执行：

```bash
python -m pip install Pillow==11.3.0
python scripts/verify_ollama_charts.py --binary /absolute/path/to/document-indexer --output chart-results
```

测试生成 2 张独立图片，记录 Ollama 版本、模型摘要、实际图像描述、检索排序及程序 SHA-256，要求 4 次查询的首条结果均正确。使用 `--vision-model qwen2.5vl:3b --min-top1 0` 可以独立测试基础模型并记录实际结果。

v0.1.14 的实测使用 Ollama 0.40.19、Qwen2.5-VL 3B 和 Qwen3-Embedding 0.6B，基础模型的首条结果正确数为 2/4，应用 Modelfile 后为 4/4。本次测试样本为两张折线图，适用于验证趋势区分。完整记录：[基础模型](https://github.com/HSOS6Miyabi/DocumentIndexer/actions/runs/46736176800) · [图表识别配置](https://github.com/HSOS6Miyabi/DocumentIndexer/actions/runs/46737151726)。

`Ollama chart retrieval` 工作流使用相同的可执行文件选择及校验规则，主分支构建成功后自动运行，也可手动执行；测试结果和原始图片保存为 `chart-results` 构建产物。

## 资料来源

模型说明见 [BLIP 模型卡](https://huggingface.co/Salesforce/blip-image-captioning-base) 和 [多语言 MiniLM 模型卡](https://huggingface.co/sentence-transformers/paraphrase-multilingual-MiniLM-L12-v2)。

图片来源与许可见 [scikit-image 数据说明](https://scikit-image.org/docs/0.25.x/api/skimage.data.html)。`chelsea` 由 Stefan van der Walt 以 CC0 提供，`coffee` 由 Rachel Michetti 以 CC0 提供，`rocket` 为 SpaceX 公开领域照片。

## 维护文档索引

真实模型验收与普通生成测试、浏览器/打包CI分开记账。维护者请参见[详细维护交接](maintainer-handoff.zh-CN.md)，保存同提交的真实模型环境、实际命令与报告；未运行不得声明通过。变更后同步维护本页和根AGENTS.md。
