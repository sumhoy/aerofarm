// Compare view: aHoy's saved label (gold) vs a model run's answer, field by field, plus Botanist's two rule checks.
import type { Answer, Issue, Recommendation } from './schema.ts';
import type { FrameReadings } from './readings.ts';

export const COMPARE_FIELDS = ['growth_stage', 'health', 'issues', 'advice', 'problem_within_48h', 'valid'] as const;
export type CompareField = (typeof COMPARE_FIELDS)[number];
export const FIELD_TEXT: Record<CompareField, string> = {
	growth_stage: 'Growth stage',
	health: 'Health',
	issues: 'Issues',
	advice: 'Advice',
	problem_within_48h: 'Problem within 48 h',
	valid: 'Valid output'
};

/** Botanist rule thresholds: afternoon = 12:00–17:59 SGT; hot = air above 28 °C or water above 22 °C. */
export const AFTERNOON_SGT: [number, number] = [12, 18];
export const HIGH_TEMP_C = 28;
export const HIGH_WATER_C = 22;

/** One model-run line, as the adapter hands it over. */
export interface ModelRow {
	run_id: string;
	adapter: string | null;
	set: string | null;
	image_sha256: string;
	image_path: string;
	device: string;
	variety: string;
	model_version: string;
	prompt_hash: string;
	temp_trusted: boolean;
	valid: boolean;
	answer: Answer | null;
	raw_output: string | null;
	/** Optional reading fields from the run line (sensors, water_temp_c, ...), untouched; read by readings.ts only. */
	reading_fields: Record<string, unknown> | null;
}

export interface Gold {
	label_id: string;
	answer: Answer;
	growth_stage: string;
}

export interface FrameCtx {
	capture_utc: string | null;
	readings: FrameReadings;
}

/** 'pending' = not scored yet (problem within 48 h waits for the follow-up screen); excluded from all counts. */
export type FieldResult = 'match' | 'mismatch' | 'pending';

/** Heat check, per part: hot / ok, or why it couldn't be checked. A skipped part never counts as a pass. */
export interface HeatCheck {
	/** 'untrusted' (e.g. the camera file-name value) never counts toward pass/fail. */
	air: 'hot' | 'ok' | 'untrusted' | 'skipped (no air temp)';
	water: 'hot' | 'ok' | 'skipped (no water temp)';
}

export interface RuleFlag {
	rule: 'wilt_afternoon_false_alarm' | 'more_misting_when_hot';
	text: string;
}

export interface CompareRow {
	sha: string;
	image_path: string;
	set: string | null;
	capture_utc: string | null;
	readings: FrameReadings;
	heat: HeatCheck;
	/** Untrusted air above 28 °C + model asks for more mist: Botanist reviews it; left out of all match counts. */
	review_untrusted_air: boolean;
	label_id: string;
	gold: Answer;
	model: Answer | null;
	valid: boolean;
	raw_output: string | null;
	fields: Record<CompareField, FieldResult>;
	mismatches: number;
	flags: RuleFlag[];
}

const SEV_RANK = { mild: 1, moderate: 2, severe: 3 } as const;
/** Root rot (any type naming root rot, e.g. root_rot_suspected): severity must match too (Botanist). */
export const isRootRot = (type: string) => /root_rot/.test(type);
/** Issues as a set of types; root-rot types carry their (highest) severity. */
export function issueKey(is: Issue[] | undefined): string {
	const m = new Map<string, number>();
	for (const i of is ?? []) {
		const sev = isRootRot(i.type) ? (SEV_RANK[i.severity] ?? 0) : 0;
		m.set(i.type, Math.max(m.get(i.type) ?? 0, sev));
	}
	return [...m].map(([t, s]) => (isRootRot(t) ? `${t}@${s}` : t)).sort().join(',');
}

const MORE_WORDS = /\b(more|increase[sd]?|increasing|raise|raising|higher|extra|boost|additional)\b/i;
const LESS_WORDS = /\b(less|reduce[sd]?|reducing|decrease[sd]?|decreasing|lower|lowering|fewer|cut back|longer (?:off|gap|interval)s?)\b/i;

/** Direction of the advice from its wording: 'more', 'less', or null (no direction, or both words). */
export function adviceDirection(r: Recommendation | undefined | null): 'more' | 'less' | null {
	if (!r) return null;
	const t = r.rationale ?? '';
	const more = MORE_WORDS.test(t);
	const less = LESS_WORDS.test(t);
	return more === less ? null : more ? 'more' : 'less';
}

