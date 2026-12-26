import type { CaptureInfo, Draft, LabelRecord } from './schema.ts';

export interface QueueItem {
	sha: string;
	variety: string;
	valid: boolean;
	labeled: boolean;
	/** sha of the .HEIC this .jpg was converted from (same folder and name); hidden from the queue. */
	twin_of: string | null;
	device: string;
	/** UTC capture time from the camera file name; null for iPhone photos. */
	capture_utc: string | null;
	setup_id: string | null;
	/** Draft confidence 0–1, null = unknown. */
	confidence: number | null;
	/** The draft's stage or health differs from the newest human label for the same setup and SGT day. */
	disagree: boolean;
	/** §9 split of the photo's device-day (null = not assigned). */
	split: 'train' | 'val' | 'test' | null;
	/** Test photos only: Botanist verdict on the current label, 'waiting' if none, null if unlabeled or not test. */
	review: import('./checks.ts').ReviewState;
}
export interface QueueResponse {
	items: QueueItem[];
	counts: { total: number; labeled: number; invalid: number; bad_lines: number; twins: number; test_total: number; test_labeled: number; val_total: number; test_fix: number };
}
export interface ItemResponse {
	draft: Draft;
	label: LabelRecord | null;
	capture: CaptureInfo & { capture_source: 'filename' | 'file_time' | 'none' };
	setup: { setup_id: string; description: string } | null;
	/** §9 split of the photo's device-day (null = not assigned). */
	split: 'train' | 'val' | 'test' | null;
	/** Botanist's latest check on the current label (test photos), or null. */
	check: import('./checks.ts').Check | null;
	review: import('./checks.ts').ReviewState;
	/** §9: the photo's device-day is in the test split, so it never becomes a training pick. */
	test_split: boolean;
}

export interface TodayCard {
	sha: string;
	group_id: string;
	group_label: string;
	capture_utc: string | null;
	draft: Draft;
	label: LabelRecord | null;
	answered_today: boolean;
	answered_as: 'agreed' | 'fixed' | null;
	split: 'train' | 'val' | 'test' | null;
	test_split: boolean;
}
export interface TodayResponse {
	today_sgt: string;
	model_trained: boolean;
	cards: TodayCard[];
}
export interface ScoreResponse {
	progress: import('./score.ts').Progress;
	picks: number;
	test: import('./checks.ts').TestCounts;
	baseline: import('./evals.ts').Baseline;
	runs: import('./evals.ts').EvalRun[];
}

export interface RunInfo {
	id: string;
	name: string;
	path: string;
	sample: boolean;
	run_id: string | null;
	/** null = base model */
	adapter: string | null;
	sets: string[];
	rows: number;
	bad_lines: number;
}
export interface CompareResponse {
	runs: RunInfo[];
	run: string | null;
	set: string;
	sets: string[];
	rows: import('./compare.ts').CompareRow[];
	summary: import('./compare.ts').CompareSummary | null;
	gold_labels: number;
}
