// Where /today gets its photos. Today: the drafts file (+ setups). Later: Rusty's frames API, behind the same interface.
import { parseCameraName, type Draft } from '../schema.ts';
import { loadDrafts, loadSetups, type Setup } from './store.ts';

export interface TodayFrame {
	sha: string;
	/** Camera setup today; later a plant or strip id. */
	group_id: string;
	group_label: string;
	capture_utc: string | null;
	draft: Draft;
}

export interface FrameSource {
	newestPerGroup(): Promise<TodayFrame[]>;
}

/** Newest camera frame per setup. iPhone photos and frames without a setup are left out. Sorted by setup id. */
export function newestPerSetup(drafts: Draft[], setups: Map<string, Setup>): TodayFrame[] {
	const best = new Map<string, TodayFrame>();
	for (const d of drafts) {
		if (d.device === 'iphone') continue;
		const s = setups.get(d.image_sha256);
		const cap = parseCameraName(d.image_path).capture_utc;
		if (!s || !cap) continue;
		const cur = best.get(s.setup_id);
		if (!cur || cap > (cur.capture_utc ?? '')) best.set(s.setup_id, { sha: d.image_sha256, group_id: s.setup_id, group_label: s.description, capture_utc: cap, draft: d });
	}
	return [...best.values()].sort((a, b) => a.group_id.localeCompare(b.group_id));
}

export function draftsFrameSource(draftsPath: string, setupsPath: string): FrameSource {
	return {
		async newestPerGroup() {
			const [{ drafts }, setups] = await Promise.all([loadDrafts(draftsPath), loadSetups(setupsPath)]);
			return newestPerSetup(drafts, setups);
		}
	};
}
