// View types, their settings, named parts and the style allow list.
// See `design/screens#view-types` and `design/screens#settings`.

import { isToken, type Token } from './tokens';

export const VIEW_TYPES = ['table', 'form', 'card', 'tree', 'rack', 'graph'] as const;
export type ViewType = (typeof VIEW_TYPES)[number];

/** The named parts of each view type. A style or a setting addresses them. */
export const NAMED_PARTS: Record<ViewType, string[]> = {
  table: ['table.header', 'table.row', 'table.cell'],
  form: ['form.section', 'form.field'],
  card: ['card.title', 'card.body'],
  tree: ['tree.node', 'tree.count'],
  rack: ['rack.frame', 'rack.unit-scale', 'rack.device-face', 'rack.sketch', 'rack.hold', 'rack.free', 'rack.zero-u'],
  graph: ['graph.node', 'graph.edge', 'graph.edge-table'],
};

/**
 * The `fields` of a device query for the rack view: the values that a
 * device takes from its type when it does not set them.
 */
export const RACK_DEVICE_FIELDS = ['physical/device.height', 'physical/device.full-depth'];

/** Parts that a style can never change. */
export const LOCKED_PARTS = ['conflict', 'finding', 'compare', 'change', 'focus-ring', 'context-bar'];

const ALL = VIEW_TYPES;
/** The settings of the first release and the view types that take them. */
export const SETTINGS: Record<string, readonly ViewType[]> = {
  id: ALL,
  title: ALL,
  view: ALL,
  of: ALL,
  where: ALL,
  params: ALL,
  uses: ALL,
  colour: ALL,
  print: ALL,
  style: ALL,
  columns: ['table'],
  sort: ['table', 'rack'],
  hide: ['rack', 'graph', 'tree'],
  label: ['rack', 'graph', 'tree'],
  fields: ['form'],
  sections: ['form'],
  fold: ['form'],
  faces: ['rack'],
};

/** Settings of a later release. */
export const LATER_SETTINGS = ['group', 'pivot', 'tiles', 'slot'];

export interface SettingError {
  pointer: string;
  message: string;
}

/** Checks the settings of one panel. */
export function checkPanel(panel: Record<string, unknown>, index = 0): SettingError[] {
  const errors: SettingError[] = [];
  const at = (key: string) => `/panels/${index}/${key}`;
  const view = panel.view as ViewType;
  if (!VIEW_TYPES.includes(view)) {
    return [{ pointer: at('view'), message: `Unknown view type ${String(panel.view)}.` }];
  }
  if (typeof panel.of !== 'string' || !panel.of) errors.push({ pointer: at('of'), message: 'Name a kind or selection(panel).' });
  for (const key of Object.keys(panel)) {
    if (LATER_SETTINGS.includes(key)) {
      errors.push({ pointer: at(key), message: `The setting ${key} comes in a later release.` });
    } else if (!SETTINGS[key]) {
      errors.push({ pointer: at(key), message: `Unknown setting ${key}.` });
    } else if (!SETTINGS[key].includes(view)) {
      errors.push({ pointer: at(key), message: `The view type ${view} does not take ${key}.` });
    }
  }
  for (const part of (panel.hide as string[] | undefined) ?? []) {
    if (!NAMED_PARTS[view].includes(part)) errors.push({ pointer: at('hide'), message: `No named part ${part}.` });
  }
  if (panel.style) errors.push(...checkStyle(view, panel.style as StyleDecl).errors.map((e) => ({ ...e, pointer: at(`style${e.pointer}`) })));
  return errors;
}

/** A style declaration: properties per named part. */
export type StyleDecl = Record<string, Record<string, unknown>>;

/** The checked style of one part. */
export interface PartStyle {
  token: Token | null;
  hidden: boolean;
  /** CSS properties; the UI sets them through the CSSOM. */
  props: [string, string][];
}

const REFUSED = /url\s*\(|@import|@font-face|expression\s*\(|javascript:|[;{}<>\\]/i;
const LENGTH = /^\d+(\.\d+)?(px|rem|em)$|^0$/;

/** Font sizes below the base size are refused. */
function fontSizeOk(value: string): boolean {
  const m = /^(\d+(?:\.\d+)?)(px|rem|em|%)$/.exec(value);
  if (!m) return false;
  const n = Number(m[1]);
  return m[2] === 'px' ? n >= 16 : m[2] === '%' ? n >= 100 : n >= 1;
}

/**
 * Checks a style against the allow list: a token pair, font size at least
 * the base size, font weight, gap, order, flex direction and `hide`.
 */
export function checkStyle(view: ViewType, style: StyleDecl): { parts: Record<string, PartStyle>; errors: SettingError[] } {
  const parts: Record<string, PartStyle> = {};
  const errors: SettingError[] = [];
  for (const [part, decl] of Object.entries(style ?? {})) {
    const fail = (message: string, prop?: string) =>
      errors.push({ pointer: `/${part}${prop ? `/${prop}` : ''}`, message });
    if (LOCKED_PARTS.some((locked) => part === locked || part.endsWith(`.${locked}`))) {
      fail(`The part ${part} is locked.`);
      continue;
    }
    if (!NAMED_PARTS[view].includes(part)) {
      fail(`Only named parts of ${view} take a style; ${part} is not one.`);
      continue;
    }
    const out: PartStyle = { token: null, hidden: false, props: [] };
    for (const [prop, raw] of Object.entries(decl ?? {})) {
      const value = String(raw).trim();
      if (REFUSED.test(value) || REFUSED.test(prop)) {
        fail(`The value of ${prop} is refused.`, prop);
        continue;
      }
      switch (prop) {
        case 'colour':
          if (isToken(value)) out.token = value;
          else fail(`${value} is not a theme token.`, prop);
          break;
        case 'font-size':
          if (fontSizeOk(value)) out.props.push([prop, value]);
          else fail('The font size must be at least the base size.', prop);
          break;
        case 'font-weight':
          if (/^(normal|bold|[1-9]00)$/.test(value)) out.props.push([prop, value]);
          else fail('Use normal, bold or 100 to 900.', prop);
          break;
        case 'gap':
          if (LENGTH.test(value)) out.props.push([prop, value]);
          else fail('Use a length in px, rem or em.', prop);
          break;
        case 'order':
          if (/^-?\d+$/.test(value)) out.props.push([prop, value]);
          else fail('Use a whole number.', prop);
          break;
        case 'flex-direction':
          if (/^(row|row-reverse|column|column-reverse)$/.test(value)) out.props.push([prop, value]);
          else fail('Use row, row-reverse, column or column-reverse.', prop);
          break;
        case 'hide':
          out.hidden = raw === true || value === 'true';
          break;
        default:
          fail(`The property ${prop} is not in the allow list.`, prop);
      }
    }
    parts[part] = out;
  }
  return { parts, errors };
}
