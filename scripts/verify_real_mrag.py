#!/usr/bin/env python3
"""Verify a DocumentIndexer executable with local, pretrained vision and embedding models."""
from __future__ import annotations

import argparse
import base64
from contextlib import contextmanager
import hashlib
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import io
import json
import os
from pathlib import Path
import re
import secrets
import shutil
import subprocess
import tempfile
import threading
import time
from urllib.error import HTTPError
from urllib.parse import urlencode
from urllib.request import Request, urlopen
import zipfile

VISION_MODEL = 'Salesforce/blip-image-captioning-base'
VISION_REVISION = '82a37760796d32b1411fe092ab5d4e227313294b'
EMBEDDING_MODEL = 'sentence-transformers/paraphrase-multilingual-MiniLM-L12-v2'
EMBEDDING_REVISION = 'e8f8c211226b894fcb81acc59f3b34ba3efd5f42'
QUERIES = {'01': '一只猫', '02': '一杯咖啡', '03': '一枚正在发射的火箭'}
FORMATS = ('png', 'jpg', 'webp', 'gif', 'docx', 'pptx', 'xlsx', 'pdf', 'odt', 'epub')
MAX_REQUEST_BYTES = 20 * 1024 * 1024
LONG_EPUB_ASSET = 'images/' + 'nested-directory/' * 40 + 'image.png'


def check(condition: bool, message: str) -> None:
    if not condition:
        raise AssertionError(message)


def image_bytes(body: dict) -> bytes:
    """Decode the sole image in the five supported vision request envelopes."""
    found = []
    def visit(value):
        if isinstance(value, dict):
            if value.get('type') == 'base64' and isinstance(value.get('data'), str):
                found.append(base64.b64decode(value['data'], validate=True))
                return
            for key, item in value.items():
                if key == 'images' and isinstance(item, list):
                    found.extend(base64.b64decode(image, validate=True) for image in item)
                else:
                    visit(item)
        elif isinstance(value, list):
            for item in value:
                visit(item)
        elif isinstance(value, str) and value.startswith('data:image/'):
            header, content = value.split(',', 1)
            check(header.endswith(';base64'), 'Expected a base64 image')
            found.append(base64.b64decode(content, validate=True))
    visit(body)
    check(len(found) == 1, f'Expected one image, received {len(found)}')
    return found[0]


class Models:
    """Run pretrained weights on CPU; expected answers are not used by this adapter."""
    def __init__(self):
        import torch
        from transformers import AutoModel, AutoTokenizer, BlipForConditionalGeneration, BlipProcessor
        torch.set_num_threads(min(4, os.cpu_count() or 1))
        torch.manual_seed(0)
        self.torch = torch
        self.processor = BlipProcessor.from_pretrained(VISION_MODEL, revision=VISION_REVISION)
        self.vision = BlipForConditionalGeneration.from_pretrained(VISION_MODEL, revision=VISION_REVISION).eval()
        self.tokenizer = AutoTokenizer.from_pretrained(EMBEDDING_MODEL, revision=EMBEDDING_REVISION)
        self.embedding = AutoModel.from_pretrained(EMBEDDING_MODEL, revision=EMBEDDING_REVISION).eval()
        self.lock = threading.Lock()
        self.calls = []
        self.captions = {}

    def describe(self, raw: bytes, protocol: str) -> str:
        from PIL import Image
        started = time.monotonic()
        with Image.open(io.BytesIO(raw)) as source:
            image = source.convert('RGB')
        key = hashlib.sha256(str(image.size).encode() + image.tobytes()).hexdigest()
        with self.lock, self.torch.inference_mode():
            cached = key in self.captions
            if not cached:
                inputs = self.processor(images=image, return_tensors='pt')
                tokens = self.vision.generate(**inputs, max_new_tokens=48, do_sample=False)
                self.captions[key] = self.processor.decode(tokens[0], skip_special_tokens=True).strip()
            text = self.captions[key]
            check(bool(text), 'The vision model returned no caption')
            self.calls.append({'protocol': protocol, 'image_sha256': hashlib.sha256(raw).hexdigest(),
                               'caption': text, 'cached': cached,
                               'seconds': round(time.monotonic() - started, 3)})
            return text

    def embed(self, texts: list[str]) -> list[list[float]]:
        with self.lock, self.torch.inference_mode():
            inputs = self.tokenizer(texts, padding=True, truncation=True, max_length=128, return_tensors='pt')
            states = self.embedding(**inputs).last_hidden_state
            mask = inputs['attention_mask'].unsqueeze(-1).to(states.dtype)
            vectors = (states * mask).sum(1) / mask.sum(1).clamp(min=1)
            return self.torch.nn.functional.normalize(vectors, p=2, dim=1).tolist()


