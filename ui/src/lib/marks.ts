// The marks of a branch or change set context against main: added, moved,
// changed, removed, conflict. The views show each mark with its token icon
// and text, so colour is never the only sign. See `design/screens#view-types`.

import type { DiffItem, RecordDiff } from './api/ops';
import type { Token } from './tokens';

export type Mark = 'added' | 'moved' | 'changed' | 'removed' | 'conflict';

/** The marks of the records, by thing id. */
export type Marks = { [thing: string]: Mark };

/** The theme token of each mark. */
export const MARK_TOKEN: { [m in Mark]: Token } = {
  added: 'added',
  moved: 'changed',
  changed: 'changed',
  removed: 'removed',
  conflict: 'conflict',
};

/** The text of each mark, for labels and the legend. */
export const MARK_TEXT: { [m in Mark]: string } = {
  added: 'Added',
  moved: 'Moved',
  changed: 'Changed',
  removed: 'Removed',
  conflict: 'Conflict',
};

/** The fields whose change moves a device in a rack. */
export const RACK_PLACE_FIELDS = [
  'physical/device.rack',
  'physical/device.position',
  'physical/device.face',
  'physical/device.mount',
  'physical/device.side',
];

type Values = { [path: string]: unknown } | null | undefined;

function same(a: unknown, b: unknown): boolean {
  return JSON.stringify(a ?? null) === JSON.stringify(b ?? null);
}

function changedPaths(a: Values, b: Values): string[] {
  const keys = new Set([...Object.keys(a ?? {}), ...Object.keys(b ?? {})]);
  return [...keys].filter((k) => !same(a?.[k], b?.[k]));
}

export function isRecordDiff(item: DiffItem): item is RecordDiff {
  return 'thing' in item;
}

/**
 * The mark of one changed record. A field that both the branch and main
 * changed to different values is a conflict. A change of a field in
 * `moveFields` is a move.
 */
export function markOf(diff: RecordDiff, moveFields: string[] = []): Mark | null {
  if (!diff.ours) return 'removed';
  if (!diff.base) return 'added';
  if (!diff.theirs) return 'conflict';
  const ours = changedPaths(diff.base, diff.ours);
  const theirs = new Set(changedPaths(diff.base, diff.theirs));
  if (ours.some((p) => theirs.has(p) && !same(diff.ours?.[p], diff.theirs?.[p]))) return 'conflict';
  if (ours.some((p) => moveFields.includes(p))) return 'moved';
  return ours.length ? 'changed' : null;
}

/** The marks of a diff, and the values of each record on main before the change. */
export function marksOf(
  diff: DiffItem[],
  moveFields: string[] = [],
): { marks: Marks; base: { [thing: string]: Values } } {
  const marks: Marks = {};
  const base: { [thing: string]: Values } = {};
  for (const item of diff) {
    if (!isRecordDiff(item)) continue;
    const mark = markOf(item, moveFields);
    if (!mark) continue;
    marks[item.thing] = mark;
    base[item.thing] = item.theirs ?? item.base;
  }
  return { marks, base };
}

/** The ids of the removed records of a kind. */
export function removedOf(diff: DiffItem[], kind: string): string[] {
  return diff.filter(isRecordDiff).filter((d) => !d.ours && d.kind === kind).map((d) => d.thing);
}
