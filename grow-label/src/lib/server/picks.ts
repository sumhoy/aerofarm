// "Wrong" taps on /today that end in a saved fix (DATA_SPEC v0.7 addendum, §6 shape) and the §9 test split.
import { readFile } from 'node:fs/promises';
import { utcNow, type Answer, type Draft, type LabelRecord } from '../schema.ts';
import { captureInfo } from './images.ts';
import { loadCached, uuidv7 } from './files.ts';

export interface PickRecord {
	pick_id: string;
	image_sha256: string;
	prompt_hash: string;
	/** The model draft that was rejected. Its answer is kept so the pair survives a regenerated drafts file. */
	rejected_draft_ref: { model_version: string; prompt_hash: string; answer: Answer };
	chosen_label_id: string;
	picked_by: 'ahoy' | 'botanist';
	strength: 'clear';
	picked_utc: string;
	test_split: false;
}

export function buildPick(draft: Draft, chosen: LabelRecord, now = new Date()): PickRecord {
	return {
		pick_id: uuidv7(now.getTime()),
		image_sha256: draft.image_sha256,
		prompt_hash: draft.prompt_hash,
		rejected_draft_ref: { model_version: draft.model_version, prompt_hash: draft.prompt_hash, answer: draft.answer! },
		chosen_label_id: chosen.label_id,
		picked_by: chosen.reviewer,
		strength: 'clear',
		picked_utc: utcNow(now),
		test_split: false
	};
}

// ---------- §9 split_assignments (device_id, day_utc, split) ----------
/** Optional JSONL export of §9 split_assignments. Missing file = no day is assigned yet. */
export function parseSplits(text: string): Map<string, 'train' | 'val' | 'test'> {
	const m = new Map<string, 'train' | 'val' | 'test'>();
	for (const line of text.split('\n')) {
		if (line.trim() === '') continue;
		try {
			const r = JSON.parse(line);
			if (typeof r?.device_id === 'string' && /^\d{4}-\d{2}-\d{2}$/.test(r?.day_utc) && ['train', 'val', 'test'].includes(r?.split)) {
				m.set(`${r.device_id}|${r.day_utc}`, r.split);
			}
		} catch {
			/* skip */
		}
	}
	return m;
}

export function loadSplits(path: string | undefined) {
	if (!path) return Promise.resolve(new Map<string, 'train' | 'val' | 'test'>());
	return loadCached(path, parseSplits, () => new Map<string, 'train' | 'val' | 'test'>());
}

export type Split = 'train' | 'val' | 'test';

/** §9: the split of a photo's device-day (UTC day), or null if that day isn't assigned. */
export function splitOf(splits: Map<string, string>, device: string, captureUtc: string | null): Split | null {
	if (!captureUtc) return null;
	return (splits.get(`${device}|${captureUtc.slice(0, 10)}`) as Split | undefined) ?? null;
}

export function isTestDay(splits: Map<string, string>, device: string, captureUtc: string | null): boolean {
	return splitOf(splits, device, captureUtc) === 'test';
}

export async function frameSplit(draft: Draft, splitsPath: string | undefined): Promise<Split | null> {
	const splits = await loadSplits(splitsPath);
	if (splits.size === 0) return null;
	return splitOf(splits, draft.device, (await captureInfo(draft)).capture_utc);
}

export async function isTestFrame(draft: Draft, splitsPath: string | undefined): Promise<boolean> {
	return (await frameSplit(draft, splitsPath)) === 'test';
}

/** Why no pick is written for this fix, or null if it should be. */
export async function pickRefusal(draft: Draft, saved: LabelRecord, splitsPath: string | undefined): Promise<string | null> {
	if (!draft.valid || !draft.answer) return 'No pick: the model answer for this photo did not parse.';
	if (saved.draft_ref?.accepted_as_is) return 'No pick: the fix is the same as the model answer.';
	if (await isTestFrame(draft, splitsPath)) return 'No pick: this photo is in the test set.';
	return null;
}

/** chosen_label_id of every pick (a label that has a pick came from a "Wrong" fix). */
export function parsePickedLabelIds(text: string): Set<string> {
	const ids = new Set<string>();
	for (const line of text.split('\n')) {
		try {
			const r = JSON.parse(line);
			if (typeof r?.chosen_label_id === 'string') ids.add(r.chosen_label_id);
		} catch {
			/* skip */
		}
	}
	return ids;
}

export async function countLines(path: string): Promise<number> {
	try {
		return (await readFile(path, 'utf8')).split('\n').filter((l) => l.trim() !== '').length;
	} catch {
		return 0;
	}
}