@contextmanager
def model_server(models):
    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def do_POST(self):
            try:
                length = int(self.headers.get('Content-Length', '0'))
                check(0 < length <= MAX_REQUEST_BYTES, 'Invalid request length')
                body = json.loads(self.rfile.read(length))
                if self.path == '/embeddings':
                    texts = body['input']
                    if isinstance(texts, str):
                        texts = [texts]
                    check(isinstance(texts, list) and 0 < len(texts) <= 64, 'Invalid embedding batch')
                    output = {'data': [{'index': index, 'embedding': vector}
                                       for index, vector in enumerate(models.embed(texts))]}
                else:
                    text = models.describe(image_bytes(body), self.path)
                    if self.path == '/responses':
                        output = {'output': [{'type': 'message', 'content': [{'type': 'output_text', 'text': text}]}]}
                    elif self.path == '/anthropic':
                        output = {'content': [{'type': 'text', 'text': text}], 'stop_reason': 'end_turn'}
                    elif self.path == '/ollama':
                        output = {'message': {'role': 'assistant', 'content': text}, 'done': True}
                    elif self.path == '/custom':
                        output = {'caption': text}
                    else:
                        check(self.path == '/vision', 'Unknown endpoint')
                        output = {'choices': [{'message': {'content': text}, 'finish_reason': 'stop'}]}
                data = json.dumps(output).encode()
                self.send_response(200)
            except Exception as error:
                data = json.dumps({'error': str(error)}).encode()
                self.send_response(500)
            self.send_header('Content-Type', 'application/json')
            self.send_header('Content-Length', str(len(data)))
            self.end_headers()
            self.wfile.write(data)
    server = ThreadingHTTPServer(('127.0.0.1', 0), Handler)
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    try:
        yield f'http://127.0.0.1:{server.server_port}'
    finally:
        server.shutdown()
        server.server_close()
        thread.join(timeout=10)


