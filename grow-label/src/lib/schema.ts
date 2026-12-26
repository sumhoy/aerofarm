// Field names, enums and rules from DATA_SPEC v0.6 §4 / §5 and BASIL_LABEL_GUIDE v0.1.
// Shared by the page and the server so both validate the same way.

export const HEALTH = ['healthy', 'mild_stress', 'moderate_stress', 'severe_stress', 'dead'] as const;
export const GROWTH_STAGES = ['seedling', 'veg', 'flower', 'late_flower_flush'] as const;
export const ISSUE_TYPES = [
	'chlorosis', 'necrosis', 'tip_burn', 'wilting', 'leaf_curl', 'stretching', 'stunting',
	'root_issue_suspected', 'pest', 'mold_mildew', 'nutrient_deficiency_suspected',
	'overwatering_suspected', 'light_burn', 'light_deficiency', 'heat_stress', 'dry_roots',
	'nutrient_lockout', 'root_rot_suspected', 'bolting', 'other'
] as const;
export const SEVERITIES = ['mild', 'moderate', 'severe'] as const;
/** §4 action_type enum without stress_induced, plus no_change (§5). */
export const ACTION_TYPES = [
	'no_change', 'nutrient_dose', 'ph_adjust', 'reservoir_change', 'watering_change', 'misting_change',
	'light_change', 'climate_change', 'prune', 'thin', 'transplant', 'germinate', 'pest_treatment',
	'harvest', 'measurement', 'other'
] as const;
export const URGENCIES = ['now', 'within_24h', 'next_check', 'none'] as const;
export const CONFIDENCES = ['low', 'medium', 'high'] as const;
export const EXAMPLE_SETS = ['routine', 'bad_day'] as const;
export const BAD_DAY_CATEGORIES = ['nutrient_deficiency', 'overwatering', 'light_stress', 'other'] as const;

export type Health = (typeof HEALTH)[number];
export type GrowthStage = (typeof GROWTH_STAGES)[number];
export type IssueType = (typeof ISSUE_TYPES)[number];
export type Severity = (typeof SEVERITIES)[number];
export type ActionType = (typeof ACTION_TYPES)[number];
export type Urgency = (typeof URGENCIES)[number];
export type Confidence = (typeof CONFIDENCES)[number];
export type ExampleSet = (typeof EXAMPLE_SETS)[number];
export type BadDayCategory = (typeof BAD_DAY_CATEGORIES)[number];

/** §4 params table: key -> kind. Units live in the key name. */
export const PARAM_KEYS: Record<ActionType, Record<string, 'number' | 'text'>> = {
	no_change: {},
	nutrient_dose: { ec_target_ms_cm: 'number', volume_ml: 'number', product: 'text' },
	ph_adjust: { ph_before: 'number', ph_after: 'number', agent: 'text' },
	reservoir_change: { volume_l: 'number' },
	watering_change: { on_s: 'number', off_s: 'number' },
	// v0.7: in the §5 Answer, misting_change takes exactly one §4a setting by name (see MIST_SETTINGS).
	// on_s/off_s stay for aHoy's manual §4 action rows only.
	misting_change: { mist_off_s: 'number', mist_on_s: 'number' },
	light_change: { photoperiod_h: 'number', intensity_pct: 'number', height_cm: 'number' },
	climate_change: { temp_target_c: 'number', rh_target_pct: 'number', fan: 'text' },
	prune: { note: 'text' },
	thin: { note: 'text' },
	transplant: { note: 'text' },
	germinate: { note: 'text' },
	pest_treatment: { pest: 'text', treatment: 'text', dose: 'text' },
	harvest: { fresh_mass_g: 'number' },
	measurement: { ph: 'number', ec_ms_cm: 'number', water_temp_c: 'number' },
	other: { note: 'text' }
};

/** §4a limits rows for the two mist settings (v0.7). */
export const MIST_SETTINGS = {
	mist_off_s: { min: 120, max: 360, step: 30, label: 'off-time between pulses (lights on only)' },
	mist_on_s: { min: 2, max: 5, step: 0.5, label: 'pulse length' }
} as const;
export type MistSetting = keyof typeof MIST_SETTINGS;
export const isMistSetting = (k: string): k is MistSetting => k === 'mist_off_s' || k === 'mist_on_s';

