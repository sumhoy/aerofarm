import { appendFile, mkdir, readFile } from 'node:fs/promises';
import { loadCached, uuidv7 } from './files.ts';
export { loadCached, uuidv7 };
import { dirname } from 'node:path';
import { buildPick, pickRefusal, type PickRecord } from './picks.ts';
import {
	answerFromForm, formFromAnswer, formsEqual, validateForm, utcNow,
	type Draft, type FormState, type LabelRecord, type Validation
} from '../schema.ts';

export const SCHEMA_VERSION = '0.7'; // DATA_SPEC v0.7

// ---------- drafts ----------
export interface DraftFile {
	drafts: Draft[];
	/** Lines that are not JSON or lack image_sha256/image_path (a half-written last line is not counted). */
	badLines: number;
}

const SHA_RE = /^[0-9a-f]{64}$/;

/** Parse drafts JSONL. The file is still being written, so a last line without "\n" is ignored. First line per sha wins. */
export function parseDrafts(text: string): DraftFile {
	const lines = text.split('\n');
	if (!text.endsWith('\n')) lines.pop(); // partial tail (or "" after a trailing newline is handled below)
	const seen = new Set<string>();
	const drafts: Draft[] = [];
	let badLines = 0;
	for (const line of lines) {
		if (line.trim() === '') continue;
		let d: Draft;
		try {
			d = JSON.parse(line);
		} catch {
			badLines++;
			continue;
		}
		if (!d || typeof d.image_path !== 'string' || typeof d.image_sha256 !== 'string' || !SHA_RE.test(d.image_sha256)) {
			badLines++;
			continue;
		}
		if (seen.has(d.image_sha256)) continue;
		seen.add(d.image_sha256);
		if (d.valid !== true) d.answer = null; // spec: valid:false => empty form
		d.confidence = typeof d.confidence === 'number' && d.confidence >= 0 && d.confidence <= 1 ? d.confidence : null;
		drafts.push(d);
	}
	return { drafts, badLines };
}

export function loadDrafts(path: string): Promise<DraftFile> {
	return loadCached(path, parseDrafts, () => ({ drafts: [], badLines: 0 }));
}

// ---------- camera setups (setups_v1.jsonl, keyed by image_sha256) ----------
export interface Setup {
	setup_id: string;
	description: string;
}

/** One line per camera frame: {image_sha256, setup_id, setup_desc, ...}. Broken lines and a half-written tail are skipped. */
export function parseSetups(text: string): Map<string, Setup> {
	const lines = text.split('\n');
	if (!text.endsWith('\n')) lines.pop();
	const m = new Map<string, Setup>();
	for (const line of lines) {
		if (line.trim() === '') continue;
		try {
			const r = JSON.parse(line);
			if (!r || typeof r.image_sha256 !== 'string' || typeof r.setup_id !== 'string' || r.setup_id === '') continue;
			const description = typeof r.setup_desc === 'string' ? r.setup_desc : typeof r.description === 'string' ? r.description : '';
			if (!m.has(r.image_sha256)) m.set(r.image_sha256, { setup_id: r.setup_id, description });
		} catch {
			/* skip */
		}
	}
	return m;
}

export function loadSetups(path: string): Promise<Map<string, Setup>> {
	return loadCached(path, parseSetups, () => new Map());
}

// ---------- labels ----------
/** Latest revision per image_sha256. Later lines win; a broken line is skipped. */
export function parseLabels(text: string): Map<string, LabelRecord> {
	const latest = new Map<string, LabelRecord>();
	for (const line of text.split('\n')) {
		if (line.trim() === '') continue;
		try {
			const r = JSON.parse(line) as LabelRecord;
			if (r && typeof r.image_sha256 === 'string') latest.set(r.image_sha256, r);
		} catch {
			/* a torn write would only ever be the last line */
		}
	}
	return latest;
}

export async function loadLabels(path: string): Promise<Map<string, LabelRecord>> {
	try {
		return parseLabels(await readFile(path, 'utf8'));
	} catch (e) {
		if ((e as NodeJS.ErrnoException).code === 'ENOENT') return new Map();
		throw e;
	}
}

export interface SaveInput {
	image_sha256: string;
	form: FormState;
	/** true when the Accept button was used. The saved draft_ref.accepted_as_is is worked out on the server. */
	accepted_as_is: boolean;
	/** label_id the client was looking at (null = none). Guards against two tabs overwriting each other. */
	expected_parent: string | null;
	/** Set when this save is the fix after a "Wrong" tap on /today: also write a pick (v0.7 addendum), unless refused. */
	pick?: boolean;
}

