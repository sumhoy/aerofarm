import { describe, expect, it, beforeEach } from 'vitest';
import { mkdtemp, readFile, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { buildRevision, loadDrafts, loadLabels, loadSetups, parseDrafts, parseLabels, parseSetups, saveLabel, uuidv7 } from './store.ts';
import { formFromAnswer, type Answer, type Draft } from '../schema.ts';
import { isTestDay, parsePickedLabelIds, parseSplits } from './picks.ts';
import { newestPerSetup } from './frames.ts';

const sha = (c: string) => c.repeat(64);
const answer: Answer = {
	health: 'healthy',
	growth_stage: 'veg',
	issues: [],
	recommendation: { action_type: 'no_change', params: {}, urgency: 'none', rationale: '' },
	problem_within_48h: { likely: false, type: null, confidence: 'medium' },
	summary: 'Bushy veg basil.'
};
const draft = (c: string, extra: Partial<Draft> = {}): Draft => ({
	frame_id: null,
	image_path: `/raw/iphone/thai_basil/IMG_${c}.jpg`,
	image_sha256: sha(c),
	device: 'iphone',
	variety: 'thai basil',
	source: 'model_draft',
	model_version: 'qwen2.5-vl-3b-instruct@nf4-base',
	prompt_hash: '8c24bcf8868303f6',
	temp_trusted: false,
	valid: true,
	answer,
	raw_output: null,
	...extra
});
const line = (d: unknown) => JSON.stringify(d) + '\n';

describe('parseDrafts', () => {
	it('ignores a half-written last line and counts broken lines', () => {
		const text = line(draft('a')) + '{not json}\n' + line({ foo: 1 }) + line(draft('b')) + '{"image_path": "/x", "image_sha';
		const r = parseDrafts(text);
		expect(r.drafts.map((d) => d.image_sha256)).toEqual([sha('a'), sha('b')]);
		expect(r.badLines).toBe(2);
	});
	it('keeps the first line per sha and blanks the answer of invalid drafts', () => {
		const r = parseDrafts(line(draft('a')) + line(draft('a', { variety: 'other' })) + line(draft('c', { valid: false, answer: answer, raw_output: 'oops' })));
		expect(r.drafts).toHaveLength(2);
		expect(r.drafts[0].variety).toBe('thai basil');
		expect(r.drafts[1].answer).toBeNull();
	});
	it('rejects a sha that is not 64 hex chars', () => {
		expect(parseDrafts(line(draft('a', { image_sha256: '../etc/passwd' }))).drafts).toHaveLength(0);
	});
});

describe('parseLabels', () => {
	it('latest revision per image wins and broken lines are skipped', () => {
		const t = line({ image_sha256: sha('a'), label_id: '1' }) + line({ image_sha256: sha('b'), label_id: '2' }) + 'garbage\n' + line({ image_sha256: sha('a'), label_id: '3' });
		const m = parseLabels(t);
		expect(m.get(sha('a'))?.label_id).toBe('3');
		expect(m.get(sha('b'))?.label_id).toBe('2');
		expect(m.size).toBe(2);
	});
});

describe('uuidv7', () => {
	it('is a v7 uuid and time-sortable', () => {
		const a = uuidv7(1_700_000_000_000);
		const b = uuidv7(1_700_000_000_001);
		expect(a).toMatch(/^[0-9a-f]{8}-[0-9a-f]{4}-7[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/);
		expect(a < b).toBe(true);
	});
});

describe('buildRevision', () => {
	it('writes a §5 human_approved revision with fixed answer key order and UTC Z time', () => {
		const d = draft('a');
		const r = buildRevision(d, null, { image_sha256: d.image_sha256, form: formFromAnswer(answer), accepted_as_is: true, expected_parent: null }, new Date('2026-10-04T04:05:06.789Z'));
		expect(r.source).toBe('human_approved');
		expect(r.schema_version).toBe('0.7');
		expect(r.reviewer).toBe('ahoy');
		expect(r.stage_tagged_by).toBe('ahoy');
		expect(r.created_at).toBe('2026-10-04T04:05:06Z');
		expect(r.parent_label_id).toBeNull();
		expect(r.growth_stage).toBe(r.answer.growth_stage);
		expect(Object.keys(r.answer)).toEqual(['health', 'growth_stage', 'issues', 'recommendation', 'problem_within_48h', 'summary']);
		expect(r.answer.problem_within_48h).toBeNull();
		expect(r.bad_day_category).toBeNull();
		expect(r.draft_ref).toEqual({ model_version: d.model_version, prompt_hash: d.prompt_hash, accepted_as_is: true });
	});
});

describe('saveLabel (file round trip)', () => {
	let dir: string, drafts: string, labels: string;
	beforeEach(async () => {
		dir = await mkdtemp(join(tmpdir(), 'gl-'));
		drafts = join(dir, 'drafts.jsonl');
		labels = join(dir, 'out', 'labels.jsonl');
		await writeFile(drafts, line(draft('a')) + line(draft('b', { valid: false, answer: null, raw_output: 'x' })));
	});
	const input = (c: string, over: object = {}) => ({ image_sha256: sha(c), form: formFromAnswer(answer), accepted_as_is: false, expected_parent: null, ...over });

	it('appends revisions and chains parent_label_id', async () => {
		const r1 = await saveLabel(drafts, labels, input('a', { accepted_as_is: true }));
		expect(r1.ok).toBe(true);
		if (!r1.ok) return;
		const f = { ...formFromAnswer(answer), health: 'mild_stress' as const };
		const r2 = await saveLabel(drafts, labels, input('a', { form: f, expected_parent: r1.record.label_id }));
		expect(r2.ok).toBe(true);
		if (!r2.ok) return;
		expect(r2.record.parent_label_id).toBe(r1.record.label_id);
		const text = await readFile(labels, 'utf8');
		expect(text.trim().split('\n')).toHaveLength(2);
		expect((await loadLabels(labels)).get(sha('a'))?.answer.health).toBe('mild_stress');
	});
	it('refuses a stale parent (409), unknown image (404), accept on invalid draft and validation errors (400)', async () => {
		await saveLabel(drafts, labels, input('a'));
		expect(await saveLabel(drafts, labels, input('a'))).toMatchObject({ ok: false, status: 409 });
		expect(await saveLabel(drafts, labels, input('c'))).toMatchObject({ ok: false, status: 404 });
		expect(await saveLabel(drafts, labels, input('b', { accepted_as_is: true }))).toMatchObject({ ok: false, status: 400 });
		const bad = { ...formFromAnswer(answer), growth_stage: '' as const };
		const r = await saveLabel(drafts, labels, input('b', { form: bad }));
		expect(r).toMatchObject({ ok: false, status: 400 });
	});
	it('loadDrafts re-reads when the file grows', async () => {
		expect((await loadDrafts(drafts)).drafts).toHaveLength(2);
		await writeFile(drafts, (await readFile(drafts, 'utf8')) + line(draft('d')));
		expect((await loadDrafts(drafts)).drafts).toHaveLength(3);
	});
	it('missing files read as empty', async () => {
		expect((await loadDrafts(join(dir, 'nope'))).drafts).toEqual([]);
		expect((await loadLabels(join(dir, 'nope'))).size).toBe(0);
	});
});

describe('setups', () => {
	const s = (c: string, id: string, extra: object = {}) => line({ image_sha256: sha(c), image_path: `/x/${c}.jpg`, captured_utc: '20260725T102301Z', setup_id: id, setup_desc: `desc ${id}`, ...extra });
	it('parses setup_id and setup_desc (falls back to description), skips broken lines and a half-written tail', () => {
		const m = parseSetups(s('a', 's01_jar') + 'nope\n' + line({ image_sha256: sha('b'), setup_id: 's02', description: 'old name' }) + line({ image_sha256: sha('c') }) + '{"image_sha256": "' + sha('d'));
		expect(m.get(sha('a'))).toEqual({ setup_id: 's01_jar', description: 'desc s01_jar' });
		expect(m.get(sha('b'))).toEqual({ setup_id: 's02', description: 'old name' });
		expect(m.has(sha('c'))).toBe(false);
		expect(m.has(sha('d'))).toBe(false);
	});
	it('missing file reads as empty and a changed file is re-read', async () => {
		const dir = await mkdtemp(join(tmpdir(), 'gl-s-'));
		const p = join(dir, 'setups.jsonl');
		expect((await loadSetups(p)).size).toBe(0);
		await writeFile(p, s('a', 's01_jar'));
		expect((await loadSetups(p)).size).toBe(1);
		await writeFile(p, s('a', 's01_jar') + s('b', 's03_window_closeup'));
		expect((await loadSetups(p)).get(sha('b'))?.setup_id).toBe('s03_window_closeup');
	});
});

describe('draft_ref.accepted_as_is is decided on the server', () => {
	it('true only when the saved form equals the draft; a human-set stage makes it false even with Accept', async () => {
		const dir = await mkdtemp(join(tmpdir(), 'gl-a-'));
		const drafts = join(dir, 'drafts.jsonl');
		const labels = join(dir, 'labels.jsonl');
		await writeFile(drafts, line(draft('a')) + line(draft('b')));
		const same = await saveLabel(drafts, labels, { image_sha256: sha('a'), form: formFromAnswer(answer), accepted_as_is: true, expected_parent: null });
		expect(same.ok && same.record.draft_ref?.accepted_as_is).toBe(true);
		const picked = { ...formFromAnswer(answer), growth_stage: 'flower' as const, health: 'mild_stress' as const };
		const diff = await saveLabel(drafts, labels, { image_sha256: sha('b'), form: picked, accepted_as_is: true, expected_parent: null });
		expect(diff.ok).toBe(true);
		expect(diff.ok && diff.record.draft_ref?.accepted_as_is).toBe(false);
		expect(diff.ok && diff.record.growth_stage).toBe('flower');
	});
});

describe('misting_change and draft_ref (v0.7)', () => {
	it('an old-format misting draft is never "accepted as is", even when the rest matches', async () => {
		const dir = await mkdtemp(join(tmpdir(), 'gl-m-'));
		const drafts = join(dir, 'drafts.jsonl');
		const labels = join(dir, 'labels.jsonl');
		const wilt = { type: 'wilting' as const, severity: 'mild' as const, evidence: 'leaves hanging' };
		const old: Answer = { ...answer, health: 'mild_stress', issues: [wilt], recommendation: { action_type: 'misting_change', params: { on_s: 5, off_s: 300 }, urgency: 'within_24h', rationale: 'dry' } };
		const good: Answer = { ...old, recommendation: { ...old.recommendation, params: { mist_off_s: 240 } } };
		await writeFile(drafts, line(draft('a', { answer: old })) + line(draft('b', { answer: good })));
		const fOld = formFromAnswer(old);
		expect(fOld.params).toEqual({}); // old format is not pre-filled
		const r1 = await saveLabel(drafts, labels, { image_sha256: sha('a'), form: { ...fOld, params: { mist_off_s: '300' } }, accepted_as_is: true, expected_parent: null });
		expect(r1.ok && r1.record.draft_ref?.accepted_as_is).toBe(false);
		expect(r1.ok && r1.record.answer.recommendation.params).toEqual({ mist_off_s: 300 });
		const r2 = await saveLabel(drafts, labels, { image_sha256: sha('b'), form: formFromAnswer(good), accepted_as_is: true, expected_parent: null });
		expect(r2.ok && r2.record.draft_ref?.accepted_as_is).toBe(true);
		expect(r2.ok && r2.record.schema_version).toBe('0.7');
	});
});

describe('picks (v0.7 addendum, §6 shape)', () => {
	const camSha = (c: string) => sha(c);
	const cam = (c: string, ts = '20260820T030000Z', extra: Partial<Draft> = {}) =>
		draft(c, { image_path: `/raw/cam/s3-cam-01__${ts}__t30p0__h60p0__abcd.jpg`, device: 's3-cam-01', variety: 'basil (variety unknown)', ...extra });
	const fixed = { ...formFromAnswer(answer), growth_stage: 'flower' as const, health: 'healthy' as const, summary: 'Flowering, fine.' };
	let dir: string, drafts: string, labels: string, picks: string, splits: string;
	beforeEach(async () => {
		dir = await mkdtemp(join(tmpdir(), 'gl-picks-'));
		drafts = join(dir, 'drafts.jsonl');
		labels = join(dir, 'labels.jsonl');
		picks = join(dir, 'picks.jsonl');
		splits = join(dir, 'splits.jsonl');
		await writeFile(drafts, line(cam('a')) + line(cam('b', '20260821T030000Z')) + line(cam('c', '20260820T040000Z', { valid: false, answer: null, raw_output: 'x' })));
		await writeFile(splits, line({ device_id: 's3-cam-01', day_utc: '2026-08-20', split: 'train' }) + line({ device_id: 's3-cam-01', day_utc: '2026-08-21', split: 'test' }));
	});
	const readPicks = async () => (await readFile(picks, 'utf8').catch(() => '')).split('\n').filter(Boolean).map((l) => JSON.parse(l));

	it('a saved fix after "Wrong" writes one pick with the §6 fields', async () => {
		const r = await saveLabel(drafts, labels, { image_sha256: camSha('a'), form: { ...fixed, growth_stage: 'flower' }, accepted_as_is: false, expected_parent: null, pick: true }, { picksPath: picks, splitsPath: splits });
		expect(r.ok).toBe(true);
		if (!r.ok) return;
		const ps = await readPicks();
		expect(ps).toHaveLength(1);
		const p = ps[0];
		expect(Object.keys(p).sort()).toEqual(['chosen_label_id', 'image_sha256', 'pick_id', 'picked_by', 'picked_utc', 'prompt_hash', 'rejected_draft_ref', 'strength', 'test_split'].sort());
		expect(p).toMatchObject({ image_sha256: camSha('a'), prompt_hash: '8c24bcf8868303f6', chosen_label_id: r.record.label_id, picked_by: 'ahoy', strength: 'clear', test_split: false });
		expect(p.rejected_draft_ref).toMatchObject({ model_version: 'qwen2.5-vl-3b-instruct@nf4-base', prompt_hash: '8c24bcf8868303f6' });
		expect(p.rejected_draft_ref.answer.growth_stage).toBe('veg');
		expect(p.picked_utc).toMatch(/^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}Z$/);
		expect(r.pick?.pick_id).toBe(p.pick_id);
		// the label itself is a normal human_approved revision
		expect((await loadLabels(labels)).get(camSha('a'))?.source).toBe('human_approved');
	});
	it('no pick without the Wrong flag, or when no picks path is given', async () => {
		await saveLabel(drafts, labels, { image_sha256: camSha('a'), form: fixed, accepted_as_is: false, expected_parent: null }, { picksPath: picks, splitsPath: splits });
		await saveLabel(drafts, join(dir, 'l2.jsonl'), { image_sha256: camSha('a'), form: fixed, accepted_as_is: false, expected_parent: null, pick: true });
		expect(await readPicks()).toEqual([]);
	});
	it('test-set frames never produce picks (the label still saves)', async () => {
		const r = await saveLabel(drafts, labels, { image_sha256: camSha('b'), form: fixed, accepted_as_is: false, expected_parent: null, pick: true }, { picksPath: picks, splitsPath: splits });
		expect(r.ok).toBe(true);
		if (r.ok) expect(r.pick_note).toMatch(/test set/);
		expect(await readPicks()).toEqual([]);
	});
	it('no pick when the fix equals the model answer or the model answer did not parse', async () => {
		const same = await saveLabel(drafts, labels, { image_sha256: camSha('a'), form: formFromAnswer(answer), accepted_as_is: true, expected_parent: null, pick: true }, { picksPath: picks, splitsPath: splits });
		expect(same.ok && same.pick_note).toMatch(/same as the model answer/);
		const bad = await saveLabel(drafts, labels, { image_sha256: camSha('c'), form: fixed, accepted_as_is: false, expected_parent: null, pick: true }, { picksPath: picks, splitsPath: splits });
		expect(bad.ok && bad.pick_note).toMatch(/did not parse/);
		expect(await readPicks()).toEqual([]);
	});
	it('no split file yet: no frame counts as test, so picks are allowed', async () => {
		const r = await saveLabel(drafts, labels, { image_sha256: camSha('b'), form: fixed, accepted_as_is: false, expected_parent: null, pick: true }, { picksPath: picks, splitsPath: join(dir, 'missing.jsonl') });
		expect(r.ok && r.pick).toBeTruthy();
		expect(await readPicks()).toHaveLength(1);
	});
});

describe('splits and today frames', () => {
	it('parseSplits keeps valid rows only; test is by device and UTC day', () => {
		const m = parseSplits(line({ device_id: 's3-cam-01', day_utc: '2026-08-21', split: 'test' }) + line({ device_id: 's3-cam-01', day_utc: 'bad', split: 'test' }) + 'junk\n' + line({ device_id: 's3-cam-02', day_utc: '2026-08-21', split: 'holdout' }));
		expect(m.size).toBe(1);
		expect(isTestDay(m, 's3-cam-01', '2026-08-21T20:00:00Z')).toBe(true); // 22 Aug SGT but the split is by UTC day
		expect(isTestDay(m, 's3-cam-01', '2026-08-22T01:00:00Z')).toBe(false);
		expect(isTestDay(m, 's3-cam-02', '2026-08-21T01:00:00Z')).toBe(false);
		expect(isTestDay(m, 's3-cam-01', null)).toBe(false);
	});
	it('picked label ids are read from picks.jsonl, skipping broken lines', () => {
		expect([...parsePickedLabelIds(line({ chosen_label_id: 'L1' }) + 'junk\n' + line({ foo: 1 }) + '{"chosen_label_id":"L2"')]).toEqual(['L1']);
	});
	it('newest camera frame per setup; iPhone and frames without a setup are left out', () => {
		const c = (ch: string, ts: string) => draft(ch, { image_path: `/raw/cam/s3-cam-01__${ts}__t30p0__h60p0__ab.jpg`, device: 's3-cam-01' });
		const ds = [c('a', '20260820T030000Z'), c('b', '20260821T030000Z'), c('d', '20260819T030000Z'), c('e', '20260830T030000Z'), draft('f')];
		const setups = new Map([
			[sha('a'), { setup_id: 's01_jar', description: 'jar' }],
			[sha('b'), { setup_id: 's01_jar', description: 'jar' }],
			[sha('d'), { setup_id: 's03_window', description: 'window' }],
			[sha('f'), { setup_id: 's01_jar', description: 'jar' }]
		]);
		expect(newestPerSetup(ds, setups).map((f) => [f.group_id, f.sha])).toEqual([
			['s01_jar', sha('b')],
			['s03_window', sha('d')]
		]);
	});
});
