# DocumentIndexer 维护速查

先读 [详细维护交接](docs/maintainer-handoff.zh-CN.md)，再看 [使用入口](README.md)、[架构](docs/architecture.md)、[API](docs/api.md)、[模型配置](docs/providers.md)、[文件管理](docs/file-management.md)、[测试](docs/verification.md)、[真实模型测试](docs/real-model-verification.md) 和 [发布记录](docs/releases/)。

- Rust + React/TypeScript：先构建 frontend，再构建嵌入资源的后端；默认回环单用户。数据库/文件/模型权限由后端检查，凭据不回显、不记录，不自动访问真实账号。勿擅启/修改生产服务或CloudSync的其他项目代码。
- SQLite可恢复源、Tantivy/HNSW索引和通知不等价；离线根保留索引，目录过滤先于截取，旧embedding任务禁止写新分段；真实文件操作与索引更新独立于监听设置。
- 文件写入先独立校验真实路径/对象身份、权限和冲突，跨平台no-replace、链接与恢复副本不可误删。缩略图绑定身份/版本/权限、独占cache修复、不碰全文索引；真实平台支持与生成测试分开。
- 2026-12-30：#26合入37a4795b（16/16检查通过），#25合入4057b44（13/13检查通过）；当前开放PR 0。最终组合main CI、已发布资产及真实环境边界见详细交接。不要把源码存在、生成测试、局部平台通过或发布tag当生产验收。只需要针对未验当前提交补测，不重复已有证据；实测记录commit/CI/产物SHA及适用范围。
- **每次维护都同步更新详细文档和本AGENTS.md**：接口、目录、行为、用户关键约束、安全与兼容边界、验收状态、实际下一步；保留历史，AGENTS只做索引和速查，不堆全部细节。