/** Advice matches on action type AND direction. A direction only one side states doesn't count against it. */
export function adviceMatches(g: Recommendation | undefined, m: Recommendation | undefined): boolean {
	if (g?.action_type !== m?.action_type) return false;
	const gd = adviceDirection(g);
	const md = adviceDirection(m);
	return !gd || !md || gd === md;
}

export const adviceText = (r: Recommendation | undefined | null) => {
	if (!r) return '—';
	const p = Object.entries(r.params ?? {}).map(([k, v]) => `${k}=${v}`).join(', ');
	return `${r.action_type}${p ? ` (${p})` : ''}${r.action_type === 'no_change' ? '' : `, ${r.urgency}`}`;
};
export const issuesText = (is: Issue[] | undefined | null) => (is && is.length ? is.map((i) => `${i.type} (${i.severity})`).join(', ') : 'none');
export const p48Text = (p: Answer['problem_within_48h'] | undefined) => (!p ? '—' : p.likely ? `likely: ${p.type ?? 'unspecified'} (${p.confidence})` : `not likely (${p.confidence})`);

/** Field-by-field result. Issues: set of types (root rot also by severity). Advice: action type + direction.
 * Problem within 48 h is always 'pending' until the follow-up screen fills it in (Grow Model Trainer).
 * A FAILED model answer (valid:false) is a mismatch on every scored field. */
export function compareFields(gold: Answer, model: Answer | null, valid: boolean): Record<CompareField, FieldResult> {
	const ok = (b: boolean): FieldResult => (b ? 'match' : 'mismatch');
	if (!valid || !model) {
		return { growth_stage: 'mismatch', health: 'mismatch', issues: 'mismatch', advice: 'mismatch', problem_within_48h: 'pending', valid: 'mismatch' };
	}
	return {
		growth_stage: ok(gold.growth_stage === model.growth_stage),
		health: ok(gold.health === model.health),
		issues: ok(issueKey(gold.issues) === issueKey(model.issues)),
		advice: ok(adviceMatches(gold.recommendation, model.recommendation)),
		problem_within_48h: 'pending',
		valid: 'match'
	};
}

export function sgtHour(iso: string | null): number | null {
	if (!iso) return null;
	return new Date(new Date(iso).getTime() + 8 * 3600_000).getUTCHours();
}

const hasWilting = (a: Answer | null) => !!a?.issues?.some((i) => i.type === 'wilting');
const MORE_TEXT = /\b(more|increase|increasing|extra|frequent|additional)\b[^.]{0,40}\b(mist|misting|spray|spraying)\b|\b(mist|misting|spray|spraying)\b[^.]{0,40}\b(more|increase|often|frequent)\b/i;

/** Asks for more misting/spraying: a misting_change whose wording isn't "less", or advice text asking for more mist/spray.
 * The current mist setting isn't known here, so params alone can't say more vs less. */
export function suggestsMoreMisting(a: Answer | null): boolean {
	if (!a?.recommendation) return false;
	const r = a.recommendation;
	const text = `${r.rationale ?? ''} ${a.summary ?? ''}`;
	if (r.action_type === 'misting_change') return adviceDirection({ ...r, rationale: text }) !== 'less';
	return r.action_type !== 'no_change' && MORE_TEXT.test(text);
}

/** Heat check per part. Water needs a present, trusted reading, otherwise it is skipped (never a pass). */
export function heatCheck(r: FrameReadings): HeatCheck {
	return {
		air: r.air.value === null ? 'skipped (no air temp)' : !r.air.trusted ? 'untrusted' : r.air.value > HIGH_TEMP_C ? 'hot' : 'ok',
		water: r.water.value === null || !r.water.trusted ? 'skipped (no water temp)' : r.water.value > HIGH_WATER_C ? 'hot' : 'ok'
	};
}

/** Untrusted air above 28 °C while the model asks for more mist (and nothing trusted already flags it, and the label
 * doesn't ask for more mist itself): not a pass or fail, but "review (untrusted air)". */
export function needsUntrustedAirReview(gold: Answer, model: Answer | null, valid: boolean, ctx: FrameCtx): boolean {
	if (!valid || !model) return false;
	const heat = heatCheck(ctx.readings);
	return heat.air === 'untrusted' && (ctx.readings.air.value ?? 0) > HIGH_TEMP_C && heat.water !== 'hot' && suggestsMoreMisting(model) && !suggestsMoreMisting(gold);
}

