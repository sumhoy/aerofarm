import { json } from '@sveltejs/kit';
import { DRAFTS_PATH, LABELS_PATH, PICKS_PATH, REVIEW_PATHS, SPLITS_PATH } from '$lib/server/config';
import { frameSplit } from '$lib/server/picks';
import { writeTestReview } from '$lib/server/review';
import { loadDrafts, saveLabel, type SaveInput } from '$lib/server/store';

export async function POST({ request }) {
	let input: SaveInput;
	try {
		input = await request.json();
	} catch {
		return json({ ok: false, error: 'body is not JSON' }, { status: 400 });
	}
	// One request = one label on one photo. Nothing here copies a label to other photos.
	const r = await saveLabel(DRAFTS_PATH, LABELS_PATH, input, { picksPath: PICKS_PATH, splitsPath: SPLITS_PATH });
	if (!r.ok) return json(r, { status: r.status });
	const draft = (await loadDrafts(DRAFTS_PATH)).drafts.find((d) => d.image_sha256 === r.record.image_sha256)!;
	const split = await frameSplit(draft, SPLITS_PATH);
	let review_error: string | null = null;
	if (split === 'test') {
		// Test photo: the label needs a Botanist check, so refresh Botanist's review export.
		try {
			await writeTestReview(REVIEW_PATHS);
		} catch (e) {
			review_error = `label saved, but the review file could not be written: ${(e as Error).message}`;
			console.error(review_error);
		}
	}
	return json({ ...r, split, needs_botanist_check: split === 'test', review_error }, { status: 201 });
}
