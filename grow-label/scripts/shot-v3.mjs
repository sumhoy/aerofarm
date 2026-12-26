// 390px screenshots of /today and /score (read-only page loads). Usage: node scripts/shot-v3.mjs <base-url> <out-dir> [prefix]
import { chromium } from 'playwright';
const base = process.argv[2] ?? 'http://127.0.0.1:5176';
const dir = process.argv[3] ?? '/tmp';
const prefix = process.argv[4] ?? '';
const browser = await chromium.launch();
const page = await browser.newPage({ viewport: { width: 390, height: 844 }, deviceScaleFactor: 2, isMobile: true, hasTouch: true });
for (const [path, ready] of [['/today', 'article, main p, h1'], ['/score', 'section']]) {
	await page.goto(base + path, { waitUntil: 'networkidle' });
	await page.waitForSelector(ready, { timeout: 30000 });
	await page.waitForFunction(() => [...document.images].every((i) => i.complete), null, { timeout: 30000 }).catch(() => {});
	await page.waitForTimeout(600);
	const name = prefix + path.slice(1);
	await page.screenshot({ path: `${dir}/${name}.png` });
	await page.screenshot({ path: `${dir}/${name}-full.png`, fullPage: true });
	const w = await page.evaluate(() => document.documentElement.scrollWidth);
	console.log('saved', name, 'scrollWidth', w);
}
await browser.close();