/** Value within the §4a range and on the step grid from min. */
export function mistValueError(k: MistSetting, raw: string): string | null {
	const r = MIST_SETTINGS[k];
	const v = Number(raw.trim());
	if (raw.trim() === '' || !Number.isFinite(v)) return `${k} needs a number.`;
	if (v < r.min || v > r.max) return `${k} must be ${r.min}–${r.max} s.`;
	const n = (v - r.min) / r.step;
	if (Math.abs(n - Math.round(n)) > 1e-9) return `${k} must be in ${r.step} s steps from ${r.min} s.`;
	return null;
}

/** A draft's misting_change params that don't fit v0.7 (old on_s/off_s, both settings, or non-numbers). Shown read-only. */
export function oldMistGuess(a: Answer | null): Record<string, unknown> | null {
	if (!a || a.recommendation?.action_type !== 'misting_change') return null;
	const p = a.recommendation.params ?? {};
	const keys = Object.keys(p);
	if (keys.length === 0) return null;
	const ok = keys.length === 1 && isMistSetting(keys[0]) && typeof p[keys[0]] === 'number';
	return ok ? null : p;
}

export interface Issue {
	type: IssueType;
	severity: Severity;
	evidence: string;
}
export interface Recommendation {
	action_type: ActionType;
	params: Record<string, number | string>;
	urgency: Urgency;
	rationale: string;
}
export interface Problem48h {
	likely: boolean;
	type: IssueType | null;
	confidence: Confidence;
}
/** §5 Answer object. Key order matters (§5 rules). */
export interface Answer {
	health: Health;
	growth_stage: GrowthStage;
	issues: Issue[];
	recommendation: Recommendation;
	problem_within_48h: Problem48h | null;
	summary: string;
}

/** One line of drafts_v2.jsonl (v0.6 addendum: model draft file). */
export interface Draft {
	frame_id: string | null;
	image_path: string;
	image_sha256: string;
	device: string;
	variety: string;
	source: 'model_draft';
	model_version: string;
	prompt_hash: string;
	temp_trusted: boolean;
	valid: boolean;
	answer: Answer | null;
	raw_output: string | null;
	/** v0.7 addendum: optional 0–1 from token probabilities. Missing or null = unknown (never 0). */
	confidence?: number | null;
}

/** One line of data/labels.jsonl: a §5 label revision (Postgres row stand-in until Rusty's API exists). */
export interface LabelRecord {
	schema_version: string;
	label_id: string;
	frame_id: string | null;
	image_sha256: string;
	image_path: string;
	plant_id: string | null;
	context_id: string | null;
	created_at: string;
	/** This page only writes human_approved; botanist_checked is Botanist's step on the §5 source ladder. */
	source: 'human_approved' | 'botanist_checked';
	parent_label_id: string | null;
	model_version: string | null;
	reviewer: 'ahoy';
	growth_stage: GrowthStage;
	stage_tagged_by: 'ahoy';
	usable: boolean;
	example_set: ExampleSet;
	bad_day_category: BadDayCategory | null;
	temp_trusted: boolean;
	answer: Answer;
	followup_appeared_after_h: number | null;
	followup_at: string | null;
	/** Not in §5: which draft this was made from and whether it was accepted unchanged (proposal for GMT). */
	draft_ref: { model_version: string; prompt_hash: string; accepted_as_is: boolean } | null;
}

/** What the form edits. Params are kept as strings while editing. */
export interface FormState {
	health: Health | '';
	growth_stage: GrowthStage | '';
	issues: Issue[];
	action_type: ActionType;
	params: Record<string, string>;
	urgency: Urgency;
	rationale: string;
	summary: string;
	usable: boolean;
	example_set: ExampleSet;
	bad_day_category: BadDayCategory | '';
}

export const SUMMARY_MAX = 200;

export function emptyForm(): FormState {
	return {
		health: '',
		growth_stage: '',
		issues: [],
		action_type: 'no_change',
		params: {},
		urgency: 'none',
		rationale: '',
		summary: '',
		usable: true,
		example_set: 'routine',
		bad_day_category: ''
	};
}

