import type { QueueItem } from './types.ts';

export type QueueOrder = 'file' | 'bad_days_first' | 'least_sure_first' | 'test_first';
export const QUEUE_ORDERS: QueueOrder[] = ['file', 'bad_days_first', 'least_sure_first', 'test_first'];
export const isQueueOrder = (s: string | null): s is QueueOrder => !!s && (QUEUE_ORDERS as string[]).includes(s);

/** Unlabeled test photos still to do (twins are never counted). */
export const testRemaining = (items: Pick<QueueItem, 'split' | 'labeled' | 'twin_of'>[]) => items.filter((i) => i.split === 'test' && !i.labeled && !i.twin_of).length;

/** 'Test photos first' is the default until every test photo is labeled; then the person's saved choice. */
export function defaultOrder(saved: QueueOrder, remainingTest: number): QueueOrder {
	return remainingTest > 0 ? 'test_first' : saved;
}

/** SGT capture-date windows with the most visible stress (Botanist spot check): brown dried leaves, then heat/wilting/stretching. */
export const BAD_DAY_WINDOWS_SGT: [string, string][] = [
	['2026-07-25', '2026-08-02'],
	['2026-08-19', '2026-08-26']
];

export function sgtDate(iso: string): string {
	return new Date(new Date(iso).getTime() + 8 * 3600_000).toISOString().slice(0, 10);
}

export function inBadDayWindow(i: Pick<QueueItem, 'device' | 'capture_utc'>): boolean {
	if (i.device === 'iphone' || !i.capture_utc) return false;
	const d = sgtDate(i.capture_utc);
	return BAD_DAY_WINDOWS_SGT.some(([a, b]) => d >= a && d <= b);
}

/** 'Least sure first' only makes sense once drafts carry a confidence (after the first training). */
export const hasConfidence = (items: Pick<QueueItem, 'confidence'>[]) => items.some((i) => i.confidence !== null);

/** Disagreements first, then confidence ascending; unknown confidence goes last (it is not treated as 0). Stable. */
export function leastSureFirst(items: QueueItem[]): QueueItem[] {
	const key = (i: QueueItem) => [i.disagree ? 0 : 1, i.confidence === null ? 1 : 0, i.confidence ?? 0] as const;
	return items
		.map((i, n) => ({ i, n, k: key(i) }))
		.sort((a, b) => a.k[0] - b.k[0] || a.k[1] - b.k[1] || a.k[2] - b.k[2] || a.n - b.n)
		.map((x) => x.i);
}

/** 'file' keeps the drafts-file order. 'bad_days_first': bad-day camera frames, other camera frames, then iPhone (stable within each). */
export function orderItems(items: QueueItem[], order: QueueOrder): QueueItem[] {
	if (order === 'least_sure_first') return hasConfidence(items) ? leastSureFirst(items) : items;
	if (order === 'test_first') {
		// test photos, then val, then the rest (file order within each). nextUnlabeled only ever picks unlabeled ones, so this is
		// "unlabeled test first". Labeled test photos stay in the test group so "next after the one just saved" stays in it.
		const rank = (i: QueueItem) => (i.split === 'test' ? 0 : i.split === 'val' ? 1 : 2);
		return items.map((i, n) => ({ i, n, r: rank(i) })).sort((a, b) => a.r - b.r || a.n - b.n).map((x) => x.i);
	}
	if (order !== 'bad_days_first') return items;
	const rank = (i: QueueItem) => (i.device === 'iphone' ? 2 : inBadDayWindow(i) ? 0 : 1);
	return items.map((i, n) => ({ i, n, r: rank(i) })).sort((a, b) => a.r - b.r || a.n - b.n).map((x) => x.i);
}

export interface QueueFilter {
	variety: string;
	/** '' = all; otherwise only camera frames with this setup_id. */
	setup: string;
	skipped: Set<string>;
	after?: string | null;
	/** 'fix': walk the test photos whose current label has a Botanist 'fix' verdict (labeled ones) instead of unlabeled photos. */
	review?: '' | 'fix';
}

