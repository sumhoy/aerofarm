import { error, json } from '@sveltejs/kit';
import { DRAFTS_PATH, LABELS_PATH, REVIEW_PATHS, SETUPS_PATH, SPLITS_PATH } from '$lib/server/config';
import { loadChecks } from '$lib/server/review';
import { checkFor, reviewState } from '$lib/checks';
import { frameSplit } from '$lib/server/picks';
import { captureInfo } from '$lib/server/images';
import { loadDrafts, loadLabels, loadSetups } from '$lib/server/store';
import type { ItemResponse } from '$lib/types';

export async function GET({ params }) {
	const { drafts } = await loadDrafts(DRAFTS_PATH);
	const draft = drafts.find((d) => d.image_sha256 === params.sha);
	if (!draft) error(404, 'no draft for that image');
	const label = (await loadLabels(LABELS_PATH)).get(draft.image_sha256) ?? null;
	const setup = draft.device === 'iphone' ? null : ((await loadSetups(SETUPS_PATH)).get(draft.image_sha256) ?? null);
	const split = await frameSplit(draft, SPLITS_PATH);
	const checks = split === 'test' ? await loadChecks(REVIEW_PATHS.checksPath) : new Map();
	const body: ItemResponse = {
		draft, label, capture: await captureInfo(draft), setup, split,
		check: split === 'test' ? checkFor(label, checks) : null,
		review: split === 'test' ? reviewState(label, checks) : null,
		test_split: split === 'test'
	};
	return json(body, { headers: { 'cache-control': 'no-store' } });
}
