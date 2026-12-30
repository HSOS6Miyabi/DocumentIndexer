# DocumentIndexer

[![Build and test](https://github.com/HSOS6Miyabi/DocumentIndexer/actions/workflows/ci.yml/badge.svg)](https://github.com/HSOS6Miyabi/DocumentIndexer/actions/workflows/ci.yml)

DocumentIndexer 用于管理和搜索自己的文档，并围绕检索到的内容与大模型对话。添加本机文件夹后，可以使用中文全文搜索、语义向量搜索或混合搜索；文件发生变化时，程序会自动更新索引。

后端使用 Rust，前端使用 React 和 TypeScript。编译后的前端资源包含在可执行文件中，运行时通过浏览器打开界面。

![对话与来源预览](docs/screenshots/conversation.png)

界面示例使用示例资料与本地测试模型。

## 功能

- **三种检索模式**：经典全文检索、向量检索、混合检索。可以独立搜索，也可以在对话中选择检索模式。
- **中文全文检索**：Tantivy 倒排索引与 Jieba 中文分词，支持文件名、路径和正文搜索，以及目录和文件类型过滤。
- **目录与文档查看**：浏览资料库中的文件夹和文件，使用面包屑返回上级目录，打开已索引文档并分页阅读正文。
- **本地 OCR**：识别扫描版 PDF 和 PNG、JPEG、TIFF、BMP、WebP 图片，支持简体中文及其他已安装语言。
- **Office 预览**：在浏览器中阅读 Word 文档、Excel 工作簿和 PowerPoint 幻灯片，支持 Office 97–2003 二进制格式。
- **文件管理**：新建、重命名、复制、移动、批量删除、文件及目录上传下载、原始文本编辑与文件内容替换。
- **当前目录检索**：从目录查看器进入搜索或对话，默认仅检索当前目录的文件，也可以选择包含子目录。经典、向量与混合检索使用相同的范围设置。
- **RAG 对话**：流式回答、来源编号、文件内容预览、模型切换、对话历史、停止生成和部分回答保存。
- **可选 Reranker**：对候选段落重新排序；关闭后直接使用检索结果。
- **自定义模型**：分别配置多个 LLM、Embedding 和 Reranker，设置完整接口地址、密钥、请求头、模型参数与超时。
- **主流生成参数**：思考强度、温度、Top P、输出长度，以及服务商扩展 JSON 参数。未设置的可选参数不发送。
- **自定义接口模板**：通过 JSON 请求模板与 JSON Pointer 响应路径接入其他接口。
- **目录自动更新**：监听新增、修改、重命名和删除，合并重复事件，定期核对目录，启动时检查程序离线期间的变化。
- **MCP**：Streamable HTTP 与 stdio 两种接入方式，向其他模型提供检索、读取文档、目录列表和索引状态工具。
- **中文界面**：浅色与深色主题、响应式布局、独立搜索页、资料库与模型设置页。

## 快速开始

### 使用构建产物

在 [Releases](https://github.com/HSOS6Miyabi/DocumentIndexer/releases/latest) 页面下载对应系统的压缩包：

| 系统 | 压缩包 |
| --- | --- |
| Windows x64 | `document-indexer-0.1.18-windows-x64.zip` |
| Linux x64 | `document-indexer-0.1.18-linux-x64.tar.gz` |
| macOS Apple Silicon | `document-indexer-0.1.18-macos-arm64.tar.gz` |

解压后即可运行其中的可执行文件。Linux 发布包在 Ubuntu 24.04 构建；容器镜像在 Debian Bookworm 构建。发布页面同时提供 `SHA256SUMS.txt`，可用于核对下载文件。

每次主线构建的压缩包也保存在 [Actions](https://github.com/HSOS6Miyabi/DocumentIndexer/actions) 页面。Actions 下载文件外层还有一个 ZIP，解开后即可得到对应平台的发布压缩包。

直接启动程序会打开浏览器。也可以在终端运行：

```bash
document-indexer serve --open
```

默认地址为 <http://127.0.0.1:9140>，默认数据目录为当前工作目录下的 `.documentindexer`。

首次使用：

1. 打开**资料库**，添加文件夹并等待索引完成。
2. 在**搜索文件**中选择**经典搜索**，即可搜索文档。
3. 打开**模型与设置**，添加 Embedding 模型，并将其设为默认模型。程序会在后台生成文档向量。
4. 添加 LLM，并将其设为默认对话模型，即可开始 RAG 对话。
5. 按需添加 Reranker，并在搜索或对话中开启重排。

文件夹路径指运行后端的计算机上的路径。远程部署时，应先将文档目录挂载到后端所在机器或容器中。

### 从源代码构建

需要 Rust stable、Node.js 24 和 C/C++ 编译工具。Windows 使用 Visual Studio 的 C++ 桌面开发工具，macOS 使用 Xcode Command Line Tools，Linux 使用 GCC 或 Clang。

```bash
git clone https://github.com/HSOS6Miyabi/DocumentIndexer.git
cd DocumentIndexer
cd frontend
npm ci
npm run build
cd ..
cargo build --release --locked
```

Linux/macOS：

```bash
./target/release/document-indexer serve --open
```

Windows PowerShell：

```powershell
.\target\release\document-indexer.exe serve --open
```

### 开发

启动后端：

```bash
cargo run -- serve --allowed-origin http://127.0.0.1:5173 --allowed-origin http://localhost:5173
```

在另一个终端启动前端：

```bash
cd frontend
npm ci
npm run dev
```

前端开发服务器会代理 `/api` 请求到本机后端。

## 检索方式

| 模式 | 使用方法 | 模型需求 |
| --- | --- | --- |
| 经典检索 | 搜索关键词、文件名、中文术语和原文表达；支持 Tantivy 查询语法 | 无 |
| 向量检索 | 用自然语言描述需要查找的内容 | Embedding |
| 混合检索 | 合并全文检索与向量检索的排序，使用可配置的加权 RRF | Embedding；暂不可用时界面会显示全文检索回退提示 |

Reranker 可以与任意一种检索模式配合使用。对话时，还需要选择 LLM。向量检索本身不需要 LLM。

RAG 设置包括分段长度、重叠长度、返回结果数量、候选数量、向量融合权重、RRF 参数与上下文长度。长度按 Unicode 字符计算。修改分段设置后会重新处理资料库。每份文档（含图片语义描述）最多生成 100000 个分段，分段文本总量不超过 128 MiB。超过限制时，索引任务报告该文件的错误，并继续处理其他文件。

Embedding 的接口、模型、非认证请求头或影响向量的参数发生变化时，程序会使用独立的向量索引。切换默认模型、修改所选模型或重新生成向量时，后台会取消正在等待的旧请求并按当前配置继续处理。修改其他模型或无关设置时，当前嵌入请求继续执行。向量维度发生变化时，需要在设置中重新生成向量。

### 浏览目录与限定搜索范围

![文件目录与文档查看](docs/screenshots/directory.png)

在**资料库**中打开文件夹的浏览入口，查看当前目录中的子目录和文件。目录列表包含文件大小、修改时间和索引状态，点击已索引文件即可打开文档查看器。文档查看器显示提取后的正文，支持长文档分页和路径复制。

进入需要的子目录后，可以在该目录中搜索文件或发起对话。默认只检索直接位于当前目录中的文件；选中**包含子目录**后，同时检索该目录下各级子目录中的文件。检索范围会显示在搜索页或对话页，可以清除后重新选择。目录范围与资料库、文件类型条件共同生效。

对话会保存所选目录范围。重新打开历史对话后，后续问题继续在原范围内检索。

目录查看器读取当前文件系统，尚未索引的文件会显示对应状态。搜索和文档查看使用已保存的索引，因此资料库暂时离线时仍可检索已保存内容。

### 文件管理

文件列表支持内部拖曳移动、从系统拖入文件或文件夹上传，以及右键操作菜单。将项目拖到文件夹行、上一级按钮或目录路径中的父目录即可移动；拖曳多选项目时会一起移动。文件夹菜单中的上传操作写入该文件夹，空白区域菜单操作当前目录。触摸设备可点击每行的省略号按钮使用相同菜单。文件夹和当前资料库可下载为包含原有目录结构的 ZIP。

上传队列最多同时处理 3 个文件，显示目标位置、处理数量和正在传输的文件。停止剩余上传后，正在传输的文件会完成写入，其他项目和失败项目可以重试。同名文件冲突逐项显示，普通上传保留原有内容。详细操作和开发约定见 [文件管理](docs/file-management.md)。

在资料库中选择“浏览目录”，可以新建文件及文件夹、批量上传文件、上传文件夹、重命名及批量重命名、创建副本、剪切和复制粘贴、跨资料库移动或复制、下载原始文件和 ZIP 归档、服务器端 ZIP 压缩与解压，以及永久删除。选中文件后可复制路径、编辑原始文本（不超过 2 MiB）或上传新的内容替换原始文件。文本编辑支持 UTF-8、带 BOM 的 UTF-16 和 GB18030，保存时检查原文件是否已经变化并保留编码和常用换行方式。文件操作会更新相关资料库索引，与自动监听设置无关。

回收站保存在应用数据目录中，支持批量恢复到原位置或当前目录、永久清除。文件属性页面显示时间、大小、所有者及链接信息，并可修改只读状态、Unix 权限和操作系统访问控制列表。Linux 使用 `getfacl` 和 `setfacl`（安装 `acl` 软件包）；macOS 使用系统 ACL 工具，Windows 使用原生 DACL API。支持在资料库内创建符号链接和硬链接；复制、移动、重命名和删除符号链接时不访问其目标，符号链接不会加入索引。

Docker 默认只读文档挂载适合检索与下载。如需管理文件，请将要管理的目录以可写方式挂载，并确保容器运行用户具有相应文件系统权限。普通上传与复制不会覆盖同名文件；文件夹上传保留相对路径，并可使用已经存在的普通目录继续上传。拖入文件夹时同时创建空目录；浏览器的文件夹选择框只返回包含文件的路径。显式替换文件时检查上传期间目标文件的标识和内容是否发生变化。普通文件使用原子替换并保留操作系统支持的元数据：Linux 保留所有者、权限、ACL 和扩展属性，macOS 使用系统元数据复制接口，Windows 使用 ReplaceFileW 保留 DACL、创建时间和备用数据流。多硬链接文件采用带原始内容备份的原位写入，更新关联文件的索引；原位写入不具有原子替换的崩溃一致性保证，异常退出后，可在“模型与设置 → 文件恢复”中查看保留的 hardlink-recovery-* 备份，校验并下载原始内容。下载不会覆盖原文件或删除备份，无法读取的备份目录仍由管理员保留检查。ZIP 解压到新目录，拒绝路径越界、符号链接和特殊文件，最多 100000 个条目、8 GiB 解压数据。

复制、上传、压缩及解压时，先在目标文件系统内的独立临时目录完成写入，再以不覆盖同名目标的方式发布。复制文件及目录时，在发布前设置源文件的权限位；Unix 临时目录仅供服务账户访问。文件系统需要支持不覆盖目标的重命名操作；普通文件在 Unix 上也可以使用硬链接完成发布。程序保留以 `.document-indexer-` 开头的名称，用于临时文件和恢复备份，不在资料库界面显示或提供普通文件操作。文件复制保持原有权限位，所有者、访问控制列表等仍遵循目标文件系统的复制规则。

## Office 文档预览

在资料库中点击 Office 文件，即可打开独立的文档预览。搜索结果和 RAG 引用的来源预览也提供 Office 预览入口。原始文件尚未索引时仍可阅读；对于已索引文件，可切换至索引正文。

- Word（DOC、DOCX 及兼容扩展名）：保留段落、标题、字体样式、表格、内嵌图片、页眉页脚及显式分页；浏览器根据页面尺寸、字体和内容生成阅读分页。
- Excel（XLS、XLSX、XLSB、ODS 等）：工作表切换、行列分页、单元格定位、公式与值查看。XLS/XLSX 及兼容扩展名还提供保留单元格格式、合并单元格和图片的格式视图。
- PowerPoint（PPT、PPTX 及兼容扩展名）：逐张浏览幻灯片、背景色、文本框、图片、表格、演讲者备注和隐藏幻灯片；可切换至完整内容视图。

预览在服务器使用 Rust 解析原文件，在浏览器中绘制。无需安装 Microsoft Office 或 LibreOffice，也不向第三方上传文档。版式采用解析出的文档结构、坐标及当前系统可用字体生成；复杂排版、图表、部分矢量图像和原软件打印分页可能存在差异。宏、外部链接及公式不会执行。预览支持最大 64 MiB 的源文件，单次 JSON 响应上限为 64 MiB。

### PDF 与版式预览

PDF 文件可直接打开内置阅读器，支持分页、缩放、旋转、密码输入、文本选择及下载。无需先建立索引。阅读器使用本地部署的 PDF.js，按需读取 PDF 字节范围，不调用外部服务。

服务器可选安装 LibreOffice，并设置环境变量 `DOCUMENT_INDEXER_OFFICE_RENDERER` 为其可执行文件的绝对路径，重启服务后，Office 查看器会提供“版式预览”切换入口。该模式生成 PDF 以显示复杂表格、图表、图片与打印版式，也支持 ODT、ODP 和 RTF 等格式。默认仍使用 Rust 原生解析，适合快速阅读和检索。

Linux 示例：

```bash
DOCUMENT_INDEXER_OFFICE_RENDERER=/usr/bin/soffice document-indexer serve
```

Windows PowerShell 示例：

```powershell
$env:DOCUMENT_INDEXER_OFFICE_RENDERER = 'C:\Program Files\LibreOffice\program\soffice.com'
.\document-indexer.exe serve
```

macOS 使用 `/Applications/LibreOffice.app/Contents/MacOS/soffice`。Docker 可使用 `--build-arg INSTALL_OFFICE_RENDERER=1` 构建带转换程序的镜像，并在运行时传入 `-e DOCUMENT_INDEXER_OFFICE_RENDERER=/usr/bin/soffice`。

版式预览在独立临时目录中使用隔离的 LibreOffice 用户配置，禁用宏、活动内容与自动更新外部链接。管理员应只对可信文档启用转换程序；对于不受信任的文件，建议使用默认原生结构化预览或在操作系统隔离环境中运行转换服务。PDF 输入及转换输出分别限制为 256 MiB，转换任务限制为 90 秒。使用有限容量的临时内存缓存。每个预览窗口使用独立的访问标识，关闭窗口后立即撤销该标识，其他窗口不受影响。缓存可以复用，后台定期清理闲置超过 15 分钟的内容。停止服务时取消正在执行的版式转换。

## 光学字符识别（OCR）

在“模型与设置 → 索引与监听 → 光学字符识别”中启用 OCR，选择已经安装的语言（默认 `chi_sim+eng`）和单份 PDF 的识别页数上限。保存后重新检查资料库。识别文本参与经典、向量、混合检索以及 RAG 和 MCP。

- Debian/Ubuntu：`sudo apt install tesseract-ocr tesseract-ocr-chi-sim tesseract-ocr-eng poppler-utils`。
- macOS：`brew install tesseract tesseract-lang poppler`。
- Windows：安装 Tesseract、需要的语言数据及 Poppler；将其可执行程序目录加入 PATH，或配置绝对路径。
- Docker：使用 `--build-arg INSTALL_OCR=1` 构建包含简体中文和英语 OCR 引擎的镜像。

管理员可设置 `DOCUMENT_INDEXER_TESSERACT` 和 `DOCUMENT_INDEXER_PDFTOPPM` 为对应可执行文件的绝对路径，使用 `TESSDATA_PREFIX` 指定语言数据位置。配置程序路径后重启服务。OCR 默认关闭；原始文件不被修改。识别限制为每份 PDF 1–100 个无文本页、每份文档 120 秒、单张图片 64 MiB。PDF 页面栅格化限制为长边 2400 像素；可启用“识别含文本层的 PDF 页面”，以补充同一页面内扫描图片中的文字。识别页数有限时优先处理无文本页；已有正文会保留，并尽量去除重复的识别文本。临时 OCR 故障后重新扫描会重试识别，同一文件及配置已有的可用内容不会被失败结果覆盖。处理不受信任的文件时应使用受操作系统隔离的服务。

## 文档格式

| 类别 | 格式 |
| --- | --- |
| 文本文档 | TXT、Markdown、RST、CSV、TSV、JSON、JSONL、XML、YAML、TOML、INI、日志等 |
| 源代码 | Rust、Python、JavaScript、TypeScript、C/C++、C#、Java、Go、Swift、Kotlin、Shell、SQL、CSS、Vue、Svelte、LaTeX 等 |
| 网页与电子书 | HTML、XHTML、EPUB |
| PDF | 提取已有文字层，并在正文中保留页码标记 |
| 办公文档 | DOC、DOT、DOCX、DOCM、DOTX、DOTM、PPT、PPS、POT、PPTX、PPTM、PPSX、PPSM、POTX、POTM、ODT、ODP |
| 表格 | XLS、XLT、XLSX、XLSM、XLTX、XLTM、XLAM、XLSB、ODS，保留工作表名称 |

Office Word 和 PowerPoint 文档使用 Office Oxide 解析（包括旧版二进制格式），Excel 和 ODS 使用 Calamine。文本编码支持 UTF-8、带 BOM 的 UTF-16 和 GB18030。启用 OCR 后，扫描 PDF 的无文本页以及 PNG、JPEG、TIFF、BMP、WebP 图片会在服务器本地识别；已有文本页直接提取。文件解析失败、没有文本或超过大小限制时，资料库会显示处理结果；确认原文件内容无效后移除旧索引，资料库暂时离线或文件暂时无法读取时保留已有索引。

默认单个源文件上限为 32 MiB，可以在设置中调整。提取后的文本上限为 32 MiB。目录扫描默认跳过符号链接、应用数据目录，以及 `.git`、`node_modules`、`target`、`.venv` 等排除项。

## 模型配置

接口地址应填写**完整操作地址**，例如 `http://127.0.0.1:11434/api/embed`。程序按填写的地址发送请求。

| 类型 | 内置协议 | 常见操作地址 |
| --- | --- | --- |
| LLM | OpenAI Chat Completions | `/v1/chat/completions` |
| LLM | OpenAI Responses | `/v1/responses` |
| LLM | Anthropic Messages | `/v1/messages` |
| LLM | Ollama | `/api/chat` |
| Embedding | OpenAI Embeddings | `/v1/embeddings` |
| Embedding | Ollama | `/api/embed` |
| Reranker | Cohere、Jina | 服务商提供的 `/rerank` 操作地址 |
| 所有类型 | 自定义 JSON 模板 | 自行填写 |

密钥可以直接填写，也可以填写 `env:MY_MODEL_API_KEY`，由后端在请求时读取该环境变量。保存后的密钥不会通过配置读取接口返回；编辑已有模型时，密钥留空会保留原值，明确选择清除后才会删除。

模型设置中的参数会与当前对话的参数合并。接口之间的思考参数和输出长度字段不同，详见 [接口配置](docs/providers.md)。

## 文件变更监听

本地文件系统优先使用操作系统的目录通知。程序会合并短时间内的重复通知，并只重新处理发生变化的文件或子目录。后台按配置的间隔检查目录元数据，手动扫描会再次核对文件内容哈希。

网络挂载目录可能无法产生本机文件通知，定期检查仍会更新索引。目录暂时无法访问时，程序保留已有索引并显示状态；恢复访问后立即核对。重新开启全局监听或单个目录的监听时，也会立即检查暂停期间的变化。关闭某个目录的监听后，可以通过资料库条目右侧的扫描按钮手动更新。

各目录独立安排周期性核对，一次核对完成后开始计算下一次间隔。手动请求和文件通知会在安排新的核对任务前得到处理。

## MCP 接入

### Streamable HTTP

先启动服务，再让 MCP 客户端连接：

```text
http://127.0.0.1:9140/mcp
```

### stdio

stdio 进程连接已经运行的 DocumentIndexer 服务，共用同一份资料库：

```json
{
  "mcpServers": {
    "document-indexer": {
      "command": "/absolute/path/to/document-indexer",
      "args": ["mcp", "--server-url", "http://127.0.0.1:9140"]
    }
  }
}
```

Windows 中把 `command` 改为可执行文件的绝对路径。服务设置访问令牌后，可在客户端的 `env` 中配置 `DOCUMENT_INDEXER_TOKEN`。

提供的工具：

| 工具 | 功能 |
| --- | --- |
| `search_documents` | 关键词、向量或混合检索，按资料库、当前目录、文件类型过滤，可选重排 |
| `read_document` | 按文档 ID 读取已提取文本，可指定字符偏移与长度 |
| `list_libraries` | 列出资料库目录、文件数量和监听状态 |
| `get_index_status` | 查询文档、分段、向量和索引状态 |

MCP 使用官方 Rust SDK，实现协议版本协商和工具调用。目录管理与模型配置在 GUI 中完成。

## 部署

本机使用默认监听地址即可。需要通过网络访问时，设置访问令牌、允许的主机名与浏览器来源：

```bash
export DOCUMENT_INDEXER_TOKEN='replace-with-your-random-token-at-least-24-characters'
document-indexer serve --listen 0.0.0.0:9140 \
  --data-dir /var/lib/document-indexer \
  --allowed-host indexer.example.com \
  --allowed-origin https://indexer.example.com
```

通过反向代理提供 HTTPS，在 GUI 的连接认证中填写相同的访问令牌。`Host` 与 `Origin` 会按配置检查，反向代理需要转发已配置的主机名。

使用 Docker 构建：

```bash
docker build -t document-indexer .
docker run --rm -p 127.0.0.1:9140:9140 \
  -e DOCUMENT_INDEXER_TOKEN="$DOCUMENT_INDEXER_TOKEN" \
  -v document-indexer-data:/home/indexer/data \
  -v /your/documents:/documents:ro \
  document-indexer
```

容器中的用户 UID 为 10001。挂载已有数据目录时，该用户需要具有读写权限。原始文档目录可以只读挂载。

## 测试

```bash
npm --prefix frontend ci
npm --prefix frontend run build
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo build --release --locked
cd frontend
npm test
npx playwright install chromium
npm run test:e2e
npm run test:live
```

测试覆盖中文分词、持久化、文件变更、目录过滤、向量索引、模型接口、流式对话、MCP 与浏览器交互。模型接口测试使用本地 HTTP 服务，不需要购买模型额度。

真实预训练模型的验证使用 BLIP 生成图片描述，并使用多语言 MiniLM 执行中文语义检索，覆盖 10 种文件格式、图片预览和索引持久化。图表较多的资料库可使用[本地 Ollama 图表识别配置](docs/real-model-verification.md#ollama-图表检索)。运行方法、模型版本与测试资料见 [真实模型 MRAG 验证](docs/real-model-verification.md)。

GitHub Actions 在 Windows、Linux 和 macOS 上编译并测试后端，并使用各系统的实际可执行文件运行浏览器测试。Docker 测试构建镜像，通过访问令牌连接界面，检查只读文档挂载、三种检索模式、对话、文件变更与数据卷重启读取。全部任务通过后，主线中尚未发布的版本会自动创建 Release，附带三个系统的压缩包和 SHA-256 校验文件。

## 项目结构

| 路径 | 内容 |
| --- | --- |
| `backend/src/core.rs` | SQLite、Tantivy、向量索引与文件同步 |
| `backend/src/extract.rs` | 文档解析和分段 |
| `backend/src/monitor.rs` | 文件通知、事件合并和目录核对 |
| `backend/src/providers.rs` | 模型接口适配 |
| `backend/src/retrieval.rs` | 三种检索模式、排序融合和重排 |
| `backend/src/chat.rs` | 流式 RAG 对话与取消处理 |
| `backend/src/mcp.rs` | MCP 工具与传输 |
| `frontend/src` | React 界面 |
| `docs/architecture.md` | 架构与技术选型 |
| `docs/providers.md` | 模型参数与自定义接口示例 |
| `docs/api.md` | HTTP 接口与流式事件 |
| `docs/verification.md` | 功能测试范围、测试命令与界面检查 |
| [维护交接](docs/maintainer-handoff.zh-CN.md) | 结构、关键契约、故障边界、实际验收及下一步 |
| [AGENTS.md](AGENTS.md) | 维护索引和事项速查；变更后同步更新 |


### 多模态语义索引（MRAG）

在「模型与设置 → 索引与监听」选择支持图像输入的视觉 LLM，并配置每个文档的分析数量上限。默认关闭。支持 OpenAI Chat Completions、Responses、Anthropic Messages、Ollama 和支持多模态消息的自定义接口。视觉模型可以与对话模型分开配置；如使用远程服务，图片数据将发送至该接口。

独立 PNG、JPEG、WebP、GIF 图片、OOXML/ODF/EPUB 内嵌位图和 Office 旧版解析器可提取的图片均可生成中文语义描述。PDF 通过 Poppler 的 pdftoppm 按页栅格化，可理解文本页中的图片、扫描页以及矢量图表。单张图片限制为 10 MiB，单文档默认最多处理 20 张图片或页面，最多 300 秒。图片描述包含来源文件内的位置，并随正文进入全文索引、现有 Embedding 模型的向量索引、混合检索、RAG 对话与 MCP。视觉分析与 OCR 相互独立，可同时启用；关闭视觉模型后重新扫描清除视觉描述。图片语义生成质量取决于所选模型。

检索结果区分正文与图片语义；支持直接预览原始图片或常见文档压缩包中的内嵌图片，并在 PDF 预览中定位语义来源所在页。浏览器原始文件下载通过流式传输完成，不需要在前端缓存整个文件。

在 macOS 上部署 LibreOffice 版式转换时，建议安装支持中文的字体，例如 `brew install --cask font-noto-sans-cjk-sc`，以提高中文文档的字体覆盖率。

## Synology Drive Client 兼容支持

DocumentIndexer 可以通过 Synology Drive Client 使用的原生同步协议连接 Synology NAS，并将 NAS 共享文件夹同步到服务器本地缓存目录，再由现有索引引擎处理缓存文件。协议客户端基于已公开的逆向实现 `sproto`。

### 连接 NAS

在「资料库」页面选择「连接 Synology Drive」：

1. 输入 NAS 主机名或 IP 地址。默认协议端口为 `6690`。
2. 使用 NAS 用户名和密码登录；启用两步验证时填写验证码。也可以提供 Synology Drive Client 会话中的 `session` 和 `restore_id`。
3. 获取共享文件夹列表，并选择同时具有下载和同步权限的共享文件夹。
4. 输入共享文件夹内的远程目录。填写 `/` 可同步整个共享文件夹。
5. 指定运行 DocumentIndexer 的计算机上的本地缓存目录。该目录必须使用绝对路径、初始时为空，并且不能与现有资料库或应用数据目录重叠。

NAS 使用受信任的 TLS 证书时保持默认设置。仅当 NAS 使用自签名证书且系统无法验证时，才启用「接受 NAS 自签名证书」。

### 同步行为

添加资料库后会执行首次同步。之后可以在资料库卡片中手动启动同步。同步过程会：

- 下载新增文件和内容发生变化的文件。
- 根据 Synology 文件标识识别文件重命名，并尽可能保留原有历史版本。
- 移除远程目录中已删除的文件。
- 跳过符号链接，并报告跳过情况。
- 在替换本地缓存文件前保存现有历史版本，然后更新索引。

Synology 资料库在 DocumentIndexer 中以只读方式显示。文件管理器仍可浏览、预览、下载和检索缓存内容；编辑、上传、删除、移动、权限修改及历史版本恢复操作均不可用。移除 Synology 资料库只会删除本地索引注册和同步配置，保留本地缓存文件。

## CloudSync 桌面同步与云端索引

使用 CloudSync 原生服务器和客户端，可以将同步目录作为 DocumentIndexer
资料库使用。服务器端可由 DocumentIndexer 管理 CloudSync Server 子进程，
也可独立部署两个服务。桌面端运行 DocumentIndexer 及其启动的 CloudSync 客户端。客户端自动启动同步进程，保留本地全文检索；经典检索及混合
检索中的全文检索部分会查询云端索引。云端索引暂不可用时继续使用本地
索引。资料库页面提供同步进程状态、立即同步、暂停和恢复同步操作。

### 服务端

#### 由 DocumentIndexer 管理 CloudSync Server

安装 CloudSync 原生可执行文件，设置以下环境变量并启动 DocumentIndexer：

| 环境变量 | 含义 |
| --- | --- |
| `DOCUMENT_INDEXER_CLOUD_EXPORT_ROOT` | 服务器工作区的绝对路径 |
| `DOCUMENT_INDEXER_CLOUDSYNC_EXECUTABLE` | CloudSync 可执行文件的绝对路径 |
| `DOCUMENT_INDEXER_CLOUDSYNC_SERVER_LISTEN` | 同步服务监听地址，例如 127.0.0.1:8080 |
| `CLOUDSYNC_TOKEN` | CloudSync 服务器访问令牌，至少 16 个字符 |
| `DOCUMENT_INDEXER_TOKEN` | DocumentIndexer 访问令牌，至少 24 个字符 |

运行 `document-indexer serve` 即可启动两个服务。CloudSync Server 的状态
保存在应用数据目录的 `cloudsync-server` 子目录中，应用数据目录应位于工作区
之外。CloudSync Server 通过继承的匿名管道向父进程发送索引与缩略图请求；
请求带有长度和请求编号，缩略图直接传输 PNG 或 JPEG 二进制数据。
关闭 DocumentIndexer 时，子进程随管道关闭而退出。资料库页面显示服务进程状态。
内部通信无需配置额外的 HTTP 端口。

默认启用 32 MiB 的操作系统共享内存，划分为 4 个 8 MiB 数据区域。
响应小于 64 KiB 时直接使用匿名管道；较大响应在有空闲数据区域时通过共享内存
传输，管道只传递请求编号、区域编号和长度。超过单个区域容量、没有空闲区域
或无法创建共享内存时，继续使用管道传输。每个区域须等到接收方读取完成后
才能重新使用，包括调用方取消或超时的情况。共享内存支持 Linux/macOS 和
Windows；资料库页面显示实际通过共享内存传输的响应数及数据量。
如需仅使用管道，可设置 `DOCUMENT_INDEXER_CLOUDSYNC_SHARED_MEMORY=0`。

#### 独立部署

在 CloudSync 服务器所在计算机运行独立的 DocumentIndexer 进程：

- `DOCUMENT_INDEXER_CLOUD_EXPORT_ROOT`：CloudSync 服务器工作区的绝对路径。
- `DOCUMENT_INDEXER_TOKEN`：独立的访问令牌，至少 24 个字符。
- 将 DocumentIndexer 的数据目录放在工作区之外，并绑定回环地址。

在 CloudSync 服务器设置 `CLOUDSYNC_DOCUMENT_INDEXER_URL=http://127.0.0.1:9140`，
并将 `CLOUDSYNC_DOCUMENT_INDEXER_TOKEN` 设置为上述 DocumentIndexer 令牌。
CloudSync 通过原有访问令牌验证桌面客户端请求。

### 桌面端

安装 CloudSync 原生可执行文件，在启动 DocumentIndexer 前设置：

| 环境变量 | 含义 |
| --- | --- |
| `DOCUMENT_INDEXER_CLOUDSYNC_EXECUTABLE` | CloudSync 可执行文件的绝对路径 |
| `DOCUMENT_INDEXER_CLOUDSYNC_ROOT` | 已创建的本机同步目录 |
| `DOCUMENT_INDEXER_CLOUDSYNC_URL` | CloudSync 服务器地址，例如 https://sync.example.com |
| `CLOUDSYNC_TOKEN` | CloudSync 服务器的访问令牌 |

随后运行 `document-indexer serve --open`。同步状态保存在应用数据目录的
`cloudsync` 子目录中；应用数据目录必须位于同步目录之外。使用原生双向
同步模式，首次运行会按照 CloudSync 的冲突处理规则合并两端文件。
停止 DocumentIndexer 服务时会停止其启动的同步进程。

文件列表及搜索结果会优先读取云端缩略图。客户端根据本地文件的修改时间、
大小和已有同步记录判断对应的云端版本；读取缩略图时无需重新计算原始文件
的内容哈希。如果云端服务不可用、文件版本已变化或不存在云端缩略图，则
生成本地缩略图。PNG 使用内置解码器，PDF 使用 Poppler，Office 优先提取
文档内嵌缩略图，也可使用已配置的 LibreOffice 和 Poppler 生成首页缩略图。
JPEG、GIF、WebP 等图片可通过 ImageMagick（可选设置
`DOCUMENT_INDEXER_IMAGEMAGICK` 为 magick 的绝对路径）生成缩略图，
桌面浏览器也可以使用内置图片解码器处理常见图片，并通过 PDF.js 生成本地 PDF 首页缩略图。本地及云端均无法生成
缩略图时显示文件类型图标。缩略图最长边为 256 像素，可正常解码且像素总数不超过 1600 万的内嵌 JPEG 保留原图。损坏的内嵌图片会被跳过，云端图片在缓存前也会检查能否正常解码。

缩略图默认按需生成并持久化至应用数据目录的 `thumbnail-cache/v1.sqlite`。
独立 SQLite 数据库采用 WAL、8 KiB 页面、内存映射读取及按访问时间淘汰，
数据库页面容量默认 1024 MiB（通过 `DOCUMENT_INDEXER_THUMBNAIL_CACHE_MIB`
设置为 16–8192，0 表示禁用磁盘数据库），另有最多 128 条、16 MiB 的内存 LRU。
已验证的云端缩略图也保存在桌面缓存中，离线时可以直接使用与当前文件版本匹配的
云端缓存。文件修改或替换后自动重新生成；本地与云端缓存分别保存，保持云端优先策略。
数据库损坏时，在取得独占缓存锁后重新建立缩略图数据库，全文索引不受影响。

设置 `DOCUMENT_INDEXER_THUMBNAIL_STORAGE=xattr` 时，Linux 优先使用
`user.documentindexer.thumbnail` 和 `user.documentindexer.cloud-thumbnail`
扩展属性，Windows 优先使用对应的 NTFS 备用数据流。记录包含由文件修改时间、
大小、文件系统身份及格式版本派生的版本标识和数据校验值；云端记录还包含同步版本标识。
同一文件系统内保持文件版本不变的重命名可复用记录。Linux 单个扩展属性最多 64 KiB
（实际容量取决于文件系统）；过大、只读、有多个硬链接或属性写入失败时
使用 SQLite。Windows 仅修改专用数据流，并保留主文件修改时间。
扩展属性模式会改变文件系统元数据，且附着于文件的记录不计入 SQLite 容量；
同步或复制工具可能丢弃扩展属性或备用数据流。设置
`DOCUMENT_INDEXER_THUMBNAIL_STORAGE=memory` 可仅使用内存缓存。

Windows 通过公开的 `IThumbnailCache` 接口读取系统已有的缩略图，
不直接访问系统缩略图数据库，也不主动调用第三方缩略图提取程序。
设置 `DOCUMENT_INDEXER_WINDOWS_THUMBNAILS=0` 可关闭系统缩略图复用。


## 文件历史版本

文件管理器的文件右键菜单提供「历史版本」。每次通过编辑器保存或替换文件时，程序会尝试在覆盖当前文件前创建文件系统 CoW 克隆；恢复历史版本时，也会先保存当前内容。

历史版本聚合多个原生来源：

- **Linux**：通过 `FICLONE` ioctl 使用文件系统 Reflink。适用于启用了 Reflink 的 Btrfs、XFS，以及其他实现该接口的文件系统。
- **macOS**：通过 `clonefile` 使用 APFS 克隆。
- **Windows**：通过 `FSCTL_DUPLICATE_EXTENTS_TO_FILE` 在 ReFS 卷上使用块克隆；同时枚举 Windows Volume Shadow Copy Service（VSS）卷影副本。NTFS 等 Windows 文件系统可通过 VSS 提供系统历史版本。两类版本会合并显示。
- **NTFS 及其他不支持原生克隆的文件系统**：自动使用应用级分块 Diff，按内容哈希共享未变化的数据块。ReFS 中小于一个簇的文件会使用应用级 Diff；较大文件的未对齐尾部采用小范围复制。

历史版本数据保存在原文件同级的隐藏程序目录中。VSS 版本由 Windows 管理，DocumentIndexer 默认只发现、读取和恢复系统已经创建的卷影副本，不会主动创建 VSS 快照，也无法通过应用删除系统卷影副本。历史版本预览目前支持不超过 2 MiB 的 UTF-8 文本；其他文件类型可以恢复。

在 Windows 上，VSS 版本的可见性取决于系统是否已创建卷影副本，以及当前进程是否有权读取对应内容。ReFS 块克隆受系统版本、卷格式、簇对齐和文件状态限制；其他 Windows 文件系统可以通过已配置的 VSS 提供历史版本。


### 应用级增量历史与智能轮转

当底层文件系统无法创建原生 CoW 克隆时，历史版本自动使用应用级分块 Diff：

- 使用 64 字节滚动窗口的 Buzhash 内容定义分块，平均块大小约 256 KiB、最小 64 KiB、最大 1 MiB，并通过 BLAKE3 计算内容哈希。
- 相同数据块只保存一份，多个版本通过清单引用共享数据块。
- 每次保存只写入新增或变化的数据块，恢复时按清单顺序重建文件。
- 写入和读取数据块时均校验 BLAKE3 哈希，避免静默恢复损坏内容。
- ReFS、Btrfs、XFS、APFS 等可用原生 CoW 的文件系统仍优先使用底层克隆。

每个文件的历史记录默认采用以下保留策略：

- 软预算为 512 MiB，最多保留 200 个版本。
- 超出预算或版本数量后，优先删除变化字节数较少的旧版本。
- 变化量相同时，优先删除创建时间较早的版本。
- 始终保留最新版本；若最新版本自身超过预算，也会保留该版本。
- 删除版本后回收已没有任何版本引用的数据块。

变化量根据相邻版本的分块哈希差异估算；占用空间根据应用级 Diff 的唯一数据块及原生 CoW 版本的变化量估算。预算按单个文件的历史目录计算。


## Synology Drive 资料库

DocumentIndexer 可以通过 Synology Drive Client 使用的文件同步协议连接 NAS，共享文件夹无需在运行 DocumentIndexer 的计算机上额外挂载网络文件系统。协议客户端基于 [m1guelpf/sproto](https://github.com/m1guelpf/sproto)。

在资料库页面选择「连接 Synology Drive」，填写 NAS 地址和端口（默认 6690），然后使用 Synology 用户名和密码，或填写已有的 Session 与 Restore ID。启用两步验证时，首次连接需要输入验证码，后续每次同步也需要新的验证码。NAS 使用自签名 TLS 证书时，可以在连接表单中单独启用证书验证例外。

连接时可以手动填写 Session 和 Restore ID，也可以在 Windows、macOS 或 Linux 上读取本机 Synology Drive Client 的 `sys.sqlite`，选择已有连接并复用登录会话。读取过程只打开数据库，不会修改客户端配置。 当前连接方式要求 NAS 主机名或 IP 地址可以直接访问；QuickConnect 中继、自动发现和代理转发尚未实现。文件下载使用 `id:<file_id>` 路径格式，要求 Synology Drive Server build 12001 或更高版本。连接成功后，选择具有下载和同步权限的共享文件夹，填写 NAS 内的目录路径，以及运行 DocumentIndexer 的计算机上的本地缓存目录。缓存目录必须是空目录，并填写绝对路径。添加资料库后，程序会自动执行首次同步并建立索引。

Synology Drive 资料库以只读方式显示。同步过程从 NAS 下载新增或变更的文件，识别文件重命名，并移除 NAS 上已删除且本地内容未被修改的缓存文件。程序使用 BLAKE3 校验本地缓存内容，因此即使文件大小和修改时间保持不变，也能识别本地内容变化；遇到远端删除时，会保留存在本地修改的文件并给出提示。同步前还会检查本地文件系统是否区分大小写，发现远端存在无法同时保存的路径时会停止同步并提示冲突。覆盖缓存文件前，程序会保存本地当前版本；下载完成后，也会将 NAS 上的新版本保存到历史记录。这样可以在后续本地文件被外部程序修改时恢复到上一次同步的内容。需要更新时，可以在资料库页面手动执行同步。

移除 Synology Drive 资料库只会删除连接配置和索引，保留本地缓存文件。认证信息保存在 DocumentIndexer 应用数据目录中，请限制该目录的访问权限。