def make_samples(directory: Path, long_asset_paths: bool = False) -> list[dict]:
    from PIL import Image
    from skimage import data
    from docx import Document
    from docx.shared import Inches
    from pptx import Presentation
    from pptx.util import Inches as SlideInches
    from openpyxl import Workbook
    from openpyxl.drawing.image import Image as SheetImage
    samples = []
    directory.mkdir(parents=True)
    for number, pixels in zip(QUERIES, (data.chelsea(), data.coffee(), data.rocket())):
        image = Image.fromarray(pixels).convert('RGB')
        stem = 'sample-' + number
        png = directory / (stem + '.png')
        image.save(png)
        image.save(directory / (stem + '.jpg'), quality=95)
        image.save(directory / (stem + '.webp'), lossless=True)
        image.save(directory / (stem + '.gif'))
        document = Document()
        document.add_paragraph('Visual sample')
        document.add_picture(str(png), width=Inches(5))
        document.save(directory / (stem + '.docx'))
        presentation = Presentation()
        slide = presentation.slides.add_slide(presentation.slide_layouts[6])
        slide.shapes.add_picture(str(png), SlideInches(1), SlideInches(1), width=SlideInches(7))
        presentation.save(directory / (stem + '.pptx'))
        workbook = Workbook()
        workbook.active['A1'] = 'Visual sample'
        workbook.active.add_image(SheetImage(str(png)), 'A3')
        workbook.save(directory / (stem + '.xlsx'))
        # Keep the subject on page 2 to exercise source-page navigation.
        Image.new('RGB', image.size, 'white').save(directory / (stem + '.pdf'),
                                                 save_all=True, append_images=[image])
        with zipfile.ZipFile(directory / (stem + '.odt'), 'w', zipfile.ZIP_DEFLATED) as archive:
            archive.writestr('mimetype', 'application/vnd.oasis.opendocument.text', compress_type=zipfile.ZIP_STORED)
            archive.writestr('content.xml', '<?xml version="1.0"?><office:document-content '
                'xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" '
                'xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0" '
                'xmlns:draw="urn:oasis:names:tc:opendocument:xmlns:drawing:1.0" '
                'xmlns:xlink="http://www.w3.org/1999/xlink" '
                'xmlns:svg="urn:oasis:names:tc:opendocument:xmlns:svg-compatible:1.0" office:version="1.2">'
                '<office:body><office:text><text:p>Visual sample</text:p><text:p>'
                '<draw:frame draw:name="Image" text:anchor-type="as-char" svg:width="15cm" svg:height="10cm">'
                '<draw:image xlink:href="Pictures/image.png" xlink:type="simple" xlink:show="embed"/>'
                '</draw:frame></text:p></office:text></office:body></office:document-content>')
            archive.writestr('META-INF/manifest.xml', '<?xml version="1.0"?><manifest:manifest '
                'xmlns:manifest="urn:oasis:names:tc:opendocument:xmlns:manifest:1.0" manifest:version="1.2">'
                '<manifest:file-entry manifest:full-path="/" manifest:media-type="application/vnd.oasis.opendocument.text"/>'
                '<manifest:file-entry manifest:full-path="content.xml" manifest:media-type="text/xml"/>'
                '<manifest:file-entry manifest:full-path="Pictures/image.png" manifest:media-type="image/png"/>'
                '</manifest:manifest>')
            archive.write(png, 'Pictures/image.png')
        epub_asset = LONG_EPUB_ASSET if long_asset_paths else 'image.png'
        with zipfile.ZipFile(directory / (stem + '.epub'), 'w', zipfile.ZIP_DEFLATED) as archive:
            archive.writestr('mimetype', 'application/epub+zip', compress_type=zipfile.ZIP_STORED)
            archive.writestr('META-INF/container.xml', '<?xml version="1.0"?><container version="1.0" '
                'xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles>'
                '<rootfile full-path="content.opf" media-type="application/oebps-package+xml"/>'
                '</rootfiles></container>')
            archive.writestr('content.opf', '<?xml version="1.0"?><package version="2.0" unique-identifier="id" '
                'xmlns="http://www.idpf.org/2007/opf"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/">'
                f'<dc:identifier id="id">urn:uuid:sample-{number}</dc:identifier><dc:title>Visual sample</dc:title>'
                '<dc:language>en</dc:language></metadata><manifest><item id="page" href="page.xhtml" '
                f'media-type="application/xhtml+xml"/><item id="image" href="{epub_asset}" media-type="image/png"/>'
                '<item id="toc" href="toc.ncx" media-type="application/x-dtbncx+xml"/></manifest>'
                '<spine toc="toc"><itemref idref="page"/></spine></package>')
            archive.writestr('page.xhtml', '<html xmlns="http://www.w3.org/1999/xhtml"><head><title>Visual sample</title>'
                f'</head><body><p>Visual sample</p><img src="{epub_asset}" alt="Visual sample"/></body></html>')
            archive.writestr('toc.ncx', '<ncx xmlns="http://www.daisy.org/z3986/2005/ncx/" version="2005-1">'
                '<head/><docTitle><text>Visual sample</text></docTitle><navMap><navPoint id="page" playOrder="1">'
                '<navLabel><text>Visual sample</text></navLabel><content src="page.xhtml"/></navPoint></navMap></ncx>')
            archive.write(png, epub_asset)
        for extension in FORMATS:
            path = directory / f'{stem}.{extension}'
            samples.append({'file': path.name, 'subject': number, 'extension': extension,
                            'sha256': hashlib.sha256(path.read_bytes()).hexdigest()})
    return samples


