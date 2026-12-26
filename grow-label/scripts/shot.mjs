// Phone-sized screenshot of the running page (read-only: it only loads the page).
import { chromium } from 'playwright';
const out = process.argv[2] ?? '/tmp/grow-label-phone.png';
const full = process.argv[3] ?? '/tmp/grow-label-phone-full.png';
const browser = await chromium.launch();
const page = await browser.newPage({ viewport: { width: 390, height: 844 }, deviceScaleFactor: 2, isMobile: true, hasTouch: true });
// SHOT_ORDER=bad_days_first starts the queue on a bad-day camera frame (only sets this headless browser's localStorage).
if (process.env.SHOT_ORDER) await page.addInitScript((o) => localStorage.setItem('gl.order', o), process.env.SHOT_ORDER);
await page.goto('http://127.0.0.1:5176/', { waitUntil: 'networkidle' });
await page.waitForSelector('img[alt$="photo"]', { timeout: 30000 });
await page.waitForFunction(() => { const i = document.querySelector('img[alt$="photo"]'); return i && i.complete && i.naturalWidth > 0; }, null, { timeout: 30000 });
await page.waitForTimeout(500);
await page.screenshot({ path: out });
await page.screenshot({ path: full, fullPage: true });
await browser.close();
console.log('saved', out, full);
