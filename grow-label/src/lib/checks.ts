// Botanist's verdicts on test-photo labels: ~/grow-share/test_review_checks.jsonl (Botanist appends; this page only reads).
import {
	ACTION_TYPES, BAD_DAY_CATEGORIES, EXAMPLE_SETS, GROWTH_STAGES, HEALTH, ISSUE_TYPES, SEVERITIES, URGENCIES,
	emptyForm, type FormState, type Issue, type LabelRecord
} from './schema.ts';

export type Verdict = 'ok' | 'fix' | 'unsure';
export const VERDICTS: Verdict[] = ['ok', 'fix', 'unsure'];

export interface Check {
	label_id: string;
	verdict: Verdict;
	/** Suggested values by label field; only kept on fix rows. */
	fields: Record<string, unknown> | null;
	note: string | null;
	checked_by: 'botanist';
	checked_at: string;
}

const ISO_Z = /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(\.\d+)?Z$/;

/** Latest row per label_id wins (by checked_at; a tie goes to the later line). Bad lines are skipped. */
export function parseChecks(text: string): Map<string, Check> {
	const m = new Map<string, Check>();
	for (const line of text.split('\n')) {
		if (line.trim() === '') continue;
		let r: Record<string, unknown>;
		try {
			r = JSON.parse(line);
		} catch {
			continue;
		}
		if (!r || typeof r !== 'object') continue;
		if (typeof r.label_id !== 'string' || r.label_id === '') continue;
		if (!VERDICTS.includes(r.verdict as Verdict)) continue;
		if (r.checked_by !== 'botanist') continue;
		if (typeof r.checked_at !== 'string' || !ISO_Z.test(r.checked_at)) continue;
		const fields = r.verdict === 'fix' && r.fields && typeof r.fields === 'object' && !Array.isArray(r.fields) ? (r.fields as Record<string, unknown>) : null;
		const c: Check = {
			label_id: r.label_id,
			verdict: r.verdict as Verdict,
			fields: fields && Object.keys(fields).length ? fields : null,
			note: typeof r.note === 'string' && r.note.trim() ? r.note : null,
			checked_by: 'botanist',
			checked_at: r.checked_at
		};
		const cur = m.get(c.label_id);
		if (!cur || new Date(c.checked_at).getTime() >= new Date(cur.checked_at).getTime()) m.set(c.label_id, c);
	}
	return m;
}

/** 'waiting' = labeled but no check for this exact revision (a newer save goes back to waiting). null = not labeled. */
export type ReviewState = Verdict | 'waiting' | null;

export function checkFor(label: Pick<LabelRecord, 'label_id'> | null, checks: Map<string, Check>): Check | null {
	return label ? (checks.get(label.label_id) ?? null) : null;
}
export function reviewState(label: Pick<LabelRecord, 'label_id'> | null, checks: Map<string, Check>): ReviewState {
	if (!label) return null;
	return checkFor(label, checks)?.verdict ?? 'waiting';
}

export const VERDICT_TEXT: Record<Verdict | 'waiting', string> = {
	ok: 'Botanist: ok',
	fix: 'Botanist: fix',
	unsure: 'Botanist: unsure',
	waiting: 'needs Botanist check'
};

export interface TestCounts {
	total: number;
	labeled: number;
	/** Gold = Botanist ok on the latest label: the only test photos Grow Model Trainer counts as ground truth. */
	gold: number;
	fix: number;
	unsure: number;
	waiting: number;
	unlabeled: number;
}
export function testCounts(states: ReviewState[]): TestCounts {
	const n = (s: ReviewState) => states.filter((x) => x === s).length;
	return { total: states.length, labeled: states.filter((s) => s !== null).length, gold: n('ok'), fix: n('fix'), unsure: n('unsure'), waiting: n('waiting'), unlabeled: n(null) };
}

// ---------- suggestions ----------
const oneOf = <T extends string>(list: readonly T[], v: unknown): T | undefined => (typeof v === 'string' && (list as readonly string[]).includes(v) ? (v as T) : undefined);

function issuesOf(v: unknown): Issue[] | undefined {
	if (!Array.isArray(v)) return undefined;
	const out: Issue[] = [];
	for (const i of v) {
		const type = oneOf(ISSUE_TYPES, i?.type);
		const severity = oneOf(SEVERITIES, i?.severity);
		if (!type || !severity) return undefined;
		out.push({ type, severity, evidence: typeof i.evidence === 'string' ? i.evidence : '' });
	}
	return out;
}

/** Botanist may name a field plainly (health), with the answer prefix (answer.health) or dotted (recommendation.urgency). */
export function normKey(k: string): string {
	return k.replace(/^answer\./, '');
}

