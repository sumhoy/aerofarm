import { homedir } from 'node:os';
import { resolve } from 'node:path';

export const DRAFTS_PATH = process.env.GROW_DRAFTS ?? '/990ep/ml/datasets/aer/drafts/drafts_v2.jsonl';
export const SETUPS_PATH = process.env.GROW_SETUPS ?? '/990ep/ml/datasets/aer/drafts/setups_v1.jsonl';
/** v0.7 addendum: written by Grow Model Trainer, one line per training run plus a "baseline" row. */
export const EVALS_PATH = process.env.GROW_EVALS ?? '/990ep/ml/evals/evals.jsonl';
/** §9 split file (frozen 2026-10-06, read-only), one line per device-day {device_id, day_utc, split, assigned_at}.
 * GROW_SPLIT_FILE is the name the spec uses for the backend; a missing file means no test days. */
export const SPLITS_PATH = process.env.GROW_SPLITS ?? process.env.GROW_SPLIT_FILE ?? '/990ep/ml/datasets/aer/splits/split_assignments.jsonl';
/** Read-only exports for other agents (Botanist): test_review.md / test_review.jsonl. */
export const SHARE_DIR = resolve(process.env.GROW_SHARE ?? resolve(homedir(), 'grow-share'));
/** Botanist's verdicts, appended by Botanist. This page only reads it. */
export const CHECKS_PATH = resolve(process.env.GROW_CHECKS ?? resolve(SHARE_DIR, 'test_review_checks.jsonl'));
export const DATA_DIR = resolve(process.env.GROW_DATA ?? 'data');
export const LABELS_PATH = resolve(DATA_DIR, 'labels.jsonl');
export const PICKS_PATH = resolve(DATA_DIR, 'picks.jsonl');
export const CACHE_DIR = resolve(DATA_DIR, 'cache');

/** Everything the Botanist review export reads and where it writes. */
export const REVIEW_PATHS = { draftsPath: DRAFTS_PATH, setupsPath: SETUPS_PATH, labelsPath: LABELS_PATH, splitsPath: SPLITS_PATH, outDir: SHARE_DIR, checksPath: CHECKS_PATH };

/** Model runs: one file per run, <run_id>.jsonl (Grow Model Trainer). GROW_RUNS_DIR may list several dirs separated by ':'. */
export const RUNS_DIRS = (process.env.GROW_RUNS_DIR ?? '/990ep/ml/evals/runs').split(':').filter(Boolean);
/** Dev-only sample runs shipped in the repo (clearly named SAMPLE_*). GROW_SAMPLE_RUNS=0 hides them. */
export const SAMPLE_RUNS_DIR = process.env.GROW_SAMPLE_RUNS === '0' ? null : resolve('samples/runs');
export const RUN_DIR_LIST = [...RUNS_DIRS.map((dir) => ({ dir, sample: false })), ...(SAMPLE_RUNS_DIR ? [{ dir: SAMPLE_RUNS_DIR, sample: true }] : [])];
