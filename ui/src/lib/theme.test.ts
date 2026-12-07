// @vitest-environment node
// Each theme meets WCAG 2.2 AA: text 4.5:1, focus ring and borders 3:1.
import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';
import { contrast, TOKENS } from './tokens';

const css = readFileSync(new URL('../app.css', import.meta.url), 'utf8');

function theme(name: string): Record<string, string> {
  const start = css.indexOf(`/* theme: ${name} */`);
  expect(start, `theme ${name}`).toBeGreaterThan(-1);
  const block = css.slice(start, css.indexOf('}', start));
  return Object.fromEntries([...block.matchAll(/--([a-z-]+):\s*(#[0-9a-f]{6})\s*;/gi)].map((m) => [m[1], m[2]]));
}

describe.each(['light', 'dark', 'high-contrast', 'high-contrast-dark'])('theme %s', (name) => {
  const v = theme(name);
  const min = name.startsWith('high-contrast') ? 7 : 4.5;

  it('has text contrast on the page and on surfaces', () => {
    expect(contrast(v.fg, v.bg)).toBeGreaterThanOrEqual(min);
    expect(contrast(v.fg, v.surface)).toBeGreaterThanOrEqual(min);
    expect(contrast(v['fg-muted'], v.bg)).toBeGreaterThanOrEqual(4.5);
    expect(contrast(v['fg-muted'], v.surface)).toBeGreaterThanOrEqual(4.5);
    expect(contrast(v.link, v.bg)).toBeGreaterThanOrEqual(4.5);
  });

  it('has a visible focus ring and borders', () => {
    expect(contrast(v.focus, v.bg)).toBeGreaterThanOrEqual(3);
    expect(contrast(v.border, v.bg)).toBeGreaterThanOrEqual(3);
  });

  it.each([...TOKENS])('token %s has text contrast', (token) => {
    const fg = v[`tok-${token}-fg`];
    const bg = v[`tok-${token}-bg`];
    expect(fg, `--tok-${token}-fg`).toBeDefined();
    expect(bg, `--tok-${token}-bg`).toBeDefined();
    expect(contrast(fg, bg)).toBeGreaterThanOrEqual(4.5);
  });
});
