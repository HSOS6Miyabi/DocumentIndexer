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
- 390 和 1440 像素宽度下的浅色、深色界面，完成中文搜索、原始图片预览及 Word 内嵌图片预览，保存 12 张截图。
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

`Real-model MRAG verification` 工作流默认校验当前版本的 Linux 发行包的 SHA-256，解压并运行实际发行程序。主分支完成构建及发布后自动执行；从 Actions 页面手动运行时，可通过 `release_tag` 选择要检查的正式版本。

运行结束后，`real-mrag-results` 构建产物包含：

| 文件 | 内容 |
| --- | --- |
| `report.json` | 可执行文件版本和 SHA-256、模型版本、样本摘要、模型描述、检索结果及检查结果 |
| `browser.json` | 四种屏幕宽度与主题组合的浏览器检查结果 |
| `screenshots/` | 检索页面、独立图片及内嵌图片预览 |
| `samples/` | 本次生成的 30 份测试文件 |
| `application.log` | 测试程序运行日志 |

## 资料来源

模型说明见 [BLIP 模型卡](https://huggingface.co/Salesforce/blip-image-captioning-base) 和 [多语言 MiniLM 模型卡](https://huggingface.co/sentence-transformers/paraphrase-multilingual-MiniLM-L12-v2)。

图片来源与许可见 [scikit-image 数据说明](https://scikit-image.org/docs/0.25.x/api/skimage.data.html)。`chelsea` 由 Stefan van der Walt 以 CC0 提供，`coffee` 由 Rachel Michetti 以 CC0 提供，`rocket` 为 SpaceX 公开领域照片。
