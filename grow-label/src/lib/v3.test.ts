import { describe, expect, it } from 'vitest';
import { agreeForm, validateForm, type Answer } from './schema.ts';
import { findDisagreements, hasConfidence, leastSureFirst, orderItems } from './queue.ts';
import { baselineOf, hasTrainedModel, parseEvals, pct, trainedRuns } from './evals.ts';
import { labelProgress } from './score.ts';
import { recommendationText, topIssue } from './today.ts';
import type { QueueItem } from './types.ts';

const answer: Answer = {
	health: 'mild_stress',
	growth_stage: 'flower',
	issues: [
		{ type: 'wilting', severity: 'mild', evidence: 'tips droop' },
		{ type: 'chlorosis', severity: 'moderate', evidence: 'lower leaves' }
	],
	recommendation: { action_type: 'no_change', params: {}, urgency: 'none', rationale: '' },
	problem_within_48h: null,
	summary: 'Flowering basil, some yellow leaves.'
};

describe('Agree on /today', () => {
	it('untrained model: stage (and camera health) must be picked; the model guess is not used', () => {
		const cam = agreeForm(answer, 's3-cam-01', {}, true);
		expect(cam.missing).toEqual(['growth_stage', 'health']);
		expect(cam.form.growth_stage).toBe('');
		expect(validateForm(cam.form, { variety: 'sweet basil', temp_trusted: false }).errors.length).toBeGreaterThan(0);
		expect(agreeForm(answer, 's3-cam-01', { growth_stage: 'veg' }, true).missing).toEqual(['health']);
		const done = agreeForm(answer, 's3-cam-01', { growth_stage: 'veg', health: 'healthy' }, true);
		expect(done.missing).toEqual([]);
		expect(done.form.growth_stage).toBe('veg');
		expect(done.form.health).toBe('healthy');
		expect(done.form.summary).toBe(answer.summary); // the rest is the model answer
		expect(validateForm(done.form, { variety: 'sweet basil', temp_trusted: false }).errors).toEqual([]);
	});
	it('iPhone needs only the stage; health stays the model answer', () => {
		const r = agreeForm(answer, 'iphone', { growth_stage: 'flower' }, true);
		expect(r.missing).toEqual([]);
		expect(r.form.health).toBe('mild_stress');
		expect(agreeForm(answer, 'iphone', {}, true).missing).toEqual(['growth_stage']);
	});
	it('trained model: Agree takes the model answer whole', () => {
		const r = agreeForm(answer, 's3-cam-01', {}, false);
		expect(r.missing).toEqual([]);
		expect(r.form.growth_stage).toBe('flower');
	});
	it('card text: worst problem first, plain recommendation', () => {
		expect(topIssue(answer)?.type).toBe('chlorosis');
		expect(topIssue({ ...answer, issues: [] })).toBeNull();
		expect(recommendationText(answer)).toBe('No change');
		expect(recommendationText({ ...answer, recommendation: { action_type: 'misting_change', params: { mist_off_s: 240 }, urgency: 'within_24h', rationale: '' } })).toBe('misting change (mist_off_s 240) · within 24h');
	});
});

