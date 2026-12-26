import { describe, expect, it } from 'vitest';
import { mkdtemp, readFile, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { applySuggestions, checkFor, parseChecks, reviewState, suggestionRows, testCounts, VERDICT_TEXT } from '../checks.ts';
import { formFromAnswer, type Answer, type Draft, type LabelRecord } from '../schema.ts';
import { nextUnlabeled, orderItems } from '../queue.ts';
import type { QueueItem } from '../types.ts';
import { buildTestReview, reviewMarkdown, writeTestReview } from './review.ts';
import { parseSplits } from './picks.ts';
import { saveLabel } from './store.ts';

const line = (d: unknown) => JSON.stringify(d) + '\n';
const sha = (c: string) => c.repeat(64);
const answer: Answer = {
	health: 'healthy',
	growth_stage: 'veg',
	issues: [],
	recommendation: { action_type: 'no_change', params: {}, urgency: 'none', rationale: '' },
	problem_within_48h: null,
	summary: 'Bushy veg basil.'
};
const chk = (label_id: string, verdict: string, checked_at: string, extra: object = {}) => ({ label_id, verdict, checked_by: 'botanist', checked_at, ...extra });

describe('parseChecks', () => {
	it('latest row per label_id wins; bad lines, bad verdicts, other checkers and non-Z times are skipped', () => {
		const text =
			line(chk('L1', 'fix', '2026-10-06T08:00:00Z', { fields: { health: 'mild_stress' }, note: 'lower leaves yellow' })) +
			'{broken\n' +
			line(chk('L1', 'ok', '2026-10-06T09:00:00Z')) +
			line(chk('L2', 'unsure', '2026-10-06T09:00:00Z', { fields: { health: 'dead' } })) +
			line(chk('L3', 'maybe', '2026-10-06T09:00:00Z')) +
			line({ ...chk('L4', 'ok', '2026-10-06T09:00:00Z'), checked_by: 'ahoy' }) +
			line(chk('L5', 'ok', '2026-10-06T17:00:00+08:00')) +
			line(chk('L6', 'ok', '2026-10-06T10:00:00Z')) +
			line(chk('L6', 'fix', '2026-10-06T09:00:00Z', { fields: { growth_stage: 'flower' } })) + // older, appended later: ignored
			'{"label_id":"L7","verdict":"ok"';
		const m = parseChecks(text);
		expect([...m.keys()].sort()).toEqual(['L1', 'L2', 'L6']);
		expect(m.get('L1')?.verdict).toBe('ok');
		expect(m.get('L2')?.fields).toBeNull(); // fields only on fix rows
		expect(m.get('L6')?.verdict).toBe('ok');
		expect(parseChecks('')).toEqual(new Map());
	});
	it('a check covers only the label_id it names: a newer revision is waiting again', () => {
		const m = parseChecks(line(chk('rev1', 'ok', '2026-10-06T08:00:00Z')));
		expect(reviewState({ label_id: 'rev1' }, m)).toBe('ok');
		expect(reviewState({ label_id: 'rev2' }, m)).toBe('waiting');
		expect(checkFor({ label_id: 'rev2' }, m)).toBeNull();
		expect(reviewState(null, m)).toBeNull();
		expect(VERDICT_TEXT.waiting).toBe('needs Botanist check');
	});
	it('test counts: gold is ok only; the rest is not yet gold', () => {
		expect(testCounts(['ok', 'ok', 'fix', 'unsure', 'waiting', null, null])).toEqual({ total: 7, labeled: 5, gold: 2, fix: 1, unsure: 1, waiting: 1, unlabeled: 2 });
	});
});

describe('Apply suggestions (pre-fill only)', () => {
	const form = { ...formFromAnswer(answer) };
	it('fills valid fields, skips unknown fields and values outside the enums, and leaves the input form alone', () => {
		const r = applySuggestions(form, {
			health: 'mild_stress',
			'answer.growth_stage': 'flower',
			issues: [{ type: 'chlorosis', severity: 'mild', evidence: 'lower leaves' }],
			'recommendation.urgency': 'next_check',
			summary: 'Flowering, lower leaves yellowing.',
			colour: 'green',
			example_set: 'terrible'
		});
		expect(r.form).toMatchObject({ health: 'mild_stress', growth_stage: 'flower', urgency: 'next_check', summary: 'Flowering, lower leaves yellowing.', example_set: 'routine' });
		expect(r.form.issues).toEqual([{ type: 'chlorosis', severity: 'mild', evidence: 'lower leaves' }]);
		expect(r.skipped.sort()).toEqual(['colour', 'example_set']);
		expect(form.health).toBe('healthy');
	});
	it('a whole recommendation, or action_type with params in any key order', () => {
		const a = applySuggestions(form, { recommendation: { action_type: 'misting_change', params: { mist_off_s: 240 }, urgency: 'within_24h', rationale: 'wilting' } });
		expect(a.form).toMatchObject({ action_type: 'misting_change', params: { mist_off_s: '240' }, urgency: 'within_24h', rationale: 'wilting' });
		const b = applySuggestions(form, { 'recommendation.params': { mist_on_s: 3 }, 'recommendation.action_type': 'misting_change' });
		expect(b.form.params).toEqual({ mist_on_s: '3' });
		expect(applySuggestions(form, { recommendation: { action_type: 'nope' } }).skipped).toEqual(['recommendation']);
	});
	it('rows show the current value next to the suggestion', () => {
		const label = { label_id: 'L', growth_stage: 'veg', usable: true, example_set: 'routine', bad_day_category: null, answer } as unknown as LabelRecord;
		expect(suggestionRows(label, { health: 'mild_stress', growth_stage: 'flower', colour: 'x' })).toEqual([
			{ field: 'health', current: 'healthy', suggested: 'mild_stress', applicable: true },
			{ field: 'growth_stage', current: 'veg', suggested: 'flower', applicable: true },
			{ field: 'colour', current: '—', suggested: 'x', applicable: false }
		]);
	});
});

describe("'Botanist fix' filter", () => {
	const q = (s: string, review: QueueItem['review'], labeled = true): QueueItem => ({ sha: s, variety: 'v', valid: true, labeled, twin_of: null, device: 's3-cam-01', capture_utc: null, setup_id: null, confidence: null, disagree: false, split: 'test', review });
	it('walks labeled test photos with a fix verdict only', () => {
		const list = [q('a', 'ok'), q('b', 'fix'), q('c', null, false), q('d', 'waiting'), q('e', 'fix')];
		const o = orderItems(list, 'test_first');
		expect(nextUnlabeled(o, { variety: '', setup: '', review: 'fix', skipped: new Set() })).toBe('b');
		expect(nextUnlabeled(o, { variety: '', setup: '', review: 'fix', skipped: new Set(), after: 'b' })).toBe('e');
		expect(nextUnlabeled(o, { variety: '', setup: '', review: 'fix', skipped: new Set(['b', 'e']) })).toBeNull();
		expect(nextUnlabeled(o, { variety: '', setup: '', review: '', skipped: new Set() })).toBe('c');
	});
});

describe('review files include the verdict', () => {
	const cam = (c: string, ts: string): Draft => ({ frame_id: null, image_path: `/raw/cam/s3-cam-01__${ts}__t30p0__h60p0__ab.jpg`, image_sha256: sha(c), device: 's3-cam-01', variety: 'basil (variety unknown)', source: 'model_draft', model_version: 'm', prompt_hash: 'p', temp_trusted: false, valid: true, answer, raw_output: null });
	const SPLITS = line({ device_id: 's3-cam-01', day_utc: '2026-08-24', split: 'test', assigned_at: '2026-10-06T07:24:35Z' });
	it('rows carry verdict, note and suggestions; markdown shows them', () => {
		const labels = new Map([[sha('a'), { label_id: 'La', image_sha256: sha('a'), source: 'human_approved', reviewer: 'ahoy', created_at: '2026-10-06T07:30:00Z', growth_stage: 'veg', usable: true, example_set: 'routine', answer } as unknown as LabelRecord]]);
		const checks = parseChecks(line(chk('La', 'fix', '2026-10-06T08:00:00Z', { fields: { health: 'mild_stress' }, note: 'yellowing' })));
		const rows = buildTestReview([cam('a', '20260824T010000Z'), cam('b', '20260824T020000Z')], new Map(), labels, parseSplits(SPLITS), (d) => (d.image_sha256 === sha('a') ? '2026-08-24T01:00:00Z' : '2026-08-24T02:00:00Z'), checks);
		expect(rows[0]).toMatchObject({ status: 'checked', botanist_verdict: 'fix', botanist_note: 'yellowing', botanist_fields: { health: 'mild_stress' }, botanist_checked_at: '2026-10-06T08:00:00Z' });
		expect(rows[1]).toMatchObject({ status: 'unlabeled', botanist_verdict: null });
		const md = reviewMarkdown(rows, '2026-10-06T08:01:00Z');
		expect(md).toContain('Gold (Botanist ok on the latest label): **0 of 2**');
		expect(md).toContain('— Botanist: fix');
		expect(md).toContain('Botanist verdict: **fix**');
		expect(md).toContain('health = "mild_stress"');
	});
	it('end to end on temp files: ok -> gold; a new revision drops back to waiting; the checks file is never written', async () => {
		const dir = await mkdtemp(join(tmpdir(), 'gl-checks-'));
		const p = { draftsPath: join(dir, 'd.jsonl'), setupsPath: join(dir, 's.jsonl'), labelsPath: join(dir, 'l.jsonl'), splitsPath: join(dir, 'sp.jsonl'), outDir: join(dir, 'share'), checksPath: join(dir, 'share', 'test_review_checks.jsonl') };
		await writeFile(p.draftsPath, line(cam('a', '20260824T010000Z')));
		await writeFile(p.splitsPath, SPLITS);
		expect(await writeTestReview(p)).toMatchObject({ total: 1, unlabeled: 1 }); // checks file missing: fine
		const form = { ...formFromAnswer(answer), growth_stage: 'veg' as const };
		const s1 = await saveLabel(p.draftsPath, p.labelsPath, { image_sha256: sha('a'), form, accepted_as_is: false, expected_parent: null });
		if (!s1.ok) throw new Error('save failed');
		const checksText = line(chk(s1.record.label_id, 'ok', '2026-10-06T08:00:00Z')) + 'junk\n';
		await writeFile(p.checksPath, checksText);
		expect(await writeTestReview(p)).toMatchObject({ gold: 1, waiting: 0 });
		const s2 = await saveLabel(p.draftsPath, p.labelsPath, { image_sha256: sha('a'), form: { ...form, summary: 'changed' }, accepted_as_is: false, expected_parent: s1.record.label_id });
		expect(s2.ok).toBe(true);
		expect(await writeTestReview(p)).toMatchObject({ gold: 0, waiting: 1 });
		expect(await readFile(p.checksPath, 'utf8')).toBe(checksText);
	});
});
