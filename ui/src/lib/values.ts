// Display and input forms of field values. See `design/words#field-types`.

import type { FieldDef } from './api/ops';

type Value = unknown;

const isObject = (v: Value): v is Record<string, unknown> => typeof v === 'object' && v !== null && !Array.isArray(v);

/** True for an object with these keys and only the optional others. */
function hasKeys(v: Value, keys: string[], optional: string[] = []): boolean {
  if (!isObject(v)) return false;
  const own = Object.keys(v);
  return keys.every((k) => own.includes(k)) && own.every((k) => keys.includes(k) || optional.includes(k));
}

/** A thing id: `instance/space:kind/ULID`. */
export const THING_ID = /^[a-z][a-z0-9-]{0,15}\/[a-z][a-z0-9-]{0,15}:[a-z][a-z0-9-]{0,47}\/[0-9A-HJKMNP-TV-Z]{26}$/;

/** The short label of a thing id: kind and the last 6 characters. */
export function shortId(id: string): string {
  const m = /:([a-z][a-z0-9-]*)\/([0-9A-Z]{26})$/.exec(id);
  return m ? `${m[1]} …${m[2].slice(-6)}` : id;
}

/** The text of a `units` value: `U12–U15 front`. */
export function formatUnits(v: Value): string {
  if (!isObject(v)) return String(v);
  const range = v.from === v.to ? `U${v.from}` : `U${v.from}–U${v.to}`;
  return v.face ? `${range} ${v.face}` : range;
}

/** The text of a value for a table cell or a form. */
export function formatValue(value: Value, def?: FieldDef, names?: (id: string) => string | undefined): string {
  if (value === undefined || value === null) return '';
  const type = def?.type;
  if (type === 'boolean' || typeof value === 'boolean') return value ? 'Yes' : 'No';
  if ((type === 'quantity' || (!type && hasKeys(value, ['value', 'unit']))) && isObject(value)) {
    return `${value.value} ${value.unit}`;
  }
  if ((type === 'units' || (!type && hasKeys(value, ['from', 'to'], ['face']))) && isObject(value)) return formatUnits(value);
  if (type === 'window' && isObject(value)) {
    return `${value.rrule} at ${value.start} for ${value.duration} (${value.tz})`;
  }
  if (type === 'ref' && typeof value === 'string') return names?.(value) ?? shortId(value);
  if (type === 'secret-ref' && typeof value === 'string') return value;
  if (Array.isArray(value)) return value.map((v) => formatValue(v, undefined, names)).join(', ');
  if (isObject(value)) return JSON.stringify(value);
  return String(value);
}

/** The text of a value in an edit input. */
export function inputText(value: Value, def: FieldDef): string {
  if (value === undefined || value === null) return '';
  if (def.type === 'quantity' && isObject(value)) return `${value.value} ${value.unit}`;
  if (def.type === 'units' && isObject(value)) return `${value.from}-${value.to}${value.face ? ` ${value.face}` : ''}`;
  if (def.type === 'set' && Array.isArray(value)) return value.join(', ');
  if (def.type === 'json' || def.type === 'window') return JSON.stringify(value);
  if (def.type === 'timestamp' && typeof value === 'string') return value.replace(/:\d{2}(\.\d+)?Z$/, '').replace('Z', '');
  return String(value);
}

export type Parsed = { ok: true; value: Value } | { ok: false; message: string };

/** Reads the text of an edit input. An empty text gives `undefined` (unset). */
export function parseInput(text: string, def: FieldDef): Parsed {
  const t = text.trim();
  if (t === '') return { ok: true, value: undefined };
  switch (def.type) {
    case 'integer': {
      if (!/^-?\d+$/.test(t)) return { ok: false, message: 'Enter a whole number.' };
      const n = Number(t);
      if (typeof def.min === 'number' && n < def.min) return { ok: false, message: `Enter ${def.min} or more.` };
      if (typeof def.max === 'number' && n > def.max) return { ok: false, message: `Enter ${def.max} or less.` };
      return { ok: true, value: n };
    }
    case 'decimal':
      return /^-?\d+(\.\d+)?$/.test(t) ? { ok: true, value: t } : { ok: false, message: 'Enter a decimal number.' };
    case 'boolean':
      if (/^(true|yes)$/i.test(t)) return { ok: true, value: true };
      if (/^(false|no)$/i.test(t)) return { ok: true, value: false };
      return { ok: false, message: 'Enter yes or no.' };
    case 'quantity': {
      const m = /^(-?\d+(?:\.\d+)?)\s*([A-Za-z°%/]+)?$/.exec(t);
      if (!m) return { ok: false, message: 'Enter a number and a unit, for example 2.4 kW.' };
      const unit = m[2] ?? def.unit;
      if (!unit) return { ok: false, message: 'Enter a unit.' };
      return { ok: true, value: { value: m[1], unit } };
    }
    case 'units': {
      const m = /^(\d+)(?:\s*[-–]\s*(\d+))?(?:\s+(front|rear))?$/.exec(t);
      if (!m) return { ok: false, message: 'Enter units, for example 12-15 front.' };
      const from = Number(m[1]);
      const to = Number(m[2] ?? m[1]);
      if (to < from) return { ok: false, message: 'The last unit is below the first unit.' };
      return { ok: true, value: m[3] ? { from, to, face: m[3] } : { from, to } };
    }
    case 'set':
      return { ok: true, value: [...new Set(t.split(',').map((s) => s.trim()).filter(Boolean))] };
    case 'json':
    case 'window':
      try {
        return { ok: true, value: JSON.parse(t) };
      } catch {
        return { ok: false, message: 'Enter valid JSON.' };
      }
    case 'timestamp': {
      const withZone = /Z|[+-]\d{2}:\d{2}$/.test(t) ? t : `${t.length === 16 ? `${t}:00` : t}Z`;
      return isNaN(Date.parse(withZone))
        ? { ok: false, message: 'Enter a date and a time.' }
        : { ok: true, value: withZone };
    }
    case 'date':
      return /^\d{4}-\d{2}-\d{2}$/.test(t) ? { ok: true, value: t } : { ok: false, message: 'Enter a date.' };
    case 'url':
      return /^https?:\/\/\S+$/.test(t) ? { ok: true, value: t } : { ok: false, message: 'Enter an http or https URL.' };
    case 'ref':
      return THING_ID.test(t) ? { ok: true, value: t } : { ok: false, message: 'Choose a record from the list, or paste a thing id.' };
    case 'string':
      if (def.pattern && !new RegExp(def.pattern).test(t)) {
        return { ok: false, message: `The value does not match ${def.pattern}.` };
      }
      return { ok: true, value: t };
    default:
      return { ok: true, value: t };
  }
}

/** The HTML input type of a field type. */
export function inputType(def: FieldDef): 'text' | 'number' | 'date' | 'datetime-local' | 'url' | 'checkbox' | 'textarea' | 'select' {
  switch (def.type) {
    case 'integer':
      return 'number';
    case 'date':
      return 'date';
    case 'timestamp':
      return 'datetime-local';
    case 'url':
      return 'url';
    case 'boolean':
      return 'checkbox';
    case 'text':
    case 'json':
      return 'textarea';
    case 'enum':
      return 'select';
    default:
      return 'text';
  }
}

/** True when two values are equal as JSON. */
export function sameValue(a: Value, b: Value): boolean {
  return JSON.stringify(a) === JSON.stringify(b);
}
