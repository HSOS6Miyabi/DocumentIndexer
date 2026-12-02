#!/usr/bin/env python3
"""Evaluate Chinese chart retrieval with a local Ollama vision and embedding service."""
from __future__ import annotations

import argparse
import hashlib
import json
from pathlib import Path
import subprocess
import tempfile
from urllib.request import urlopen

from verify_real_mrag import Application, check, model_config

QUERIES = (
    ('按年份持续上升的销售额曲线', 'sample-02.png'),
    ('按年份持续下降的销售额曲线', 'sample-01.png'),
)


def create_samples(directory: Path, font_path: Path) -> None:
    from PIL import Image, ImageDraw, ImageFont

    directory.mkdir()
    font = ImageFont.truetype(str(font_path), 23)
    for index, values in enumerate(((90, 55, 25), (25, 55, 90)), 1):
        image = Image.new('RGB', (624, 420), 'white')
        draw = ImageDraw.Draw(image)
        draw.text((120, 12), 'Annual sales (million USD)', font=font, fill='#111111')
        draw.line([(85, 70), (85, 330), (565, 330)], fill='#111111', width=3)
        points = [(x, 325 - int(value * 2.55)) for x, value in zip((116, 315, 515), values)]
        draw.line(points, fill='#19418b', width=6)
        for i, ((x, y), value) in enumerate(zip(points, values)):
            draw.ellipse((x-6, y-6, x+6, y+6), fill='#19418b')
            draw.text((x-14, y-32), str(value), font=font, fill='#111111')
            draw.text((x-29, 344), str(2023+i), font=font, fill='#111111')
        image.save(directory / f'sample-{index:02}.png')


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--binary', type=Path, required=True)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--vision-model', default='docindexer-vision')
    parser.add_argument('--font', type=Path,
                        default=Path('/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf'))
    parser.add_argument('--min-top1', type=int, choices=range(5), default=4)
    args = parser.parse_args()
    binary = args.binary.resolve()
    output = args.output.resolve()
    output.mkdir(parents=True, exist_ok=False)
    report = {'ok': False, 'queries': [], 'samples': {},
              'version': subprocess.check_output([str(binary), '--version'], text=True).strip(),
              'binary_sha256': hashlib.sha256(binary.read_bytes()).hexdigest()}
    endpoint = 'http://127.0.0.1:11434'
    try:
        for path in ('version', 'tags'):
            with urlopen(endpoint + '/api/' + path, timeout=30) as response:
                report[path] = json.load(response)
        with tempfile.TemporaryDirectory(prefix='document-indexer-chart-') as temporary:
            directory = Path(temporary)
            samples = output / 'samples'
            create_samples(samples, args.font)
            app = Application(binary, directory / 'data', output)
            try:
                app.start()
                config = app.request('/config')
                vision = model_config('chart', 'ollama', endpoint + '/api/chat')
                vision.update(model=args.vision_model, timeout_secs=240,
                              parameters={'options': {'temperature': 0, 'num_predict': 240,
                                                       'num_ctx': 4096, 'seed': 931}})
                embedding = model_config('embedding', 'openai_embeddings',
                                         endpoint + '/v1/embeddings', 'embedding')
                embedding.update(model='qwen3-embedding:0.6b', timeout_secs=240)
                config['models'] = [vision, embedding]
                config['indexing']['vision']['model_id'] = 'chart'
                config['indexing']['watch_enabled'] = False
                config['rag']['embedding_model_id'] = 'embedding'
                app.request('/config', config, 'PUT')
                app.request('/roots', {'name': 'Charts', 'path': str(samples), 'watch': False})
                report['indexed_status'] = app.ready(2)
                for query, expected in QUERIES:
                    for mode in ('vector', 'hybrid'):
                        result = app.request('/search', {'query': query, 'mode': mode, 'top_k': 2})
                        hits = result['results']
                        check(len(hits) == 2 and all(h.get('visual_source') == '原始图片' for h in hits),
                              f'Incomplete visual search results: {query}/{mode}')
                        report['queries'].append({'query': query, 'mode': mode,
                            'expected': expected, 'ranked': [h['title'] for h in hits],
                            'top1_correct': hits[0]['title'] == expected, 'warnings': result['warnings']})
                        for hit in hits:
                            report['samples'][hit['title']] = hit['text']
                report['top1_correct'] = sum(item['top1_correct'] for item in report['queries'])
                report['observed_queries'] = len(report['queries'])
                check(report['top1_correct'] >= args.min_top1, 'Chart retrieval accuracy below threshold')
                report['ok'] = True
            finally:
                app.stop()
    finally:
        (output / 'ollama-charts.json').write_text(
            json.dumps(report, ensure_ascii=False, indent=2), encoding='utf-8')
    print(json.dumps({'ok': report['ok'], 'top1_correct': report['top1_correct'],
                      'observed_queries': report['observed_queries']}))


if __name__ == '__main__':
    main()
