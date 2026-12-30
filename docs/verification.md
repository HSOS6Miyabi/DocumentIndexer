# 开发与测试检查范围

## 功能检查项目

| 模块 | 检查内容 | 自动测试位置 |
| --- | --- | --- |
| 服务启动、认证与访问控制 | 命令行参数、数据目录独占使用、HTTP 来源和访问令牌、静态资源、关闭服务 | `backend/src/main.rs`、`backend/tests/api.rs`、`frontend/scripts/check-live-app.mjs` |
| 配置与模型接口 | 参数校验、凭据保护、接口模板、模型响应、超时、向量索引区分 | `backend/src/config.rs`、`backend/src/providers.rs`、`backend/tests/api.rs` |
| 文档解析、OCR 与视觉索引 | 文本编码、多种文件格式、分段限制、图片识别、错误处理、文件变化及重启复用 | `backend/src/extract.rs`、`backend/tests/ocr.rs`、`backend/tests/vision.rs` |
| 文档索引与文件监听 | 持久化、增量更新、目录变化、删除、分段限制、索引重建、异常恢复 | `backend/src/core.rs`、`backend/src/monitor.rs`、`backend/tests/directory_scope.rs` |
| 向量索引与检索 | 批量生成、模型切换、重新生成、目录和扩展名过滤、经典与混合检索、重排 | `backend/tests/embedding_worker.rs`、`backend/tests/api.rs`、`backend/tests/directory_scope.rs` |
| 对话与来源 | 对话历史、目录范围、流式响应、取消生成、错误信息、引用、搜索与预览 | `backend/src/conversations.rs`、`backend/tests/api.rs`、`frontend/tests/ui.spec.ts` |
| 文件管理及恢复 | 上传、下载、重命名、复制、移动、删除、回收站、编辑、文件属性、权限及恢复 | `backend/tests/file_management.rs`、`backend/tests/recovery.rs`、`frontend/tests/file-manager.spec.ts` |
| 原始文件预览 | PDF、Word、Excel、PowerPoint、图片、文件身份校验、分页及导航、版式预览 | `backend/tests/layout_preview.rs`、`backend/tests/office_preview.rs`、`backend/tests/vision.rs`、`frontend/tests/ui.spec.ts` |
| MCP 接入 | HTTP 与 stdio 检索接口、工具列表、连接配置 | `backend/tests/api.rs`、`frontend/tests/ui.spec.ts`、`frontend/scripts/check-live-app.mjs` |
| 浏览器界面 | 文件检索、对话、模型设置、文件管理、预览、深浅主题、键盘操作、响应式布局、错误提示 | `frontend/tests/ui.spec.ts`、`frontend/tests/review.spec.ts`、`frontend/tests/file-manager.spec.ts` |
| 构建与发布 | 三平台原生程序、Docker、资源内嵌、归档解压、版本及 SHA-256 校验、模型验证程序选择 | `scripts/test_release.py`、`scripts/test_verification_binary.py`、`.github/workflows/ci.yml` |

## 执行命令

在仓库根目录执行：

```bash
python -m unittest discover -s scripts -p test_release.py
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
npm --prefix frontend ci
npm --prefix frontend test
npm --prefix frontend run build
(cd frontend && npx playwright install chromium && npm run test:e2e)
cargo build --release --locked
npm --prefix frontend run test:live
```

Linux 另执行 `python -m unittest discover -s scripts -p test_verification_binary.py`。OCR、Office 版式预览依赖和容器测试配置见 `.github/workflows/ci.yml`；真实模型测试方法见 [真实模型 MRAG 验证](real-model-verification.md)。

## 审查要求

每次修改功能后，检查相关 API 的正常响应及错误响应，补充可复现的回归测试。涉及界面时，检查桌面和移动端的控件排列、文字换行、滚动区域、遮挡、焦点、主题、加载及失败状态，并查看浏览器测试生成的截图。发布前核对实际程序的三平台构建测试、两种 Docker 构建配置和真实模型测试结果。测试结果以对应提交的 Actions 运行记录为准。

## 维护新增回归边界

| 范围 | 检查与证据来源 |
| --- | --- |
| 缩略图 | `thumbnail_cache::tests`（事务与锁生命周期、并行拒绝、重开、容量、损坏隔离）；`thumbnail::tests`（JPEG/PNG完整解码及边界）；`backend/tests/office_preview.rs`（坏候选后选有效内嵌图的实际HTTP入口） |
| 文件管理 | `backend/tests/file_management.rs`；新资料库即使 watch=false 仍有启动时的首次后台reconcile，等两个测试根完成后才核对复制操作产生的索引任务，不移除原断言 |
| 文件历史与Synology | `backend/src/file_history.rs`、`backend/src/synology.rs` 模块生成测试，`.github/workflows/verify-synology.yml` 三平台；真实NAS登录、卷原生CoW/VSS支持与本地生成测试必须分别记账 |
| 最终合入 | CI必须对应当前head；曾过期的frontend artifact导致旧失败任务重跑无法下载，不得误认为新代码失败或通过。保留原失败与修复后实际结果，不用局部Windows通过替代macOS验收。 |

[维护交接](maintainer-handoff.zh-CN.md)记录每次PR的提交、局部实测和完整CI边界；变更后同步更新本文及根AGENTS.md。
