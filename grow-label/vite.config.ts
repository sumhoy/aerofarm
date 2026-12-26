/// <reference types="vitest/config" />
import adapter from '@sveltejs/adapter-node';
import { sveltekit } from '@sveltejs/kit/vite';
import tailwindcss from '@tailwindcss/vite';
import { defineConfig } from 'vite';

// Basil labeling page. 5175 = Sampai web, 8788 = Sampai API, so this one is 5176.
const HOST = '127.0.0.1';
const PORT = 5176;

export default defineConfig({
	plugins: [
		tailwindcss(),
		sveltekit({
			compilerOptions: {
				runes: ({ filename }) => (filename.split(/[/\\]/).includes('node_modules') ? undefined : true)
			},
			adapter: adapter()
		})
	],
	server: { host: HOST, port: PORT, strictPort: true, watch: { ignored: ['**/data/**'] } },
	preview: { host: HOST, port: PORT, strictPort: true },
	test: {
		environment: 'node',
		include: ['src/**/*.test.ts']
	}
});
