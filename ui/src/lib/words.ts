// Helpers over word declarations: field lists, labels, the generated
// default table and form. See `design/screens#built-in-pages` and
// `design/words#field-definition`.

import type { Declaration, FieldDef, WordUse } from './api/ops';

export interface Field {
  /** The short name inside the word, for example `fqdn`. */
  name: string;
  /** The field path, for example `config/host.fqdn`. */
  path: string;
  /** The word that defines the field. */
  word: string;
  def: FieldDef;
}

/** A column of a table: a field, the state, or a computed column. */
export interface Column {
  id: string;
  label: string;
  /** `field`, `state`, or `computed` for a CEL expression. */
  source: 'field' | 'state' | 'computed';
  field?: Field;
  /** The space that owns the values of the column. */
  space?: string;
}

/** The short name of a word: `config/host` gives `host`. */
export function alias(word: string): string {
  const name = word.includes(':') ? word.slice(word.indexOf(':') + 1) : word;
  return name.replace(/@\d+$/, '').split('/')[1] ?? name;
}

/** The space of a pin `space:team/name@release`, else `null`. */
export function pinSpace(ref: string): string | null {
  const i = ref.indexOf(':');
  return i > 0 ? ref.slice(0, i) : null;
}

/** The word name of a reference without space and release. */
export function wordOf(ref: string): string {
  const name = ref.includes(':') ? ref.slice(ref.indexOf(':') + 1) : ref;
  return name.replace(/@\d+$/, '');
}

/** The field definitions of a declaration. Only kinds and aspects have fields. */
export function fieldDefs(decl: Declaration): { [name: string]: FieldDef } {
  return decl.word === 'kind' || decl.word === 'aspect' ? (decl.fields ?? {}) : {};
}

/** The life cycle of a kind. */
export function lifeCycleOf(decl: Declaration) {
  return decl.word === 'kind' ? (decl.life_cycle ?? undefined) : undefined;
}

/** The fields of a kind or an aspect, in the order of the declaration. */
export function fieldsOf(decl: Declaration): Field[] {
  return Object.entries(fieldDefs(decl)).map(([name, def]) => ({
    name,
    path: `${decl.name}.${name}`,
    word: decl.name,
    def,
  }));
}

/** The text of a label in the first language that it has. */
export function localText(text: FieldDef['label'], languages: string[] = ['en']): string | undefined {
  if (text === undefined || text === null) return undefined;
  if (typeof text === 'string') return text;
  for (const lang of languages) if (text[lang]) return text[lang];
  return Object.values(text)[0];
}

/** The label of a field: its label, else its name in words. */
export function fieldLabel(field: Field, languages?: string[]): string {
  const label = localText(field.def.label, languages);
  if (label) return label;
  const words = field.name.replace(/-/g, ' ');
  return words.charAt(0).toUpperCase() + words.slice(1);
}

/** True when commands can set an intended value of the field. */
export function isWritable(def: FieldDef): boolean {
  return !def.compute && def.mode !== 'observed';
}

/** The key fields of a kind: fields with a `key`. */
export function keyFields(kind: Declaration): Field[] {
  return fieldsOf(kind).filter((f) => f.def.key);
}

/** Field types that can name a record. */
const TITLE_TYPES = ['string', 'cidr', 'ip', 'mac', 'integer'];

/**
 * The field that names a record: `name`, `title` or `label`, else the first
 * required field of a plain type (for example `cidr`), else the first field
 * of a plain type that is not a key, else a key field. An import key such as
 * `dcim-ref` is often empty, so it comes last.
 */
export function titleField(kind: Declaration): Field | undefined {
  const fields = fieldsOf(kind).filter((f) => f.def.mode !== 'observed');
  const plain = (f: Field) => TITLE_TYPES.includes(f.def.type);
  return (
    fields.find((f) => f.name === 'name') ??
    fields.find((f) => f.name === 'title') ??
    fields.find((f) => f.name === 'label') ??
    fields.find((f) => f.def.required && plain(f)) ??
    fields.find((f) => plain(f) && !f.def.key) ??
    fields.find((f) => f.def.key) ??
    fields.find((f) => f.def.type === 'string')
  );
}

/** The `ref` field with `parent: true`: the parent link of a tree. */
export function parentField(kind: Declaration): Field | undefined {
  return fieldsOf(kind).find((f) => f.def.type === 'ref' && f.def.parent);
}

/** The ends of an edge kind: the `ref` fields with `end: a` and `end: b`. */
export function edgeEnds(kind: Declaration): { a?: Field; b?: Field } {
  const fields = fieldsOf(kind);
  return { a: fields.find((f) => f.def.end === 'a'), b: fields.find((f) => f.def.end === 'b') };
}