export interface SaveOptions {
	picksPath?: string;
	splitsPath?: string;
}

export type SaveResult =
	| { ok: true; record: LabelRecord; warnings: Validation['warnings']; pick: PickRecord | null; pick_note: string | null }
	| { ok: false; status: 400 | 404 | 409; error: string; validation?: Validation };

/** True only if the saved form equals the draft exactly, so a human set nothing the draft didn't have. */
export function matchesDraft(draft: Draft, form: FormState): boolean {
	if (draft.valid !== true || !draft.answer || !formsEqual(form, formFromAnswer(draft.answer))) return false;
	// The form drops draft params it can't show (e.g. old misting on_s/off_s), so compare the saved params too.
	const sorted = (p: Record<string, unknown>) => JSON.stringify(Object.fromEntries(Object.entries(p ?? {}).sort(([a], [b]) => a.localeCompare(b))));
	return sorted(answerFromForm(form).recommendation.params) === sorted(draft.answer.recommendation?.params ?? {});
}

/** Build a new §5 revision (pure). */
export function buildRevision(draft: Draft, parent: LabelRecord | null, input: SaveInput, now = new Date()): LabelRecord {
	const f = input.form;
	const answer = answerFromForm(f);
	return {
		schema_version: SCHEMA_VERSION,
		label_id: uuidv7(now.getTime()),
		frame_id: draft.frame_id ?? null,
		image_sha256: draft.image_sha256,
		image_path: draft.image_path,
		plant_id: null,
		context_id: null,
		created_at: utcNow(now),
		source: 'human_approved',
		parent_label_id: parent?.label_id ?? null,
		model_version: null,
		reviewer: 'ahoy',
		growth_stage: answer.growth_stage,
		stage_tagged_by: 'ahoy',
		usable: f.usable,
		example_set: f.example_set,
		bad_day_category: f.example_set === 'bad_day' && f.bad_day_category ? f.bad_day_category : null,
		temp_trusted: draft.temp_trusted === true,
		answer,
		followup_appeared_after_h: parent?.followup_appeared_after_h ?? null,
		followup_at: parent?.followup_at ?? null,
		draft_ref: { model_version: draft.model_version, prompt_hash: draft.prompt_hash, accepted_as_is: matchesDraft(draft, f) }
	};
}

let chain: Promise<unknown> = Promise.resolve();
/** Validate and append one revision. Serialised so parent ids stay consistent. */
export function saveLabel(draftsPath: string, labelsPath: string, input: SaveInput, opts: SaveOptions = {}): Promise<SaveResult> {
	const run = async (): Promise<SaveResult> => {
		if (!SHA_RE.test(input.image_sha256 ?? '')) return { ok: false, status: 400, error: 'bad image_sha256' };
		const { drafts } = await loadDrafts(draftsPath);
		const draft = drafts.find((d) => d.image_sha256 === input.image_sha256);
		if (!draft) return { ok: false, status: 404, error: 'no draft for that image' };
		if (input.accepted_as_is && !draft.valid) return { ok: false, status: 400, error: 'this draft did not parse, so it cannot be accepted as is' };
		const v = validateForm(input.form, { variety: draft.variety, temp_trusted: draft.temp_trusted === true });
		if (v.errors.length) return { ok: false, status: 400, error: 'validation failed', validation: v };
		const parent = (await loadLabels(labelsPath)).get(draft.image_sha256) ?? null;
		if ((parent?.label_id ?? null) !== (input.expected_parent ?? null)) {
			return { ok: false, status: 409, error: 'this photo was labeled elsewhere meanwhile; reload it' };
		}
		const record = buildRevision(draft, parent, input);
		await mkdir(dirname(labelsPath), { recursive: true });
		await appendFile(labelsPath, JSON.stringify(record) + '\n', 'utf8');
		let pick: PickRecord | null = null;
		let pick_note: string | null = null;
		if (input.pick && opts.picksPath) {
			const why = await pickRefusal(draft, record, opts.splitsPath);
			if (why) pick_note = why;
			else {
				pick = buildPick(draft, record);
				await mkdir(dirname(opts.picksPath), { recursive: true });
				await appendFile(opts.picksPath, JSON.stringify(pick) + '\n', 'utf8');
			}
		}
		return { ok: true, record, warnings: v.warnings, pick, pick_note };
	};
	const p = chain.then(run, run);
	chain = p.catch(() => undefined);
	return p;
}
