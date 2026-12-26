// Temperature readings for the Compare heat rule — the ONE place that knows where they come from.
// Today: only the single air reading in camera file names (t34p0, trusted per row's temp_trusted).
// Later: Rusty's per-frame sensor summaries for the hour before the frame, frozen with the test set:
//   sensors: { water_temp_c: {min, max, mean, trusted}, air_temp_c: {...} }
// Flat optional fields (air_temp_max_c, water_temp_max_c, air_temp_c, water_temp_c) are read too.
// The hour's max is preferred. Sources are tried in order (model run row first, then the gold label).

export interface SensorSummary {
	min: number | null;
	max: number | null;
	mean: number | null;
	trusted: boolean;
}

export interface Reading {
	value: number | null;
	trusted: boolean;
	/** Where it came from, shown on the page: e.g. 'sensors.water_temp_c.max', 'air_temp_max_c', 'file name'. */
	source: string | null;
}

export interface FrameReadings {
	air: Reading;
	water: Reading;
}

const num = (v: unknown): number | null => (typeof v === 'number' && Number.isFinite(v) ? v : null);
const NONE: Reading = { value: null, trusted: false, source: null };

function fromSource(src: unknown, sensor: 'air_temp_c' | 'water_temp_c'): Reading | null {
	if (!src || typeof src !== 'object') return null;
	const o = src as Record<string, unknown>;
	const s = o.sensors && typeof o.sensors === 'object' ? (o.sensors as Record<string, unknown>)[sensor] : undefined;
	if (s && typeof s === 'object') {
		const v = s as Record<string, unknown>;
		const max = num(v.max);
		const mean = num(v.mean);
		// max for the hour; mean only if max is missing
		if (max !== null) return { value: max, trusted: v.trusted === true, source: `sensors.${sensor}.max` };
		if (mean !== null) return { value: mean, trusted: v.trusted === true, source: `sensors.${sensor}.mean` };
	}
	const base = sensor.replace(/_c$/, ''); // air_temp / water_temp
	for (const key of [`${base}_max_c`, sensor]) {
		const v = num(o[key]);
		if (v !== null) return { value: v, trusted: o[`${key}_trusted`] !== false && o[`${base}_trusted`] !== false, source: key };
	}
	return null;
}

/** Air and water readings for one frame. `fileAir` is the camera file-name reading (one value, not an hourly max). */
export function frameReadings(sources: unknown[], fileAir: { value: number | null; trusted: boolean } = { value: null, trusted: false }): FrameReadings {
	const all = (sensor: 'air_temp_c' | 'water_temp_c') => sources.map((s) => fromSource(s, sensor)).filter((r): r is Reading => !!r);
	// A trusted reading wins (a trusted real sensor beats the file-name value); otherwise the first one found.
	const pick = (list: Reading[]) => list.find((r) => r.trusted) ?? list[0] ?? NONE;
	const file = fileAir.value !== null ? [{ value: fileAir.value, trusted: fileAir.trusted, source: 'file name' }] : [];
	return { air: pick([...all('air_temp_c'), ...file]), water: pick(all('water_temp_c')) };
}

/** The optional reading fields a run row or label may carry (passed through untouched by the run adapter). */
export function pickReadingFields(o: Record<string, unknown>): Record<string, unknown> | null {
	const out: Record<string, unknown> = {};
	for (const k of ['sensors', 'air_temp_c', 'air_temp_max_c', 'water_temp_c', 'water_temp_max_c', 'air_temp_trusted', 'water_temp_trusted', 'air_temp_c_trusted', 'water_temp_c_trusted', 'air_temp_max_c_trusted', 'water_temp_max_c_trusted'])
		if (k in o) out[k] = o[k];
	return Object.keys(out).length ? out : null;
}
