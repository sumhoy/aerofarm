import { describe, expect, it } from 'vitest';
import { answerFromForm, mistValueError, oldMistGuess, type Issue, emptyForm, formFromAnswer, formsEqual, initialFormFromDraft, missingPicks, parseCameraName, restMatchesDraft, validateForm, isNaturallyPurple, type Answer, type FormState } from './schema.ts';
import { findTwins, inBadDayWindow, nextUnlabeled, orderItems, setupCounts, sgtDate, shortSetup } from './queue.ts';
import type { QueueItem } from './types.ts';

const ok = (over: Partial<FormState> = {}): FormState => ({ ...emptyForm(), health: 'healthy', growth_stage: 'veg', summary: 'fine', ...over });
const errs = (f: FormState, variety = 'sweet basil', temp_trusted = false) => validateForm(f, { variety, temp_trusted }).errors.map((e) => e.field);
const warns = (f: FormState, variety = 'sweet basil', temp_trusted = false) => validateForm(f, { variety, temp_trusted }).warnings.map((e) => e.field);

describe('validateForm', () => {
	it('a plain healthy veg label passes', () => {
		expect(errs(ok())).toEqual([]);
	});
	it('needs health and a person-set growth stage', () => {
		expect(errs(emptyForm())).toEqual(expect.arrayContaining(['health', 'growth_stage']));
	});
	it('summary max 200 chars', () => {
		expect(errs(ok({ summary: 'x'.repeat(201) }))).toContain('summary');
		expect(errs(ok({ summary: 'x'.repeat(200) }))).toEqual([]);
	});
	it('bad_day needs a category and routine must not have one', () => {
		expect(errs(ok({ example_set: 'bad_day' }))).toContain('bad_day_category');
		expect(errs(ok({ example_set: 'routine', bad_day_category: 'overwatering' }))).toContain('bad_day_category');
		expect(errs(ok({ example_set: 'bad_day', bad_day_category: 'overwatering' }))).toEqual([]);
	});
	it('flower on leaf basil cannot be healthy; tulasi can; unknown variety only warns', () => {
		expect(errs(ok({ growth_stage: 'flower' }), 'sweet basil')).toContain('health');
		expect(errs(ok({ growth_stage: 'late_flower_flush' }), 'thai basil')).toContain('health');
		expect(errs(ok({ growth_stage: 'flower' }), 'tulasi purple')).toEqual([]);
		expect(errs(ok({ growth_stage: 'flower' }), 'basil (variety unknown)')).toEqual([]);
		expect(warns(ok({ growth_stage: 'flower' }), 'basil (variety unknown)')).toContain('health');
		expect(errs(ok({ growth_stage: 'flower', health: 'mild_stress' }), 'sweet basil')).toEqual([]);
	});
	it('bolting goes with flower', () => {
		const f = ok({ health: 'mild_stress', issues: [{ type: 'bolting', severity: 'mild', evidence: 'spikes' }] });
		expect(errs(f)).toContain('growth_stage');
		expect(errs({ ...f, growth_stage: 'flower' })).toEqual([]);
	});
	it('purple colour on Thai basil / purple tulasi is not a deficiency', () => {
		const f = ok({ health: 'mild_stress', issues: [{ type: 'nutrient_deficiency_suspected', severity: 'mild', evidence: 'purple leaves' }] });
		expect(errs(f, 'thai basil')).toContain('issues.0.type');
		expect(errs(f, 'tulasi purple')).toContain('issues.0.type');
		expect(errs(f, 'sweet basil')).toEqual([]);
		const yellow = ok({ health: 'mild_stress', issues: [{ type: 'nutrient_deficiency_suspected', severity: 'mild', evidence: 'lower leaves yellowing' }] });
		expect(errs(yellow, 'thai basil')).toEqual([]);
		expect(isNaturallyPurple('tulasi green')).toBe(false);
	});
	it('enum and number checks', () => {
		expect(errs(ok({ issues: [{ type: '' as never, severity: 'mild', evidence: '' }] }))).toContain('issues.0.type');
		expect(errs(ok({ action_type: 'nutrient_dose', urgency: 'now', params: { ec_target_ms_cm: 'abc' } }))).toContain('params.ec_target_ms_cm');
		expect(errs(ok({ action_type: 'stress_induced' as never }))).toContain('action_type');
	});
	it('warnings: healthy with issues, heat stress while temp untrusted, no_change with urgency', () => {
		const f = ok({ issues: [{ type: 'heat_stress', severity: 'mild', evidence: 'cupping' }] });
		expect(warns(f)).toEqual(expect.arrayContaining(['health', 'issues']));
		expect(warns(f, 'sweet basil', true)).not.toContain('issues');
		expect(warns(ok({ urgency: 'now' }))).toContain('urgency');
	});
});

