import { describe, expect, it } from 'vitest';
import { mkdtemp, readFile, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { defaultOrder, isQueueOrder, nextUnlabeled, orderItems, testRemaining } from '../queue.ts';
import { formFromAnswer, type Answer, type Draft, type LabelRecord } from '../schema.ts';
import type { QueueItem } from '../types.ts';
import { frameSplit, parseSplits, splitOf } from './picks.ts';
import { buildTestReview, reviewCounts, reviewMarkdown, reviewStatus, writeTestReview } from './review.ts';
import { saveLabel } from './store.ts';

const sha = (c: string) => c.repeat(64);
const line = (d: unknown) => JSON.stringify(d) + '\n';
const answer: Answer = {
	health: 'mild_stress',
	growth_stage: 'veg',
	issues: [{ type: 'wilting', severity: 'mild', evidence: 'tips droop at midday' }],
	recommendation: { action_type: 'no_change', params: {}, urgency: 'none', rationale: '' },
	problem_within_48h: null,
	summary: 'Veg basil, slight midday wilt.'
};
const cam = (c: string, ts: string): Draft => ({
	frame_id: null,
	image_path: `/raw/cam/s3-cam-01__${ts}__t30p0__h60p0__abcd.jpg`,
	image_sha256: sha(c),
	device: 's3-cam-01',
	variety: 'basil (variety unknown)',
	source: 'model_draft',
	model_version: 'qwen2.5-vl-3b-instruct@nf4-base',
	prompt_hash: 'p1',
	temp_trusted: false,
	valid: true,
	answer,
	raw_output: null
});
// The real file's shape (frozen 2026-10-06): {device_id, day_utc, split, assigned_at}
const SPLITS =
	line({ device_id: 's3-cam-01', day_utc: '2026-08-24', split: 'test', assigned_at: '2026-10-06T07:24:35Z' }) +
	line({ device_id: 's3-cam-01', day_utc: '2026-08-21', split: 'val', assigned_at: '2026-10-06T07:24:35Z' }) +
	line({ device_id: 's3-cam-01', day_utc: '2026-08-20', split: 'train', assigned_at: '2026-10-06T07:24:35Z' }) +
	line({ device_id: 'iphone', day_utc: '2026-08-27', split: 'train', assigned_at: '2026-10-06T07:24:35Z' });

describe('split file', () => {
	it('reads the real line shape and looks photos up by device and UTC day', () => {
		const m = parseSplits(SPLITS);
		expect(m.size).toBe(4);
		expect(splitOf(m, 's3-cam-01', '2026-08-24T15:59:00Z')).toBe('test'); // 24 Aug 23:59 SGT
		expect(splitOf(m, 's3-cam-01', '2026-08-23T17:00:00Z')).toBeNull(); // 24 Aug 01:00 SGT, but 23 Aug UTC (unassigned)
		expect(splitOf(m, 's3-cam-01', '2026-08-21T03:00:00Z')).toBe('val');
		expect(splitOf(m, 'iphone', '2026-08-27T03:00:00Z')).toBe('train');
		expect(splitOf(m, 's3-cam-01', null)).toBeNull();
	});
});

describe('Test photos first', () => {
	const q = (sha: string, split: QueueItem['split'], labeled = false): QueueItem => ({ sha, variety: 'v', valid: true, labeled, twin_of: null, device: 's3-cam-01', capture_utc: null, setup_id: 's04', confidence: null, disagree: false, split, review: null });
	const list = [q('tr1', 'train'), q('v1', 'val'), q('t-done', 'test', true), q('n1', null), q('t1', 'test'), q('v2', 'val'), q('t2', 'test')];
	it('unlabeled test first, then val, then the rest (stable)', () => {
		expect(orderItems(list, 'test_first').map((i) => i.sha)).toEqual(['t-done', 't1', 't2', 'v1', 'v2', 'tr1', 'n1']);
		const o = orderItems(list, 'test_first');
		expect(nextUnlabeled(o, { variety: '', setup: '', skipped: new Set() })).toBe('t1');
		// right after saving t1, the next one is still a test photo, then val
		const saved = orderItems(list.map((i) => (i.sha === 't1' ? { ...i, labeled: true } : i)), 'test_first');
		expect(nextUnlabeled(saved, { variety: '', setup: '', skipped: new Set(), after: 't1' })).toBe('t2');
		expect(nextUnlabeled(saved, { variety: '', setup: '', skipped: new Set(), after: 't2' })).toBe('v1');
	});
	it('is the default until every test photo is labeled, then the saved choice comes back', () => {
		expect(testRemaining(list)).toBe(2);
		expect(defaultOrder('bad_days_first', testRemaining(list))).toBe('test_first');
		const done = list.map((i) => (i.split === 'test' ? { ...i, labeled: true } : i));
		expect(testRemaining(done)).toBe(0);
		expect(defaultOrder('bad_days_first', testRemaining(done))).toBe('bad_days_first');
		expect(defaultOrder('file', 0)).toBe('file');
		// twins of a test photo don't keep the default alive
		expect(testRemaining([{ split: 'test', labeled: false, twin_of: 'x' }])).toBe(0);
		expect(isQueueOrder('test_first')).toBe(true);
		expect(isQueueOrder('nope')).toBe(false);
	});
});

describe('Botanist test review', () => {
	const drafts = [cam('b', '20260824T050000Z'), cam('a', '20260824T010000Z'), cam('c', '20260821T010000Z'), cam('d', '20260820T010000Z')];
	const setups = new Map([[sha('a'), { setup_id: 's04_window_wide', description: 'wider view' }], [sha('b'), { setup_id: 's04_window_wide', description: 'wider view' }]]);
	const label = (c: string, source: LabelRecord['source'] = 'human_approved') =>
		({ label_id: `L-${c}`, image_sha256: sha(c), source, reviewer: 'ahoy', created_at: '2026-10-06T07:30:00Z', growth_stage: 'veg', usable: true, example_set: 'routine', answer }) as unknown as LabelRecord;
	const cap = (d: Draft) => {
		const m = d.image_path.match(/__(\d{4})(\d{2})(\d{2})T(\d{2})(\d{2})(\d{2})Z/)!;
		return `${m[1]}-${m[2]}-${m[3]}T${m[4]}:${m[5]}:${m[6]}Z`;
	};
	it('one row per test photo, oldest first; labeled ones need a Botanist check', () => {
		const rows = buildTestReview(drafts, setups, new Map([[sha('b'), label('b')], [sha('c'), label('c')]]), parseSplits(SPLITS), cap);
		expect(rows.map((r) => r.image_sha256)).toEqual([sha('a'), sha('b')]); // c is val, d is train
		expect(rows[0]).toMatchObject({ n: 1, status: 'unlabeled', label_id: null, health: null, setup_id: 's04_window_wide', capture_sgt: '24 Aug 2026, 09:00 SGT' });
		expect(rows[1]).toMatchObject({ status: 'needs_botanist_check', label_id: 'L-b', health: 'mild_stress', growth_stage: 'veg', summary: answer.summary });
		expect(rows[1].issues?.[0].type).toBe('wilting');
		expect(rows[1].recommendation?.action_type).toBe('no_change');
		expect(reviewCounts(rows)).toEqual({ total: 2, labeled: 1, gold: 0, fix: 0, unsure: 0, waiting: 1, unlabeled: 1 });
		expect(reviewStatus(label('x'))).toBe('needs_botanist_check');
		expect(reviewStatus(null)).toBe('unlabeled');
		const md = reviewMarkdown(rows, '2026-10-06T07:31:00Z');
		expect(md).toContain('Labeled: **1 of 2**');
		expect(md).toContain('needs Botanist check');
		expect(md).toContain('- Label: unlabeled');
		expect(md).toContain('`L-b`');
		expect(md).toContain('/raw/cam/s3-cam-01__20260824T010000Z');
	});
	it('writes test_review.md and .jsonl and rewrites them when a test photo is labeled', async () => {
		const dir = await mkdtemp(join(tmpdir(), 'gl-review-'));
		const p = { draftsPath: join(dir, 'drafts.jsonl'), setupsPath: join(dir, 'setups.jsonl'), labelsPath: join(dir, 'labels.jsonl'), splitsPath: join(dir, 'splits.jsonl'), outDir: join(dir, 'share') };
		await writeFile(p.draftsPath, drafts.map(line).join(''));
		await writeFile(p.setupsPath, line({ image_sha256: sha('a'), setup_id: 's04_window_wide', setup_desc: 'wider view' }));
		await writeFile(p.splitsPath, SPLITS);
		let r = await writeTestReview(p);
		expect(r).toMatchObject({ total: 2, labeled: 0, waiting: 0, unlabeled: 2 });
		const rows = (await readFile(r.jsonl, 'utf8')).trim().split('\n').map((l) => JSON.parse(l));
		expect(rows).toHaveLength(2);
		expect(rows.every((x) => x.status === 'unlabeled')).toBe(true);
		const form = { ...formFromAnswer(answer), growth_stage: 'veg' as const };
		const saved = await saveLabel(p.draftsPath, p.labelsPath, { image_sha256: sha('a'), form, accepted_as_is: false, expected_parent: null }, { splitsPath: p.splitsPath });
		expect(saved.ok).toBe(true);
		r = await writeTestReview(p);
		expect(r).toMatchObject({ labeled: 1, waiting: 1 });
		expect(await readFile(r.md, 'utf8')).toContain(saved.ok ? saved.record.label_id : 'x');
	});
});

describe('no copied labels', () => {
	it('a save writes exactly one revision, on the photo it was sent for, and nothing is copied to its test-day neighbours', async () => {
		const dir = await mkdtemp(join(tmpdir(), 'gl-copy-'));
		const drafts = join(dir, 'd.jsonl'), labels = join(dir, 'l.jsonl'), splits = join(dir, 's.jsonl');
		// a and b: same camera, same test day, 4 h apart
		await writeFile(drafts, line(cam('a', '20260824T010000Z')) + line(cam('b', '20260824T050000Z')) + line(cam('c', '20260820T010000Z')));
		await writeFile(splits, SPLITS);
		const form = { ...formFromAnswer(answer), growth_stage: 'veg' as const };
		const r1 = await saveLabel(drafts, labels, { image_sha256: sha('c'), form, accepted_as_is: false, expected_parent: null }, { splitsPath: splits });
		const r2 = await saveLabel(drafts, labels, { image_sha256: sha('a'), form, accepted_as_is: false, expected_parent: null }, { splitsPath: splits });
		expect(r1.ok && r2.ok).toBe(true);
		const lines = (await readFile(labels, 'utf8')).trim().split('\n').map((l) => JSON.parse(l));
		expect(lines.map((l) => l.image_sha256)).toEqual([sha('c'), sha('a')]);
		expect(lines.every((l) => !('propagated_from' in l))).toBe(true);
		expect(await frameSplit(cam('b', '20260824T050000Z'), splits)).toBe('test');
	});
});
