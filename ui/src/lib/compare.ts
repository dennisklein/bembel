// The compare of a view in a branch or change set context: the marks of
// the changed records and the records that the context removed.
// See `design/screens#view-types`.

import { api, type DiffItem, type Record, type RecordQuery } from './api/ops';
import type { ReadAt } from './context';
import { contextDiff } from './current.svelte';
import { marksOf, removedOf, type Marks } from './marks';
import { wordOf } from './words';

export interface Compare {
  diff: DiffItem[];
  marks: Marks;
  /** The values on main of each marked record. */
  was: { [thing: string]: { [path: string]: unknown } | null | undefined };
}

export const NO_COMPARE: Compare = { diff: [], marks: {}, was: {} };

/** The marks of the context in a space. A change of a field in `moveFields` is a move. */
export async function compareIn(readAt: ReadAt, space: string, moveFields: string[] = []): Promise<Compare> {
  const diff = await contextDiff(readAt, space);
  const { marks, base } = marksOf(diff, moveFields);
  return { diff, marks, was: base };
}

/**
 * The records of a query on main that the context removed. A view shows
 * them with the mark `removed`, because the context does not hold them.
 */
export async function removedRecords(space: string, query: RecordQuery, diff: DiffItem[]): Promise<Record[]> {
  const removed = new Set(removedOf(diff, wordOf(query.of)));
  if (!removed.size) return [];
  const onMain: RecordQuery = { ...query, context: undefined, as_of: undefined, page_token: undefined };
  const main = await api.queryAll(space, onMain).catch(() => [] as Record[]);
  return main.filter((r) => removed.has(r.id));
}