function paramsToStrings(action: ActionType, p: Record<string, unknown> | undefined): Record<string, string> {
	const out: Record<string, string> = {};
	if (action === 'misting_change') {
		// Only the v0.7 shape is pre-filled: exactly one setting by name with a number. Anything else stays empty.
		const keys = Object.keys(p ?? {});
		if (keys.length === 1 && isMistSetting(keys[0]) && typeof p![keys[0]] === 'number') out[keys[0]] = String(p![keys[0]]);
		return out;
	}
	for (const k of Object.keys(PARAM_KEYS[action] ?? {})) {
		const v = p?.[k];
		if (v !== undefined && v !== null) out[k] = String(v);
	}
	return out;
}

/** Form pre-filled from an answer (draft or previous label). Unknown enum values become blank. */
export function formFromAnswer(a: Answer | null, extra?: Partial<Pick<FormState, 'usable' | 'example_set' | 'bad_day_category'>>): FormState {
	const f = emptyForm();
	if (!a) return { ...f, ...extra };
	const action = (ACTION_TYPES as readonly string[]).includes(a.recommendation?.action_type) ? a.recommendation.action_type : 'no_change';
	return {
		...f,
		health: (HEALTH as readonly string[]).includes(a.health) ? a.health : '',
		growth_stage: (GROWTH_STAGES as readonly string[]).includes(a.growth_stage) ? a.growth_stage : '',
		issues: (a.issues ?? []).map((i) => ({ type: i.type, severity: i.severity, evidence: i.evidence ?? '' })),
		action_type: action,
		params: paramsToStrings(action, a.recommendation?.params),
		urgency: (URGENCIES as readonly string[]).includes(a.recommendation?.urgency) ? a.recommendation.urgency : 'none',
		rationale: a.recommendation?.rationale ?? '',
		summary: a.summary ?? '',
		...extra
	};
}

/** Fields the base model gets wrong too often to pre-fill (Botanist spot check, drafts_v2):
 * growth stage always; health on camera frames (iPhone health was right 12/12). */
export type WeakField = 'growth_stage' | 'health';
export function weakFields(device: string): WeakField[] {
	return device === 'iphone' ? ['growth_stage'] : ['growth_stage', 'health'];
}

/** Starting form for an unlabeled photo: the draft with the weak fields left blank for a person to pick. */
export function initialFormFromDraft(answer: Answer | null, device: string): FormState {
	const f = formFromAnswer(answer);
	for (const w of weakFields(device)) f[w] = '';
	return f;
}

/** Everything except the weak fields still equals the draft (what "Accept rest" means). */
export function restMatchesDraft(form: FormState, draft: FormState, device: string): boolean {
	const copy: FormState = { ...form };
	for (const w of weakFields(device)) (copy[w] as string) = draft[w];
	return formsEqual(copy, draft);
}

/** Weak fields still waiting for a human pick. */
export function missingPicks(form: FormState, device: string): WeakField[] {
	return weakFields(device).filter((w) => form[w] === '');
}

/** /today "Agree": the model answer as a form. While the model is the untrained base, the weak fields come only from
 * the person's inline picks (stage always, health on camera frames); `missing` lists what still needs a pick. */
export function agreeForm(answer: Answer, device: string, picks: Partial<Pick<FormState, WeakField>>, requirePicks: boolean): { form: FormState; missing: WeakField[] } {
	const form = formFromAnswer(answer);
	if (!requirePicks) return { form, missing: [] };
	for (const w of weakFields(device)) (form[w] as string) = picks[w] ?? '';
	return { form, missing: missingPicks(form, device) };
}

export function formsEqual(a: FormState, b: FormState): boolean {
	return JSON.stringify(normForm(a)) === JSON.stringify(normForm(b));
}
function normForm(f: FormState) {
	const params: Record<string, string> = {};
	for (const k of Object.keys(PARAM_KEYS[f.action_type]).sort()) {
		const v = (f.params[k] ?? '').trim();
		if (v !== '') params[k] = v;
	}
	return { ...f, params, rationale: f.rationale.trim(), summary: f.summary.trim(), issues: f.issues.map((i) => ({ ...i, evidence: i.evidence.trim() })) };
}

