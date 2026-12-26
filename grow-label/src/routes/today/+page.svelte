<script lang="ts">
	import { onMount } from 'svelte';
	import { goto } from '$app/navigation';
	import { GROWTH_STAGES, HEALTH, agreeForm, formatSgt, weakFields, type FormState, type WeakField } from '$lib/schema';
	import { shortSetup } from '$lib/queue';
	import { readMarks, recommendationText, topIssue, writeMark, type TodayMark } from '$lib/today';
	import type { TodayCard, TodayResponse } from '$lib/types';

	let data = $state<TodayResponse | null>(null);
	let marks = $state<Record<string, TodayMark>>({});
	let picks = $state<Record<string, Partial<Pick<FormState, WeakField>>>>({});
	let errors = $state<Record<string, string[]>>({});
	let busy = $state<string | null>(null);
	let failed = $state(false);
	let flash = $state<string | null>(null);

	const markOf = (c: TodayCard): TodayMark | null => marks[c.sha] ?? (c.answered_today ? c.answered_as : null);
	const answered = $derived(data ? data.cards.filter((c) => markOf(c)) : []);
	const counts = $derived({
		agreed: answered.filter((c) => markOf(c) === 'agreed').length,
		fixed: answered.filter((c) => markOf(c) === 'fixed').length
	});
	const allDone = $derived(!!data && data.cards.length > 0 && answered.length === data.cards.length);

	async function load() {
		const r = await fetch('/api/today');
		if (!r.ok) {
			failed = true;
			return;
		}
		data = await r.json();
		marks = readMarks(data!.today_sgt);
	}

	function needsPicks(c: TodayCard): WeakField[] {
		return data && !data.model_trained ? weakFields(c.draft.device) : [];
	}

	async function agree(c: TodayCard) {
		if (!data || !c.draft.answer || busy) return;
		const { form, missing } = agreeForm(c.draft.answer, c.draft.device, picks[c.sha] ?? {}, !data.model_trained);
		if (missing.length) {
			errors[c.sha] = [`Pick the ${missing.map((m) => (m === 'growth_stage' ? 'stage' : 'health')).join(' and ')} first.`];
			return;
		}
		busy = c.sha;
		errors[c.sha] = [];
		try {
			const r = await fetch('/api/labels', {
				method: 'POST',
				headers: { 'content-type': 'application/json' },
				body: JSON.stringify({ image_sha256: c.sha, form, accepted_as_is: true, expected_parent: c.label?.label_id ?? null })
			});
			const res = await r.json();
			if (!res.ok) {
				errors[c.sha] = res.validation ? res.validation.errors.map((e: { message: string }) => e.message) : [res.error];
				return;
			}
			writeMark(data.today_sgt, c.sha, 'agreed');
			marks = readMarks(data.today_sgt);
			c.label = res.record;
			c.answered_today = true;
			c.answered_as = 'agreed';
		} catch {
			errors[c.sha] = ['Network error, not saved.'];
		} finally {
			busy = null;
		}
	}

	const openForm = (c: TodayCard, from: 'wrong' | 'today') => goto(`/?sha=${c.sha}&from=${from}`);

	onMount(() => {
		flash = sessionStorage.getItem('gl.today.flash');
		sessionStorage.removeItem('gl.today.flash');
		load();
	});

	const sel = 'block w-full rounded-lg border border-gray-300 bg-gray-50 p-2.5 text-sm text-gray-900 focus:border-green-600 focus:ring-green-600';
</script>

