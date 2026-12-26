<script lang="ts">
	import { onMount } from 'svelte';
	import { SPOTCHECK_BASELINE, pct } from '$lib/evals';
	import { BAD_DAY_SHARE, FIRST_TRAINING_TARGET, GOAL_TARGET, MIN_TARGET } from '$lib/score';
	import { formatSgt } from '$lib/schema';
	import type { ScoreResponse } from '$lib/types';

	let data = $state<ScoreResponse | null>(null);
	let failed = $state(false);

	onMount(async () => {
		const r = await fetch('/api/score');
		if (r.ok) data = await r.json();
		else failed = true;
	});

	const p = $derived(data?.progress);
	const badShare = $derived(p && p.labeled ? p.bad_day / p.labeled : null);
	const bar = (n: number, of: number) => `${Math.min(100, (n / of) * 100).toFixed(1)}%`;
	const latest = $derived(data && data.runs.length ? data.runs[data.runs.length - 1] : null);
	const sc = SPOTCHECK_BASELINE;
	const scores = [
		{ key: 'stage_acc', label: 'Stage right' },
		{ key: 'health_acc', label: 'Health right' },
		{ key: 'issue_f1', label: 'Problems spotted' },
		{ key: 'valid_json_rate', label: 'Answers it could read' }
	] as const;
</script>

