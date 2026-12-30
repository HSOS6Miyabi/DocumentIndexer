# DocumentIndexer 维护交接与验收路线图

本文件是维护者入口，详细功能/API仍分别保存在 [README](../README.md)、[架构](architecture.md)、[文件管理](file-management.md)、[模型接口](providers.md)、[HTTP API](api.md)、[验证](verification.md) 与 [真实模型验证](real-model-verification.md)。根目录 [AGENTS.md](../AGENTS.md) 仅作速查索引。变更后必须同步更新实际文档与AGENTS.md，保留历史发布记录，不用新的说明冒充验收通过。

## 1. 状态与历史依据（2026-12-30）

- 用户明确要求：所有项目维护者可完全接手的详细文档，加简洁AGENTS.md；DocumentIndexer所有开放PR完成、测试、合并。可核实的本项目历史请求只包含上述明确任务；独立历史检索未取得更多本项目早期对话，相关CloudSync/WebMux/Synology等其他项目要求不能移作本项目新需求。以下区分源代码、真实合并、实际CI和未验环境。
- 起始main为1d5765e86476e5ae2c4d3063584d3f643b8d2179，已含#23 CloudSync integration及#24持久缩略图。Cargo/frontend维持0.1.18；[release notes](releases/v0.1.18.md)是旧发布说明，既有tag和assets保持不变，未进行新版本发布或部署。
- [#26](https://github.com/HSOS6Miyabi/DocumentIndexer/pull/26) 文件历史及Synology Drive：原eb5e94c，Windows/macOS生命周期回归曾失败（2个job vs1）。修复63e51746bd8862d6b82e6610455a5ce57efb7e3f只等两个root首轮后台reconcile完成，未删除原操作和目标断言；Windows本机实际20/20 file management、前端构建与29/29单测。托管同head 16/16检查成功： [Build and test](https://github.com/HSOS6Miyabi/DocumentIndexer/actions/runs/52685023944)、[Synology](https://github.com/HSOS6Miyabi/DocumentIndexer/actions/runs/52685023873)、[CloudSync integration](https://github.com/HSOS6Miyabi/DocumentIndexer/actions/runs/52685023884)。正常合入main 37a4795bf1da658b2168720f468fe8989c777697，2026-12-30 13:34 UTC+08。实际账号、真实卷的原生快照能力与正式部署仍独立待环境验收。
- [#25](https://github.com/HSOS6Miyabi/DocumentIndexer/pull/25) 图片有效性：原0aced4a的Windows cache 7/7、thumbnail 2/2、真实router Office regression 1/1和前端均通过；旧macOS容量收缩失败，随后原head最新Mac回收容量通过但独占锁重开失败（[job 163045697725](https://github.com/HSOS6Miyabi/DocumentIndexer/actions/runs/49079463267/job/163045697725)，os error 35）。修复head2d6fb5b2281c8c9a6a0ba731acb486dec025b136在SQLite Connection析构后由最后的锁owner显式释放；Windows cache 7/7、本机patch静态独审通过，真实[macOS Native job 163052751408](https://github.com/HSOS6Miyabi/DocumentIndexer/actions/runs/52686418617/job/163052751408)两原失败测试均ok、143 lib测试通过。新head的完整13/13检查全部成功（[Build](https://github.com/HSOS6Miyabi/DocumentIndexer/actions/runs/52686418617)、[CloudSync integration](https://github.com/HSOS6Miyabi/DocumentIndexer/actions/runs/52686418710)），正常解除Draft并合入main 4057b44cb45e75be936205d6ba929177ee8d5d3d（2026-12-30 13:38 UTC+08）；两原始PR均MERGED，开放PR为0。
- 组合源码树741cbca254f4ffc72649e926c3e11b228bd9c650与两候选静态合并树严格一致；两PR新head均可复用各自已完成的真实化CI。最终文档提交后的整树main CI须按实际新head跟踪，不能把PR CI称为最终组合主线CI。无新发版、无生产部署。
- CloudSync独立项目由外部维护者负责；本项目只维护自身对接契约，不擅自启动其另一仓库开发/部署。文档未来按真实最新main、PR和验收边界同步更新，AGENTS.md仅作索引。

## 2. 用户入口、项目结构与启动
DocumentIndexer是单用户本地/私人文档服务（Rust后端 + React/TypeScript浏览器界面），非多租户云；全文、向量、混合搜索 + RAG/MRAG、文档浏览/原文/预览、文件管理、MCP。浏览器只连后端，模型请求由后端承担。默认 http://127.0.0.1:9140 ，数据目录当前工作目录的 .documentindexer；仅启动可执行文件可开浏览器，CLI document-indexer serve --open。首次流程：资料库添加后端可见路径→经典检索→可选Embedding→可选RAG对话LLM/Reranker/视觉模型。经典无需模型；仅向量无需LLM。后端运行路径与浏览器用户路径不同；网络目录须从实际后端可见。

| 入口 | 责任 |
|---|---|
| [backend/src/main.rs](../backend/src/main.rs) / [app.rs](../backend/src/app.rs) | CLI、数据目录/监听/路由/安全、依赖和服务生命周期；一个数据目录只一个服务实例。 |
| [core.rs](../backend/src/core.rs) / [monitor.rs](../backend/src/monitor.rs) | SQLite WAL记录/索引任务、Tantivy rebuild、HNSW、根目录后台核对/notify事件合并。 |
| [extract.rs](../backend/src/extract.rs) / [ocr.rs](../backend/src/ocr.rs) / [vision.rs](../backend/src/vision.rs) | 文档正文解析及分段、可选OCR、独立视觉语义索引。 |
| [providers.rs](../backend/src/providers.rs) / [config.rs](../backend/src/config.rs) | 协议模板、参数合并、secret保留/清除、索引模型身份。 |
| [retrieval.rs](../backend/src/retrieval.rs) / [chat.rs](../backend/src/chat.rs) / [conversations.rs](../backend/src/conversations.rs) / [mcp.rs](../backend/src/mcp.rs) | 检索、可选重排、引文及取消/部分结果保存；MCP HTTP与stdio。 |
| [file_manager.rs](../backend/src/file_manager.rs) / [file_metadata.rs](../backend/src/file_metadata.rs) / [file_properties.rs](../backend/src/file_properties.rs) / [recovery.rs](../backend/src/recovery.rs) / [download.rs](../backend/src/download.rs) | 文件生命周期、路径身份/权限、元数据、临时写入、硬链接恢复及下载。 |
| [office_preview.rs](../backend/src/office_preview.rs) / [layout_preview.rs](../backend/src/layout_preview.rs) / [thumbnail.rs](../backend/src/thumbnail.rs) / [thumbnail_cache.rs](../backend/src/thumbnail_cache.rs) / [thumbnail_attached.rs](../backend/src/thumbnail_attached.rs) / [thumbnail_windows.rs](../backend/src/thumbnail_windows.rs) | Office原生解析、PDF版式转换/浏览器预览/按需缩略图、缓存和平台差异。 |
| [cloud.rs](../backend/src/cloud.rs) / [cloud_pipe.rs](../backend/src/cloud_pipe.rs) / [cloud_shared_memory.rs](../backend/src/cloud_shared_memory.rs) | CloudSync原生托管/独立服务、IPC、云端索引/缩略图。 |
| [frontend/src](../frontend/src/) | App、资料库LibraryView/Explorer、DirectoryBrowser/ScopeControl、SearchView/ChatView、ModelEditor/Settings、FileManager/ContextMenu/FileThumbnail、SourcePreview/Office/PDF相关、RecoveryPanel。统一 [api.ts](../frontend/src/api.ts)、types.ts、configMerge.ts、fileTransfers.ts，不在组件里复制后端安全边界。 |

仓库根 Cargo.toml workspace仅backend，exclude cloudsync-source；release thin-LTO、codegen-units=1、strip。Rust stable最小工具链含rustfmt/clippy；Node.js24、C/C++本机工具链，frontend package.json 已固定依赖锁。开发时先 npm --prefix frontend ci / npm --prefix frontend run build，再 cargo build --release --locked（嵌入前端；若旧dist未刷新，Rust新构建仍可能嵌入旧UI）。本机开发分开 cargo run -- serve --allowed-origin http://127.0.0.1:5173 --allowed-origin http://localhost:5173，与 npm --prefix frontend run dev；Vite代理/api。Windows可执行target/release/document-indexer.exe，Linux/macOS无.exe。不要为提高编译速度擅改release profile或重复跑可靠已有同版本证据。

## 3. 关键状态与兼容约束
### 3.1 持久化、索引、检索
- SQLite WAL为可恢复源（目录、文档、内容SHA、分段、向量和任务），Tantivy可由SQLite及版本标记重建，USearch HNSW从原向量建立并增量更新。备份应在服务生命周期及数据库一致性明确时，保留应用数据目录包括WAL关联资料，不直接删数据库/缓存当默认修复。
- 文档身份、内容哈希、分段参数/位置决定分段ID；替换时旧分段+向量事务内撤回；Embedding迟到响应仅写仍存在的同一分段，改默认模型/影响向量配置时取消旧请求。不因API密钥轮换/无关设置或调整其它模型就混淆向量空间。协议、模型、接口地址、非认证请求头/输出参数影响索引摘要；认证信息不参与身份，向量维度变化须显式重建。
- 通知事件合并/有界队列，溢出需核对；网络挂载常无notify，周期扫描补齐；根离线/读取失败不得当删除，保留已有索引，恢复立即注册核查。周期比较大小/mtime/分段配置；内容改但大小时间相同的缺通知情况需手动哈希扫描，不能声称已捕获全部修改。新root生命周期与后台调度存在竞态风险（#26具体测试见下）；确保逻辑任务的真实唯一性/完成，不用睡眠假装放行。
- 目录浏览是真实文件系统并分页，正文预览读取SQLite已抽取文本；源文件不可读不等于旧索引不可搜。目录范围由root ID、相对路径和包含子目录标记决定，必须在ANN/BM25截取前限定，避免包含前缀相似兄弟目录。对话保存范围；经典BM25+Jieba，向量HNSW，混合加权RRF按名次，0/100%端点特殊处理，向量出错显式回退全文并警告。重排是可选，未启用绝不调用。返回/候选数量与Unicode字符分段、重叠、上下文限制一致，勿把字节当字符。
- 一单文档最多100000分段和128 MiB分段文本总量，默认单文件/提取文本32 MiB；超限仅报告该项、队列继续。有效内容暂不可读时保留旧索引；证实不再有效才移除。排除程序数据、符号链接、.git/node_modules/target等；不要让缓存/备份/临时目录递归自索引。

### 3.2 模型、RAG/MRAG、OCR及凭据
- 端点使用完整操作URL，不自动拼协议路径。LLM OpenAI Chat/Responses、Anthropic Messages、Ollama，Embedding OpenAI/Ollama，Reranker Cohere/Jina，自定义JSON模板+响应JSON Pointer；占位符须占据整个JSON字符串值并保留类型。思考强度、温度、TopP、输出长度及扩展JSON按协议映射；未设置可选参数不发送。Embedding检查数量、顺序/响应index、维度/有限值；重排索引范围/重复/分数。内置协议流式，custom LLM普通JSON字符串链。对话使用同一配置快照，取消上游并保存部分回答；历史范围继续生效。不要把stream中断提示当完整成功。
- 配置存放在应用数据目录 `config.json`（`config.rs`）；模型故障先查看状态 `last_error` 和已保存模型 `/api/providers/test`（`app.rs`），视觉连接测试使用生成图而非库文件，但仍是实际模型请求。密钥字段可env:NAME，读取配置时不回显，编辑留空保留，显式清除才删；API/log/UI不得记录原凭据或查询无关私有目录。外部Embedding接收文本、Rerank候选、LLM检索上下文和对话、视觉接口图片；管理员需确认资料可发往授权外部端点。默认可用本机模型；不为测试擅自向外部商用接口购买额度或发送用户源数据。
- OCR (Tesseract+Poppler)默认关闭、无文本页优先，可补含文本层混合页并避免重复；单文档时限120秒、PDF识别页1–100、栅格最长边2400px、单图64MiB，原文件不改。暂时OCR失败保留既有可用内容。DOCUMENT_INDEXER_TESSERACT/PDFTOPPM、TESSDATA_PREFIX是运维配置，目标不是运行真实用户资料测试。
- MRAG视觉单独配置且默认关闭，与OCR互不替代；支持图片/内嵌位图/PDF页等来源，单张10MiB、每文档默认20图/页、300秒。图片语义与正文来源位置区分；关闭后重新扫描清除视觉描述但保留正文，旧缓存同源适配正常复用。PDF通过pdftoppm栅格化，找对应真实页，不仅文字含“图片”。
- 真实模型历史方案在 [real-model-verification.md](real-model-verification.md)：BLIP固定revision82a3776…，多语MiniLM e8f8c21…，30个生成文件10格式、60次向量/混合查询，记录SHA、来源页、浏览器截图和重启/清理证据。Ollama折线图2个样本、基础2/4→专用Modelfile4/4是历史具体样本，不能泛化全面准确性。只有需要重新验收实际改动时按对应binary SHA、模型revision、输出目录复验，不能把模拟HTTP成功称真实模型。

### 3.3 文件管理、预览、操作安全
- 写操作必须由服务器独立校验根、规范化相对路径及隔离范围、符号链接/父级和目标身份、权限、冲突；前端拖拽不可信。根目录ZIP只读，不改变根写保护；应用data、隐藏程序名（.document-indexer-）、特殊文件不可按普通内容操作。普通upload/copy不覆盖，显式替换核目标在传输中未改变。创建/拷贝/压缩/解压在目标FS内独立私有临时目录，校验后no-replace发布；不能用已存在路径或文件名碰撞退化成覆盖。目录复制保留权限位，其他拥有者/ACL按目标FS语义，不夸大迁移保证。跨根移动、回收/恢复、批量重命名、符号/硬链接都必须真实文件内容与原身份核对，索引更新独立于监听开关。
- 文本原文件编辑最多2MiB，UTF-8/UTF-16 BOM/GB18030编码和常用换行保留，保存前核原始身份/内容变化。普通单链接原子替换保持系统支持元数据；Linux ACL/xattr，macOS系统复制API，Windows ReplaceFileW 保留DACL、创建时间、ADS。多硬链接必须带原内容独立恢复副本的原位写入，不具有原子崩溃一致性；恢复面板读取/下载hardlink-recovery-*，不自动覆写原或删除备份。符号链接操作不跟随目标、不索引，ACL依OS接口（Linux getfacl/setfacl，macOS系统工具，Windows DACL）。
- 文件上传队列最多3，停止剩余而不杀已写入文件；失败/未开始可重试，不能盲重发成功件；拖放同步采集DataTransfer，异步目录遍历直到空分页，保留中文路径/空目录；浏览器选择框本身可能不返回空目录。全选/键盘/右键菜单焦点、触屏和窄屏必须检查。服务器ZIP临时文件后流式下载、浏览器文件写入或短期单次下载凭据；不在前端完整缓存压缩包。拒绝ZIP越界/链接/特殊、最多100000项/8GiB。
- Office默认本地Rust原生读取（Office Oxide/Calamine），不运行宏/外链/公式、不向第三方上传；复杂版式/字体/打印分页不承诺与原Office相同。原始PDF.js本地阅读分页、缩放、旋转、密码/选区、Range读取。可选LibreOffice版式渲染独立临时配置、限制90秒/256MiB，并关闭宏/外部更新，可信文档/OS隔离才启用；窗口独立访问标识关闭撤销，缓存有限、15分钟闲置清理，关闭服务取消转换。不要在前端重算PDF尺寸而导致固定zoom不断重绘；v0.1.18已有PDF分辨率/Excel预览选择状态历史修复，保留失败重试和焦点。不因预览故障删除正文/源数据。

### 3.4 缩略图与CloudSync集成
已经进入本基线的#23/#24实现：
- 服务端可由DocumentIndexer托管CloudSync原生Server子进程（匿名继承管道、长度+请求ID、二进制PNG/JPEG缩略图），或两个独立服务用回环HTTP；桌面端托管已有CloudSync原生Client，索引本地同步目录，经典/混合的全文部分可查询云端，云端不可用本地回退。应用数据目录须在同步工作区之外，托管子进程的状态目录独立cloudsync-server/cloudsync；服务停止只停止本服务启动的子进程；独立服务不能误杀。详细环境变量/例子见README，为配置名称而非真实凭据。
- 默认共享内存32MiB划为4个8MiB区域，小于64KiB直接pipe；大于区域/无空闲/创建失败回退pipe。共享区域在接收方实际读完后才复用，包括取消/超时，不能提早释放内存柄而串响应。旧pipe与共享内存双路径需同一真实binary和跨平台验证。Windows共享内存handle生命周期、独立shutdown是既有修复坑。测试 workflow .github/workflows/cloudsync-integration.yml 实际对接代码与本仓库CI保持分开，无必要不触碰外包的CloudSync仓库或生产。README描述的是本服务缩略图云端优先且验证版本后本地fallback；外部CS Explorer针对下载后的优先本地缩略图需求是另一产品上下文，不能混淆并擅改本服务默认。
- 缩略图按需生成，SQLite thumbnail-cache/v1.sqlite WAL/8KiB页/mmap读/访问时间淘汰；独占锁文件为 `thumbnail-cache/v1.lock`，单张编码图像上限1MiB（`thumbnail_cache.rs`）；默认1024MiB，DOCUMENT_INDEXER_THUMBNAIL_CACHE_MIB配置16–8192，0禁磁盘；内存LRU最多128项/16MiB。用户改变小容量应在不破坏旧文件/索引的情况下正确回收数据库页面，不能仅比较逻辑entries或偷改预算绕开测试。SQLite db损坏需独占拥有者锁证实后重建缩略图数据库，不能删全文索引/历史或另一进程占用的缓存。缓存不是正式数据或原文。
- 本地和云端缓存分开且绑定文件身份/size/mtime、同步版本与格式版本；未修改的同FS rename可复用；本地已变化、云不可用或无缩略图可走本地再文件类型图标。读取前应核文件访问权限，旧缓存/远端结果不可绕过权限或伪造为当前文件。离线缓存只复用与当前文件版本匹配的已验证云端缩略图，非自动把所有文件下载/泄露。
- 可选DOCUMENT_INDEXER_THUMBNAIL_STORAGE=xattr，Linux user.documentindexer.thumbnail/cloud-thumbnail xattr、Windows专用ADS，保留主文件时间。扩展属性通常≤64KiB且视FS，多硬链接、只读、超限/写失败回SQLite；xattr/ADS元数据不计SQLite容量、同步工具可能丢弃，不是默认数据层。memory模式只内存。Windows IThumbnailCache只复用公开Shell缓存，不直接读系统数据库/调用第三方提取程序；DOCUMENT_INDEXER_WINDOWS_THUMBNAILS=0关闭。底层FS和跨平台差异实际验证，不假设ReFS/APFS/Btrfs/xattr都在本机。
- PNG内置decode、PDF Poppler、Office预内嵌缩略图或LibreOffice/Poppler首页，ImageMagick可选处理JPEG/GIF/WebP；浏览器内置本地图像/PDF.js fallback。主线文档写内嵌JPEG原图保留与最长边256像素；#25候选明确验证/上限，不能仅检查MIME或改扩展名认图像。

## 4. 本轮PR改动及接手验收（版本/状态化）
### 4.1 PR #25：缩略图有效图像验证 (2d6fb5b)
变更路径 backend/src/thumbnail.rs、thumbnail_cache.rs、cloud.rs、backend/tests/office_preview.rs、Cargo依赖和README，改动7路径（另在既有cache模块修复锁生命周期）。validate_thumbnail检查大小、实际MIME、格式和可解码：PNG要求正且<=EDGE尺寸、完整读取并finish；JPEG decoder设置最大解码buffer 64,000,000，图像宽高>0且像素<=16,000,000实际解码且非空；不支持格式拒绝。JPEG内嵌实际保留原bytes，但非任意大小、错误/截断不能缓存。此PR也针对后端原文件/Office内嵌图测试，测试验证比例和限界。原主线容量下调已有incremental_vacuum；macOS旧失败与此次锁生命周期错误均在2d6fb5b实际Mac测试通过。最后一个CacheLock owner释放之前SQLite Connection及其同步使用者必须析构，额外实际owner仍持锁时不可放行，非使用中的被动重复描述符不应延迟释放。独占重建、收缩容量与图像验证不改变原业务源数据。

后续验收路线（现有证据见第1节）：负例无效/截断/伪MIME或超限图片不进入cache；正例真实合法PNG、JPEG/Office嵌入图、Windows已有缓存、授权文件在相应版本中二次读/断网重启命中，变化后失效；SQLite容量收缩、损坏时独占重建、并发无旧身份串线、权限拒绝不读缓存；原业务源数据/历史索引不变。如果各分支已有实测真实结论复用对应版本，不盲跑全部旧测试。已经实际通过的Windows本机与同head macOS CI证据见第1节；组合主线完整CI以及真实生产环境仍必须单独确认。

### 4.2 PR #26：文件历史与Synology Drive (63e5174)
已正常合入main 37a4795b，不视作既有0.1.18发布资产的能力。新增backend/src/file_history.rs、synology.rs、相应路由/前端/测试及独立 .github/workflows/verify-synology.yml（Windows/Linux/macOS，fmt/clippy/all-targets backend）。后续确认组合主线CI；不能仅凭单独PR原head的CI或提交存在删除回归。

文件历史设计（README及代码）：
- 文件管理器在编辑器保存/替换之前尝试保存原内容，恢复前也尝试保存当前版本；这不是文件修改的成功前提。`backend/src/file_manager.rs` 的 `replace_file` 在 history capture 失败时记录 `history_errors` 后仍尝试实际替换；必须分别核对 items、index_errors、history_errors，不能以替换成功推断旧版本一定可恢复。历史位于源文件边上的 `.document-indexer-history-*` 程序隐藏目录（`file_history.rs`），不是普通业务文件。Linux FICLONE（文件系统支持Reflink时）、macOS clonefile APFS、Windows FSCTL_DUPLICATE_EXTENTS_TO_FILE ReFS。VSS枚举系统已创建的快照，不主动生成或用应用删系统快照；访问/能力取决于系统/卷和权限；ReFS簇对齐及尾部小复制必须真实分卷验证，NTFS等可走现有VSS、应用fallback。不要把“支持CoW”理解成所有底层都真块克隆或恢复操作自动无权限。UTF-8历史文本预览2MiB，其他可恢复但不保证全文预览。
- fallback分块Diff为Buzhash 64字节窗口、平均256KiB/min64KiB/max1MiB，BLAKE3共享未改块并按清单顺序恢复；写/读均校验hash、重建尺寸后才写目标。默认单文件历史软预算512MiB/最大200版，变化字节小的旧版本优先淘汰，变化相同先老，永远保最新；软预算可被最新单独超限，不承诺真实CoW物理块占用，GC只回收无版本引用块。历史数据与已存在主线hardlink-recovery-*不同，后者异常恢复副本不能被历史旋转误清除。
- capture/relocate/discard/list/read_version/write_version/delete 接口要随rename/move/硬链接身份独立验证，跨同名/大小写目录更名、单独硬链接项与case别名不混淆；恢复内容计数/hash/权限及失败保原，新版本历史不破坏旧数据。VSS读取的大小要来自已打开的对应句柄，不基于当前源文件metadata。

Synology Drive设计（README及代码）：
- NAS原生同步协议基于公开的sproto，**直接地址**而非自动发现/QuickConnect中继/代理。默认6690，下载id:<file_id>依赖Drive Server build12001+。明确只在用户授权的测试账号/设备和隔离cache验证；不自动访问真实账号或检索凭据。
- 支持用户手工登录/二步验证码或已知session+restore_id，后续同步若要求2FA则新的验证码。TLS证书例外仅明确连接表单单独设置，不默认放宽。本地客户端已有连接导入只读且须用户明确授权，保留原客户端配置。响应含敏感的认证材料，严禁公开、记录或自动访问未授权目录；无需真实账号即可运行生成测试。
- 资料库注册配置位于应用数据目录 `synology-sources.json`（`synology.rs`），不要导出其中敏感配置。后端缓存必须使用绝对路径、初始空目录且与资料库/应用数据不重叠；只读资料库仅浏览、预览、下载/索引，编辑、上传、删除、移动、权限及历史恢复禁止。首次可后台同步但状态必须反映真实任务；移除资料库只撤配置/索引注册，缓存原文件保留（即使本地root已不存在仍安全脱离既有注册）。
- 同步以远端file ID及源身份、文件内容hash为准；分页列举游标和变化令牌不同，不能盲循环/重复应用；网络错误/中断或未完整列举不得判远端删除。缓存BLAKE3检测同size/mtime本地改动；远端删除时若本地改动必须保留并警告。大小写敏感性检查、远端路径大小写冲突fail-closed，Unicode case-only rename和独立hardlink不能合并错；符号链接跳过并报告。替换前保存本地现版，下载后保存新远端版；历史需正确随远程重命名保留。正式UI显示真实同步/保留改动/跳过链接警告，清理失效共享选择。

已知CI坑：Windows/macOS backend/tests/file_management.rs生命周期测试观测2个索引jobs而期望1，涉及新root并发背景reconcile。不能删除断言/加无限睡眠或接受不确定完成；以实际 root/identity、稳定索引任务聚合、明确启动/完成与中断重入的证据修复竞态，确保非重复和无漏任务；验证完整原本文件操作 invariants、生命周期重启/脱离/离线还原、历史读回、模拟Synology分页/删除/缓存碰撞用现有fixture。三平台真实VSS/clonefile/reflink及真实NAS服务器登录/2FA/长目录、数据权限是另一个真实环境验证，未验明确HOLD。不要为过CI擅自使用真实账号或改其他生产/CloudSync。

## 5. 部署、测试与交付规则
- 默认loopback；网络访问单用户令牌至少24字符、明确允许Host和Origin、反代HTTPS，不把自定义token或真实IP写入Git/日志。Docker UID10001，data可写持久卷、源文档默认只读挂载，文件管理才显式授权可写和权限；不把容器可写范围扩大到系统/应用目录。数据在受保护的目录，Unix 0700/0600，Windows账户权限；MCP HTTP或stdio沿用同一服务和授权，stdio不另启动第二个占同数据目录实例。新部署或现网切换须有用户权限，并以真实运行产物和回滚计划核验，未发布PR不自动部署。
- 构建/测试详单在 [verification.md](verification.md)，实际用与用户使用入口相同的真实binary、UI/HTTP并观察响应或截图；本次文档不跑测试。常规门：npm ci/build/test、fmt/clippy、cargo test --workspace --locked、Playwright chromium和test:e2e/test:live、cargo build --release --locked；CI三平台包装、两种Docker配置、实际模型和CloudSync workflow 独立验收。文档改动至少做相对链接及Git diff范围检查，不耗费全量Rust构建。素材/fixture均生成或经授权，测试输出独立目录不覆盖历史结果。
- 真实CI结果以对应commit、workflow/run/job、完整通过范围、工具版本、binary/包SHA为证；失败保留错误与修复，不将取消/跳过/仅源码/模拟成功宣称真实。发布脚本/测试在scripts，.github/workflows/ci.yml主线未发布版本在全部任务通过后创建Release，三系统压缩包和SHA256SUMS。README所列Windows x64/Linux x64/macOS ARM64资产是仓库发布接口，不主动跳过已有CI配置；若用户另明确接受范围则在报告单列支持、构建与验收。不要用另一个提交成功构建覆盖当前失败，发版前确认版本、manifest、包下载/解包及真实入口。生产是否已部署需要现场证据，不从GitHub tag推断。
- 逐项回归：搜索过滤范围先于截取、向量失败回退、模型配置快照/取消、原始文件下载范围和来源定位；文件真实路径/符号链接/硬链接/属性、no-replace和恢复；跨机云端索引/缩略图版本及离线更新；Windows/macOS/Linux特有能力必须区分可用/不支持/未验。未经用户授权的真实外部账户/成本/生产升级不当作自动测试。
- 日后修复先核用户最新规则与作用域；独立worktree避免其他PR/用户未提交更改，并先核实际origin/main、PR head、正向merge基线。读取原有测试证据，最小新增测试或针对失败一次验证，不无故重复。合并后核新head的全部要求、文档和AGENTS更新，保持原release目录历史。
- **维护记录必写**：日期、commit与PR、来源用户关键点或现有契约、实际修改/不改范围、对应运行/真实验收与版本、失败/未验证边界、未发布状态、可执行下一步。详细记录放本文件/对应模块文档，AGENTS.md仅入口索引与不该踩的坑；所有文档和AGENTS都要随方案/接口/命令/目录/状态变更同步更新。