<div class="mx-auto max-w-xl p-3 pb-10">
	<header class="mb-3">
		<h1 class="text-lg font-semibold">Daily check</h1>
		{#if data}
			<p class="text-sm text-gray-500">{data.cards.length} camera setups · {answered.length} answered today</p>
			{#if !data.model_trained}
				<p class="mt-2 rounded-lg bg-gray-100 p-2 text-sm text-gray-700">The model isn't trained yet, so its stage and camera health guesses are often wrong. Pick those yourself before agreeing.</p>
			{/if}
		{/if}
	</header>

	{#if flash}<p class="mb-3 rounded-lg bg-green-50 p-2 text-sm text-green-800" role="status">{flash}</p>{/if}
	{#if failed}
		<p class="rounded-lg bg-red-50 p-3 text-sm text-red-800">Couldn't load today's photos. <button class="underline" onclick={load}>Try again</button></p>
	{:else if !data}
		<p class="p-6 text-center text-sm text-gray-500">Loading…</p>
	{:else if data.cards.length === 0}
		<p class="rounded-lg border border-gray-200 bg-white p-6 text-center text-sm text-gray-600">No camera photos yet.</p>
	{:else}
		{#if allDone}
			<div class="mb-3 rounded-lg bg-green-50 p-4 text-center text-green-900">
				<p class="text-base font-semibold">Done for today ✓</p>
				<p class="text-sm">{counts.agreed} agreed · {counts.fixed} fixed</p>
			</div>
		{/if}

		<div class="space-y-4">
			{#each data.cards as c (c.sha)}
				{@const mark = markOf(c)}
				{@const a = c.draft.answer}
				{@const top = topIssue(a)}
				<article class="overflow-hidden rounded-xl border border-gray-200 bg-white shadow-sm">
					<img src="/img/{c.sha}" alt="Newest photo, setup {shortSetup(c.group_id)}" class="aspect-[4/3] w-full bg-gray-200 object-cover" loading="lazy" />
					<div class="space-y-3 p-3">
						<div class="flex flex-wrap items-center gap-1.5 text-xs">
							<span class="rounded bg-indigo-100 px-1.5 py-0.5 text-indigo-800">Setup {shortSetup(c.group_id)}: {c.group_label}</span>
							<span class="text-gray-500">{formatSgt(c.capture_utc)}</span>
							{#if c.split === 'test'}<span class="rounded bg-purple-100 px-1.5 py-0.5 font-medium text-purple-800" title="Test set: never a training pick; a saved label needs a Botanist check">Test set</span>{/if}
							{#if c.split === 'val'}<span class="rounded bg-sky-100 px-1.5 py-0.5 font-medium text-sky-800">Val</span>{/if}
						</div>

						{#if mark}
							<div class="flex items-center justify-between rounded-lg bg-green-50 p-3 text-sm text-green-900">
								<span>{mark === 'agreed' ? 'Agreed ✓' : 'Fixed ✓'}</span>
								<button class="underline" onclick={() => openForm(c, 'today')}>Change</button>
							</div>
						{:else}
							{#if a}
								<dl class="grid grid-cols-[auto_1fr] gap-x-3 gap-y-1 text-sm">
									<dt class="text-gray-500">Health</dt><dd>{a.health.replace(/_/g, ' ')}</dd>
									<dt class="text-gray-500">Stage</dt><dd>{a.growth_stage.replace(/_/g, ' ')}</dd>
									<dt class="text-gray-500">Problem</dt><dd>{top ? `${top.type.replace(/_/g, ' ')} (${top.severity})` : 'none seen'}</dd>
									<dt class="text-gray-500">Do</dt><dd>{recommendationText(a)}</dd>
								</dl>
								<p class="text-xs text-gray-400">Model's answer{c.draft.confidence != null ? ` · ${Math.round(c.draft.confidence * 100)}% sure` : ' · sureness unknown'}</p>
							{:else}
								<p class="rounded-lg bg-amber-50 p-2 text-sm text-amber-800">The model's answer for this photo didn't come through. Use Fix to label it.</p>
							{/if}

							{#if a && needsPicks(c).length}
								<div class="grid grid-cols-2 gap-2">
									<label class="text-xs text-gray-600">Your stage
										<select class={sel} value={picks[c.sha]?.growth_stage ?? ''} onchange={(e) => (picks[c.sha] = { ...picks[c.sha], growth_stage: e.currentTarget.value as FormState['growth_stage'] })}>
											<option value="" disabled>Pick…</option>
											{#each GROWTH_STAGES as s (s)}<option value={s}>{s.replace(/_/g, ' ')}</option>{/each}
										</select>
									</label>
									{#if needsPicks(c).includes('health')}
										<label class="text-xs text-gray-600">Your health
											<select class={sel} value={picks[c.sha]?.health ?? ''} onchange={(e) => (picks[c.sha] = { ...picks[c.sha], health: e.currentTarget.value as FormState['health'] })}>
												<option value="" disabled>Pick…</option>
												{#each HEALTH as h (h)}<option value={h}>{h.replace(/_/g, ' ')}</option>{/each}
											</select>
										</label>
									{/if}
								</div>
							{/if}

							{#each errors[c.sha] ?? [] as m (m)}<p class="text-sm text-red-600">{m}</p>{/each}

							<div class="grid grid-cols-3 gap-2">
								<button class="rounded-xl bg-green-700 py-4 text-base font-semibold text-white disabled:opacity-40" disabled={!a || busy === c.sha} onclick={() => agree(c)}>Agree</button>
								<button class="rounded-xl bg-red-100 py-4 text-base font-semibold text-red-900 disabled:opacity-40" disabled={!a} onclick={() => openForm(c, 'wrong')}>Wrong</button>
								<button class="rounded-xl border border-gray-300 bg-white py-4 text-base font-semibold text-gray-800" onclick={() => openForm(c, 'today')}>Fix</button>
							</div>
						{/if}
					</div>
				</article>
			{/each}
		</div>
	{/if}
</div>