// ---------- variety helpers (BASIL_LABEL_GUIDE) ----------
const norm = (v: string) => v.toLowerCase().replace(/_/g, ' ');
/** Guide rule 1: Thai basil and purple tulasi are naturally purple. */
export function isNaturallyPurple(variety: string): boolean {
	const v = norm(variety);
	return v.includes('thai') || (v.includes('tulasi') && v.includes('purple'));
}
export function isTulasi(variety: string): boolean {
	return norm(variety).includes('tulasi');
}
/** Known leaf basil (not tulasi, variety known). */
export function isKnownLeafBasil(variety: string): boolean {
	const v = norm(variety);
	return (v.includes('sweet') || v.includes('thai')) && !v.includes('tulasi');
}

// ---------- validation ----------
export interface Check {
	field: string;
	message: string;
}
export interface Validation {
	errors: Check[];
	warnings: Check[];
}

const mentionsPurple = (s: string) => /purple|purpl|violet|anthocyanin/i.test(s);

export function validateForm(f: FormState, ctx: { variety: string; temp_trusted: boolean }): Validation {
	const errors: Check[] = [];
	const warnings: Check[] = [];
	const err = (field: string, message: string) => errors.push({ field, message });
	const warn = (field: string, message: string) => warnings.push({ field, message });

	if (!(HEALTH as readonly string[]).includes(f.health)) err('health', 'Pick a health value.');
	// §5: a human label can't be saved until a person has set or confirmed the stage.
	if (!(GROWTH_STAGES as readonly string[]).includes(f.growth_stage)) err('growth_stage', 'Pick a growth stage.');

	const seen = new Set<string>();
	f.issues.forEach((i, n) => {
		if (!(ISSUE_TYPES as readonly string[]).includes(i.type)) err(`issues.${n}.type`, `Issue ${n + 1}: pick a type.`);
		if (!(SEVERITIES as readonly string[]).includes(i.severity)) err(`issues.${n}.severity`, `Issue ${n + 1}: pick a severity.`);
		if (seen.has(i.type)) warn(`issues.${n}.type`, `Issue ${n + 1}: ${i.type} is listed twice.`);
		seen.add(i.type);
		// Guide rule 1 / spec v0.6: purple colour on Thai basil or purple tulasi is not a deficiency.
		if (isNaturallyPurple(ctx.variety) && ['nutrient_deficiency_suspected', 'chlorosis', 'nutrient_lockout'].includes(i.type) && mentionsPurple(i.evidence)) {
			err(`issues.${n}.type`, `Issue ${n + 1}: purple colour is natural for ${ctx.variety}; don't label it as a deficiency.`);
		}
	});

	if (!(ACTION_TYPES as readonly string[]).includes(f.action_type)) err('action_type', 'Pick a recommended action.');
	if (!(URGENCIES as readonly string[]).includes(f.urgency)) err('urgency', 'Pick an urgency.');
	const keys = PARAM_KEYS[f.action_type] ?? {};
	if (f.action_type === 'misting_change') {
		// v0.7 / §4a: exactly one setting by name, inside its range and step.
		const set = Object.keys(f.params).filter((k) => isMistSetting(k) && (f.params[k] ?? '').trim() !== '') as MistSetting[];
		const picked = Object.keys(f.params).find(isMistSetting);
		if (set.length > 1) err('params.mist', 'Use one mist setting per suggestion, not both.');
		else if (set.length === 1) {
			const e = mistValueError(set[0], f.params[set[0]]);
			if (e) err('params.mist', e);
		} else err('params.mist', picked ? `Enter a value for ${picked}.` : 'Pick a mist setting (mist_off_s or mist_on_s) and a value.');
		// v0.7 training targets: only when wilting or dry_roots is visible (and the sensor lines support it).
		if (!f.issues.some((i) => i.type === 'wilting' || i.type === 'dry_roots')) err('action_type', 'misting_change needs a visible wilting or dry_roots issue.');
		else warn('action_type', 'misting_change: only if the sensor lines support it. If a shorter interval was applied in the last 48 h and wilting persists, use "other" with rationale "root check" instead.');
	} else {
		for (const [k, kind] of Object.entries(keys)) {
			const v = (f.params[k] ?? '').trim();
			if (v !== '' && kind === 'number' && !Number.isFinite(Number(v))) err(`params.${k}`, `${k} must be a number.`);
		}
	}
	if (f.action_type === 'no_change' && f.urgency !== 'none') warn('urgency', 'No change usually goes with urgency "none".');

	if (f.summary.length > SUMMARY_MAX) err('summary', `Summary is ${f.summary.length} characters; the limit is ${SUMMARY_MAX}.`);
	if (f.summary.trim() === '') warn('summary', 'Summary is empty.');

	// §5 CHECK: (example_set = 'bad_day') = (bad_day_category IS NOT NULL)
	if (f.example_set === 'bad_day' && !f.bad_day_category) err('bad_day_category', 'A bad-day example needs a category.');
	if (f.example_set !== 'bad_day' && f.bad_day_category) err('bad_day_category', 'Only bad-day examples have a category.');

	// Spec v0.6 / guide: flower and late_flower_flush count as stress for leaf basil, but not for tulasi.
	const flowering = f.growth_stage === 'flower' || f.growth_stage === 'late_flower_flush';
	if (flowering && f.health === 'healthy' && !isTulasi(ctx.variety)) {
		if (isKnownLeafBasil(ctx.variety)) err('health', `${f.growth_stage} counts as stress for ${ctx.variety}; use mild_stress or worse.`);
		else warn('health', `${f.growth_stage} counts as stress for leaf basil (not tulasi); variety is "${ctx.variety}".`);
	}
	// Guide: bolting pairs with flower.
	if (f.issues.some((i) => i.type === 'bolting') && f.growth_stage !== 'flower') err('growth_stage', 'A bolting issue goes with the flower stage.');

	if (f.health === 'healthy' && f.issues.length > 0) warn('health', 'Health is "healthy" but issues are listed.');
	if (!ctx.temp_trusted && f.issues.some((i) => i.type === 'heat_stress')) warn('issues', 'Temperature is untrusted: only keep heat_stress if the leaves show it (cupping, afternoon droop).');
	return { errors, warnings };
}