describe('form <-> answer', () => {
	it('round trips and converts params', () => {
		const f = ok({ action_type: 'nutrient_dose', urgency: 'within_24h', params: { ec_target_ms_cm: '1.2', product: ' A+B ', volume_ml: '' } });
		const a = answerFromForm(f);
		expect(a.recommendation.params).toEqual({ ec_target_ms_cm: 1.2, product: 'A+B' });
		expect(formsEqual(formFromAnswer(a), f)).toBe(true);
	});
	it('unknown enum values from a draft become blank instead of being saved', () => {
		const f = formFromAnswer({ health: 'great', growth_stage: 'mature', issues: [], recommendation: { action_type: 'water_more', params: {}, urgency: 'asap', rationale: '' }, problem_within_48h: null, summary: '' } as never);
		expect(f.health).toBe('');
		expect(f.growth_stage).toBe('');
		expect(f.action_type).toBe('no_change');
		expect(f.urgency).toBe('none');
	});
});

describe('capture info', () => {
	it('parses camera file names', () => {
		expect(parseCameraName('/r/1280x960/s3-cam-01__20260819T041902Z__t38p0__h54p5__8973744c.jpg')).toEqual({ capture_utc: '2026-08-19T04:19:02Z', temp_c: 38, rh_pct: 54.5 });
		expect(parseCameraName('/r/s3-cam-01__20260725T102301Z__tna__hna__0a2326cb.jpg')).toEqual({ capture_utc: '2026-07-25T10:23:01Z', temp_c: null, rh_pct: null });
		expect(parseCameraName('/r/iphone/thai_basil/IMG_9122.HEIC').capture_utc).toBeNull();
	});
});

describe('nextUnlabeled', () => {
	const q = (sha: string, variety: string, labeled: boolean, twin_of: string | null = null, valid = true): QueueItem => ({ sha, variety, valid, labeled, twin_of, device: 's3-cam-01', capture_utc: null, setup_id: null, confidence: null, disagree: false, split: null, review: null });
	const items = [q('a', 'thai basil', true), q('b', 'sweet basil', false), q('c', 'thai basil', false, null, false), q('d', 'thai basil', false), q('e', 'thai basil', false, 'd')];
	it('skips labeled and skipped, filters by variety, continues after the current one and wraps', () => {
		expect(nextUnlabeled(items, { variety: '', setup: '', skipped: new Set() })).toBe('b');
		expect(nextUnlabeled(items, { variety: 'thai basil', setup: '', skipped: new Set() })).toBe('c');
		expect(nextUnlabeled(items, { variety: 'thai basil', setup: '', skipped: new Set(['c']) })).toBe('d');
		expect(nextUnlabeled(items, { variety: '', setup: '', skipped: new Set(), after: 'c' })).toBe('d');
		expect(nextUnlabeled(items, { variety: '', setup: '', skipped: new Set(), after: 'd' })).toBe('b');
		expect(nextUnlabeled(items, { variety: '', setup: '', skipped: new Set(['b', 'c', 'd']) })).toBeNull();
	});
});

describe('findTwins', () => {
	it('maps an iPhone .jpg to the .HEIC with the same folder and name', () => {
		const t = findTwins([
			{ image_path: '/r/iphone/thai_basil/IMG_1.HEIC', image_sha256: 'h1' },
			{ image_path: '/r/iphone/thai_basil/IMG_1.jpg', image_sha256: 'j1' },
			{ image_path: '/r/iphone/sweet_basil/IMG_1.jpg', image_sha256: 'j2' },
			{ image_path: '/r/1280x720/s3-cam-01__20260725T102301Z__tna__hna__0a2326cb.jpg', image_sha256: 'c1' }
		]);
		expect([...t]).toEqual([['j1', 'h1']]);
	});
});

