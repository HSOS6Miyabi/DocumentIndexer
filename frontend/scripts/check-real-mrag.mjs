import assert from 'node:assert/strict';
import { mkdir, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { chromium, expect } from '@playwright/test';

const [url, output] = process.argv.slice(2);
assert.ok(url && output && process.env.DOCUMENT_INDEXER_TEST_TOKEN);
const screenshots = join(output, 'screenshots');
await mkdir(screenshots, { recursive: true });
const browser = await chromium.launch();
const checks = [];
try {
  for (const width of [390, 1440]) {
    for (const theme of ['light', 'dark']) {
      const page = await browser.newPage({ viewport: { width, height: 960 }, locale: 'zh-CN' });
      const errors = [];
      page.on('pageerror', (error) => errors.push(error.message));
      await page.addInitScript(({ token }) => {
        sessionStorage.setItem('document-indexer-token', token);
      }, { token: process.env.DOCUMENT_INDEXER_TEST_TOKEN });
      await page.goto(url);
      const navigationButton = page.getByRole('button', { name: '打开导航', exact: true });
      if (await navigationButton.isVisible()) await navigationButton.click();
      const themeButton = page.getByRole('button', { name: theme === 'dark' ? '切换深色模式' : '切换浅色模式', exact: true });
      if (await themeButton.isVisible()) await themeButton.click();
      await page.getByRole('navigation').getByRole('button', { name: '搜索文件', exact: true }).click();
      await page.getByRole('button', { name: '向量检索', exact: true }).click();
      await page.getByRole('textbox', { name: '搜索内容', exact: true }).fill('一只猫');
      await page.getByRole('textbox', { name: '文件类型筛选', exact: true }).fill('png');
      await page.getByRole('button', { name: '搜索', exact: true }).click();
      await expect(page.locator('.search-result').first()).toContainText('sample-01.png');
      assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth));
      await page.screenshot({ path: join(screenshots, `${width}-${theme}-search.png`), animations: 'disabled', fullPage: true });
      await page.locator('.search-result').first().click();
      await page.getByRole('complementary', { name: '来源预览', exact: true }).getByRole('button', { name: '图片预览', exact: true }).click();
      const preview = page.getByRole('dialog', { name: '图片预览', exact: true });
      await expect(preview.getByRole('region', { name: '图片内容', exact: true }).locator('img')).toBeVisible();
      await expect.poll(() => preview.getByRole('region', { name: '图片内容', exact: true }).locator('img').evaluate((image) => image.naturalWidth)).toBeGreaterThan(0);
      await page.screenshot({ path: join(screenshots, `${width}-${theme}-image.png`), animations: 'disabled' });
      await page.getByRole('button', { name: '关闭图片预览', exact: true }).click();
      await page.getByRole('button', { name: '关闭来源预览', exact: true }).click();
      await page.getByRole('textbox', { name: '文件类型筛选', exact: true }).fill('docx');
      await page.getByRole('button', { name: '搜索', exact: true }).click();
      await expect(page.locator('.search-result').first()).toContainText('sample-01.docx');
      await page.locator('.search-result').first().click();
      await page.getByRole('button', { name: '查看内嵌图片', exact: true }).click();
      await expect(preview.getByRole('region', { name: '图片内容', exact: true }).locator('img')).toBeVisible();
      await expect.poll(() => preview.getByRole('region', { name: '图片内容', exact: true }).locator('img').evaluate((image) => image.naturalWidth)).toBeGreaterThan(0);
      await page.screenshot({ path: join(screenshots, `${width}-${theme}-embedded.png`), animations: 'disabled' });
      if (process.env.DOCUMENT_INDEXER_LONG_ASSET === '1') {
        await page.getByRole('button', { name: '关闭图片预览', exact: true }).click();
        await page.getByRole('button', { name: '关闭来源预览', exact: true }).click();
        await page.getByRole('textbox', { name: '文件类型筛选', exact: true }).fill('epub');
        await page.getByRole('button', { name: '搜索', exact: true }).click();
        await expect(page.locator('.search-result').first()).toContainText('sample-01.epub');
        await page.locator('.search-result').first().click();
        const source = page.getByRole('complementary', { name: '来源预览', exact: true });
        await expect(source.getByText('图片语义 · …/image.png', { exact: true })).toBeVisible();
        assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth));
        await page.screenshot({ path: join(screenshots, `${width}-${theme}-long-asset-source.png`), animations: 'disabled' });
        await source.getByRole('button', { name: '查看内嵌图片', exact: true }).click();
        await expect.poll(() => preview.locator('img').evaluate((image) => image.naturalWidth)).toBeGreaterThan(0);
        await page.screenshot({ path: join(screenshots, `${width}-${theme}-long-asset-image.png`), animations: 'disabled' });
      }
      assert.deepEqual(errors, []);
      checks.push({ width, theme, search: 'passed', image: 'passed', embedded: 'passed', pageErrors: errors });
      await page.close();
    }
  }
} finally {
  await browser.close();
  await writeFile(join(output, 'browser.json'), JSON.stringify(checks, null, 2));
}