/** The fill rate of a field from use counts. Keys are names or paths. */
export function fillRate(field: Field, use: WordUse | undefined): number | undefined {
  if (!use?.fields) return undefined;
  return use.fields[field.path] ?? use.fields[field.name];
}

/** The aspects that apply to a kind. */
export function aspectsOf(kind: string, words: Declaration[]): Declaration[] {
  return words.filter((w) => w.word === 'aspect' && (w.applies_to ?? []).some((ref) => wordOf(ref) === kind));
}

/**
 * The generated default table of a kind: key fields, title field, state,
 * then the 6 fields with the highest fill rate. A key field with a fill
 * rate of 0 does not go first.
 */
export function defaultColumns(
  kind: Declaration,
  aspects: Declaration[],
  use: Record<string, WordUse | undefined>,
  languages?: string[],
): Column[] {
  const columns: Column[] = [];
  const taken = new Set<string>();
  const add = (field: Field) => {
    if (taken.has(field.path)) return;
    taken.add(field.path);
    columns.push({ id: field.path, label: fieldLabel(field, languages), source: 'field', field });
  };
  // A key field that no record fills, for example an import key, does not
  // go first; it can still be one of the most filled fields.
  keyFields(kind)
    .filter((f) => fillRate(f, use[f.word]) !== 0)
    .forEach(add);
  const title = titleField(kind);
  if (title) add(title);
  if (lifeCycleOf(kind)) columns.push({ id: 'state', label: 'State', source: 'state' });
  const rest = [kind, ...aspects]
    .flatMap((decl) => fieldsOf(decl))
    .filter((f) => !taken.has(f.path) && f.def.type !== 'secret-ref' && !f.def.sensitive)
    .map((f, index) => ({ f, index, rate: fillRate(f, use[f.word]) ?? 0 }))
    .sort((x, y) => y.rate - x.rate || x.index - y.index)
    .slice(0, 6);
  rest.forEach(({ f }) => add(f));
  return columns;
}

export interface Section {
  word: string;
  title: string;
  fields: Field[];
  /** Fields with a fill rate under 10 %. The form folds them. */
  folded: Field[];
}

/** The generated form: one section per kind and aspect. */
export function formSections(
  kind: Declaration,
  aspects: Declaration[],
  use: Record<string, WordUse | undefined>,
  languages?: string[],
): Section[] {
  return [kind, ...aspects].map((decl) => {
    const fields = fieldsOf(decl);
    const folded = fields.filter((f) => {
      const rate = fillRate(f, use[decl.name]);
      return rate !== undefined && rate < 0.1;
    });
    const title = decl === kind ? alias(decl.name) : decl.name;
    void languages;
    return {
      word: decl.name,
      title: title.charAt(0).toUpperCase() + title.slice(1),
      fields: fields.filter((f) => !folded.includes(f)),
      folded,
    };
  });
}

/**
 * Resolves a column text of a screen: an alias path such as `host.fqdn`, a
 * full field path, or a CEL expression (a computed column).
 */
export function resolveColumn(text: string, words: Declaration[], uses: Record<string, string> = {}): Column {
  const simple = /^([a-z][a-z0-9-]*)(?:\/([a-z][a-z0-9-]*))?\.([a-z][a-z0-9-]*)$/.exec(text);
  if (simple) {
    const [, first, second, fieldName] = simple;
    const wordName = second ? `${first}/${second}` : (uses[first] ? wordOf(uses[first]) : undefined);
    const decl = words.find((w) =>
      wordName ? w.name === wordName : alias(w.name) === first && (w.word === 'kind' || w.word === 'aspect'),
    );
    const def = decl ? fieldDefs(decl)[fieldName] : undefined;
    if (decl && def) {
      const field: Field = { name: fieldName, path: `${decl.name}.${fieldName}`, word: decl.name, def };
      return { id: field.path, label: fieldLabel(field), source: 'field', field };
    }
  }
  if (text === 'state' || text === 'self.state') return { id: 'state', label: 'State', source: 'state' };
  return { id: text, label: text, source: 'computed' };
}

/** The values of each list word, by name. */
export function listValues(words: Declaration[]): Record<string, string[]> {
  const out: Record<string, string[]> = {};
  for (const w of words) {
    if (w.word !== 'list' || !Array.isArray(w.values)) continue;
    out[w.name] = w.values.map((v) => (typeof v === 'string' ? v : v.value));
  }
  return out;
}
