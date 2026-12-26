<script lang="ts">
	import { onMount } from 'svelte';
	import {
		ACTION_TYPES, BAD_DAY_CATEGORIES, GROWTH_STAGES, HEALTH, ISSUE_TYPES, MIST_SETTINGS, PARAM_KEYS, SEVERITIES, SUMMARY_MAX, URGENCIES,
		emptyForm, formFromAnswer, oldMistGuess, formatSgt, initialFormFromDraft, isNaturallyPurple, isTulasi, missingPicks, restMatchesDraft, validateForm, weakFields,
		type FormState, type Issue
	} from '$lib/schema';
	import { goto } from '$app/navigation';
	import { defaultOrder, hasConfidence, inBadDayWindow, isQueueOrder, matchesFilter, nextUnlabeled, orderItems, setupCounts, sgtDate, shortSetup, testRemaining, varietyCounts, type QueueOrder } from '$lib/queue';
	import { writeMark } from '$lib/today';
	import { VERDICT_TEXT, applySuggestions, suggestionRows } from '$lib/checks';
	import type { ItemResponse, QueueResponse } from '$lib/types';

	const STAGE_HINT: Record<string, string> = {
		seedling: 'cotyledons, up to 2–3 true leaf pairs',
		veg: 'many leaf pairs, side shoots, no spikes',
		flower: 'flower spikes forming at tips',
		late_flower_flush: 'spent flowers / seed set'
	};

	let queue = $state<QueueResponse | null>(null);
	let variety = $state('');
	let setup = $state('');
	let order = $state<QueueOrder>('file');
	// What the person chose; `order` may be the 'test_first' default instead (it is never saved over their choice).
	let savedOrder = $state<QueueOrder>('file');
	// '' = normal queue; 'fix' = work through test photos whose label Botanist marked 'fix'.
	let review = $state<'' | 'fix'>('');
	let skipped = $state<string[]>([]);
	let history = $state<string[]>([]);
	let histIdx = $state(-1);
	let item = $state<ItemResponse | null>(null);
	let form = $state<FormState>(emptyForm());
	let draftForm = $state<FormState | null>(null);
	let busy = $state(false);
	let flash = $state<{ kind: 'ok' | 'err'; text: string } | null>(null);
	let serverErrors = $state<string[]>([]);
	let imgLoaded = $state(false);
	let loading = $state(true);
	// Opened from /today: 'wrong' = the person said the model was wrong (a saved fix becomes a training pick), 'today' = Fix/Change.
	let from = $state<'' | 'wrong' | 'today'>('');
	let fromSha = $state<string | null>(null);
	const confidenceReady = $derived(!!queue && hasConfidence(queue.items));
	$effect(() => {
		if (queue && order === 'least_sure_first' && !confidenceReady) order = 'file';
	});
	const testLeft = $derived(queue ? testRemaining(queue.items) : 0);

	const skippedSet = $derived(new Set(skipped));
	const v = $derived(item ? validateForm(form, { variety: item.draft.variety, temp_trusted: item.draft.temp_trusted === true }) : { errors: [], warnings: [] });
	const device = $derived(item?.draft.device ?? '');
	const weak = $derived(weakFields(device));
	// "Edited" ignores the weak fields: a person always picks those.
	const edited = $derived(!!draftForm && !restMatchesDraft(form, draftForm, device));
	const picksMissing = $derived(item ? missingPicks(form, device) : []);
	// Accept = keep the rest of the draft as is, with the stage (and camera health) a person just picked.
	const canAccept = $derived(!!item?.draft.valid && !!draftForm && !edited && picksMissing.length === 0 && v.errors.length === 0 && !busy);
	const ordered = $derived(queue ? orderItems(queue.items, order) : []);
	const setups = $derived(queue ? setupCounts(queue.items) : []);
	const canSave = $derived(!!item && v.errors.length === 0 && !busy);
	const varieties = $derived(queue ? varietyCounts(queue.items) : []);
	const remaining = $derived(queue ? queue.items.filter((i) => !i.labeled && !i.twin_of && matchesFilter(i, { variety, setup })).length : 0);
	const errFor = (field: string) => v.errors.filter((e) => e.field === field || e.field.startsWith(field + '.')).map((e) => e.message);
	const purple = $derived(item ? isNaturallyPurple(item.draft.variety) : false);

	function persist() {
		localStorage.setItem('gl.variety', variety);
		localStorage.setItem('gl.setup', setup);
		localStorage.setItem('gl.order', savedOrder);
		localStorage.setItem('gl.review', review);
		localStorage.setItem('gl.skipped', JSON.stringify(skipped));
	}

	async function refreshQueue() {
		const r = await fetch('/api/queue');
		if (r.ok) queue = await r.json();
	}

	async function open(sha: string, push = true) {
		loading = true;
		serverErrors = [];
		imgLoaded = false;
		const r = await fetch(`/api/item/${sha}`);
		if (!r.ok) {
			flash = { kind: 'err', text: `Could not load photo (${r.status}).` };
			loading = false;
			return;
		}
		const it: ItemResponse = await r.json();
		item = it;
		draftForm = it.draft.valid && it.draft.answer ? formFromAnswer(it.draft.answer) : null;
		form = it.label
			? formFromAnswer(it.label.answer, { usable: it.label.usable, example_set: it.label.example_set, bad_day_category: it.label.bad_day_category ?? '' })
			: it.draft.valid && it.draft.answer
				? initialFormFromDraft(it.draft.answer, it.draft.device)
				: emptyForm();
		if (push) {
			history = [...history.slice(0, histIdx + 1), sha];
			histIdx = history.length - 1;
		}
		loading = false;
	}

	async function goNext(markSkipped: boolean) {
		const cur = item?.draft.image_sha256 ?? null;
		if (markSkipped && cur && !skippedSet.has(cur)) {
			skipped = [...skipped, cur];
			persist();
		}
		if (!markSkipped && histIdx < history.length - 1) return open(history[++histIdx], false);
		await refreshQueue();
		const next = queue ? nextUnlabeled(orderItems(queue.items, order), { variety, setup, review, skipped: skippedSet, after: cur }) : null;
		if (next && next !== cur) await open(next);
		else if (!next) {
			item = null;
			loading = false;
		}
	}

	async function goBack() {
		if (histIdx > 0) await open(history[--histIdx], false);
	}

	async function save(acceptAsIs: boolean) {
		if (!item || busy) return;
		if (acceptAsIs ? !canAccept : !canSave) return;
		busy = true;
		serverErrors = [];
		const body = {
			image_sha256: item.draft.image_sha256,
			form: $state.snapshot(form),
			accepted_as_is: acceptAsIs, // the server sets draft_ref.accepted_as_is only if the form equals the draft exactly
			expected_parent: item.label?.label_id ?? null,
			// Only a "Wrong" tap that ends in a saved fix asks for a pick; the server decides if one is written.
			pick: from === 'wrong' && item.draft.image_sha256 === fromSha
		};
		try {
			const r = await fetch('/api/labels', { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify(body) });
			const res = await r.json();
			if (!res.ok) {
				serverErrors = res.validation ? res.validation.errors.map((e: { message: string }) => e.message) : [res.error];
				flash = { kind: 'err', text: 'Not saved.' };
				return;
			}
			flash = { kind: 'ok', text: (acceptAsIs ? 'Saved (rest of draft kept).' : 'Saved.') + (res.needs_botanist_check ? ' Test photo: flagged for a Botanist check.' : '') + (res.review_error ? ` (${res.review_error})` : '') };
			if (queue && order === 'test_first' && testRemaining(queue.items) <= 1 && res.needs_botanist_check) {
				await refreshQueue();
				if (queue && testRemaining(queue.items) === 0) order = savedOrder; // all test photos labeled: back to the person's choice
			}
			if (from && item.draft.image_sha256 === fromSha) {
				writeMark(sgtDate(new Date().toISOString()), fromSha, 'fixed');
				const note = res.pick ? 'Saved, and kept as a training pick.' : res.pick_note ? `Saved. ${res.pick_note}` : 'Saved.';
				sessionStorage.setItem('gl.today.flash', note);
				await goto('/today');
				return;
			}
			skipped = skipped.filter((s) => s !== item!.draft.image_sha256);
			persist();
			histIdx = history.length - 1; // after saving, continue with the queue
			await goNext(false);
		} catch {
			flash = { kind: 'err', text: 'Network error, not saved.' };
		} finally {
			busy = false;
		}
	}

	function onKey(e: KeyboardEvent) {
		const t = e.target as HTMLElement;
		const tag = t?.tagName;
		const typing = tag === 'TEXTAREA' || tag === 'INPUT' || tag === 'SELECT';
		if (e.key === 'Enter') {
			if (tag === 'TEXTAREA' && !(e.ctrlKey || e.metaKey)) return;
			if (tag === 'BUTTON') return;
			e.preventDefault();
			save(false);
			return;
		}
		if (typing || e.ctrlKey || e.metaKey || e.altKey) return;
		if (e.key === 's' || e.key === 'S') { e.preventDefault(); goNext(true); }
		else if (e.key === 'a' || e.key === 'A') { e.preventDefault(); save(true); }
		else if (e.key === 'ArrowLeft') { e.preventDefault(); goBack(); }
		else if (e.key === 'ArrowRight') { e.preventDefault(); goNext(false); }
	}

	function addIssue() {
		form.issues = [...form.issues, { type: '' as Issue['type'], severity: 'mild', evidence: '' }];
	}
	function removeIssue(n: number) {
		form.issues = form.issues.filter((_, i) => i !== n);
	}
	function onActionChange() {
		const keys = PARAM_KEYS[form.action_type];
		form.params = Object.fromEntries(Object.entries(form.params).filter(([k]) => k in keys));
		if (form.action_type === 'no_change') form.urgency = 'none';
	}
	const mistKey = $derived(form.action_type === 'misting_change' ? (Object.keys(form.params).find((k) => k in MIST_SETTINGS) ?? '') : '');
	const oldMist = $derived(item?.draft.valid ? oldMistGuess(item.draft.answer) : null);
	function pickMist(k: string) {
		form.params = k ? { [k]: '' } : {};
	}

	const suggestions = $derived(item?.label && item.check?.verdict === 'fix' ? suggestionRows(item.label, item.check.fields) : []);
	/** Pre-fills the form with Botanist's suggestions. Never saves: aHoy reviews and presses Save (a new revision). */
	function applyBotanist() {
		if (!item?.check?.fields) return;
		const r = applySuggestions($state.snapshot(form), item.check.fields);
		form = r.form;
		flash = { kind: 'ok', text: `Filled in ${r.applied.length} suggestion${r.applied.length === 1 ? '' : 's'}${r.skipped.length ? ` (couldn't use: ${r.skipped.join(', ')})` : ''}. Check and press Save; nothing is saved yet.` };
	}

	function resetToDraft() {
		if (!draftForm) return;
		const f = structuredClone($state.snapshot(draftForm));
		for (const w of weak) (f[w] as string) = form[w]; // keep the person's picks
		form = f;
	}
	async function changeFilter() {
		persist();
		histIdx = history.length - 1;
		await refreshQueue();
		const next = queue ? nextUnlabeled(orderItems(queue.items, order), { variety, setup, review, skipped: skippedSet }) : null;
		if (next) await open(next);
		else item = null;
	}
	function clearSkipped() {
		skipped = [];
		persist();
		goNext(false);
	}

	const fmtParams = (p: Record<string, string>) => Object.entries(p).filter(([, x]) => x !== '').map(([k, x]) => `${k}=${x}`).join(', ') || '—';
	const fmtIssues = (is: Issue[]) => is.map((i) => `${i.type} (${i.severity})`).join(', ') || 'none';

	onMount(() => {
		variety = localStorage.getItem('gl.variety') ?? '';
		setup = localStorage.getItem('gl.setup') ?? '';
		const o = localStorage.getItem('gl.order');
		savedOrder = isQueueOrder(o) ? o : 'file'; // least_sure_first falls back to file until drafts have confidence
		order = savedOrder;
		review = localStorage.getItem('gl.review') === 'fix' ? 'fix' : '';
		try { skipped = JSON.parse(localStorage.getItem('gl.skipped') ?? '[]'); } catch { skipped = []; }
		const q = new URLSearchParams(location.search);
		const sha = q.get('sha');
		refreshQueue().then(() => {
			if (queue) order = defaultOrder(savedOrder, testRemaining(queue.items));
			if (sha && /^[0-9a-f]{64}$/.test(sha)) {
				from = q.get('from') === 'wrong' ? 'wrong' : q.get('from') === 'today' ? 'today' : '';
				fromSha = sha;
				open(sha);
			} else goNext(false);
		});
		const t = setInterval(refreshQueue, 30_000);
		return () => clearInterval(t);
	});

	const sel = 'block w-full rounded-lg border border-gray-300 bg-gray-50 p-2 text-sm text-gray-900 focus:border-green-600 focus:ring-green-600';
	const lbl = 'mb-1 block text-sm font-medium text-gray-900';
</script>

<svelte:window onkeydown={onKey} />

<div class="mx-auto max-w-6xl p-3 pb-28 lg:pb-6">
	<header class="mb-3 flex flex-wrap items-center gap-2">
		<h1 class="mr-auto text-lg font-semibold">Basil labels <span class="text-sm font-normal text-gray-500">v1</span></h1>
		{#if queue}
			<span class="rounded bg-green-100 px-2 py-0.5 text-xs font-medium text-green-800" title="photos with a saved label">{queue.counts.labeled} labeled</span>
			<span class="rounded bg-gray-100 px-2 py-0.5 text-xs font-medium text-gray-800" title="draft lines loaded so far">{queue.counts.total} drafts</span>
			<span class="rounded bg-amber-100 px-2 py-0.5 text-xs font-medium text-amber-800" title="drafts whose model reply didn't parse">{queue.counts.invalid} invalid</span>
			{#if queue.counts.test_total > 0}
				<span class="rounded bg-purple-100 px-2 py-0.5 text-xs font-medium text-purple-800" title="photos in the frozen test split (labels on these need a Botanist check)">test {queue.counts.test_labeled}/{queue.counts.test_total}</span>
			{/if}
			{#if queue.counts.twins > 0}
				<span class="rounded bg-gray-100 px-2 py-0.5 text-xs font-medium text-gray-500" title=".jpg copies of a .HEIC photo in the same folder; hidden so each photo is labeled once">{queue.counts.twins} jpg twins hidden</span>
			{/if}
			{#if skipped.length}
				<button class="rounded bg-blue-100 px-2 py-0.5 text-xs font-medium text-blue-800" onclick={clearSkipped} title="clear the skipped list">{skipped.length} skipped ×</button>
			{/if}
		{/if}
		<div class="flex w-full flex-wrap gap-2 sm:w-auto">
			<select class="{sel} w-auto! py-1 pr-8" bind:value={variety} onchange={changeFilter} aria-label="Filter by variety">
				<option value="">All varieties ({remaining} to do)</option>
				{#each varieties as vc (vc.variety)}
					<option value={vc.variety}>{vc.variety} ({vc.labeled}/{vc.total})</option>
				{/each}
			</select>
			<select class="{sel} w-auto! py-1 pr-8" bind:value={setup} onchange={changeFilter} aria-label="Filter by camera setup">
				<option value="">All setups</option>
				{#each setups as sc (sc.setup_id)}
					<option value={sc.setup_id}>{shortSetup(sc.setup_id)} ({sc.labeled}/{sc.total})</option>
				{/each}
			</select>
			{#if queue && queue.counts.test_total > 0}
				<select class="{sel} w-auto! py-1 pr-8" bind:value={review} onchange={changeFilter} aria-label="Test photo filter">
					<option value="">Test photos: all</option>
					<option value="fix">Botanist fix ({queue.counts.test_fix})</option>
				</select>
			{/if}
			<select class="{sel} w-auto! py-1 pr-8" bind:value={order} onchange={() => { savedOrder = order; changeFilter(); }} aria-label="Queue order">
				<option value="test_first">Test photos first{testLeft > 0 ? ` (${testLeft} left)` : ''}</option>
				<option value="file">Order: file</option>
				<option value="bad_days_first">Bad days first</option>
				<option value="least_sure_first" disabled={!confidenceReady}>Least sure first{confidenceReady ? '' : ' (available after first training)'}</option>
			</select>
		</div>
	</header>

	{#if from && item && item.draft.image_sha256 === fromSha}
		<div class="mb-2 flex items-center justify-between gap-2 rounded-lg bg-indigo-50 p-2 text-sm text-indigo-900">
			<span>{from === 'wrong' ? (item.test_split ? 'You said the model got this wrong. Fix the label and save. This photo is in the test set, so it is not kept as a training pick.' : 'You said the model got this wrong. Fix the label and save; the fix is kept as a training pick.') : 'Fixing a photo from the daily check.'}</span>
			<a href="/today" class="shrink-0 underline">Back</a>
		</div>
	{/if}
	{#if flash}
		<div class="mb-2 rounded-lg p-2 text-sm {flash.kind === 'ok' ? 'bg-green-50 text-green-800' : 'bg-red-50 text-red-800'}" role="status">{flash.text}</div>
	{/if}

	{#if !item && !loading}
		<div class="rounded-lg border border-gray-200 bg-white p-6 text-center">
			{#if review === 'fix'}
				<p class="font-medium">No Botanist fixes waiting.</p>
				<p class="mt-1 text-sm text-gray-500">Photos show up here when Botanist marks a test label 'fix'. <button class="underline" onclick={() => { review = ''; changeFilter(); }}>Back to the normal queue</button></p>
			{:else}
			<p class="font-medium">Nothing left to label{variety ? ` for ${variety}` : ''}{setup ? ` in ${shortSetup(setup)}` : ''}.</p>
			<p class="mt-1 text-sm text-gray-500">The drafts file is still growing; new photos show up here as they arrive.</p>
			{/if}
			<div class="mt-3 flex justify-center gap-2">
				<button class="rounded-lg bg-gray-800 px-3 py-2 text-sm text-white" onclick={() => goNext(false)}>Check again</button>
				{#if skipped.length}<button class="rounded-lg border px-3 py-2 text-sm" onclick={clearSkipped}>Show skipped ({skipped.length})</button>{/if}
			</div>
		</div>
	{:else if item}
		{@const d = item.draft}
		<div class="grid gap-4 lg:grid-cols-2">
			<!-- photo -->
			<section class="min-w-0 lg:sticky lg:top-3 lg:self-start">
				<div class="relative overflow-hidden rounded-lg bg-gray-200">
					{#key d.image_sha256}
						<img src="/img/{d.image_sha256}" alt="{d.variety} photo" class="max-h-[70vh] w-full object-contain transition-opacity {imgLoaded ? 'opacity-100' : 'opacity-0'}" onload={() => (imgLoaded = true)} />
					{/key}
					{#if !imgLoaded}<div class="absolute inset-0 grid place-items-center text-sm text-gray-500">Loading photo…</div>{/if}
				</div>
				<div class="mt-2 space-y-1 text-sm">
					<div class="flex flex-wrap gap-x-3 gap-y-1">
						<span><b>{d.variety}</b></span>
						<span class="text-gray-600">{d.device}</span>
						{#if item.setup}<span class="rounded bg-indigo-100 px-1.5 text-xs text-indigo-800" title={item.setup.setup_id}>Setup {shortSetup(item.setup.setup_id)}: {item.setup.description}</span>{/if}
						{#if item.split === 'test'}<span class="rounded bg-purple-100 px-1.5 text-xs font-medium text-purple-800" title="frozen test split: label it directly; it needs a Botanist check and never becomes a training pick">Test set</span>{/if}
						{#if item.split === 'val'}<span class="rounded bg-sky-100 px-1.5 text-xs font-medium text-sky-800" title="validation split">Val</span>{/if}
						{#if item.review}
							{@const vc = { ok: 'bg-green-100 text-green-800', fix: 'bg-amber-100 text-amber-800', unsure: 'bg-gray-200 text-gray-700', waiting: 'bg-white text-amber-800 ring-1 ring-amber-300' }[item.review]}
							<span class="rounded px-1.5 text-xs font-medium {vc}" title={item.check ? `checked ${formatSgt(item.check.checked_at)}` : 'no Botanist check for this revision yet'}>{VERDICT_TEXT[item.review]}</span>
						{/if}
						{#if inBadDayWindow({ device: d.device, capture_utc: item.capture.capture_utc })}<span class="rounded bg-red-100 px-1.5 text-xs text-red-800">bad-day window</span>{/if}
						<span class="text-gray-600">{formatSgt(item.capture.capture_utc)}{item.capture.capture_source === 'file_time' ? ' (file time)' : ''}</span>
						{#if item.label}<span class="rounded bg-green-100 px-1.5 text-xs text-green-800">labeled {formatSgt(item.label.created_at)}</span>{/if}
						{#if d.valid}<span class="text-gray-500" title="how sure the model was about its answer">model sure: {d.confidence != null ? `${Math.round(d.confidence * 100)}%` : 'unknown'}</span>{/if}
					</div>
					{#if item.capture.temp_c !== null || item.capture.rh_pct !== null}
						<div class="text-gray-700">At capture (from file name, one reading): {item.capture.temp_c ?? '–'} °C, {item.capture.rh_pct ?? '–'} % RH</div>
					{:else}
						<div class="text-gray-500">No sensor reading for this photo.</div>
					{/if}
					{#if !d.temp_trusted}
						<div class="rounded-lg bg-amber-50 p-2 text-amber-800">Temperature untrusted — label from photo.</div>
					{/if}
					<div class="truncate text-xs text-gray-400" title={d.image_path}>{d.image_path.split('/').slice(-2).join('/')}</div>
				</div>
			</section>

			<!-- form -->
			<section class="min-w-0 space-y-4 rounded-lg border border-gray-200 bg-white p-3">
				{#if item.check && item.check.verdict === 'fix'}
					<div class="rounded-lg border border-amber-200 bg-amber-50 p-2 text-sm text-amber-900">
						<p class="font-medium">Botanist suggests a fix ({formatSgt(item.check.checked_at)})</p>
						{#if item.check.note}<p class="mt-1">“{item.check.note}”</p>{/if}
						{#if suggestions.length}
							<table class="mt-2 w-full text-xs">
								<thead><tr class="text-left text-amber-700"><th class="font-normal">Field</th><th class="font-normal">Now</th><th class="font-normal">Suggested</th></tr></thead>
								<tbody>
									{#each suggestions as s (s.field)}
										<tr class="border-t border-amber-200 align-top">
											<td class="py-1 pr-2 font-mono">{s.field}</td>
											<td class="py-1 pr-2 break-words">{s.current}</td>
											<td class="py-1 break-words font-medium">{s.suggested}{s.applicable ? '' : ' (can’t apply)'}</td>
										</tr>
									{/each}
								</tbody>
							</table>
							<button class="mt-2 rounded-lg bg-amber-600 px-3 py-1.5 text-sm font-medium text-white disabled:opacity-40" onclick={applyBotanist} disabled={!suggestions.some((s) => s.applicable)}>Apply suggestions</button>
							<span class="ml-2 text-xs text-amber-700">Fills the form only. Press Save to keep it.</span>
						{/if}
					</div>
				{:else if item.check?.note}
					<div class="rounded-lg bg-gray-50 p-2 text-sm text-gray-700">Botanist ({item.check.verdict}): “{item.check.note}”</div>
				{/if}
				{#if !d.valid}
					<div class="rounded-lg bg-amber-50 p-2 text-sm text-amber-800">
						The model's reply didn't parse, so there's no draft. Fill the form in yourself.
						{#if d.raw_output}<details class="mt-1"><summary class="cursor-pointer">Model output</summary><pre class="mt-1 whitespace-pre-wrap text-xs">{d.raw_output}</pre></details>{/if}
					</div>
				{:else if edited}
					<div class="flex items-center justify-between rounded-lg bg-blue-50 p-2 text-sm text-blue-800">
						<span>Edited — draft values shown in amber.</span>
						<button class="underline" onclick={resetToDraft}>Reset to draft</button>
					</div>
				{/if}

				{#if picksMissing.length}
					<p class="rounded-lg bg-gray-100 p-2 text-sm text-gray-700">Pick {picksMissing.map((p) => (p === 'growth_stage' ? 'the growth stage' : 'health')).join(' and ')} yourself; the model's guess is often wrong here.</p>
				{/if}
				<div class="grid grid-cols-2 gap-3">
					<div>
						<label class={lbl} for="health">Health</label>
						<select id="health" class={sel} bind:value={form.health}>
							<option value="" disabled>Pick…</option>
							{#each HEALTH as h (h)}<option value={h}>{h}</option>{/each}
						</select>
						{#if draftForm && weak.includes('health')}<p class="mt-0.5 text-xs text-gray-500">model guessed: {draftForm.health || '—'}</p>
						{:else if draftForm && form.health !== draftForm.health}<p class="mt-0.5 text-xs text-amber-700">draft: {draftForm.health || '—'}</p>{/if}
						{#each errFor('health') as m (m)}<p class="mt-0.5 text-xs text-red-600">{m}</p>{/each}
					</div>
					<div>
						<label class={lbl} for="stage">Growth stage</label>
						<select id="stage" class={sel} bind:value={form.growth_stage}>
							<option value="" disabled>Pick…</option>
							{#each GROWTH_STAGES as s (s)}<option value={s}>{s}</option>{/each}
						</select>
						{#if form.growth_stage}<p class="mt-0.5 text-xs text-gray-500">{STAGE_HINT[form.growth_stage]}{(form.growth_stage === 'flower' || form.growth_stage === 'late_flower_flush') && !isTulasi(d.variety) ? ' · stress for leaf basil' : ''}</p>{/if}
						{#if draftForm}<p class="mt-0.5 text-xs text-gray-500">model guessed: {draftForm.growth_stage || '—'}</p>{/if}
						{#each errFor('growth_stage') as m (m)}<p class="mt-0.5 text-xs text-red-600">{m}</p>{/each}
					</div>
				</div>

				<div>
					<div class="mb-1 flex items-center justify-between">
						<span class={lbl}>Issues</span>
						<button class="text-sm text-green-700 underline" onclick={addIssue}>+ Add issue</button>
					</div>
					{#if purple}<p class="mb-1 text-xs text-purple-800">Purple stems and leaves are natural for {d.variety}. Don't label that colour as deficiency or stress.</p>{/if}
					{#if form.issues.length === 0}<p class="text-sm text-gray-500">None visible.</p>{/if}
					{#each form.issues as issue, n (n)}
						<div class="mb-2 rounded-lg border border-gray-200 p-2">
							<div class="grid grid-cols-[1fr_auto_auto] gap-2">
								<select class={sel} bind:value={issue.type} aria-label="Issue type">
									<option value="" disabled>Type…</option>
									{#each ISSUE_TYPES as t (t)}<option value={t}>{t}</option>{/each}
								</select>
								<select class={sel} bind:value={issue.severity} aria-label="Severity">
									{#each SEVERITIES as s (s)}<option value={s}>{s}</option>{/each}
								</select>
								<button class="px-2 text-gray-500 hover:text-red-600" onclick={() => removeIssue(n)} aria-label="Remove issue">✕</button>
							</div>
							<input class="{sel} mt-2" placeholder="Evidence (what you see)" bind:value={issue.evidence} />
							{#each errFor(`issues.${n}`) as m (m)}<p class="mt-0.5 text-xs text-red-600">{m}</p>{/each}
						</div>
					{/each}
					{#if draftForm && JSON.stringify(form.issues) !== JSON.stringify(draftForm.issues)}<p class="text-xs text-amber-700">draft: {fmtIssues(draftForm.issues)}</p>{/if}
				</div>

				<div>
					<span class={lbl}>Recommended adjustment</span>
					<div class="grid grid-cols-2 gap-3">
						<select class={sel} bind:value={form.action_type} onchange={onActionChange} aria-label="Action">
							{#each ACTION_TYPES as a (a)}<option value={a}>{a === 'no_change' ? 'no change' : a}</option>{/each}
						</select>
						<select class={sel} bind:value={form.urgency} aria-label="Urgency">
							{#each URGENCIES as u (u)}<option value={u}>urgency: {u}</option>{/each}
						</select>
					</div>
					{#each errFor('action_type') as m (m)}<p class="mt-0.5 text-xs text-red-600">{m}</p>{/each}
					{#if form.action_type === 'misting_change'}
						<div class="mt-2 grid grid-cols-2 gap-2">
							<select class={sel} value={mistKey} onchange={(e) => pickMist(e.currentTarget.value)} aria-label="Mist setting">
								<option value="">Mist setting…</option>
								{#each Object.entries(MIST_SETTINGS) as [k, r] (k)}<option value={k}>{k} ({r.min}–{r.max} s)</option>{/each}
							</select>
							{#if mistKey}
								{@const r = MIST_SETTINGS[mistKey as keyof typeof MIST_SETTINGS]}
								<input class={sel} type="number" inputmode="decimal" min={r.min} max={r.max} step={r.step} placeholder="{r.min}–{r.max}" aria-label="{mistKey} seconds" value={form.params[mistKey] ?? ''} oninput={(e) => (form.params[mistKey] = e.currentTarget.value)} />
							{/if}
						</div>
						{#if mistKey}<p class="mt-0.5 text-xs text-gray-500">{MIST_SETTINGS[mistKey as keyof typeof MIST_SETTINGS].label}, steps of {MIST_SETTINGS[mistKey as keyof typeof MIST_SETTINGS].step} s</p>{/if}
						{#if oldMist}<p class="mt-0.5 text-xs text-gray-500">model guessed (old format, not used): {Object.entries(oldMist).map(([k, x]) => `${k}=${x}`).join(', ')}</p>{/if}
					{:else if Object.keys(PARAM_KEYS[form.action_type]).length}
						<div class="mt-2 grid grid-cols-2 gap-2 sm:grid-cols-3">
							{#each Object.entries(PARAM_KEYS[form.action_type]) as [k, kind] (k)}
								<label class="text-xs text-gray-600">{k}
									<input class={sel} inputmode={kind === 'number' ? 'decimal' : 'text'} value={form.params[k] ?? ''} oninput={(e) => (form.params[k] = e.currentTarget.value)} />
								</label>
							{/each}
						</div>
					{/if}
					{#each errFor('params') as m (m)}<p class="mt-0.5 text-xs text-red-600">{m}</p>{/each}
					<textarea class="{sel} mt-2" rows="2" placeholder="Rationale" bind:value={form.rationale}></textarea>
					{#if draftForm && (form.action_type !== draftForm.action_type || form.urgency !== draftForm.urgency || fmtParams(form.params) !== fmtParams(draftForm.params))}
						<p class="text-xs text-amber-700">draft: {draftForm.action_type}, {draftForm.urgency}, {fmtParams(draftForm.params)}</p>
					{/if}
					{#if draftForm && form.rationale.trim() !== draftForm.rationale.trim()}<p class="text-xs text-amber-700">draft rationale: {draftForm.rationale || '—'}</p>{/if}
				</div>

				<div>
					<label class={lbl} for="summary">Summary <span class="font-normal text-gray-500">({form.summary.length}/{SUMMARY_MAX})</span></label>
					<textarea id="summary" class={sel} rows="2" bind:value={form.summary}></textarea>
					{#if draftForm && form.summary.trim() !== draftForm.summary.trim()}<p class="text-xs text-amber-700">draft: {draftForm.summary || '—'}</p>{/if}
					{#each errFor('summary') as m (m)}<p class="mt-0.5 text-xs text-red-600">{m}</p>{/each}
				</div>

				<div class="grid grid-cols-2 gap-3 border-t pt-3">
					<label class="flex items-center gap-2 text-sm"><input type="checkbox" class="rounded" bind:checked={form.usable} /> Usable photo</label>
					<div>
						<select class={sel} bind:value={form.example_set} aria-label="Example set" onchange={() => { if (form.example_set === 'routine') form.bad_day_category = ''; }}>
							{#each ['routine', 'bad_day'] as s (s)}<option value={s}>{s}</option>{/each}
						</select>
						{#if form.example_set === 'bad_day'}
							<select class="{sel} mt-2" bind:value={form.bad_day_category} aria-label="Bad-day category">
								<option value="" disabled>Category…</option>
								{#each BAD_DAY_CATEGORIES as c (c)}<option value={c}>{c}</option>{/each}
							</select>
						{/if}
						{#each errFor('bad_day_category') as m (m)}<p class="mt-0.5 text-xs text-red-600">{m}</p>{/each}
					</div>
				</div>

				{#if d.valid && d.answer?.problem_within_48h}
					{@const p = d.answer.problem_within_48h}
					<p class="text-xs text-gray-500">48 h problem: filled in later on the follow-up screen. Model guessed {p.likely ? `likely (${p.type ?? 'unspecified'})` : 'unlikely'}, {p.confidence}.</p>
				{/if}

				{#if v.warnings.length}
					<ul class="space-y-0.5 rounded-lg bg-amber-50 p-2 text-xs text-amber-800">{#each v.warnings as w (w.message)}<li>⚠ {w.message}</li>{/each}</ul>
				{/if}
				{#if serverErrors.length}
					<ul class="rounded-lg bg-red-50 p-2 text-xs text-red-700">{#each serverErrors as m (m)}<li>{m}</li>{/each}</ul>
				{/if}
			</section>
		</div>

		<!-- actions: fixed bar on phone, inline on laptop -->
		<div class="fixed inset-x-0 bottom-0 z-10 border-t border-gray-200 bg-white/95 p-2 backdrop-blur lg:static lg:mt-4 lg:border-0 lg:bg-transparent lg:p-0">
			<div class="mx-auto flex max-w-6xl items-center gap-2">
				<button class="rounded-lg border border-gray-300 bg-white px-3 py-2.5 text-sm disabled:opacity-40" onclick={goBack} disabled={histIdx <= 0} title="Previous (←)">←</button>
				<button class="rounded-lg border border-gray-300 bg-white px-3 py-2.5 text-sm" onclick={() => goNext(true)} title="Skip (S)">Skip</button>
				<span class="ml-auto"></span>
				<button class="rounded-lg bg-green-100 px-3 py-2.5 text-sm font-medium text-green-900 disabled:opacity-40" onclick={() => save(true)} disabled={!canAccept} title={picksMissing.length ? `Pick ${picksMissing.map((p) => p.replace('growth_stage', 'stage')).join(' and ')} first` : 'Keep the rest of the draft as is (A)'}>Accept rest</button>
				<button class="rounded-lg bg-green-700 px-4 py-2.5 text-sm font-medium text-white disabled:opacity-40" onclick={() => save(false)} disabled={!canSave} title="Save (Enter)">{edited || !draftForm ? 'Save with edits' : 'Save'}</button>
			</div>
			<p class="mx-auto mt-1 hidden max-w-6xl text-xs text-gray-400 lg:block">Pick stage{weak.includes('health') ? ' and health' : ''} yourself · Enter save · A accept rest of draft · S skip · ← back · → next · Ctrl+Enter saves from a text box</p>
		</div>
	{/if}
</div>