describe('Least sure first', () => {
	const it_ = (sha: string, confidence: number | null, disagree = false): QueueItem => ({ sha, variety: 'v', valid: true, labeled: false, twin_of: null, device: 's3-cam-01', capture_utc: null, setup_id: 's01', confidence, disagree, split: null, review: null });
	it('disagreements first, then lowest confidence; unknown last (not as 0), stable', () => {
		const list = [it_('u1', null), it_('h', 0.9), it_('l', 0.2), it_('zero', 0), it_('d', 0.95, true), it_('u2', null), it_('m', 0.5), it_('du', null, true)];
		expect(leastSureFirst(list).map((i) => i.sha)).toEqual(['d', 'du', 'zero', 'l', 'm', 'h', 'u1', 'u2']);
		expect(orderItems(list, 'least_sure_first').map((i) => i.sha)[0]).toBe('d');
	});
	it('without any confidence it is unavailable and keeps file order', () => {
		const list = [it_('a', null), it_('b', null, true)];
		expect(hasConfidence(list)).toBe(false);
		expect(orderItems(list, 'least_sure_first').map((i) => i.sha)).toEqual(['a', 'b']);
		expect(hasConfidence([it_('a', 0)])).toBe(true);
	});
	it('a draft disagrees when stage or health differs from the newest label for the same setup and SGT day', () => {
		const path = (ts: string) => `/raw/cam/s3-cam-01__${ts}__t30p0__h60p0__ab.jpg`;
		const d = (sha: string, ts: string, stage: string, health: string, device = 's3-cam-01') => ({ image_sha256: sha, image_path: path(ts), device, valid: true, answer: { growth_stage: stage, health } });
		const l = (sha: string, ts: string, created_at: string, stage: string, health: string) => ({ image_sha256: sha, image_path: path(ts), created_at, growth_stage: stage, answer: { health } });
		const drafts = [
			d('a', '20260820T010000Z', 'veg', 'healthy'), // same day as label (veg/healthy) -> agree
			d('b', '20260820T050000Z', 'flower', 'healthy'), // stage differs -> disagree
			d('c', '20260820T170000Z', 'flower', 'healthy'), // 21 Aug 01:00 SGT: other day, no label -> no
			d('e', '20260820T060000Z', 'veg', 'mild_stress'), // health differs -> disagree
			d('i', '20260820T060000Z', 'flower', 'dead', 'iphone') // iPhone never
		];
		const labels = [
			l('x', '20260820T020000Z', '2026-09-01T00:00:00Z', 'flower', 'healthy'), // older label, superseded
			l('y', '20260820T030000Z', '2026-09-02T00:00:00Z', 'veg', 'healthy')
		];
		const r = findDisagreements(drafts, labels, () => 's01', (p) => {
			const m = p.match(/__(\d{8})T(\d{2})(\d{2})(\d{2})Z/);
			return m ? `${m[1].slice(0, 4)}-${m[1].slice(4, 6)}-${m[1].slice(6)}T${m[2]}:${m[3]}:${m[4]}Z` : null;
		});
		expect([...r].sort()).toEqual(['b', 'e']);
	});
});

describe('evals.jsonl', () => {
	const base = { run_id: 'baseline', adapter: null, test_n: 30, stage_acc: 0.367, health_acc: 0.733, issue_f1: null, valid_json_rate: null, promoted: false };
	it('parses rows, skips broken lines, keeps unknown as null (never 0)', () => {
		const text = [JSON.stringify(base), '{broken', JSON.stringify({ adapter: 'x' }), JSON.stringify({ run_id: 'r1', finished_utc: '2026-10-10T00:00:00Z', adapter: 'lora-r1', test_n: 60, stage_acc: 0.7, health_acc: 1.4, issue_f1: 0.41, valid_json_rate: 0.98, promoted: true }), ''].join('\n');
		const runs = parseEvals(text);
		expect(runs.map((r) => r.run_id)).toEqual(['baseline', 'r1']);
		expect(runs[1].health_acc).toBeNull(); // out of range
		expect(runs[0].issue_f1).toBeNull();
		expect(pct(runs[0].issue_f1)).toBe('unknown');
		expect(pct(0)).toBe('0%');
		expect(trainedRuns(runs).map((r) => r.run_id)).toEqual(['r1']);
		expect(hasTrainedModel(runs)).toBe(true);
		expect(hasTrainedModel(parseEvals(JSON.stringify(base)))).toBe(false);
		expect(hasTrainedModel(parseEvals(JSON.stringify({ ...base, run_id: 'r0', promoted: false })))).toBe(false);
	});
	it('baseline: evals row when present, else the spot-check constants', () => {
		const b = baselineOf(parseEvals(JSON.stringify(base)));
		expect(b.from_evals).toBe(true);
		expect(b.stage_acc).toBe(0.367);
		expect(b.issue_f1).toBeNull();
		const c = baselineOf([]);
		expect(c.from_evals).toBe(false);
		expect(c.test_n).toBe(30);
		expect(c.stage_acc).toBeCloseTo(11 / 30);
		expect(c.health_acc).toBeCloseTo(22 / 30);
	});
});

describe('label progress', () => {
	it('counts camera/iPhone, bad-day and per variety from the latest labels', () => {
		const drafts = [
			{ image_sha256: 'a', device: 's3-cam-01', variety: 'basil' },
			{ image_sha256: 'b', device: 'iphone', variety: 'thai basil' },
			{ image_sha256: 'c', device: 'iphone', variety: 'thai basil' }
		];
		const labels = [
			{ image_sha256: 'a', image_path: '/raw/cam/x.jpg', example_set: 'bad_day' },
			{ image_sha256: 'b', image_path: '/raw/iphone/b.jpg', example_set: 'routine' }
		];
		const p = labelProgress(drafts, labels);
		expect(p).toMatchObject({ labeled: 2, camera: 1, iphone: 1, bad_day: 1, drafts_total: 3 });
		expect(p.by_variety).toEqual([
			{ variety: 'thai basil', labeled: 1, total: 2 },
			{ variety: 'basil', labeled: 1, total: 1 }
		]);
	});
});
