// Builds the dev-only SAMPLE run files in samples/runs/ from real drafts_v2 frames (so images load), with made-up answers
// that exercise every compare case. Not a real model run. Usage: node scripts/make-sample-runs.mjs
import { readFileSync, writeFileSync, mkdirSync } from 'node:fs';
const drafts = readFileSync('/990ep/ml/datasets/aer/drafts/drafts_v2.jsonl', 'utf8').split('\n').filter(Boolean).map((l) => JSON.parse(l));
const cam = drafts.filter((d) => d.device !== 'iphone' && d.valid);
const info = (d) => {
	const m = d.image_path.match(/__(\d{8})T(\d{2})\d{4}Z__t([0-9p]+|na)__/);
	return { sgtH: (Number(m[2]) + 8) % 24, t: m[3] === 'na' ? null : Number(m[3].replace('p', '.')) };
};
const hotAfternoon = cam.filter((d) => { const i = info(d); return i.t !== null && i.t > 30 && i.sgtH >= 12 && i.sgtH < 18; });
const morning = cam.filter((d) => { const i = info(d); return i.sgtH >= 7 && i.sgtH < 11; });
const pickN = (list, n, step) => Array.from({ length: n }, (_, k) => list[(k * step) % list.length]);
const frames = [...pickN(hotAfternoon, 5, 17), ...pickN(morning, 3, 23)];
const wilt = { type: 'wilting', severity: 'mild', evidence: 'upper leaves droop in the afternoon heat' };
const base = (d) => ({ ...d.answer, problem_within_48h: d.answer.problem_within_48h ?? { likely: false, type: null, confidence: 'medium' } });
const variants = [
	(a) => ({ ...a, health: 'mild_stress', issues: [wilt] }), // rule (a)
	(a) => ({ ...a, recommendation: { action_type: 'misting_change', params: { mist_off_s: 150 }, urgency: 'within_24h', rationale: 'Mist more often to cool the leaves.' } }), // rule (b)
	(a) => a, // same as draft
	null, // FAILED
	(a) => ({ ...a, growth_stage: 'flower', problem_within_48h: { likely: true, type: 'heat_stress', confidence: 'medium' } }),
	(a) => a,
	(a) => ({ ...a, issues: [{ type: 'chlorosis', severity: 'mild', evidence: 'pale lower leaves' }] }),
	(a) => a
];
const row = (d, k, run_id, adapter) => {
	const v = variants[k];
	const out = { frame_id: null, image_path: d.image_path, image_sha256: d.image_sha256, device: d.device, variety: d.variety, source: 'model_draft', model_version: d.model_version, prompt_hash: d.prompt_hash, temp_trusted: d.temp_trusted, valid: v !== null, answer: v ? v(base(d)) : null, raw_output: v ? null : 'SAMPLE failed output: {"health": "healthy", "growth_stage": ', run_id, adapter, set: k < 6 ? 'test' : 'smoke_tulsi' };
	// Rusty's future per-frame sensor summary shape, on a few rows only (made up), so the water part of the heat rule shows up.
	if (k === 1) out.sensors = { water_temp_c: { min: 21.8, max: 23.6, mean: 22.7, trusted: true }, air_temp_c: { min: 30.1, max: 35.9, mean: 33.4, trusted: false } };
	if (k === 5) out.sensors = { water_temp_c: { min: 22.4, max: 24.1, mean: 23.2, trusted: false } };
	return JSON.stringify(out);
};
mkdirSync('samples/runs', { recursive: true });
writeFileSync('samples/runs/SAMPLE_base_dev.jsonl', frames.map((d, k) => row(d, k, 'SAMPLE_base_dev', null)).join('\n') + '\n');
writeFileSync('samples/runs/SAMPLE_lora_dev.jsonl', frames.map((d, k) => row(d, (k + 2) % variants.length, 'SAMPLE_lora_dev', 'SAMPLE-lora@dev')).join('\n') + '\n');
console.log('wrote', frames.length, 'rows x 2 to samples/runs/');
console.log(frames.map((d) => d.image_sha256).join('\n'));
