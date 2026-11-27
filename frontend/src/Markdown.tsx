import ReactMarkdown from 'react-markdown';
import remarkGfm from 'remark-gfm';
interface MarkdownNode {
  type: string;
  value?: string;
  url?: string;
  children?: MarkdownNode[];
}
function citationLinks() {
  return (tree: MarkdownNode) => {
    function visit(node: MarkdownNode) {
      if (!node.children || ['code', 'inlineCode', 'link', 'linkReference'].includes(node.type))
        return;
      node.children = node.children.flatMap((child) => {
        if (child.type !== 'text' || !child.value) {
          visit(child);
          return [child];
        }
        const result: MarkdownNode[] = [];
        const regex = /\[(\d{1,3})\]/g;
        let start = 0;
        let match;
        while ((match = regex.exec(child.value))) {
          if (match.index > start)
            result.push({ type: 'text', value: child.value.slice(start, match.index) });
          result.push({
            type: 'link',
            url: `#source-${match[1]}`,
            children: [{ type: 'text', value: match[1] }],
          });
          start = match.index + match[0].length;
        }
        if (start === 0) return [child];
        if (start < child.value.length)
          result.push({ type: 'text', value: child.value.slice(start) });
        return result;
      });
    }
    visit(tree);
  };
}
export default function Markdown({
  children,
  onCitation,
  sourceCount,
}: {
  children: string;
  onCitation?: (index: number) => void;
  sourceCount?: number;
}) {
  return (
    <div className="markdown">
      <ReactMarkdown
        remarkPlugins={[remarkGfm, citationLinks]}
        components={{
          a({ href, children }) {
            const match = /^#source-(\d+)$/.exec(href || '');
            if (match) {
              const index = Number(match[1]) - 1;
              return index >= 0 && index < (sourceCount || 0) ? (
                <button
                  className="citation"
                  title={`查看来源 ${index + 1}`}
                  aria-label={`查看来源 ${index + 1}`}
                  onClick={() => onCitation?.(index)}
                >
                  {children}
                </button>
              ) : (
                <span>[{children}]</span>
              );
            }
            return (
              <a href={href} target="_blank" rel="noopener noreferrer">
                {children}
              </a>
            );
          },
          pre({ children }) {
            return <pre tabIndex={0}>{children}</pre>;
          },
        }}
      >
        {children}
      </ReactMarkdown>
    </div>
  );
}