type Setter = (f: FormState, v: unknown) => boolean;
const SETTERS: Record<string, Setter> = {
	health: (f, v) => !!oneOf(HEALTH, v) && ((f.health = v as FormState['health']), true),
	growth_stage: (f, v) => !!oneOf(GROWTH_STAGES, v) && ((f.growth_stage = v as FormState['growth_stage']), true),
	summary: (f, v) => typeof v === 'string' && ((f.summary = v), true),
	usable: (f, v) => typeof v === 'boolean' && ((f.usable = v), true),
	example_set: (f, v) => !!oneOf(EXAMPLE_SETS, v) && ((f.example_set = v as FormState['example_set']), true),
	bad_day_category: (f, v) => (v === null || v === '' ? ((f.bad_day_category = ''), true) : !!oneOf(BAD_DAY_CATEGORIES, v) && ((f.bad_day_category = v as FormState['bad_day_category']), true)),
	issues: (f, v) => {
		const is = issuesOf(v);
		return !!is && ((f.issues = is), true);
	},
	'recommendation.action_type': (f, v) => !!oneOf(ACTION_TYPES, v) && ((f.action_type = v as FormState['action_type']), (f.params = {}), true),
	'recommendation.urgency': (f, v) => !!oneOf(URGENCIES, v) && ((f.urgency = v as FormState['urgency']), true),
	'recommendation.rationale': (f, v) => typeof v === 'string' && ((f.rationale = v), true),
	'recommendation.params': (f, v) =>
		!!v && typeof v === 'object' && !Array.isArray(v) && ((f.params = Object.fromEntries(Object.entries(v as object).map(([k, x]) => [k, String(x)]))), true),
	recommendation: (f, v) => {
		if (!v || typeof v !== 'object' || Array.isArray(v)) return false;
		const r = v as Record<string, unknown>;
		const g = structuredClone(f);
		for (const k of ['action_type', 'params', 'urgency', 'rationale']) if (k in r && !SETTERS[`recommendation.${k}`](g, r[k])) return false;
		Object.assign(f, g);
		return true;
	}
};

/** Pre-fill only: returns a new form with the suggestions that fit the schema. Saving stays a separate, manual step. */
export function applySuggestions(form: FormState, fields: Record<string, unknown> | null): { form: FormState; applied: string[]; skipped: string[] } {
	const f = structuredClone(form);
	const applied: string[] = [];
	const skipped: string[] = [];
	// action_type before params so a new action doesn't wipe the suggested params
	const entries = Object.entries(fields ?? {}).sort(([a], [b]) => Number(normKey(b) === 'recommendation.action_type') - Number(normKey(a) === 'recommendation.action_type'));
	for (const [k, v] of entries) {
		const set = SETTERS[normKey(k)];
		if (set && set(f, v)) applied.push(k);
		else skipped.push(k);
	}
	return { form: f, applied, skipped };
}

const show = (v: unknown): string => {
	if (v === null || v === undefined || v === '') return '—';
	if (typeof v === 'string') return v;
	if (Array.isArray(v)) return v.length ? v.map((i) => (i && typeof i === 'object' && 'type' in i ? `${i.type} (${i.severity})` : JSON.stringify(i))).join(', ') : 'none';
	if (typeof v === 'object') {
		const r = v as Record<string, unknown>;
		if ('action_type' in r) {
			const p = r.params && typeof r.params === 'object' ? Object.entries(r.params).map(([a, b]) => `${a}=${b}`).join(', ') : '';
			return `${r.action_type}${p ? ` (${p})` : ''}${r.urgency ? `, ${r.urgency}` : ''}`;
		}
		return Object.entries(r).map(([a, b]) => `${a}=${b}`).join(', ') || '—';
	}
	return String(v);
};

/** The label's current value for a suggested field, for "current → suggested" rows. */
export function currentValue(label: LabelRecord, key: string): unknown {
	const k = normKey(key);
	const a = label.answer;
	if (k === 'growth_stage') return label.growth_stage;
	if (k === 'usable' || k === 'example_set' || k === 'bad_day_category') return label[k];
	if (k === 'recommendation') return a.recommendation;
	if (k.startsWith('recommendation.')) return (a.recommendation as unknown as Record<string, unknown>)[k.slice(15)];
	return (a as unknown as Record<string, unknown>)[k];
}

export function suggestionRows(label: LabelRecord, fields: Record<string, unknown> | null): { field: string; current: string; suggested: string; applicable: boolean }[] {
	return Object.entries(fields ?? {}).map(([k, v]) => {
		const probe = applySuggestions(emptyForm(), { [k]: v });
		return { field: k, current: show(currentValue(label, k)), suggested: show(v), applicable: probe.applied.length === 1 };
	});
}