<div class="mx-auto max-w-xl space-y-4 p-3 pb-10">
	<h1 class="text-lg font-semibold">Score</h1>

	{#if failed}
		<p class="rounded-lg bg-red-50 p-3 text-sm text-red-800">Couldn't load the scores.</p>
	{:else if !data || !p}
		<p class="p-6 text-center text-sm text-gray-500">Loading…</p>
	{:else}
		<section class="space-y-3 rounded-xl border border-gray-200 bg-white p-3">
			<h2 class="font-medium">Labels checked by people</h2>
			<p class="text-3xl font-semibold">{p.labeled}<span class="text-base font-normal text-gray-500">&nbsp;of {p.drafts_total} photos</span></p>
			{#each [{ n: FIRST_TRAINING_TARGET, t: 'First training' }, { n: MIN_TARGET, t: 'Minimum for a fair test' }, { n: GOAL_TARGET, t: 'Goal' }] as g (g.n)}
				<div>
					<div class="flex justify-between text-sm"><span>{g.t}</span><span class="text-gray-500">{Math.min(p.labeled, g.n)} / {g.n}</span></div>
					<div class="mt-1 h-2.5 rounded-full bg-gray-200"><div class="h-2.5 rounded-full bg-green-600" style="width: {bar(p.labeled, g.n)}"></div></div>
				</div>
			{/each}
			<div class="grid grid-cols-3 gap-2 text-center text-sm">
				<div class="rounded-lg bg-gray-50 p-2"><div class="text-lg font-semibold">{p.camera}</div>camera</div>
				<div class="rounded-lg bg-gray-50 p-2"><div class="text-lg font-semibold">{p.iphone}</div>iPhone</div>
				<div class="rounded-lg bg-gray-50 p-2"><div class="text-lg font-semibold">{data.picks}</div>picks</div>
			</div>
			<div>
				<div class="flex justify-between text-sm"><span>Bad-day labels</span><span class="text-gray-500">{p.bad_day} · {badShare === null ? 'unknown' : pct(badShare)} (aim: at least {pct(BAD_DAY_SHARE)})</span></div>
				<div class="relative mt-1 h-2.5 rounded-full bg-gray-200">
					<div class="h-2.5 rounded-full {badShare !== null && badShare >= BAD_DAY_SHARE ? 'bg-green-600' : 'bg-amber-500'}" style="width: {bar(badShare ?? 0, 1)}"></div>
					<div class="absolute top-[-3px] h-4 w-0.5 bg-gray-700" style="left: {BAD_DAY_SHARE * 100}%" title="25% aim"></div>
				</div>
			</div>
			<p class="text-xs text-gray-500">Picks are fixes made after tapping "Wrong" on the daily check; they teach the model which answer was better.</p>
		</section>

		<section class="space-y-3 rounded-xl border border-gray-200 bg-white p-3">
			<h2 class="font-medium">Test set</h2>
			{#if data.test.total === 0}
				<p class="text-sm text-gray-600">No test photos yet (no split file found).</p>
			{:else}
				<div>
					<div class="flex items-baseline justify-between"><span class="text-xl font-semibold text-yellow-700">Gold: {data.test.gold} of {data.test.total}</span><span class="text-sm text-gray-500">labeled {data.test.labeled}/{data.test.total}</span></div>
					<div class="mt-1 flex h-2.5 overflow-hidden rounded-full bg-gray-200">
						<div class="bg-yellow-500" style="width: {bar(data.test.gold, data.test.total)}"></div>
						<div class="bg-purple-300" style="width: {bar(data.test.labeled - data.test.gold, data.test.total)}"></div>
					</div>
					<p class="mt-1 text-xs text-gray-500">Gold = Botanist said ok on the photo's latest label. Only gold photos count as ground truth for scoring the model.</p>
				</div>
				<div>
					<p class="text-sm">Not yet gold: {data.test.total - data.test.gold}</p>
					<ul class="mt-1 space-y-0.5 text-sm text-gray-700">
						<li class="flex justify-between"><span>Botanist unsure</span><span>{data.test.unsure}</span></li>
						<li class="flex justify-between"><span>Waiting on a fix (Botanist: fix)</span><span>{data.test.fix}</span></li>
						<li class="flex justify-between"><span>Not checked yet</span><span>{data.test.waiting}</span></li>
						<li class="flex justify-between"><span>Not labeled yet</span><span>{data.test.unlabeled}</span></li>
					</ul>
				</div>
			{/if}
		</section>

		<section class="rounded-xl border border-gray-200 bg-white p-3">
			<h2 class="mb-2 font-medium">By variety</h2>
			<table class="w-full text-sm">
				<thead><tr class="text-left text-gray-500"><th class="font-normal">Variety</th><th class="text-right font-normal">Checked</th><th class="text-right font-normal">Photos</th></tr></thead>
				<tbody>
					{#each p.by_variety as v (v.variety)}
						<tr class="border-t border-gray-100"><td class="py-1">{v.variety}</td><td class="text-right">{v.labeled}</td><td class="text-right text-gray-500">{v.total}</td></tr>
					{/each}
				</tbody>
			</table>
		</section>

		<section class="space-y-2 rounded-xl border border-gray-200 bg-white p-3">
			<h2 class="font-medium">Before training (starting point)</h2>
			<p class="text-sm text-gray-600">How often the untrained model got it right, out of {data.baseline.test_n} photos:</p>
			<div class="grid grid-cols-2 gap-2 text-center text-sm">
				<div class="rounded-lg bg-gray-50 p-2"><div class="text-lg font-semibold">{pct(data.baseline.stage_acc)}</div>Stage right</div>
				<div class="rounded-lg bg-gray-50 p-2"><div class="text-lg font-semibold">{pct(data.baseline.health_acc)}</div>Health right</div>
				<div class="rounded-lg bg-gray-50 p-2"><div class="text-lg font-semibold">{pct(data.baseline.issue_f1)}</div>Problems spotted</div>
				<div class="rounded-lg bg-gray-50 p-2"><div class="text-lg font-semibold">{pct(data.baseline.valid_json_rate)}</div>Answers it could read</div>
			</div>
			<p class="text-sm text-gray-600">On iPhone photos it got health right {sc.iphone_health_right} of {sc.iphone_n} times and stage {sc.iphone_stage_right} of {sc.iphone_n}; camera photos are the weak spot.</p>
			<p class="text-xs text-gray-400">From {data.baseline.from_evals ? 'the evals file (baseline row)' : 'the spot check'}. iPhone detail: {sc.source}.</p>
		</section>

		<section class="space-y-3 rounded-xl border border-gray-200 bg-white p-3">
			<h2 class="font-medium">Trained models</h2>
			{#if data.runs.length === 0}
				<p class="rounded-lg bg-gray-50 p-4 text-center text-sm text-gray-600">No trained model yet. Scores show up here after the first training run (around {FIRST_TRAINING_TARGET} checked labels).</p>
			{:else}
				{#if latest}
					<p class="text-sm text-gray-600">Latest: {latest.run_id}{latest.finished_utc ? `, ${formatSgt(latest.finished_utc)}` : ''}{latest.promoted ? ' · in use' : ' · not in use'}</p>
				{/if}
				{#each scores as s (s.key)}
					<div>
						<p class="text-sm">{s.label}</p>
						{#each [{ id: 'before', v: data.baseline[s.key], base: true }, ...data.runs.map((r) => ({ id: r.run_id, v: r[s.key], base: false }))] as row (row.id)}
							<div class="mt-1 flex items-center gap-2 text-xs">
								<span class="w-20 shrink-0 truncate text-gray-500" title={row.id}>{row.id}</span>
								<div class="h-2 flex-1 rounded-full bg-gray-200"><div class="h-2 rounded-full {row.base ? 'bg-gray-400' : 'bg-green-600'}" style="width: {row.v === null ? '0%' : bar(row.v, 1)}"></div></div>
								<span class="w-14 shrink-0 text-right">{pct(row.v)}</span>
							</div>
						{/each}
					</div>
				{/each}
				<table class="w-full text-xs">
					<thead><tr class="text-left text-gray-500"><th class="font-normal">Run</th><th class="text-right font-normal">Test photos</th><th class="text-right font-normal">In use</th></tr></thead>
					<tbody>
						{#each data.runs as r (r.run_id)}
							<tr class="border-t border-gray-100"><td class="py-1">{r.run_id}</td><td class="text-right">{r.test_n ?? 'unknown'}</td><td class="text-right">{r.promoted ? 'yes' : 'no'}</td></tr>
						{/each}
					</tbody>
				</table>
			{/if}
			<p class="text-xs text-gray-400">"Problems spotted" scores how well it finds the right problems (0–100%). "Answers it could read" is how often its reply was in the right format.</p>
		</section>
	{/if}
</div>
