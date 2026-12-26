import { json } from '@sveltejs/kit';
import { DRAFTS_PATH, EVALS_PATH, LABELS_PATH, PICKS_PATH, REVIEW_PATHS, SPLITS_PATH } from '$lib/server/config';
import { loadCached } from '$lib/server/files';
import { countLines, loadSplits, splitOf } from '$lib/server/picks';
import { loadChecks, refreshReviewIfChecksChanged } from '$lib/server/review';
import { loadDrafts, loadLabels } from '$lib/server/store';
import { reviewState, testCounts } from '$lib/checks';
import { baselineOf, parseEvals, trainedRuns } from '$lib/evals';
import { labelProgress } from '$lib/score';
import { parseCameraName } from '$lib/schema';
import type { ScoreResponse } from '$lib/types';

export async function GET() {
	refreshReviewIfChecksChanged(REVIEW_PATHS);
	const [{ drafts }, labels, runs, picks, splits, checks] = await Promise.all([
		loadDrafts(DRAFTS_PATH),
		loadLabels(LABELS_PATH),
		loadCached(EVALS_PATH, parseEvals, () => []),
		countLines(PICKS_PATH),
		loadSplits(SPLITS_PATH),
		loadChecks(REVIEW_PATHS.checksPath)
	]);
	// The test set is camera-only (§9 split file), so the capture time from the file name is enough here.
	const test = drafts.filter((d) => d.device !== 'iphone' && splitOf(splits, d.device, parseCameraName(d.image_path).capture_utc) === 'test');
	const body: ScoreResponse = {
		progress: labelProgress(drafts, labels.values()),
		picks,
		test: testCounts(test.map((d) => reviewState(labels.get(d.image_sha256) ?? null, checks))),
		baseline: baselineOf(runs),
		runs: trainedRuns(runs)
	};
	return json(body, { headers: { 'cache-control': 'no-store' } });
}
