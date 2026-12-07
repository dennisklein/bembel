// DOM helpers. The UI sets dynamic styles through the CSSOM only: the
// policy `style-src 'self'` refuses style attributes.

import type { PartStyle } from './viewtypes';

type Props = Record<string, string | number | null | undefined>;

function apply(node: HTMLElement, props: Props, previous: Props = {}): void {
  for (const key of Object.keys(previous)) {
    if (!(key in props)) node.style.removeProperty(key);
  }
  for (const [key, value] of Object.entries(props)) {
    if (value === null || value === undefined) node.style.removeProperty(key);
    else node.style.setProperty(key, String(value));
  }
}

/** Sets CSS properties, for example `use:css={{ '--units': 4 }}`. */
export function css(node: HTMLElement, props: Props) {
  let current = props;
  apply(node, current);
  return {
    update(next: Props) {
      apply(node, next, current);
      current = next;
    },
  };
}

/** Applies a checked part style. */
export function partStyle(node: HTMLElement, style: PartStyle | undefined) {
  let current: Props = {};
  // Only the token class of the style; a `colour` class of the row stays.
  let added: string | null = null;
  const set = (s: PartStyle | undefined) => {
    const props: Props = Object.fromEntries(s?.props ?? []);
    apply(node, props, current);
    current = props;
    const next = s?.token ? `tok-${s.token}` : null;
    if (added && added !== next) node.classList.remove(added);
    if (next && !node.classList.contains(next)) {
      node.classList.add(next);
      added = next;
    } else if (!next) added = null;
  };
  set(style);
  return { update: set };
}

/** Moves the focus to the node when it mounts. */
export function autofocus(node: HTMLElement) {
  queueMicrotask(() => node.focus());
}
