import { readFile, stat } from 'node:fs/promises';
import { randomBytes } from 'node:crypto';

const fileCache = new Map<string, { key: string; value: unknown }>();
/** Re-read on every request, but only re-parse when size/mtime changed. A missing file gives `empty`. */
export async function loadCached<T>(path: string, parse: (text: string) => T, empty: () => T): Promise<T> {
	let s;
	try {
		s = await stat(path);
	} catch {
		return empty();
	}
	const key = `${s.size}:${s.mtimeMs}`;
	const hit = fileCache.get(path);
	if (hit?.key === key) return hit.value as T;
	const value = parse(await readFile(path, 'utf8'));
	fileCache.set(path, { key, value });
	return value;
}

/** UUID v7 (time-sortable), §0 IDs. */
export function uuidv7(now = Date.now()): string {
	const b = randomBytes(16);
	const ms = BigInt(now);
	for (let i = 0; i < 6; i++) b[i] = Number((ms >> BigInt(8 * (5 - i))) & 0xffn);
	b[6] = (b[6] & 0x0f) | 0x70;
	b[8] = (b[8] & 0x3f) | 0x80;
	const h = b.toString('hex');
	return `${h.slice(0, 8)}-${h.slice(8, 12)}-${h.slice(12, 16)}-${h.slice(16, 20)}-${h.slice(20)}`;
}

