import { describe, expect, it } from 'vitest';
import { mkdtemp, mkdir, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { adviceDirection, adviceMatches, compareFields, compareRow, heatCheck, isProblem, needsUntrustedAirReview, issueKey, joinRun, ruleFlags, sgtHour, suggestsMoreMisting, summarize, type FrameCtx, type Gold } from '../compare.ts';
import { frameReadings, pickReadingFields, type FrameReadings } from '../readings.ts';
import type { Answer } from '../schema.ts';
import { listRuns, loadRun, parseRun } from './runs.ts';

const sha = (c: string) => c.repeat(64);
const healthy: Answer = {
	health: 'healthy',
	growth_stage: 'veg',
	issues: [],
	recommendation: { action_type: 'no_change', params: {}, urgency: 'none', rationale: '' },
	problem_within_48h: { likely: false, type: null, confidence: 'medium' },
	summary: 'Fine.'
};
const wiltIssue = { type: 'wilting' as const, severity: 'mild' as const, evidence: 'leaves droop' };
const ans = (o: Partial<Answer>): Answer => ({ ...healthy, ...o });
// confirmed run line shape (Grow Model Trainer, 13 Oct)
const runLine = (c: string, o: Record<string, unknown> = {}) => ({
	frame_id: null,
	image_path: `/990ep/ml/datasets/aer/raw/1280x960/s3-cam-01__20260824T060000Z__t34p0__h66p8__${c}.jpg`,
	image_sha256: sha(c),
	device: 's3-cam-01',
	variety: 'basil (variety unknown)',
	source: 'model_draft',
	model_version: 'qwen2.5-vl-3b-instruct@nf4-base',
	prompt_hash: 'p1',
	temp_trusted: false,
	valid: true,
	answer: healthy,
	raw_output: null,
	run_id: 'r1',
	adapter: null,
	set: 'test',
	...o
});
const line = (o: unknown) => JSON.stringify(o) + '\n';
const rd = (air: number | null, water: number | null = null, waterTrusted = true, airTrusted = true): FrameReadings => ({
	air: { value: air, trusted: air === null ? false : airTrusted, source: air === null ? null : airTrusted ? 'sensors.air_temp_c.max' : 'file name' },
	water: { value: water, trusted: water === null ? false : waterTrusted, source: water === null ? null : 'sensors.water_temp_c.max' }
});
const at = (capture_utc: string | null, air: number | null, water: number | null = null, waterTrusted = true, airTrusted = true): FrameCtx => ({ capture_utc, readings: rd(air, water, waterTrusted, airTrusted) });

describe('field matching', () => {
	it('all fields match on an identical answer', () => {
		expect(compareFields(healthy, healthy, true)).toEqual({ growth_stage: 'match', health: 'match', issues: 'match', advice: 'match', problem_within_48h: 'pending', valid: 'match' });
	});
	it('issues compare as a set of types; advice by action_type; 48 h by likely + type', () => {
		const g = ans({ issues: [wiltIssue, { type: 'chlorosis', severity: 'mild', evidence: '' }], problem_within_48h: { likely: true, type: 'wilting', confidence: 'high' } });
		const m = ans({
			issues: [{ type: 'chlorosis', severity: 'severe', evidence: 'other words' }, wiltIssue, wiltIssue],
			recommendation: { action_type: 'misting_change', params: { mist_off_s: 240 }, urgency: 'now', rationale: '' },
			problem_within_48h: { likely: true, type: 'heat_stress', confidence: 'high' }
		});
		const r = compareFields(g, m, true);
		expect(r.issues).toBe('match');
		expect(r.advice).toBe('mismatch');
		expect(r.problem_within_48h).toBe('pending');
		expect(compareFields(ans({ issues: [wiltIssue] }), healthy, true).issues).toBe('mismatch');
		expect(compareFields(ans({ growth_stage: 'flower', health: 'mild_stress' }), healthy, true)).toMatchObject({ growth_stage: 'mismatch', health: 'mismatch' });
	});
	it('problem within 48 h is always pending (not a mismatch, not counted) until the follow-up screen', () => {
		expect(compareFields(ans({ problem_within_48h: null }), healthy, true).problem_within_48h).toBe('pending');
		expect(compareFields(healthy, ans({ problem_within_48h: { likely: true, type: 'wilting', confidence: 'low' } }), true).problem_within_48h).toBe('pending');
		expect(compareFields(healthy, null, false).problem_within_48h).toBe('pending');
	});
	it('a FAILED answer (valid:false) is a mismatch on every scored field, never a blank', () => {
		expect(compareFields(healthy, null, false)).toEqual({ growth_stage: 'mismatch', health: 'mismatch', issues: 'mismatch', advice: 'mismatch', problem_within_48h: 'pending', valid: 'mismatch' });
	});
	it('root rot: severity must match too (severe vs mild is a mismatch); other issues stay type-only', () => {
		const rot = (severity: 'mild' | 'moderate' | 'severe') => ans({ health: 'moderate_stress', issues: [{ type: 'root_rot_suspected', severity, evidence: 'brown roots' }] });
		expect(compareFields(rot('severe'), rot('mild'), true).issues).toBe('mismatch');
		expect(compareFields(rot('severe'), rot('severe'), true).issues).toBe('match');
		expect(issueKey([{ type: 'root_rot_suspected', severity: 'mild', evidence: '' }, { type: 'root_rot_suspected', severity: 'severe', evidence: '' }])).toBe('root_rot_suspected@3');
		expect(issueKey([{ type: 'possible_root_rot' as never, severity: 'moderate', evidence: '' }])).toBe('possible_root_rot@2');
		const chl = (severity: 'mild' | 'severe') => ans({ issues: [{ type: 'chlorosis', severity, evidence: '' }] });
		expect(compareFields(chl('severe'), chl('mild'), true).issues).toBe('match');
	});
	it('advice: action type AND direction (more vs less); a direction only one side states is not held against it', () => {
		const mist = (rationale: string) => ({ action_type: 'misting_change' as const, params: {}, urgency: 'within_24h' as const, rationale });
		expect(adviceDirection(mist('spray more often'))).toBe('more');
		expect(adviceDirection(mist('spray less often'))).toBe('less');
		expect(adviceDirection(mist('increase the off time, reduce misting'))).toBe(null); // both words: no clear direction
		expect(adviceDirection(mist('Decrease the mist interval'))).toBe('less');
		expect(adviceMatches(mist('spray more often'), mist('spray less often'))).toBe(false);
		expect(adviceMatches(mist('spray more often'), mist('Increase misting'))).toBe(true);
		expect(adviceMatches(mist(''), mist('spray less often'))).toBe(true);
		expect(adviceMatches(mist('more'), { ...mist('more'), action_type: 'watering_change' })).toBe(false);
		expect(compareFields(ans({ recommendation: mist('spray more often') }), ans({ recommendation: mist('spray less often') }), true).advice).toBe('mismatch');
	});
});

describe("Botanist's rule checks", () => {
	const afternoon = at('2026-08-24T06:00:00Z', 34); // 14:00 SGT
	const morning = at('2026-08-24T00:00:00Z', 27); // 08:00 SGT
	it('SGT hour', () => {
		expect(sgtHour('2026-08-24T06:00:00Z')).toBe(14);
		expect(sgtHour('2026-08-24T20:30:00Z')).toBe(4);
		expect(sgtHour(null)).toBeNull();
	});
	it('(a) afternoon wilt called unhealthy when gold says healthy', () => {
		const m = ans({ health: 'mild_stress', issues: [wiltIssue] });
		expect(ruleFlags(healthy, m, true, afternoon).map((f) => f.rule)).toEqual(['wilt_afternoon_false_alarm']);
		expect(ruleFlags(ans({ issues: [wiltIssue] }), ans({ health: 'moderate_stress' }), true, afternoon)).toHaveLength(1); // wilting seen in gold
		expect(ruleFlags(healthy, m, true, morning)).toEqual([]); // morning
		expect(ruleFlags(healthy, m, true, at('2026-08-24T10:00:00Z', 30))).toEqual([]); // 18:00 SGT: evening
		expect(ruleFlags(ans({ health: 'mild_stress' }), m, true, afternoon)).toEqual([]); // gold agrees it is stressed
		expect(ruleFlags(healthy, ans({ health: 'mild_stress' }), true, at('2026-08-24T06:00:00Z', 20))).toEqual([]); // no wilting anywhere
		expect(ruleFlags(healthy, m, false, afternoon)).toEqual([]); // FAILED answers have no claims
	});
	it('(a) wilting outside 12:00–17:59 SGT is never excused: no flag, and the health mismatch still counts', () => {
		const g = ans({ issues: [wiltIssue] }); // gold: healthy with wilting
		const m = ans({ health: 'mild_stress', issues: [wiltIssue] });
		for (const utc of ['2026-08-24T00:59:00Z' /* 08:59 next morning */, '2026-08-23T20:00:00Z' /* 04:00 */, '2026-08-24T03:59:00Z' /* 11:59 */, '2026-08-24T10:00:00Z' /* 18:00 */]) {
			const row = compareRow(parseRun(line(runLine('a', { answer: m })), 'x').rows[0], { label_id: 'L', answer: g, growth_stage: 'veg' }, at(utc, 25));
			expect(row.flags).toEqual([]);
			expect(row.fields.health).toBe('mismatch');
			expect(isProblem(row)).toBe(true);
		}
		// inside the window it is flagged, but the field still counts as a mismatch (the flag explains, it doesn't excuse)
		const inside = compareRow(parseRun(line(runLine('a', { answer: m })), 'x').rows[0], { label_id: 'L', answer: g, growth_stage: 'veg' }, at('2026-08-24T04:00:00Z', 25));
		expect(inside.flags.map((f) => f.rule)).toEqual(['wilt_afternoon_false_alarm']);
		expect(inside.fields.health).toBe('mismatch');
	});
	it('(b) more misting while hot: water above 22 °C triggers too; missing/untrusted water is skipped, never a pass', () => {
		const mist = ans({ recommendation: { action_type: 'misting_change', params: { mist_off_s: 150 }, urgency: 'within_24h', rationale: 'Mist more often.' } });
		expect(ruleFlags(healthy, mist, true, at('2026-08-24T00:00:00Z', 26, 23.5)).map((f) => f.rule)).toEqual(['more_misting_when_hot']); // water only
		expect(ruleFlags(healthy, mist, true, at('2026-08-24T00:00:00Z', 26, 22))).toEqual([]); // not above 22
		expect(ruleFlags(healthy, mist, true, at('2026-08-24T00:00:00Z', 26, 25, false))).toEqual([]); // untrusted water: skipped
		expect(heatCheck(rd(26, 25, false))).toEqual({ air: 'ok', water: 'skipped (no water temp)' });
		expect(heatCheck(rd(26, null))).toEqual({ air: 'ok', water: 'skipped (no water temp)' });
		expect(heatCheck(rd(null, 23))).toEqual({ air: 'skipped (no air temp)', water: 'hot' });
		expect(ruleFlags(healthy, mist, true, at('2026-08-24T00:00:00Z', 31, null)).map((f) => f.rule)).toEqual(['more_misting_when_hot']); // air alone still works
	});
	it("(b) no flag when aHoy's gold label itself asks for more mist (e.g. dry roots)", () => {
		const more = (rationale: string) => ans({ health: 'mild_stress', issues: [{ type: 'dry_roots', severity: 'mild', evidence: 'pale dry root tips' }], recommendation: { action_type: 'misting_change', params: { mist_off_s: 180 }, urgency: 'within_24h', rationale } });
		expect(ruleFlags(more('Roots are dry: mist more often.'), more('Mist more often to cool.'), true, at('2026-08-24T06:00:00Z', 34, 24))).toEqual([]);
		expect(ruleFlags(healthy, more('Mist more often to cool.'), true, at('2026-08-24T06:00:00Z', 34, 24)).map((f) => f.rule)).toEqual(['more_misting_when_hot']);
	});
	it('(b) more misting while the reading is above 28 °C', () => {
		const mist = (rationale: string, params = { mist_off_s: 180 }) => ans({ recommendation: { action_type: 'misting_change', params, urgency: 'within_24h', rationale } });
		expect(suggestsMoreMisting(mist('Mist more often to cool the leaves'))).toBe(true);
		expect(suggestsMoreMisting(mist('Reduce misting, roots stay wet', { mist_off_s: 360 }))).toBe(false);
		expect(suggestsMoreMisting(ans({ recommendation: { action_type: 'climate_change', params: {}, urgency: 'now', rationale: 'Increase spraying of the leaves to cool them' } }))).toBe(true);
		expect(suggestsMoreMisting(healthy)).toBe(false);
		expect(ruleFlags(healthy, mist('cool it'), true, at('2026-08-24T00:00:00Z', 31.5)).map((f) => f.rule)).toEqual(['more_misting_when_hot']);
		expect(ruleFlags(healthy, mist('cool it'), true, at('2026-08-24T00:00:00Z', 28))).toEqual([]); // not above 28
		expect(ruleFlags(healthy, mist('cool it'), true, at('2026-08-24T00:00:00Z', null))).toEqual([]); // no reading
	});
});

describe('join and summary', () => {
	const gold = new Map<string, Gold>([
		[sha('a'), { label_id: 'La', answer: healthy, growth_stage: 'veg' }],
		[sha('b'), { label_id: 'Lb', answer: ans({ problem_within_48h: null }), growth_stage: 'veg' }],
		[sha('c'), { label_id: 'Lc', answer: healthy, growth_stage: 'veg' }]
	]);
	const { rows } = parseRun(
		line(runLine('a')) +
			line(runLine('b', { answer: ans({ health: 'mild_stress', issues: [wiltIssue] }) })) +
			line(runLine('c', { valid: false, answer: null, raw_output: 'I think the plant {' })) +
			line(runLine('d')),
		'x'
	);
	const joined = joinRun(rows, gold, () => at('2026-08-24T06:00:00Z', 34));
	it('joins on image_sha256 and counts per field over compared frames only', () => {
		expect(joined.map((r) => r.sha)).toEqual([sha('a'), sha('b'), sha('c')]);
		const s = summarize(joined, rows.length);
		expect(s).toMatchObject({ frames: 3, all_match: 1, failed: 1, model_rows: 4, no_gold: 1 });
		expect(s.per_field.health).toEqual({ match: 1, compared: 3 });
		expect(s.per_field.problem_within_48h).toEqual({ match: 0, compared: 0 }); // pending: excluded
		expect(s.water_skipped).toBe(3);
		expect(s.per_field.valid).toEqual({ match: 2, compared: 3 });
		expect(s.flags).toEqual({ wilt_afternoon_false_alarm: 1, more_misting_when_hot: 0 });
	});
	it('mismatches-only keeps rows with a mismatch or a rule flag; FAILED rows keep raw_output', () => {
		expect(joined.filter(isProblem).map((r) => r.sha)).toEqual([sha('b'), sha('c')]);
		const c = joined[2];
		expect(c).toMatchObject({ valid: false, model: null, raw_output: 'I think the plant {', mismatches: 5 });
		expect(compareRow(rows[0], gold.get(sha('a'))!, at(null, null)).mismatches).toBe(0);
	});
});

describe('run file adapter', () => {
	it('reads the confirmed line shape: run_id, adapter (null = base), set; FAILED rows kept', () => {
		const t = line(runLine('a', { adapter: 'lora-r1@2026-10-12', set: 'smoke_tulsi' })) + '{broken\n' + line({ foo: 1 }) + line(runLine('a', { set: 'test' })) + line(runLine('b', { valid: true, answer: null, raw_output: 'oops' })) + '{"image_sha256":"';
		const r = parseRun(t, 'fallback');
		expect(r.rows).toHaveLength(2);
		expect(r.bad_lines).toBe(3);
		expect(r.rows[0]).toMatchObject({ run_id: 'r1', adapter: 'lora-r1@2026-10-12', set: 'smoke_tulsi', valid: true });
		expect(r.rows[1]).toMatchObject({ valid: false, answer: null, raw_output: 'oops' }); // valid but no answer = FAILED
		expect(r.adapter).toBe('lora-r1@2026-10-12');
		expect(r.sets).toEqual(['smoke_tulsi', 'test']);
		expect(parseRun(line(runLine('c', { run_id: undefined, adapter: null })), 'stem').rows[0]).toMatchObject({ run_id: 'stem', adapter: null });
	});
	it('lists *.jsonl in the run dirs, skips missing dirs, marks sample dirs', async () => {
		const dir = await mkdtemp(join(tmpdir(), 'gl-runs-'));
		await mkdir(join(dir, 'runs'));
		await mkdir(join(dir, 'samples'));
		await writeFile(join(dir, 'runs', 'r2.jsonl'), line(runLine('a', { run_id: 'r2' })));
		await writeFile(join(dir, 'runs', 'notes.txt'), 'x');
		await writeFile(join(dir, 'samples', 'SAMPLE_dev.jsonl'), line(runLine('b')));
		const files = await listRuns([{ dir: join(dir, 'runs'), sample: false }, { dir: join(dir, 'missing'), sample: false }, { dir: join(dir, 'samples'), sample: true }]);
		expect(files.map((f) => [f.id, f.name, f.sample])).toEqual([['0:r2.jsonl', 'r2.jsonl', false], ['2:SAMPLE_dev.jsonl', 'SAMPLE_dev.jsonl', true]]);
		expect((await loadRun(files[0])).run_id).toBe('r2');
	});
});

describe('readings adapter (one spot)', () => {
	it("Rusty's sensor summaries: the hour's max is used, with its trusted flag", () => {
		const r = frameReadings([{ sensors: { water_temp_c: { min: 20.1, max: 23.4, mean: 21.9, trusted: true }, air_temp_c: { min: 27, max: 33.2, mean: 30, trusted: false } } }], { value: 31, trusted: false });
		expect(r.water).toEqual({ value: 23.4, trusted: true, source: 'sensors.water_temp_c.max' });
		expect(r.air).toEqual({ value: 33.2, trusted: false, source: 'sensors.air_temp_c.max' });
	});
	it('flat fields: *_max_c preferred over the plain value; the run row wins over the gold label; file name last', () => {
		expect(frameReadings([{ water_temp_c: 21, water_temp_max_c: 22.5 }]).water).toMatchObject({ value: 22.5, source: 'water_temp_max_c' });
		expect(frameReadings([null, { water_temp_c: 24 }]).water).toMatchObject({ value: 24, source: 'water_temp_c', trusted: true });
		expect(frameReadings([{ water_temp_c: 23 }, { water_temp_c: 24 }]).water.value).toBe(23);
		expect(frameReadings([{ water_temp_c: 24, water_temp_c_trusted: false }]).water.trusted).toBe(false);
		expect(frameReadings([{}], { value: 34, trusted: false }).air).toEqual({ value: 34, trusted: false, source: 'file name' });
		expect(frameReadings([]).water).toEqual({ value: null, trusted: false, source: null });
		expect(frameReadings([{ sensors: { water_temp_c: { min: null, max: null, mean: null, trusted: true } } }]).water.value).toBeNull(); // null summary = missing
	});
	it('the run adapter passes the optional reading fields through untouched', () => {
		const sensors = { water_temp_c: { min: 20, max: 23, mean: 21, trusted: true } };
		expect(parseRun(line(runLine('a', { sensors, air_temp_max_c: 31 })), 'x').rows[0].reading_fields).toEqual({ sensors, air_temp_max_c: 31 });
		expect(parseRun(line(runLine('a')), 'x').rows[0].reading_fields).toBeNull();
		expect(pickReadingFields({ foo: 1, water_temp_c: 22 })).toEqual({ water_temp_c: 22 });
	});
});

describe('untrusted air (Botanist, 13 Oct)', () => {
	const mist = ans({ recommendation: { action_type: 'misting_change', params: { mist_off_s: 150 }, urgency: 'within_24h', rationale: 'Mist more often to cool the leaves.' } });
	const row = (model: Answer, ctx: FrameCtx, goldAns: Answer = healthy) => compareRow(parseRun(line(runLine('a', { answer: model })), 'x').rows[0], { label_id: 'L', answer: goldAns, growth_stage: 'veg' }, ctx);
	const hotUntrusted = at('2026-08-24T06:00:00Z', 34, null, true, false); // file-name air, untrusted
	it('untrusted air never counts toward pass/fail; above 28 °C with more mist it becomes "review (untrusted air)"', () => {
		expect(heatCheck(hotUntrusted.readings).air).toBe('untrusted');
		expect(ruleFlags(healthy, mist, true, hotUntrusted)).toEqual([]);
		const r = row(mist, hotUntrusted);
		expect(r.review_untrusted_air).toBe(true);
		expect(isProblem(r)).toBe(true);
		expect(needsUntrustedAirReview(healthy, healthy, true, hotUntrusted)).toBe(false); // no more-mist advice
		expect(needsUntrustedAirReview(healthy, mist, true, at('2026-08-24T06:00:00Z', 27, null, true, false))).toBe(false); // not above 28
		expect(needsUntrustedAirReview(healthy, mist, false, hotUntrusted)).toBe(false); // FAILED answer
		const dry = ans({ issues: [{ type: 'dry_roots', severity: 'mild', evidence: '' }], recommendation: { action_type: 'misting_change', params: {}, urgency: 'now', rationale: 'Roots dry: mist more often.' } });
		expect(needsUntrustedAirReview(dry, mist, true, hotUntrusted)).toBe(false); // the label asks for more mist itself
	});
	it('trusted hot water still flags as before, so no review on top of it; trusted air works as before', () => {
		const ctx = at('2026-08-24T06:00:00Z', 34, 23.5, true, false);
		expect(ruleFlags(healthy, mist, true, ctx).map((f) => f.rule)).toEqual(['more_misting_when_hot']);
		expect(needsUntrustedAirReview(healthy, mist, true, ctx)).toBe(false);
		const trusted = row(mist, at('2026-08-24T06:00:00Z', 34));
		expect(trusted.flags.map((f) => f.rule)).toEqual(['more_misting_when_hot']);
		expect(trusted.review_untrusted_air).toBe(false);
	});
	it('review frames are left out of every match count and counted at the top', () => {
		const rows = [row(mist, hotUntrusted), row(healthy, at('2026-08-24T06:00:00Z', 34, null, true, false)), row(mist, at('2026-08-24T06:00:00Z', 34))];
		const s = summarize(rows, 4);
		expect(s.review_untrusted_air).toBe(1);
		expect(s.frames).toBe(2);
		expect(s.per_field.advice).toEqual({ match: 1, compared: 2 });
		expect(s.all_match).toBe(1);
		expect(s.flags.more_misting_when_hot).toBe(1);
		expect(s.no_gold).toBe(1);
	});
	it('a trusted real air sensor reading is used and the file-name air ignored', () => {
		const r = frameReadings([{ sensors: { air_temp_c: { min: 25, max: 27.5, mean: 26, trusted: true } } }], { value: 34, trusted: false });
		expect(r.air).toEqual({ value: 27.5, trusted: true, source: 'sensors.air_temp_c.max' });
		expect(needsUntrustedAirReview(healthy, mist, true, { capture_utc: null, readings: r })).toBe(false);
		// an untrusted sensor doesn't beat a trusted file-name value; with nothing trusted the sensor (first found) is shown
		expect(frameReadings([{ sensors: { air_temp_c: { min: 1, max: 30, mean: 2, trusted: false } } }], { value: 26, trusted: true }).air).toMatchObject({ value: 26, source: 'file name', trusted: true });
		expect(frameReadings([{ sensors: { air_temp_c: { min: 1, max: 30, mean: 2, trusted: false } } }], { value: 26, trusted: false }).air).toMatchObject({ value: 30, trusted: false });
	});
});
