// Label progress for /score (DATA_SPEC §9 targets).
export const FIRST_TRAINING_TARGET = 300; // first local training run (Grow Model Trainer)
export const MIN_TARGET = 500; // §9: minimum checked examples
export const GOAL_TARGET = 2000; // §9: goal
export const BAD_DAY_SHARE = 0.25; // §9: at least 25% bad-day

export interface Progress {
	labeled: number;
	camera: number;
	iphone: number;
	bad_day: number;
	by_variety: { variety: string; labeled: number; total: number }[];
	drafts_total: number;
}

interface D {
	image_sha256: string;
	device: string;
	variety: string;
}
interface L {
	image_sha256: string;
	image_path: string;
	example_set: string;
}

/** Latest label per photo, joined to its draft for device and variety. */
export function labelProgress(drafts: D[], latestLabels: Iterable<L>): Progress {
	const bySha = new Map(drafts.map((d) => [d.image_sha256, d]));
	const vars = new Map<string, { variety: string; labeled: number; total: number }>();
	for (const d of drafts) {
		const v = vars.get(d.variety) ?? { variety: d.variety, labeled: 0, total: 0 };
		v.total++;
		vars.set(d.variety, v);
	}
	const p: Progress = { labeled: 0, camera: 0, iphone: 0, bad_day: 0, by_variety: [], drafts_total: drafts.length };
	for (const l of latestLabels) {
		const d = bySha.get(l.image_sha256);
		const iphone = d ? d.device === 'iphone' : l.image_path.includes('/iphone/');
		p.labeled++;
		if (iphone) p.iphone++;
		else p.camera++;
		if (l.example_set === 'bad_day') p.bad_day++;
		const variety = d?.variety ?? 'unknown';
		const v = vars.get(variety) ?? { variety, labeled: 0, total: 0 };
		v.labeled++;
		vars.set(variety, v);
	}
	p.by_variety = [...vars.values()].sort((a, b) => b.total - a.total);
	return p;
}
