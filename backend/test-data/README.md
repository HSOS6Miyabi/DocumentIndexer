# Document extraction fixtures

The legacy Office binary fixtures are from Apache POI's public test-data corpus (Apache License 2.0):

- `legacy.doc`: [test-data/document/simple.doc](https://github.com/apache/poi/blob/trunk/test-data/document/simple.doc), Git blob ac0384ac25269d12d778a0d65ce48e74e0541462.
- `legacy.ppt`: [test-data/slideshow/SampleShow.ppt](https://github.com/apache/poi/blob/trunk/test-data/slideshow/SampleShow.ppt), Git blob 556f4c4e1f7ad2aca89bc82b59f8c451c84caeae.

- `legacy.xls`: [test-data/spreadsheet/chinese-provinces.xls](https://github.com/apache/poi/blob/trunk/test-data/spreadsheet/chinese-provinces.xls), Git blob 59e8094225e5950c0121f4f0d834131b48290e3c.
- `legacy-formula.xls`: [test-data/spreadsheet/SimpleWithFormula.xls](https://github.com/apache/poi/blob/trunk/test-data/spreadsheet/SimpleWithFormula.xls), Git blob 758b341906cdcabb9268da2629c56a5560900aa3.

Apache POI is a project of the Apache Software Foundation. The other sample documents exercise Unicode and document extraction.

- `ocr-sample.png`: synthetic raster containing Chinese and English text.
- `ocr-mixed.pdf`: two-page synthetic PDF, with a native text page and the raster sample on the second page.

- `ocr-same-page.pdf`: synthetic PDF with a native text line and the raster sample on the same page.
