import { json } from '@sveltejs/kit';
import { DRAFTS_PATH, LABELS_PATH, REVIEW_PATHS, SETUPS_PATH, SPLITS_PATH } from '$lib/server/config';
import { loadChecks, refreshReviewIfChecksChanged } from '$lib/server/review';
import { reviewState } from '$lib/checks';
import { loadSplits, splitOf } from '$lib/server/picks';
import { loadDrafts, loadLabels, loadSetups } from '$lib/server/store';
import { parseCameraName } from '$lib/schema';
import { findDisagreements, findTwins } from '$lib/queue';
import type { QueueResponse } from '$lib/types';

export async function GET() {
	refreshReviewIfChecksChanged(REVIEW_PATHS);
	const [{ drafts, badLines }, labels, setups, splits, checks] = await Promise.all([loadDrafts(DRAFTS_PATH), loadLabels(LABELS_PATH), loadSetups(SETUPS_PATH), loadSplits(SPLITS_PATH), loadChecks(REVIEW_PATHS.checksPath)]);
	const twins = findTwins(drafts);
	const setupOf = (sha: string) => setups.get(sha)?.setup_id ?? null;
	const disagree = findDisagreements(drafts, labels.values(), setupOf, (p) => parseCameraName(p).capture_utc);
	const items = drafts.map((d) => {
		const capture_utc = d.device === 'iphone' ? null : parseCameraName(d.image_path).capture_utc;
		return { sha: d.image_sha256, variety: d.variety, valid: d.valid, labeled: labels.has(d.image_sha256), twin_of: twins.get(d.image_sha256) ?? null,
		device: d.device,
		capture_utc,
		// iPhone photos have no capture time in the name; their only day (27 Aug) is train, so they never show a chip.
		split: splitOf(splits, d.device, capture_utc),
		review: splitOf(splits, d.device, capture_utc) === 'test' ? reviewState(labels.get(d.image_sha256) ?? null, checks) : null,
		setup_id: d.device === 'iphone' ? null : (setups.get(d.image_sha256)?.setup_id ?? null),
		confidence: d.confidence ?? null,
		disagree: disagree.has(d.image_sha256)
		};
	});
	const body: QueueResponse = {
		items,
		counts: {
			total: items.length,
			labeled: items.filter((i) => i.labeled).length,
			invalid: items.filter((i) => !i.valid).length,
			twins: twins.size,
			bad_lines: badLines,
			test_total: items.filter((i) => i.split === 'test').length,
			test_labeled: items.filter((i) => i.split === 'test' && i.labeled).length,
			val_total: items.filter((i) => i.split === 'val').length,
			test_fix: items.filter((i) => i.review === 'fix').length
		}
	};
	return json(body, { headers: { 'cache-control': 'no-store' } });
}
