// The titles of the records that the `ref` columns of a table point to.
// A table shows them in place of short ids.

import { api, type Agent, type Backlink, type Declaration, type Me, type ReadParams, type Record } from './api/ops';
import { titleField, wordOf, type Column } from './words';

/** At most this many records are read for the names of one table. */
const NAME_LIMIT = 200;

/** The space of a thing id `instance/space:kind/ULID`. */
export function spaceOfId(id: string): string | null {
  return /^[^/]+\/([a-z][a-z0-9-]*):/.exec(id)?.[1] ?? null;
}

/** A record to name: its space, the kind to query and its thing id. */
export interface NameTarget {
  space: string;
  kind: string;
  id: string;
}

/**
 * Reads the title of each record, by thing id, with one query per space
 * and kind. A record that the person cannot read keeps no name.
 */
export async function namesOf(
  targets: NameTarget[],
  read: ReadParams,
  wordsOf: (space: string) => Promise<Declaration[]>,
): Promise<Map<string, string>> {
  // The ids of each target kind, by space.
  const wanted = new Map<string, { space: string; kind: string; ids: Set<string> }>();
  let count = 0;
  for (const { space, kind, id } of targets) {
    const key = `${space} ${kind}`;
    if (!wanted.has(key)) wanted.set(key, { space, kind, ids: new Set() });
    const ids = wanted.get(key)!.ids;
    if (ids.has(id)) continue;
    if (count >= NAME_LIMIT) break;
    ids.add(id);
    count++;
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
        // The names are an extra: the page keeps the ids.
      }
    }),
  );
  return names;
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
  const targets: NameTarget[] = [];
  for (const column of columns) {
    const target = column.field?.def.type === 'ref' ? column.field.def.target : undefined;
    if (!target) continue;
    for (const record of records) {
      const id = record.values[column.id];
      const space = typeof id === 'string' ? spaceOfId(id) : null;
      if (typeof id === 'string' && space) targets.push({ space, kind: wordOf(target), id });
    }
  }
  return namesOf(targets, read, wordsOf);
}

/** The kind segment of a thing id `instance/space:kind/ULID`: the short name of the kind. */
export function kindSegment(id: string): string | null {
  return /^[^/]+\/[a-z][a-z0-9-]*:([a-z][a-z0-9-]*)\//.exec(id)?.[1] ?? null;
}

/**
 * Reads the title of the record behind each backlink, by thing id. The
 * kind is the kind of the field, else the kind of the space whose short
 * name is in the thing id.
 */
export async function backlinkNames(
  backlinks: Backlink[],
  read: ReadParams,
  wordsOf: (space: string) => Promise<Declaration[]>,
): Promise<Map<string, string>> {
  const targets = await Promise.all(
    backlinks.map(async (b): Promise<NameTarget | null> => {
      const kinds = (await wordsOf(b.space).catch(() => [] as Declaration[])).filter((d) => d.word === 'kind');
      const owner = b.field.split('.')[0];
      const short = kindSegment(b.thing);
      const kind = kinds.find((d) => d.name === owner) ?? kinds.find((d) => d.name.split('/')[1] === short);
      return kind ? { space: b.space, kind: kind.name, id: b.thing } : null;
    }),
  );
  return namesOf(
    targets.filter((t): t is NameTarget => !!t),
    read,
    wordsOf,
  );
}

/**
 * The handles of the subjects that the person knows without a lookup: the
 * person, the person an agent acts for, and the agents of the person.
 */
export function subjectNames(me: Me | null, agents: Agent[]): Map<string, string> {
  const names = new Map<string, string>();
  for (const a of agents) names.set(a.id, a.handle);
  if (me?.acts_for) names.set(me.acts_for.id, me.acts_for.handle);
  if (me) names.set(me.subject.id, me.subject.handle);
  return names;
}
