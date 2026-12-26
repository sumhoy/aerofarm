import { json } from '@sveltejs/kit';
import { LABELS_PATH, RUN_DIR_LIST } from '$lib/server/config';
import { captureInfo } from '$lib/server/images';
import { listRuns, loadRun } from '$lib/server/runs';
import { loadLabels } from '$lib/server/store';
import { joinRun, summarize, type FrameCtx, type Gold } from '$lib/compare';
import { frameReadings, pickReadingFields } from '$lib/readings';
import type { CompareResponse } from '$lib/types';

export async function GET({ url }) {
	const files = await listRuns(RUN_DIR_LIST);
	const runs = await Promise.all(
		files.map(async (f) => {
			const r = await loadRun(f);
			return { id: f.id, name: f.name, path: f.path, sample: f.sample, run_id: r.run_id, adapter: r.adapter, sets: r.sets, rows: r.rows.length, bad_lines: r.bad_lines };
		})
	);
	const pick = files.find((f) => f.id === url.searchParams.get('run')) ?? files.find((f) => !f.sample) ?? files[0];
	const set = url.searchParams.get('set') ?? '';
	const body: CompareResponse = { runs, run: pick?.id ?? null, set, sets: [], rows: [], summary: null, gold_labels: 0 };
	const labels = await loadLabels(LABELS_PATH);
	body.gold_labels = labels.size;
	if (!pick) return json(body, { headers: { 'cache-control': 'no-store' } });
	const run = await loadRun(pick);
	body.sets = run.sets;
	const modelRows = set ? run.rows.filter((r) => r.set === set) : run.rows;
	const gold = new Map<string, Gold>([...labels].map(([sha, l]) => [sha, { label_id: l.label_id, answer: l.answer, growth_stage: l.growth_stage }]));
	const ctx = new Map<string, FrameCtx>();
	for (const m of modelRows) {
		const label = labels.get(m.image_sha256);
		if (!label) continue;
		const c = await captureInfo(m);
		// readings: run row first, then the gold label (both optional), then the file-name air reading
		const readings = frameReadings([m.reading_fields, pickReadingFields(label as unknown as Record<string, unknown>)], { value: c.temp_c, trusted: m.temp_trusted });
		ctx.set(m.image_sha256, { capture_utc: c.capture_utc, readings });
	}
	body.rows = joinRun(modelRows, gold, (m) => ctx.get(m.image_sha256)!);
	body.summary = summarize(body.rows, modelRows.length);
	return json(body, { headers: { 'cache-control': 'no-store' } });
}