const draftAnswer: Answer = {
	health: 'healthy',
	growth_stage: 'seedling',
	issues: [],
	recommendation: { action_type: 'no_change', params: {}, urgency: 'none', rationale: '' },
	problem_within_48h: null,
	summary: 'Basil.'
};

describe('weak fields (not pre-filled from the draft)', () => {
	it('stage is never pre-filled; health is blank on camera frames but kept on iPhone', () => {
		const cam = initialFormFromDraft(draftAnswer, 's3-cam-01');
		expect(cam.growth_stage).toBe('');
		expect(cam.health).toBe('');
		expect(cam.summary).toBe('Basil.');
		const ph = initialFormFromDraft(draftAnswer, 'iphone');
		expect(ph.growth_stage).toBe('');
		expect(ph.health).toBe('healthy');
		expect(missingPicks(cam, 's3-cam-01')).toEqual(['growth_stage', 'health']);
		expect(missingPicks(ph, 'iphone')).toEqual(['growth_stage']);
	});
	it('"accept rest" compares everything except the weak fields', () => {
		const d = formFromAnswer(draftAnswer);
		const picked = { ...initialFormFromDraft(draftAnswer, 's3-cam-01'), growth_stage: 'veg' as const, health: 'mild_stress' as const };
		expect(restMatchesDraft(picked, d, 's3-cam-01')).toBe(true);
		expect(restMatchesDraft({ ...picked, summary: 'changed' }, d, 's3-cam-01')).toBe(false);
		// on iPhone health is not weak, so changing it counts as an edit
		expect(restMatchesDraft({ ...picked }, d, 'iphone')).toBe(false);
		expect(restMatchesDraft({ ...picked, health: 'healthy' }, d, 'iphone')).toBe(true);
	});
});

describe('bad days first', () => {
	const cam = (sha: string, capture_utc: string, setup_id: string | null = 's01_jar'): QueueItem => ({ sha, variety: 'basil (variety unknown)', valid: true, labeled: false, twin_of: null, device: 's3-cam-01', capture_utc, setup_id, confidence: null, disagree: false, split: null, review: null });
	const ph = (sha: string): QueueItem => ({ sha, variety: 'thai basil', valid: true, labeled: false, twin_of: null, device: 'iphone', capture_utc: null, setup_id: null, confidence: null, disagree: false, split: null, review: null });
	it('uses SGT dates at the window edges', () => {
		expect(sgtDate('2026-07-24T16:30:00Z')).toBe('2026-07-25');
		expect(inBadDayWindow(cam('x', '2026-07-24T16:30:00Z'))).toBe(true); // 25 Jul 00:30 SGT
		expect(inBadDayWindow(cam('x', '2026-07-24T15:59:59Z'))).toBe(false); // 24 Jul SGT
		expect(inBadDayWindow(cam('x', '2026-08-02T15:59:00Z'))).toBe(true); // 2 Aug 23:59 SGT
		expect(inBadDayWindow(cam('x', '2026-08-02T16:00:00Z'))).toBe(false); // 3 Aug SGT
		expect(inBadDayWindow(cam('x', '2026-08-18T16:00:00Z'))).toBe(true); // 19 Aug SGT
		expect(inBadDayWindow(cam('x', '2026-08-26T16:00:00Z'))).toBe(false); // 27 Aug SGT
		expect(inBadDayWindow(ph('p'))).toBe(false);
	});
	it('orders bad-day camera, other camera, then iPhone, stable within groups; file order unchanged', () => {
		const list = [ph('p1'), cam('c-sep', '2026-09-04T03:00:00Z'), cam('c-jul', '2026-07-27T03:00:00Z'), ph('p2'), cam('c-aug', '2026-08-22T03:00:00Z'), cam('c-aug5', '2026-08-05T03:00:00Z')];
		expect(orderItems(list, 'bad_days_first').map((i) => i.sha)).toEqual(['c-jul', 'c-aug', 'c-sep', 'c-aug5', 'p1', 'p2']);
		expect(orderItems(list, 'file').map((i) => i.sha)).toEqual(list.map((i) => i.sha));
		expect(nextUnlabeled(orderItems(list, 'bad_days_first'), { variety: '', setup: '', skipped: new Set() })).toBe('c-jul');
	});
	it('setup filter keeps only camera frames of that setup; counts per setup', () => {
		const list = [cam('a', '2026-07-27T03:00:00Z', 's01_jar'), cam('b', '2026-08-22T03:00:00Z', 's03_window_closeup'), ph('p')];
		expect(nextUnlabeled(list, { variety: '', setup: 's03_window_closeup', skipped: new Set() })).toBe('b');
		expect(nextUnlabeled(list, { variety: 'thai basil', setup: 's01_jar', skipped: new Set() })).toBeNull();
		expect(setupCounts(list)).toEqual([{ setup_id: 's01_jar', total: 1, labeled: 0 }, { setup_id: 's03_window_closeup', total: 1, labeled: 0 }]);
		expect(shortSetup('s03_window_closeup')).toBe('s03');
	});
});

