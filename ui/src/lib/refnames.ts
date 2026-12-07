// The titles of the records that the `ref` columns of a table point to.
// A table shows them in place of short ids.

import { api, type Declaration, type ReadParams, type Record } from './api/ops';
import { titleField, wordOf, type Column } from './words';

/** At most this many records are read for the names of one table. */
const NAME_LIMIT = 200;

/** The space of a thing id `instance/space:kind/ULID`. */
export function spaceOfId(id: string): string | null {
  return /^[^/]+\/([a-z][a-z0-9-]*):/.exec(id)?.[1] ?? null;
}

/**
 * Reads the title of each referenced record, by thing id. A record that
 * the person cannot read keeps its short id.
 */
export async function refNames(
  records: Record[],
  columns: Column[],
  read: ReadParams,
  wordsOf: (space: string) => Promise<Declaration[]>,
): Promise<Map<string, string>> {
  // The ids of each target kind, by space.
  const wanted = new Map<string, { space: string; kind: string; ids: Set<string> }>();
  let count = 0;
  for (const column of columns) {
    const target = column.field?.def.type === 'ref' ? column.field.def.target : undefined;
    if (!target) continue;
    for (const record of records) {
      const id = record.values[column.id];
      const space = typeof id === 'string' ? spaceOfId(id) : null;
      if (typeof id !== 'string' || !space || count >= NAME_LIMIT) continue;
      const key = `${space} ${wordOf(target)}`;
      if (!wanted.has(key)) wanted.set(key, { space, kind: wordOf(target), ids: new Set() });
      const ids = wanted.get(key)!.ids;
      if (!ids.has(id)) count++;
      ids.add(id);
    }
  }
  const names = new Map<string, string>();
  await Promise.all(
    [...wanted.values()].map(async ({ space, kind, ids }) => {
      try {
        const decl = (await wordsOf(space)).find((d) => d.name === kind && d.word === 'kind');
        const title = decl ? titleField(decl) : undefined;
        if (!title) return;
        const found = await api.queryAll(space, { of: kind, where: 'self.id in params.ids', params: { ids: [...ids] }, ...read });
        for (const r of found) {
          const value = r.values[title.path];
          if (value !== undefined && value !== null && value !== '') names.set(r.id, String(value));
        }
      } catch {
        // The names are an extra: the table keeps the short ids.
      }
    }),
  );
  return names;
}
