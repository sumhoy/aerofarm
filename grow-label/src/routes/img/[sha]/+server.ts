import { error } from '@sveltejs/kit';
import { CACHE_DIR, DRAFTS_PATH } from '$lib/server/config';
import { readImage } from '$lib/server/images';
import { loadDrafts } from '$lib/server/store';

// Only images listed in the drafts file can be fetched, by sha256. Never a path from the client.
export async function GET({ params }) {
	if (!/^[0-9a-f]{64}$/.test(params.sha)) error(400, 'bad sha');
	const { drafts } = await loadDrafts(DRAFTS_PATH);
	const draft = drafts.find((d) => d.image_sha256 === params.sha);
	if (!draft) error(404, 'unknown image');
	try {
		const { body, type } = await readImage(draft, CACHE_DIR);
		return new Response(new Uint8Array(body), { headers: { 'content-type': type, 'cache-control': 'private, max-age=86400, immutable' } });
	} catch (e) {
		console.error('image failed', draft.image_path, e);
		error(500, 'could not read or convert the image');
	}
}
