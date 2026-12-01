from pathlib import Path
import re


def edit(path, old, new):
    p = Path(path)
    text = p.read_text()
    if text.count(old) != 1:
        raise ValueError(f'Unexpected source in {path}: {old}')
    p.write_text(text.replace(old, new))

edit('backend/Cargo.toml', 'version = "0.1.13"', 'version = "0.1.14"')
edit('backend/Cargo.toml', 'pdf-extract = ', 'png = "0.17"\npdf-extract = ')
for p in ('frontend/package.json','frontend/package-lock.json'):
    path=Path(p); s=path.read_text(); count=s.count('"version": "0.1.13"'); assert count == (1 if p.endswith('/package.json') else 2); path.write_text(s.replace('"version": "0.1.13"','"version": "0.1.14"'))
edit('backend/src/core.rs', 'crate::vision::chunk_spec(&chunk_spec, model, config.indexing.vision.max_images)', '''let spec = crate::vision::chunk_spec(&chunk_spec, model, config.indexing.vision.max_images);
                if extension == "pdf" { format!("{spec}:white-pages-v1") } else { spec }''')
file='backend/src/vision.rs'
edit(file,'struct Analyzer<', '''/// Inspect the RGB or grayscale raster produced by pdftoppm, one row at a time.
fn white_pdf_page(bytes: &[u8]) -> Result<bool> {
    let mut image = png::Decoder::new(Cursor::new(bytes)).read_info()?;
    let info = image.info();
    ensure!(info.width <= 1600 && info.height <= 1600, "PDF 页面图像尺寸超出限制");
    if !matches!(image.output_color_type(), (png::ColorType::Rgb | png::ColorType::Grayscale, png::BitDepth::Eight)) || info.interlaced {
        return Ok(false);
    }
    while let Some(row) = image.next_row()? {
        if row.data().iter().any(|channel| *channel != 255) { return Ok(false); }
    }
    Ok(true)
}

struct Analyzer<''')
edit(file,'            self.image(&format!("PDF 第 {index} 页"), &bytes).await?;', '''            if !white_pdf_page(&bytes)? {
                self.image(&format!("PDF 第 {index} 页"), &bytes).await?;
            }''')
edit(file,'    #[test]\n    fn image_signature_and_model_configuration()', '''    #[test]
    fn rendered_pdf_pages_preserve_even_one_faint_pixel() {
        for (color, channels) in [(png::ColorType::Rgb, 3), (png::ColorType::Grayscale, 1)] {
            for last in [255, 254, 0] {
                let mut pixels = vec![255; 7 * 4 * channels];
                *pixels.last_mut().unwrap() = last;
                let mut data = Vec::new();
                let mut encoder = png::Encoder::new(&mut data, 7, 4);
                encoder.set_color(color);
                encoder.set_depth(png::BitDepth::Eight);
                encoder.write_header().unwrap().write_image_data(&pixels).unwrap();
                assert_eq!(white_pdf_page(&data).unwrap(), last == 255);
            }
        }
        assert!(white_pdf_page(b"not a PNG").is_err());
    }

    #[test]
    fn image_signature_and_model_configuration()''')
p='scripts/verify_real_mrag.py'
edit(p, "                if args.ui_script:\n", '''                if tuple(map(int, status['version'].split('.'))) >= (0, 1, 14):
                    pdf_hits = application.request('/search', {'query': '图片', 'mode': 'vector', 'extensions': ['pdf'], 'top_k': 30})['results']
                    locations = [(hit['title'], hit['visual_source']) for hit in pdf_hits if hit.get('visual_source')]
                    expected_locations = [(f'sample-{subject}.pdf', 'PDF 第 2 页') for subject in QUERIES]
                    check(sorted(locations) == sorted(expected_locations), f'Unexpected PDF visual chunks: {locations}')
                    report['pdf_visual_chunks'] = locations
                    report['checks'].append('blank PDF pages have no visual chunks; each illustrated page remains searchable')
                if args.ui_script:
''')
readme=Path('README.md'); readme.write_text(readme.read_text().replace('document-indexer-0.1.13-', 'document-indexer-0.1.14-'))
Path('docs/releases/v0.1.14.md').write_text('''# DocumentIndexer 0.1.14

- 分析 PDF 时跳过渲染后完全空白的页面，不向视觉模型发送这些页面，也不为其建立图片语义索引。带有浅色细线、文字或图像的页面仍按原页码处理。
- 升级后，程序在下次扫描资料库时更新已启用视觉索引的 PDF。独立图片及其他文档沿用原有索引。
''')
path=Path('docs/real-model-verification.md'); text=path.read_text().replace('默认校验 v0.1.13 Linux 发行包', '默认校验当前版本的 Linux 发行包').replace('修改验证脚本或工作流时自动执行','主分支完成构建及发布后自动执行');text=text.replace('PDF 检索结果记录第二页。','PDF 检索结果记录第二页。自 v0.1.14 起，还检查每份 PDF 的视觉索引只包含有图的第二页。');path.write_text(text)
p='.github/workflows/real-mrag.yml'; x=Path(p).read_text().replace('        default: v0.1.13','        default: v0.1.14');x=re.sub(r'  push:\n.*?\n\npermissions:', '''  workflow_run:
    workflows: ['Build and test']
    branches: [main]
    types: [completed]

permissions:''',x,flags=re.S);x=x.replace('  verify:\n', '''  verify:
    if: github.event_name == 'workflow_dispatch' || (github.event.workflow_run.conclusion == 'success' && github.event.workflow_run.event != 'pull_request' && github.event.workflow_run.head_repository.full_name == github.repository)
''').replace("      RELEASE_TAG: ${{ inputs.release_tag || 'v0.1.13' }}", "      RELEASE_TAG: ${{ inputs.release_tag }}").replace('      - uses: actions/checkout@v4\n','''      - uses: actions/checkout@v4
        with:
          ref: ${{ github.event.workflow_run.head_sha || github.sha }}
          persist-credentials: false
''').replace('          [[ "$RELEASE_TAG"', '''          if [[ -z "$RELEASE_TAG" ]]; then
            RELEASE_TAG=v$(python -c 'import tomllib; print(tomllib.load(open("backend/Cargo.toml", "rb"))["package"]["version"])')
          fi
          [[ "$RELEASE_TAG"''');Path(p).write_text(x)