class Application:
    def __init__(self, binary: Path, directory: Path, output: Path):
        self.binary, self.directory, self.output = binary, directory, output
        self.token = secrets.token_hex(32)
        self.process = None

    def start(self):
        self.log = (self.output / 'application.log').open('ab')
        environment = {key: value for key, value in os.environ.items() if not key.startswith('DOCUMENT_INDEXER_')}
        environment['DOCUMENT_INDEXER_TOKEN'] = self.token
        environment['RUST_LOG'] = 'document_indexer=info'
        self.process = subprocess.Popen([str(self.binary), 'serve', '--listen', '127.0.0.1:0',
                                         '--data-dir', str(self.directory)], env=environment,
                                        stdout=self.log, stderr=subprocess.STDOUT)
        deadline = time.monotonic() + 30
        while time.monotonic() < deadline:
            check(self.process.poll() is None, 'Application exited during startup')
            addresses = re.findall(r'http://127\.0\.0\.1:\d+', (self.output / 'application.log').read_text())
            if addresses:
                self.url = addresses[-1]
                try:
                    self.request('/status')
                    return
                except OSError:
                    pass
            time.sleep(0.1)
        raise TimeoutError('Application did not start')

    def stop(self):
        if self.process is not None:
            self.process.terminate()
            try:
                self.process.wait(timeout=20)
            except subprocess.TimeoutExpired:
                self.process.kill()
                self.process.wait(timeout=10)
            self.process = None
            self.log.close()

    def request(self, path: str, body=None, method=None, raw=False):
        request = Request(self.url + '/api' + path, data=None if body is None else json.dumps(body).encode(),
                          method=method or ('GET' if body is None else 'POST'),
                          headers={'Authorization': 'Bearer ' + self.token, 'Content-Type': 'application/json'})
        with urlopen(request, timeout=180) as response:
            content = response.read()
            return content if raw else (json.loads(content) if content else None)

    def disable_vision(self):
        config = self.request('/config')
        config['indexing']['vision']['model_id'] = None
        self.request('/config', config, 'PUT')

    def ready(self, documents=None, allowed_errors=()):
        deadline = time.monotonic() + 900
        stable = 0
        while time.monotonic() < deadline:
            status = self.request('/status')
            idle = not status['indexing'] and not status['queue_depth'] and not status['embedding_running']
            done = idle and status['embedding_pending'] == 0 and (documents is None or status['documents'] == documents)
            stable = stable + 1 if done else 0
            if stable >= 3:
                error = status['last_error']
                check(not error or error in allowed_errors, str(error))
                return status
            time.sleep(1)
        raise TimeoutError(f'Indexing did not complete: {status}; jobs={self.request("/jobs")}')


