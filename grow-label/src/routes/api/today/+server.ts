import { json } from '@sveltejs/kit';
import { DRAFTS_PATH, EVALS_PATH, LABELS_PATH, PICKS_PATH, SETUPS_PATH, SPLITS_PATH } from '$lib/server/config';
import { draftsFrameSource } from '$lib/server/frames';
import { loadCached } from '$lib/server/files';
import { frameSplit, parsePickedLabelIds } from '$lib/server/picks';
import { loadLabels } from '$lib/server/store';
import { hasTrainedModel, parseEvals } from '$lib/evals';
import { sgtDate } from '$lib/queue';
import { formFromAnswer, restMatchesDraft } from '$lib/schema';
import type { TodayResponse } from '$lib/types';

const frames = draftsFrameSource(DRAFTS_PATH, SETUPS_PATH);

export async function GET() {
	const [list, labels, runs, picked] = await Promise.all([
		frames.newestPerGroup(),
		loadLabels(LABELS_PATH),
		loadCached(EVALS_PATH, parseEvals, () => []),
		loadCached(PICKS_PATH, parsePickedLabelIds, () => new Set<string>())
	]);
	const today = sgtDate(new Date().toISOString());
	const cards = await Promise.all(
		list.map(async (f) => {
			const label = labels.get(f.sha) ?? null;
			const split = await frameSplit(f.draft, SPLITS_PATH);
			return {
				sha: f.sha,
				group_id: f.group_id,
				group_label: f.group_label,
				capture_utc: f.capture_utc,
				draft: f.draft,
				label,
				answered_today: !!label && sgtDate(label.created_at) === today,
				// "fixed" if the label has a pick or differs from the model answer beyond the stage/health picks; else "agreed".
				answered_as: !label ? null : !picked.has(label.label_id) && f.draft.valid && f.draft.answer && restMatchesDraft(formFromAnswer(label.answer), formFromAnswer(f.draft.answer), f.draft.device) ? ('agreed' as const) : ('fixed' as const),
				split,
				test_split: split === 'test'
			};
		})
	);
	const body: TodayResponse = { today_sgt: today, model_trained: hasTrainedModel(runs), cards };
	return json(body, { headers: { 'cache-control': 'no-store' } });
}