/** Build the §5 Answer object (fixed key order). problem_within_48h stays null until the 48 h follow-up. */
export function answerFromForm(f: FormState): Answer {
	const params: Record<string, number | string> = {};
	for (const [k, kind] of Object.entries(PARAM_KEYS[f.action_type] ?? {})) {
		const v = (f.params[k] ?? '').trim();
		if (v !== '') params[k] = kind === 'number' ? Number(v) : v;
	}
	return {
		health: f.health as Health,
		growth_stage: f.growth_stage as GrowthStage,
		issues: f.issues.map((i) => ({ type: i.type, severity: i.severity, evidence: i.evidence.trim() })),
		recommendation: { action_type: f.action_type, params, urgency: f.urgency, rationale: f.rationale.trim() },
		problem_within_48h: null,
		summary: f.summary.trim()
	};
}

// ---------- capture info from file names ----------
export interface CaptureInfo {
	capture_utc: string | null;
	temp_c: number | null;
	rh_pct: number | null;
}
/** s3-cam-01__20260819T041902Z__t38p0__h54p5__8973744c.jpg  (tna/hna = no reading) */
export function parseCameraName(path: string): CaptureInfo {
	const name = path.split('/').pop() ?? '';
	const m = name.match(/__(\d{8}T\d{6}Z)__(t[0-9pna]+)__(h[0-9pna]+)__/);
	if (!m) return { capture_utc: null, temp_c: null, rh_pct: null };
	const ts = m[1];
	const iso = `${ts.slice(0, 4)}-${ts.slice(4, 6)}-${ts.slice(6, 8)}T${ts.slice(9, 11)}:${ts.slice(11, 13)}:${ts.slice(13, 15)}Z`;
	const num = (s: string) => (s.endsWith('na') ? null : Number(s.slice(1).replace('p', '.')));
	return { capture_utc: iso, temp_c: num(m[2]), rh_pct: num(m[3]) };
}

/** UTC ISO with Z, second precision (§0). */
export function utcNow(d = new Date()): string {
	return d.toISOString().replace(/\.\d{3}Z$/, 'Z');
}

export function formatSgt(iso: string | null): string {
	if (!iso) return 'unknown';
	return (
		new Intl.DateTimeFormat('en-SG', {
			timeZone: 'Asia/Singapore', year: 'numeric', month: 'short', day: 'numeric', hour: '2-digit', minute: '2-digit', hour12: false
		}).format(new Date(iso)) + ' SGT'
	);
}
