import { execFile } from 'node:child_process';
import { mkdir, readFile, rename, stat } from 'node:fs/promises';
import { join } from 'node:path';
import { promisify } from 'node:util';
import { parseCameraName, type CaptureInfo, type Draft } from '../schema.ts';

const run = promisify(execFile);

/** Camera JPEGs are served as-is. iPhone photos (HEIC, or 12 MP JPG) go through ImageMagick once and are cached. */
export function needsConversion(d: Pick<Draft, 'image_path' | 'device'>): boolean {
	return /\.heic$/i.test(d.image_path) || d.device === 'iphone';
}

const inflight = new Map<string, Promise<string>>();

export async function imageFile(d: Draft, cacheDir: string): Promise<{ path: string; type: string }> {
	if (!needsConversion(d)) return { path: d.image_path, type: 'image/jpeg' };
	const out = join(cacheDir, `${d.image_sha256}.jpg`);
	try {
		await stat(out);
		return { path: out, type: 'image/jpeg' };
	} catch {
		/* not cached yet */
	}
	let p = inflight.get(d.image_sha256);
	if (!p) {
		p = (async () => {
			await mkdir(cacheDir, { recursive: true });
			const tmp = `${out}.tmp.jpg`;
			await run('convert', [`${d.image_path}[0]`, '-auto-orient', '-resize', '1600x1600>', '-quality', '85', tmp], { timeout: 30_000 });
			await rename(tmp, out);
			return out;
		})().finally(() => inflight.delete(d.image_sha256));
		inflight.set(d.image_sha256, p);
	}
	return { path: await p, type: 'image/jpeg' };
}

export async function readImage(d: Draft, cacheDir: string): Promise<{ body: Buffer; type: string }> {
	const f = await imageFile(d, cacheDir);
	return { body: await readFile(f.path), type: f.type };
}

/** iPhone photos: ImageMagick 6 on aer can't read their EXIF, so use the HEIC file's modified time
 * (the converted .jpg twins were written later, so a .jpg falls back to its .HEIC sibling). */
async function fileTimeUtc(path: string): Promise<string | null> {
	const candidates = /\.jpe?g$/i.test(path) ? [path.replace(/\.jpe?g$/i, '.HEIC'), path.replace(/\.jpe?g$/i, '.heic'), path] : [path];
	for (const c of candidates) {
		try {
			return (await stat(c)).mtime.toISOString().replace(/\.\d{3}Z$/, 'Z');
		} catch {
			/* try next */
		}
	}
	return null;
}

export async function captureInfo(d: Pick<Draft, 'image_path'>): Promise<CaptureInfo & { capture_source: 'filename' | 'file_time' | 'none' }> {
	const c = parseCameraName(d.image_path);
	if (c.capture_utc) return { ...c, capture_source: 'filename' };
	const iso = await fileTimeUtc(d.image_path);
	return { capture_utc: iso, temp_c: null, rh_pct: null, capture_source: iso ? 'file_time' : 'none' };
}
