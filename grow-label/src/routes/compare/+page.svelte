<script lang="ts">
	import { onMount } from 'svelte';
	import { COMPARE_FIELDS, FIELD_TEXT, HIGH_TEMP_C, HIGH_WATER_C, adviceText, isProblem, issuesText, p48Text, type CompareField, type CompareRow } from '$lib/compare';
	import { formatSgt } from '$lib/schema';
	import type { CompareResponse, RunInfo } from '$lib/types';

	let data = $state<CompareResponse | null>(null);
	let run = $state('');
	let set = $state('');
	let onlyProblems = $state(false);
	let loading = $state(true);
	let failed = $state(false);

	async function load() {
		loading = true;
		const q = new URLSearchParams();
		if (run) q.set('run', run);
		if (set) q.set('set', set);
		const r = await fetch(`/api/compare?${q}`);
		loading = false;
		if (!r.ok) {
			failed = true;
			return;
		}
		data = await r.json();
		run = data!.run ?? '';
		if (set && !data!.sets.includes(set)) set = '';
		history.replaceState(history.state, '', `?${new URLSearchParams({ run, ...(set ? { set } : {}), ...(onlyProblems ? { mismatches: '1' } : {}) })}`);
	}

	const runLabel = (r: RunInfo) => `${r.sample ? 'SAMPLE · ' : ''}${r.run_id ?? r.name} · ${r.adapter ? `adapter ${r.adapter}` : 'base model'} · ${r.rows} frames`;
	const shown = $derived(data ? (onlyProblems ? data.rows.filter(isProblem) : data.rows) : []);
	const selected = $derived(data?.runs.find((r) => r.id === data?.run) ?? null);
	const pct = (a: number, b: number) => (b ? `${Math.round((a / b) * 100)}%` : '—');

	function goldText(r: CompareRow, f: CompareField): string {
		const g = r.gold;
		return f === 'growth_stage' ? g.growth_stage : f === 'health' ? g.health : f === 'issues' ? issuesText(g.issues) : f === 'advice' ? adviceText(g.recommendation) : f === 'problem_within_48h' ? p48Text(g.problem_within_48h) : '—';
	}
	function modelText(r: CompareRow, f: CompareField): string {
		if (f === 'valid') return r.valid ? 'yes' : 'FAILED';
		const m = r.model;
		if (!m) return 'FAILED';
		return f === 'growth_stage' ? m.growth_stage : f === 'health' ? m.health : f === 'issues' ? issuesText(m.issues) : f === 'advice' ? adviceText(m.recommendation) : p48Text(m.problem_within_48h);
	}

	onMount(() => {
		const q = new URLSearchParams(location.search);
		run = q.get('run') ?? '';
		set = q.get('set') ?? '';
		onlyProblems = q.get('mismatches') === '1';
		load();
	});

	const sel = 'block rounded-lg border border-gray-300 bg-gray-50 p-2 pr-8 text-sm text-gray-900 focus:border-green-600 focus:ring-green-600';
</script>

