// Theme tokens. Each token is a foreground and background pair with an
// icon and a text. Colour is never the only sign. See `design/screens#settings`.

export const TOKENS = ['ok', 'info', 'warning', 'stop', 'muted', 'accent', 'added', 'changed', 'removed', 'conflict'] as const;

export type Token = (typeof TOKENS)[number];

export const TOKEN_TEXT: Record<Token, { icon: string; text: string }> = {
  ok: { icon: '✓', text: 'OK' },
  info: { icon: 'i', text: 'Info' },
  warning: { icon: '!', text: 'Warning' },
  stop: { icon: '■', text: 'Stop' },
  muted: { icon: '·', text: 'Muted' },
  accent: { icon: '★', text: 'Accent' },
  added: { icon: '+', text: 'Added' },
  changed: { icon: '~', text: 'Changed' },
  removed: { icon: '−', text: 'Removed' },
  conflict: { icon: '×', text: 'Conflict' },
};

export function isToken(value: unknown): value is Token {
  return typeof value === 'string' && (TOKENS as readonly string[]).includes(value);
}

/** The token of a finding level. */
export function levelToken(level: string): Token {
  return level === 'stop' ? 'stop' : level === 'warning' ? 'warning' : 'info';
}

/**
 * Maps a `colour` value to a token: `{value, map}` of a panel. The key is
 * the JSON text of the value, so `true` maps the boolean true.
 */
export function colourToken(value: unknown, map: Record<string, string> | undefined): Token | null {
  if (!map || value === undefined) return null;
  const key = typeof value === 'string' ? value : JSON.stringify(value);
  const token = map[key];
  return isToken(token) ? token : null;
}

/** Relative luminance of a `#rrggbb` colour (WCAG 2.2). */
export function luminance(hex: string): number {
  const n = parseInt(hex.slice(1), 16);
  const channel = (c: number) => {
    const s = c / 255;
    return s <= 0.04045 ? s / 12.92 : ((s + 0.055) / 1.055) ** 2.4;
  };
  return 0.2126 * channel((n >> 16) & 255) + 0.7152 * channel((n >> 8) & 255) + 0.0722 * channel(n & 255);
}

/** The contrast ratio of two `#rrggbb` colours. */
export function contrast(a: string, b: string): number {
  const [x, y] = [luminance(a), luminance(b)].sort((p, q) => q - p);
  return (x + 0.05) / (y + 0.05);
}
