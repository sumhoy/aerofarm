<script lang="ts">
	import '../app.css';
	import { page } from '$app/state';
	let { children } = $props();
	const links = [
		{ href: '/', label: 'Label' },
		{ href: '/today', label: 'Today' },
		{ href: '/score', label: 'Score' },
		{ href: '/compare', label: 'Compare' }
	];
</script>

<nav class="border-b border-gray-200 bg-white">
	<div class="mx-auto flex max-w-6xl gap-1 px-3 py-1.5 text-sm">
		<span class="mr-2 self-center font-semibold text-green-800">🌿</span>
		{#each links as l (l.href)}
			<a href={l.href} class="rounded-md px-3 py-1.5 {page.url.pathname === l.href ? 'bg-green-100 font-medium text-green-900' : 'text-gray-600 hover:bg-gray-100'}">{l.label}</a>
		{/each}
	</div>
</nav>
{@render children()}