def model_config(id, protocol, endpoint, kind='llm'):
    return {'id': id, 'name': id, 'kind': kind, 'protocol': protocol, 'endpoint': endpoint,
            'model': VISION_MODEL if kind == 'llm' else EMBEDDING_MODEL, 'api_key': '',
            'headers': {}, 'parameters': {}, 'timeout_secs': 180}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--binary', type=Path, required=True)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--ui-script', type=Path)
    args = parser.parse_args()
    binary, output = args.binary.resolve(), args.output.resolve()
    check(binary.is_file(), 'Executable not found')
    output.mkdir(parents=True, exist_ok=True)
    check(not (output / 'report.json').exists(), 'Use a new output directory')
    report = {'ok': False, 'vision_model': VISION_MODEL, 'vision_revision': VISION_REVISION,
              'embedding_model': EMBEDDING_MODEL, 'embedding_revision': EMBEDDING_REVISION,
              'executable_sha256': hashlib.sha256(binary.read_bytes()).hexdigest(),
              'version': subprocess.check_output([str(binary), '--version'], text=True).strip(),
              'checks': [], 'queries': [], 'protocols': [], 'samples': [], 'captions': []}
    models = None
    try:
        models = Models()
        with tempfile.TemporaryDirectory(prefix='document-indexer-real-mrag-') as temporary, model_server(models) as provider:
            workspace = Path(temporary)
            folder = workspace / 'samples'
            version = tuple(map(int, report['version'].split()[-1].split('.')))
            long_asset_paths = version >= (0, 1, 15)
            report['samples'] = make_samples(folder, long_asset_paths=long_asset_paths)
            shutil.copytree(folder, output / 'samples')
            application = Application(binary, workspace / 'data', output)
            try:
                application.start()
                config = application.request('/config')
                protocols = [('openai_chat', '/vision'), ('openai_responses', '/responses'),
                             ('anthropic', '/anthropic'), ('ollama', '/ollama'), ('custom', '/custom')]
                config['models'] = [model_config(protocol, protocol, provider + path) for protocol, path in protocols]
                config['models'][-1].update(request_template={'model': '{{model}}', 'messages': '{{messages}}', 'stream': False}, response_path='/caption')
                config['models'].append(model_config('embedding', 'openai_embeddings', provider + '/embeddings', 'embedding'))
                config['rag']['embedding_model_id'] = 'embedding'
                config['indexing']['vision']['model_id'] = 'openai_chat'
                config['indexing']['vision']['max_images'] = 2
                config['indexing']['watch_enabled'] = False
                config = application.request('/config', config, 'PUT')
                for protocol, _ in protocols:
                    result = application.request('/providers/test', {'id': protocol, 'vision': True})
                    check(result['ok'], f'Vision protocol failed: {protocol}: {result}')
                    report['protocols'].append({'protocol': protocol, 'result': result})
                report['checks'].append('five vision request formats with pretrained caption generation')
                root = application.request('/roots', {'path': str(folder), 'name': '真实模型验证', 'watch': False})
                status = application.ready(len(report['samples']))
                report['indexed_status'] = status
                report['checks'].append('30 documents indexed with real image descriptions and real embeddings')
                for mode in ('vector', 'hybrid'):
                    for extension in FORMATS:
                        for subject, query in QUERIES.items():
                            result = application.request('/search', {'query': query, 'mode': mode, 'extensions': [extension], 'top_k': 3})
                            hits = result['results']
                            check(bool(hits), f'No results for {mode}/{extension}/{query}')
                            hit = hits[0]
                            expected = f'sample-{subject}.{extension}'
                            report['queries'].append({'query': query, 'mode': mode, 'extension': extension,
                                                      'expected': expected, 'results': hits, 'warnings': result['warnings']})
                            check(hit['title'] == expected, f'Wrong first result: {mode}/{extension}/{query}: {hits}')
                            check(bool(hit.get('visual_source')), f'Result has no visual source: {hit}')
                            if extension == 'pdf':
                                check(hit['visual_source'] == 'PDF 第 2 页', f'Wrong PDF page: {hit}')
                            if mode == 'vector':
                                if extension not in ('pdf',):
                                    embedded = extension not in ('png', 'jpg', 'webp', 'gif')
                                    params = ({'chunk': hit['chunk_id']} if long_asset_paths else {'asset': hit['visual_source']}) if embedded else {}
                                    raw = application.request('/documents/' + hit['document_id'] + '/image?' + urlencode(params), raw=True)
                                    if embedded:
                                        if extension == 'epub' and long_asset_paths:
                                            check(hit['visual_source'] == LONG_EPUB_ASSET, 'EPUB asset path changed')
                                        with zipfile.ZipFile(folder / expected) as archive:
                                            expected_raw = archive.read(hit['visual_source'])
                                    else:
                                        expected_raw = (folder / expected).read_bytes()
                                    check(raw == expected_raw, f'Image preview differs from source: {expected}')
                report['checks'].extend(['60 Chinese semantic queries rank the expected subject first',
                                         '27 original and embedded image previews match their source bytes',
                                         'PDF semantic results locate page 2'])
                if tuple(map(int, status['version'].split('.'))) >= (0, 1, 14):
                    pdf_hits = application.request('/search', {'query': '图片', 'mode': 'vector', 'extensions': ['pdf'], 'top_k': 30})['results']
                    locations = [(hit['title'], hit['visual_source']) for hit in pdf_hits if hit.get('visual_source')]
                    expected_locations = [(f'sample-{subject}.pdf', 'PDF 第 2 页') for subject in QUERIES]
                    check(sorted(locations) == sorted(expected_locations), f'Unexpected PDF visual chunks: {locations}')
                    report['pdf_visual_chunks'] = locations
                    report['checks'].append('blank PDF pages have no visual chunks; each illustrated page remains searchable')
                if long_asset_paths:
                    epub_hits = [entry['results'][0] for entry in report['queries'] if entry['extension'] == 'epub' and entry['mode'] == 'vector']
                    first, second = epub_hits[:2]
                    for params in ({'chunk': second['chunk_id']}, {'chunk': first['chunk_id'], 'asset': LONG_EPUB_ASSET}):
                        try:
                            application.request('/documents/' + first['document_id'] + '/image?' + urlencode(params), raw=True)
                        except HTTPError as error:
                            check(error.code == 400, f'Unexpected image lookup error: {error.code}')
                        else:
                            raise AssertionError('Invalid image chunk lookup succeeded')
                    report['checks'].append('complete EPUB asset paths and document-scoped image chunk lookups')
                if args.ui_script:
                    subprocess.run(['node', str(args.ui_script.resolve()), application.url, str(output)],
                                   env={**os.environ, 'DOCUMENT_INDEXER_TEST_TOKEN': application.token,
                                        'DOCUMENT_INDEXER_LONG_ASSET': '1' if long_asset_paths else '0'}, check=True, timeout=240)
                    report['checks'].append('desktop and mobile browser search and original-image preview')
                before = len(models.calls)
                application.request('/roots/' + root['id'] + '/scan', {})
                application.ready(len(report['samples']))
                check(len(models.calls) == before, 'Unchanged documents repeated vision inference')
                report['checks'].append('unchanged documents reuse the saved visual index')
                application.stop()
                application.start()
                application.ready(len(report['samples']))
                result = application.request('/search', {'query': QUERIES['01'], 'mode': 'vector', 'extensions': ['png'], 'top_k': 1})
                check(result['results'][0]['title'] == 'sample-01.png', 'Semantic index did not survive restart')
                check(len(models.calls) == before, 'Restart repeated vision inference')
                report['checks'].append('semantic index persists across restart without repeated vision requests')
                application.disable_vision()
                # Image-only PDFs have no extractable text when both OCR and vision are disabled.
                expected_errors = {str(folder / f'sample-{subject}.pdf') + ': 未提取到文本' for subject in QUERIES}
                application.ready(allowed_errors=expected_errors)
                for extension in FORMATS:
                    result = application.request('/search', {'query': QUERIES['01'], 'mode': 'vector', 'extensions': [extension], 'top_k': 10})
                    check(not any(hit.get('visual_source') for hit in result['results']),
                          f'Disabled visual indexing left stale visual results: {extension}')
                    if extension in ('png', 'jpg', 'webp', 'gif', 'pdf'):
                        check(not result['results'], f'Image-only content remains indexed: {extension}')
                result = application.request('/search', {'query': 'Visual sample', 'mode': 'keyword', 'extensions': ['docx'], 'top_k': 10})
                check({hit['title'] for hit in result['results']} == {f'sample-{subject}.docx' for subject in QUERIES},
                      'Disabling vision removed native document text')
                report['checks'].append('disabling vision removes visual results in all ten formats and preserves native text')
                report['ok'] = True
            finally:
                application.stop()
    finally:
        if models is not None:
            report['captions'] = models.calls
        (output / 'report.json').write_text(json.dumps(report, ensure_ascii=False, indent=2), encoding='utf-8')
    print(json.dumps({'ok': report['ok'], 'checks': report['checks'], 'queries': len(report['queries'])}, ensure_ascii=False, indent=2))


if __name__ == '__main__':
    main()
