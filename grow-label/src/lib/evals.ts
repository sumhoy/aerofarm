// Eval results (DATA_SPEC v0.7 addendum): one line per training run, plus a "baseline" row.
export interface EvalRun {
	run_id: string;
	finished_utc: string | null;
	adapter: string | null;
	base_model: string | null;
	test_n: number | null;
	stage_acc: number | null;
	health_acc: number | null;
	issue_f1: number | null;
	valid_json_rate: number | null;
	baseline: string | null;
	promoted: boolean;
	notes: string | null;
}

const frac = (v: unknown) => (typeof v === 'number' && Number.isFinite(v) && v >= 0 && v <= 1 ? v : null);
const str = (v: unknown) => (typeof v === 'string' && v !== '' ? v : null);

/** Broken lines and lines without run_id are skipped. Scores outside 0–1 become null (unknown), never 0. Oldest first. */
export function parseEvals(text: string): EvalRun[] {
	const runs: EvalRun[] = [];
	for (const line of text.split('\n')) {
		if (line.trim() === '') continue;
		let r: Record<string, unknown>;
		try {
			r = JSON.parse(line);
		} catch {
			continue;
		}
		if (!r || typeof r.run_id !== 'string' || r.run_id === '') continue;
		runs.push({
			run_id: r.run_id,
			finished_utc: str(r.finished_utc),
			adapter: str(r.adapter),
			base_model: str(r.base_model),
			test_n: typeof r.test_n === 'number' && Number.isInteger(r.test_n) && r.test_n >= 0 ? r.test_n : null,
			stage_acc: frac(r.stage_acc),
			health_acc: frac(r.health_acc),
			issue_f1: frac(r.issue_f1),
			valid_json_rate: frac(r.valid_json_rate),
			baseline: str(r.baseline),
			promoted: r.promoted === true,
			notes: str(r.notes)
		});
	}
	return runs.sort((a, b) => (a.finished_utc ?? '').localeCompare(b.finished_utc ?? ''));
}

/** Botanist's spot check of the untrained drafts_v2 (SPOTCHECK_drafts_v2.md, 4 Oct 2026). Used when evals has no baseline row. */
export const SPOTCHECK_BASELINE = {
	test_n: 30,
	stage_right: 11,
	health_right: 22,
	iphone_n: 12,
	iphone_health_right: 12,
	iphone_stage_right: 7,
	source: "Botanist's spot check of 30 untrained drafts (SPOTCHECK_drafts_v2.md, 4 Oct)"
};

export interface Baseline {
	test_n: number;
	stage_acc: number;
	health_acc: number;
	issue_f1: number | null;
	valid_json_rate: number | null;
	source: string;
	from_evals: boolean;
}

export function baselineOf(runs: EvalRun[]): Baseline {
	const b = runs.find((r) => r.run_id === 'baseline');
	if (b && b.stage_acc !== null && b.health_acc !== null) {
		return { test_n: b.test_n ?? 0, stage_acc: b.stage_acc, health_acc: b.health_acc, issue_f1: b.issue_f1, valid_json_rate: b.valid_json_rate, source: b.notes ?? 'evals.jsonl baseline row', from_evals: true };
	}
	const s = SPOTCHECK_BASELINE;
	return { test_n: s.test_n, stage_acc: s.stage_right / s.test_n, health_acc: s.health_right / s.test_n, issue_f1: null, valid_json_rate: null, source: s.source, from_evals: false };
}

/** Real training runs (not the baseline row). */
export const trainedRuns = (runs: EvalRun[]) => runs.filter((r) => r.run_id !== 'baseline');

/** The model counts as trained once a non-baseline run has been promoted. Until then /today asks for stage and camera-health picks. */
export const hasTrainedModel = (runs: EvalRun[]) => trainedRuns(runs).some((r) => r.promoted);

export const pct = (v: number | null) => (v === null ? 'unknown' : `${Math.round(v * 100)}%`);
