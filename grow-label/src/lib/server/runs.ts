// Model-run files: one per run at <RUNS_DIR>/<run_id>.jsonl, one line per frame (format confirmed by Grow Model Trainer).
// This adapter is the only place that knows the line shape.
import { readdir } from 'node:fs/promises';
import { basename, join } from 'node:path';
import type { Answer } from '../schema.ts';
import type { ModelRow } from '../compare.ts';
import { loadCached } from './files.ts';
import { pickReadingFields } from '../readings.ts';

const SHA_RE = /^[0-9a-f]{64}$/;

export interface RunFile {
	/** Stable id for the picker: "<dir index>:<file name>". */
	id: string;
	path: string;
	name: string;
	sample: boolean;
}

export interface ParsedRun {
	rows: ModelRow[];
	bad_lines: number;
	run_id: string | null;
	adapter: string | null;
	sets: string[];
}

/** Parse one run file. Broken lines and a half-written tail are skipped; the first line per sha wins.
 * valid:false (or a missing answer) is kept as a FAILED answer with its raw_output. */
export function parseRun(text: string, fallbackRunId: string): ParsedRun {
	const rows: ModelRow[] = [];
	const seen = new Set<string>();
	let bad = 0;
	for (const line of text.split('\n')) {
		if (line.trim() === '') continue;
		let r: Record<string, unknown>;
		try {
			r = JSON.parse(line);
		} catch {
			bad++;
			continue;
		}
		const sha = r?.image_sha256;
		if (typeof sha !== 'string' || !SHA_RE.test(sha) || typeof r.image_path !== 'string') {
			bad++;
			continue;
		}
		if (seen.has(sha)) continue;
		seen.add(sha);
		const answer = r.answer && typeof r.answer === 'object' ? (r.answer as Answer) : null;
		const valid = r.valid === true && !!answer && typeof answer.health === 'string';
		rows.push({
			run_id: typeof r.run_id === 'string' && r.run_id ? r.run_id : fallbackRunId,
			adapter: typeof r.adapter === 'string' && r.adapter ? r.adapter : null,
			set: typeof r.set === 'string' && r.set ? r.set : null,
			image_sha256: sha,
			image_path: r.image_path,
			device: typeof r.device === 'string' ? r.device : '',
			variety: typeof r.variety === 'string' ? r.variety : '',
			model_version: typeof r.model_version === 'string' ? r.model_version : '',
			prompt_hash: typeof r.prompt_hash === 'string' ? r.prompt_hash : '',
			temp_trusted: r.temp_trusted === true,
			valid,
			answer: valid ? answer : null,
			raw_output: typeof r.raw_output === 'string' ? r.raw_output : null,
			reading_fields: pickReadingFields(r)
		});
	}
	const run_ids = [...new Set(rows.map((r) => r.run_id))];
	return {
		rows,
		bad_lines: bad,
		run_id: run_ids[0] ?? null,
		adapter: rows.find((r) => r.adapter)?.adapter ?? null,
		sets: [...new Set(rows.map((r) => r.set).filter((s): s is string => !!s))].sort()
	};
}

/** *.jsonl files in the run dirs (not recursive). Sample dirs are marked so the picker can say so. */
export async function listRuns(dirs: { dir: string; sample: boolean }[]): Promise<RunFile[]> {
	const out: RunFile[] = [];
	for (const [i, d] of dirs.entries()) {
		let names: string[] = [];
		try {
			names = (await readdir(d.dir)).filter((n) => n.endsWith('.jsonl')).sort();
		} catch {
			continue; // missing dir: nothing to list
		}
		for (const n of names) out.push({ id: `${i}:${n}`, path: join(d.dir, n), name: n, sample: d.sample });
	}
	return out;
}

export function loadRun(f: RunFile): Promise<ParsedRun> {
	const stem = basename(f.name, '.jsonl');
	return loadCached(f.path, (t) => parseRun(t, stem), () => ({ rows: [], bad_lines: 0, run_id: null, adapter: null, sets: [] }));
}
