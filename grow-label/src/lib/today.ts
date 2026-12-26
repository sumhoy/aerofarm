// /today helpers shared by the page and tests.
import type { Answer, Issue } from './schema.ts';

const SEV = { mild: 1, moderate: 2, severe: 3 } as const;

export function topIssue(a: Answer | null): Issue | null {
	if (!a || a.issues.length === 0) return null;
	return [...a.issues].sort((x, y) => (SEV[y.severity] ?? 0) - (SEV[x.severity] ?? 0))[0];
}

export function recommendationText(a: Answer | null): string {
	if (!a) return '—';
	const r = a.recommendation;
	if (r.action_type === 'no_change') return 'No change';
	const params = Object.entries(r.params ?? {}).map(([k, v]) => `${k} ${v}`).join(', ');
	const when = r.urgency === 'none' ? '' : ` · ${r.urgency.replace(/_/g, ' ')}`;
	return `${r.action_type.replace(/_/g, ' ')}${params ? ` (${params})` : ''}${when}`;
}

export type TodayMark = 'agreed' | 'fixed';
export const todayStoreKey = (day: string) => `gl.today.${day}`;

export function readMarks(day: string): Record<string, TodayMark> {
	try {
		return JSON.parse(localStorage.getItem(todayStoreKey(day)) ?? '{}');
	} catch {
		return {};
	}
}

export function writeMark(day: string, sha: string, mark: TodayMark) {
	const m = readMarks(day);
	m[sha] = mark;
	localStorage.setItem(todayStoreKey(day), JSON.stringify(m));
}
