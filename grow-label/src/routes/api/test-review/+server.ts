import { json } from '@sveltejs/kit';
import { REVIEW_PATHS } from '$lib/server/config';
import { writeTestReview } from '$lib/server/review';

/** Rebuild ~/grow-share/test_review.md + .jsonl now (also done on every save to a test photo and when Botanist's checks file changes). */
export async function POST() {
	return json(await writeTestReview(REVIEW_PATHS));
}
