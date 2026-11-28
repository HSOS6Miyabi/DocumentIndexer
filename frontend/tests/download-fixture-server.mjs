import { createServer } from 'node:http';
import { readFile } from 'node:fs/promises';

const pdf = await readFile(new URL('../../backend/test-data/sample.pdf', import.meta.url));
const fixtures = new Map([
  ['12345678-1234-4234-8234-123456789ab1', { name: 'files.zip', content: Buffer.from('zip content') }],
  ['12345678-1234-4234-8234-123456789ab2', { name: '待索引.pdf', content: pdf }],
  ['12345678-1234-4234-8234-123456789ab3', { name: '报告.txt', content: Buffer.from('old contents') }],
]);
createServer((request, response) => {
  if (request.url === '/health') return response.writeHead(200).end('ready');
  const id = request.url?.match(/^\/api\/downloads\/([0-9a-f-]+)$/)?.[1];
  const file = fixtures.get(id);
  if (request.method !== 'GET' || !file) return response.writeHead(404).end();
  response.writeHead(200, {
    'Content-Type': 'application/octet-stream',
    'Content-Disposition': "attachment; filename*=UTF-8''" + encodeURIComponent(file.name),
    'Content-Length': file.content.length,
    'Cache-Control': 'no-store',
  });
  response.end(file.content);
}).listen(19140, '127.0.0.1');