/** Next photo to label in `items` order: unlabeled, not a twin, not skipped, matching the filters, after `after` if given (wraps). */
export function nextUnlabeled(items: QueueItem[], opts: QueueFilter): string | null {
	const pool = opts.review === 'fix'
		? items.filter((i) => i.review === 'fix' && !opts.skipped.has(i.sha))
		: items.filter((i) => !i.labeled && !i.twin_of && !opts.skipped.has(i.sha) && matchesFilter(i, opts));
	if (pool.length === 0) return null;
	if (opts.after) {
		const idx = items.findIndex((i) => i.sha === opts.after);
		const later = pool.find((p) => items.findIndex((i) => i.sha === p.sha) > idx);
		if (later) return later.sha;
	}
	return pool[0].sha;
}

export function matchesFilter(i: QueueItem, f: Pick<QueueFilter, 'variety' | 'setup'>): boolean {
	return (f.variety === '' || i.variety === f.variety) && (f.setup === '' || i.setup_id === f.setup);
}

export function setupCounts(items: QueueItem[]): { setup_id: string; total: number; labeled: number }[] {
	const m = new Map<string, { setup_id: string; total: number; labeled: number }>();
	for (const i of items) {
		if (i.twin_of || !i.setup_id) continue;
		const v = m.get(i.setup_id) ?? { setup_id: i.setup_id, total: 0, labeled: 0 };
		v.total++;
		if (i.labeled) v.labeled++;
		m.set(i.setup_id, v);
	}
	return [...m.values()].sort((a, b) => a.setup_id.localeCompare(b.setup_id));
}

/** "s03_window_closeup" -> "s03" */
export const shortSetup = (id: string) => id.split('_')[0];

export function varietyCounts(items: QueueItem[]): { variety: string; total: number; labeled: number }[] {
	const m = new Map<string, { variety: string; total: number; labeled: number }>();
	for (const i of items) {
		if (i.twin_of) continue;
		const v = m.get(i.variety) ?? { variety: i.variety, total: 0, labeled: 0 };
		v.total++;
		if (i.labeled) v.labeled++;
		m.set(i.variety, v);
	}
	return [...m.values()];
}

/** iPhone folders hold IMG_x.HEIC plus IMG_x.jpg converted from it: same photo, different sha. Map jpg sha -> HEIC sha. */
export function findTwins(drafts: { image_path: string; image_sha256: string }[]): Map<string, string> {
	const heic = new Map<string, string>();
	for (const d of drafts) if (/\.heic$/i.test(d.image_path)) heic.set(d.image_path.replace(/\.heic$/i, '').toLowerCase(), d.image_sha256);
	const twins = new Map<string, string>();
	for (const d of drafts) {
		if (!/\.jpe?g$/i.test(d.image_path)) continue;
		const h = heic.get(d.image_path.replace(/\.jpe?g$/i, '').toLowerCase());
		if (h) twins.set(d.image_sha256, h);
	}
	return twins;
}

interface DraftLite {
	image_sha256: string;
	image_path: string;
	device: string;
	valid: boolean;
	answer: { growth_stage: string; health: string } | null;
}
interface LabelLite {
	image_sha256: string;
	image_path: string;
	created_at: string;
	growth_stage: string;
	answer: { health: string };
}

/** Camera drafts whose stage or health differs from the newest human label on the same setup and SGT day. */
export function findDisagreements(drafts: DraftLite[], labels: Iterable<LabelLite>, setupOf: (sha: string) => string | null, captureOf: (path: string) => string | null): Set<string> {
	const newest = new Map<string, LabelLite>();
	for (const l of labels) {
		const setup = setupOf(l.image_sha256);
		const cap = captureOf(l.image_path);
		if (!setup || !cap) continue;
		const k = `${setup}|${sgtDate(cap)}`;
		const cur = newest.get(k);
		if (!cur || l.created_at > cur.created_at) newest.set(k, l);
	}
	const out = new Set<string>();
	for (const d of drafts) {
		if (d.device === 'iphone' || !d.valid || !d.answer) continue;
		const setup = setupOf(d.image_sha256);
		const cap = captureOf(d.image_path);
		if (!setup || !cap) continue;
		const l = newest.get(`${setup}|${sgtDate(cap)}`);
		if (l && (l.growth_stage !== d.answer.growth_stage || l.answer.health !== d.answer.health)) out.add(d.image_sha256);
	}
	return out;
}
