import { cpSync, existsSync, mkdirSync, readFileSync, rmSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const frontend = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const dependency = join(frontend, 'node_modules', 'pdfjs-dist');
const { version } = JSON.parse(readFileSync(join(dependency, 'package.json'), 'utf8'));
const root = join(frontend, 'public', 'pdfjs');
const destination = join(root, version);
rmSync(root, { recursive: true, force: true });
mkdirSync(destination, { recursive: true });
for (const name of ['cmaps', 'standard_fonts', 'wasm', 'iccs', 'LICENSE']) {
  const source = join(dependency, name);
  if (!existsSync(source)) throw new Error('Missing PDF.js resource: ' + source);
  cpSync(source, join(destination, name), { recursive: true });
}
cpSync(join(dependency, 'legacy', 'build', 'pdf.worker.min.mjs'), join(destination, 'pdf.worker.min.mjs'));
