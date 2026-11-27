import { useState } from 'react';
import {
  ArrowUpRight,
  BookOpen,
  Check,
  Code2,
  Database,
  FileSearch,
  Network,
  Plug,
  Terminal,
} from 'lucide-react';
import { CopyButton, PageHeader } from './ui';
export default function McpView() {
  const [transport, setTransport] = useState<'http' | 'stdio'>('http');
  const origin = window.location.port === '5173' ? 'http://127.0.0.1:9140' : window.location.origin;
  const http = JSON.stringify(
    { mcpServers: { 'document-indexer': { url: `${origin}/mcp` } } },
    null,
    2,
  );
  const stdio = JSON.stringify(
    {
      mcpServers: {
        'document-indexer': { command: 'document-indexer', args: ['mcp', '--server-url', origin] },
      },
    },
    null,
    2,
  );
  const tools = [
    {
      name: 'search_documents',
      icon: FileSearch,
      label: '搜索文档',
      description: '选择经典、向量或混合检索，返回片段、评分和来源。',
    },
    {
      name: 'read_document',
      icon: BookOpen,
      label: '读取文档',
      description: '根据已索引文档的 ID 读取正文，了解更多上下文。',
    },
    {
      name: 'list_libraries',
      icon: Database,
      label: '列出资料库',
      description: '获取可检索的目录及各目录的索引状态。',
    },
    {
      name: 'get_index_status',
      icon: Network,
      label: '查看索引状态',
      description: '获取文件数、片段数与当前处理进度。',
    },
  ];
  return (
    <div className="page-scroll">
      <div className="page-content mcp-page">
        <PageHeader
          eyebrow="CONNECTED INTELLIGENCE"
          title="把知识库带到其他助手"
          description="通过 MCP，让你常用的大模型直接检索自己的文档。"
        />
        <div className="mcp-hero">
          <div className="integration-icon">
            <Plug size={31} />
          </div>
          <div>
            <span className="eyebrow">MODEL CONTEXT PROTOCOL</span>
            <h2>同一份资料，更多种用法。</h2>
            <p>
              在支持 MCP 的客户端中添加 DocumentIndexer，
              <br />
              即可使用这套知识库的检索与阅读能力。
            </p>
          </div>
          <span className="mcp-badge">
            <Check size={12} />
            只读工具
          </span>
        </div>
        <section className="settings-section">
          <div className="section-label">
            <h2>连接配置</h2>
            <span className="status-badge">
              <span />
              本地服务
            </span>
          </div>
          <div className="transport-tabs">
            <button
              className={transport === 'http' ? 'active' : ''}
              onClick={() => setTransport('http')}
            >
              <Network size={15} />
              Streamable HTTP
            </button>
            <button
              className={transport === 'stdio' ? 'active' : ''}
              onClick={() => setTransport('stdio')}
            >
              <Terminal size={15} />
              stdio
            </button>
          </div>
          <p>
            {transport === 'http'
              ? '在客户端中添加 MCP 服务地址。需要 JSON 配置的客户端，可以参考以下配置。'
              : '先启动 DocumentIndexer 服务，再配置 stdio 客户端。command 可替换为可执行文件的完整路径。'}
          </p>
          <div className="code-block">
            <div>
              <span>{transport === 'http' ? 'mcp.json' : 'stdio.json'}</span>
              <CopyButton text={transport === 'http' ? http : stdio} label="复制配置" />
            </div>
            <pre>{transport === 'http' ? http : stdio}</pre>
          </div>
          <div className="endpoint-row">
            <span>MCP 地址</span>
            <code>{origin}/mcp</code>
            <CopyButton text={`${origin}/mcp`} label="复制地址" />
          </div>
          <p className="field-hint">
            服务启用访问令牌时，HTTP 客户端需发送 Authorization: Bearer 令牌。stdio 可通过
            DOCUMENT_INDEXER_TOKEN 环境变量传入令牌。
          </p>
        </section>
        <section>
          <div className="section-heading">
            <h2>可用工具</h2>
            <span>与界面使用相同的索引</span>
          </div>
          <div className="mcp-tools">
            {tools.map((tool) => (
              <div key={tool.name}>
                <tool.icon size={20} />
                <h3>{tool.label}</h3>
                <code>{tool.name}</code>
                <p>{tool.description}</p>
              </div>
            ))}
          </div>
        </section>
        <a
          className="mcp-doc-link"
          href="https://modelcontextprotocol.io/"
          target="_blank"
          rel="noopener noreferrer"
        >
          <Code2 size={17} />
          <span>查看 MCP 协议文档</span>
          <ArrowUpRight size={15} />
        </a>
      </div>
    </div>
  );
}