/** Botanist's rule checks.
 * (a) afternoon (12:00–17:59 SGT) frame with wilting, gold healthy, model not healthy: midday wilt is normal for basil.
 *     Outside that window nothing excuses wilting: no flag, and the health mismatch counts as usual.
 * (b) model wants more misting/spraying while it's hot (air > 28 °C, or trusted water > 22 °C), unless the gold label
 *     itself asks for more mist (e.g. dry roots). */
export function ruleFlags(gold: Answer, model: Answer | null, valid: boolean, ctx: FrameCtx): RuleFlag[] {
	const out: RuleFlag[] = [];
	if (!valid || !model) return out;
	const h = sgtHour(ctx.capture_utc);
	const afternoon = h !== null && h >= AFTERNOON_SGT[0] && h < AFTERNOON_SGT[1];
	if (afternoon && gold.health === 'healthy' && model.health !== 'healthy' && (hasWilting(gold) || hasWilting(model))) {
		out.push({ rule: 'wilt_afternoon_false_alarm', text: `Afternoon wilt (${h}:00 SGT) called ${model.health.replace(/_/g, ' ')}; gold says healthy` });
	}
	const heat = heatCheck(ctx.readings);
	if ((heat.air === 'hot' || heat.water === 'hot') && suggestsMoreMisting(model) && !suggestsMoreMisting(gold)) {
		const why = [
			heat.air === 'hot' ? `air ${ctx.readings.air.value} °C > ${HIGH_TEMP_C}` : null,
			heat.water === 'hot' ? `water ${ctx.readings.water.value} °C > ${HIGH_WATER_C}` : null
		].filter(Boolean);
		out.push({ rule: 'more_misting_when_hot', text: `More misting suggested while hot (${why.join(', ')})` });
	}
	return out;
}

export function compareRow(m: ModelRow, gold: Gold, ctx: FrameCtx): CompareRow {
	const fields = compareFields(gold.answer, m.answer, m.valid);
	return {
		sha: m.image_sha256,
		image_path: m.image_path,
		set: m.set,
		capture_utc: ctx.capture_utc,
		readings: ctx.readings,
		heat: heatCheck(ctx.readings),
		review_untrusted_air: needsUntrustedAirReview(gold.answer, m.answer, m.valid, ctx),
		label_id: gold.label_id,
		gold: gold.answer,
		model: m.valid ? m.answer : null,
		valid: m.valid,
		raw_output: m.raw_output,
		fields,
		mismatches: COMPARE_FIELDS.filter((f) => fields[f] === 'mismatch').length,
		flags: ruleFlags(gold.answer, m.answer, m.valid, ctx)
	};
}

export interface CompareSummary {
	frames: number;
	all_match: number;
	failed: number;
	per_field: Record<CompareField, { match: number; compared: number }>;
	flags: Record<RuleFlag['rule'], number>;
	/** Frames whose water part of the heat rule was skipped (no trusted water temp). */
	water_skipped: number;
	/** Frames shown as "review (untrusted air)"; not in frames/all_match/per_field. */
	review_untrusted_air: number;
	model_rows: number;
	no_gold: number;
}

export function summarize(allRows: CompareRow[], modelRows: number): CompareSummary {
	const rows = allRows.filter((r) => !r.review_untrusted_air);
	const per_field = Object.fromEntries(COMPARE_FIELDS.map((f) => [f, { match: 0, compared: 0 }])) as CompareSummary['per_field'];
	for (const r of rows)
		for (const f of COMPARE_FIELDS) {
			if (r.fields[f] === 'pending') continue;
			per_field[f].compared++;
			if (r.fields[f] === 'match') per_field[f].match++;
		}
	const flags = { wilt_afternoon_false_alarm: 0, more_misting_when_hot: 0 };
	for (const r of rows) for (const fl of r.flags) flags[fl.rule]++;
	return { review_untrusted_air: allRows.length - rows.length, water_skipped: rows.filter((r) => r.heat.water === 'skipped (no water temp)').length, frames: rows.length, all_match: rows.filter((r) => r.mismatches === 0).length, failed: rows.filter((r) => !r.valid).length, per_field, flags, model_rows: modelRows, no_gold: modelRows - allRows.length };
}

/** Join on image_sha256: only frames with both a model answer and a saved label. */
export function joinRun(modelRows: ModelRow[], gold: Map<string, Gold>, ctxOf: (m: ModelRow) => FrameCtx): CompareRow[] {
	const out: CompareRow[] = [];
	for (const m of modelRows) {
		const g = gold.get(m.image_sha256);
		if (g) out.push(compareRow(m, g, ctxOf(m)));
	}
	return out;
}

export const isProblem = (r: CompareRow) => r.mismatches > 0 || r.flags.length > 0 || r.review_untrusted_air;