<div class="mx-auto max-w-6xl space-y-3 p-3 pb-10">
	<header class="space-y-2">
		<h1 class="text-lg font-semibold">Compare: your labels vs a model run</h1>
		{#if data}
			<div class="flex flex-wrap gap-2">
				<select class="{sel} w-full sm:w-auto" bind:value={run} onchange={load} aria-label="Model run">
					{#if data.runs.length === 0}<option value="">No run files found</option>{/if}
					{#each data.runs as r (r.id)}<option value={r.id}>{runLabel(r)}</option>{/each}
				</select>
				<select class={sel} bind:value={set} onchange={load} aria-label="Set filter">
					<option value="">All sets</option>
					{#each data.sets as s (s)}<option value={s}>Set: {s}</option>{/each}
				</select>
				<label class="flex items-center gap-2 text-sm"><input type="checkbox" class="rounded text-green-700" bind:checked={onlyProblems} onchange={() => history.replaceState(history.state, '', `?${new URLSearchParams({ run, ...(set ? { set } : {}), ...(onlyProblems ? { mismatches: '1' } : {}) })}`)} /> Mismatches only</label>
			</div>
			{#if selected}
				<p class="truncate text-xs text-gray-500" title={selected.path}>{selected.path}{selected.bad_lines ? ` · ${selected.bad_lines} unreadable lines skipped` : ''}</p>
				{#if selected.sample}<p class="rounded-lg bg-amber-50 p-2 text-sm text-amber-800">SAMPLE file for development: made-up model answers, not a real run.</p>{/if}
			{/if}
		{/if}
	</header>

	{#if failed}
		<p class="rounded-lg bg-red-50 p-3 text-sm text-red-800">Couldn't load the comparison.</p>
	{:else if !data || (loading && !data)}
		<p class="p-6 text-center text-sm text-gray-500">Loading…</p>
	{:else if !data.summary}
		<p class="rounded-lg border border-gray-200 bg-white p-6 text-center text-sm text-gray-600">No model run files yet. Runs appear here when Grow Model Trainer writes them to /990ep/ml/evals/runs.</p>
	{:else}
		{@const s = data.summary}
		<section class="rounded-xl border border-gray-200 bg-white p-3">
			<div class="flex flex-wrap items-baseline gap-x-4 gap-y-1">
				<p class="text-xl font-semibold">{s.all_match} of {s.frames} frames match on every field <span class="text-sm font-normal text-gray-500">({pct(s.all_match, s.frames)})</span></p>
				<p class="text-sm text-gray-600">{s.frames + s.review_untrusted_air} of {s.model_rows} model frames have your label{s.no_gold ? ` · ${s.no_gold} not labeled yet` : ''}{s.failed ? ` · ${s.failed} FAILED answers` : ''}{s.review_untrusted_air ? ` · ${s.review_untrusted_air} for review, not counted` : ''}</p>
			</div>
			<div class="mt-3 grid grid-cols-2 gap-2 sm:grid-cols-3 lg:grid-cols-6">
				{#each COMPARE_FIELDS as f (f)}
					{@const c = s.per_field[f]}
					<div class="rounded-lg bg-gray-50 p-2 text-center text-sm">
						{#if f === 'problem_within_48h'}
							<div class="text-lg font-semibold text-gray-400">pending</div>
							<div class="text-gray-600">{FIELD_TEXT[f]}</div>
							<div class="text-xs text-gray-400">scored after the 48 h follow-up</div>
						{:else}
							<div class="text-lg font-semibold">{c.match}/{c.compared}</div>
							<div class="text-gray-600">{FIELD_TEXT[f]}</div>
							<div class="text-xs text-gray-400">{c.compared ? pct(c.match, c.compared) : '—'}</div>
						{/if}
					</div>
				{/each}
			</div>
			<div class="mt-3 flex flex-wrap gap-2 text-sm">
				<span class="rounded-lg px-2 py-1 {s.flags.wilt_afternoon_false_alarm ? 'bg-red-100 text-red-800' : 'bg-gray-100 text-gray-600'}">Afternoon wilt called unhealthy: {s.flags.wilt_afternoon_false_alarm}</span>
				<span class="rounded-lg px-2 py-1 {s.flags.more_misting_when_hot ? 'bg-red-100 text-red-800' : 'bg-gray-100 text-gray-600'}">More misting while hot (air &gt; {HIGH_TEMP_C} °C or water &gt; {HIGH_WATER_C} °C): {s.flags.more_misting_when_hot}</span>
				<span class="rounded-lg px-2 py-1 {s.review_untrusted_air ? 'bg-amber-100 text-amber-900' : 'bg-gray-100 text-gray-600'}" title="air above {HIGH_TEMP_C} °C from an untrusted reading (e.g. the camera file name) and the model asks for more mist: left out of the match counts">Review (untrusted air): {s.review_untrusted_air}</span>
				{#if s.water_skipped}<span class="rounded-lg bg-gray-100 px-2 py-1 text-gray-600" title="no trusted water temperature for these frames, so the water part of the heat rule wasn't checked">Water check skipped (no water temp): {s.water_skipped} of {s.frames}</span>{/if}
			</div>
		</section>

		{#if data.rows.length === 0}
			<p class="rounded-lg border border-gray-200 bg-white p-6 text-center text-sm text-gray-600">
				{data.gold_labels === 0 ? 'No saved labels yet, so there is nothing to compare against. Label photos on the Label page first.' : 'None of the frames in this run have a saved label yet.'}
			</p>
		{:else if shown.length === 0}
			<p class="rounded-lg border border-gray-200 bg-white p-6 text-center text-sm text-gray-600">No mismatches or rule flags in this run.</p>
		{/if}

		<div class="space-y-3">
			{#each shown as r (r.sha)}
				<article class="grid gap-3 rounded-xl border bg-white p-3 md:grid-cols-[minmax(0,1fr)_minmax(0,2fr)] {r.review_untrusted_air ? 'border-amber-300' : isProblem(r) ? 'border-red-200' : 'border-gray-200'}">
					<div class="min-w-0">
						<a href="/?sha={r.sha}"><img src="/img/{r.sha}" alt="Frame {r.sha.slice(0, 8)}" class="aspect-[4/3] w-full rounded-lg bg-gray-200 object-cover" loading="lazy" /></a>
						<p class="mt-1 text-xs text-gray-500">{formatSgt(r.capture_utc)}{r.set ? ` · ${r.set}` : ''}</p>
						<p class="text-xs text-gray-500">
							Air: {r.readings.air.value !== null ? `${r.readings.air.value} °C (${r.readings.air.source}${r.readings.air.trusted ? '' : ', untrusted'})` : 'no reading'}
							· Water: <span class={r.heat.water.startsWith('skipped') ? 'text-gray-400' : ''}>{r.heat.water.startsWith('skipped') ? r.heat.water : `${r.readings.water.value} °C (${r.readings.water.source})`}</span>
						</p>
						<p class="truncate text-xs text-gray-400" title={r.image_path}>{r.image_path.split('/').pop()}</p>
					</div>
					<div class="min-w-0 space-y-2">
						{#if r.review_untrusted_air}<p class="rounded-lg bg-amber-50 px-2 py-1 text-sm font-medium text-amber-900">Review (untrusted air): more mist suggested at {r.readings.air.value} °C from {r.readings.air.source}; not counted in the match totals</p>{/if}
						{#each r.flags as fl (fl.rule)}<p class="rounded-lg bg-red-50 px-2 py-1 text-sm font-medium text-red-800">⚠ {fl.text}</p>{/each}
						<table class="w-full table-fixed text-sm">
							<thead><tr class="text-left text-xs text-gray-500"><th class="w-1/4 font-normal">Field</th><th class="font-normal">Your label</th><th class="font-normal">Model</th></tr></thead>
							<tbody>
								{#each COMPARE_FIELDS as f (f)}
									<tr class="border-t border-gray-100 align-top {r.fields[f] === 'mismatch' ? 'bg-red-50' : ''}">
										<td class="py-1 pr-2 text-gray-600">{FIELD_TEXT[f]}</td>
										<td class="py-1 pr-2 break-words">{f === 'valid' ? '—' : goldText(r, f)}</td>
										<td class="py-1 break-words {r.fields[f] === 'mismatch' ? 'font-medium text-red-800' : r.fields[f] === 'pending' ? 'text-gray-500' : ''}">{modelText(r, f)}{#if r.fields[f] === 'pending'} <span class="ml-1 rounded bg-gray-100 px-1.5 text-xs text-gray-500">pending</span>{/if}</td>
									</tr>
								{/each}
							</tbody>
						</table>
						{#if !r.valid}
							<details open class="rounded-lg bg-gray-50 p-2 text-xs"><summary class="cursor-pointer font-medium text-red-800">FAILED answer: raw model output</summary><pre class="mt-1 max-h-48 overflow-auto whitespace-pre-wrap">{r.raw_output ?? '(empty)'}</pre></details>
						{/if}
						<p class="text-xs text-gray-400">{r.mismatches ? `${r.mismatches} mismatched field${r.mismatches === 1 ? '' : 's'}` : 'all fields match'} · label {r.label_id.slice(0, 8)}</p>
					</div>
				</article>
			{/each}
		</div>
	{/if}
</div>