describe('misting_change (v0.7, §4a ranges)', () => {
	const wilt = { type: 'wilting' as const, severity: 'mild' as const, evidence: 'leaves hanging' };
	const mist = (params: Record<string, string>, issues: Issue[] = [wilt]) => ok({ health: 'mild_stress', issues, action_type: 'misting_change', urgency: 'within_24h', params });
	it('accepts exactly one setting inside its range and step', () => {
		expect(errs(mist({ mist_off_s: '240' }))).toEqual([]);
		expect(errs(mist({ mist_off_s: '120' }))).toEqual([]);
		expect(errs(mist({ mist_off_s: '360' }))).toEqual([]);
		expect(errs(mist({ mist_on_s: '3.5' }))).toEqual([]);
		expect(errs(mist({ mist_on_s: '2' }))).toEqual([]);
	});
	it('blocks out of range, off-step, empty, both, and old keys', () => {
		expect(errs(mist({ mist_off_s: '90' }))).toContain('params.mist');
		expect(errs(mist({ mist_off_s: '390' }))).toContain('params.mist');
		expect(errs(mist({ mist_off_s: '250' }))).toContain('params.mist');
		expect(errs(mist({ mist_on_s: '5.5' }))).toContain('params.mist');
		expect(errs(mist({ mist_on_s: '3.2' }))).toContain('params.mist');
		expect(errs(mist({ mist_on_s: '' }))).toContain('params.mist');
		expect(errs(mist({ mist_off_s: '240', mist_on_s: '3' }))).toContain('params.mist');
		expect(errs(mist({ off_s: '300' }))).toContain('params.mist');
		expect(errs(mist({}))).toContain('params.mist');
		expect(mistValueError('mist_on_s', 'abc')).toMatch(/number/);
	});
	it('needs a visible wilting or dry_roots issue', () => {
		expect(errs(mist({ mist_off_s: '240' }, []))).toContain('action_type');
		expect(errs(mist({ mist_off_s: '240' }, [{ type: 'dry_roots', severity: 'mild', evidence: '' }]))).toEqual([]);
		expect(warns(mist({ mist_off_s: '240' }))).toContain('action_type');
	});
	it('saves the setting as a number; old-format drafts are not pre-filled but kept as a read-only guess', () => {
		expect(answerFromForm(mist({ mist_on_s: '3.5' })).recommendation.params).toEqual({ mist_on_s: 3.5 });
		const old: Answer = { health: 'mild_stress', growth_stage: 'veg', issues: [wilt], recommendation: { action_type: 'misting_change', params: { on_s: 5, off_s: 300 }, urgency: 'now', rationale: '' }, problem_within_48h: null, summary: '' };
		expect(formFromAnswer(old).params).toEqual({});
		expect(oldMistGuess(old)).toEqual({ on_s: 5, off_s: 300 });
		const both: Answer = { ...old, recommendation: { ...old.recommendation, params: { mist_off_s: 240, mist_on_s: 3 } } };
		expect(formFromAnswer(both).params).toEqual({});
		expect(oldMistGuess(both)).not.toBeNull();
		const v7: Answer = { ...old, recommendation: { ...old.recommendation, params: { mist_off_s: 240 } } };
		expect(formFromAnswer(v7).params).toEqual({ mist_off_s: '240' });
		expect(oldMistGuess(v7)).toBeNull();
	});
});
