import { describe, expect, it } from 'vitest';
import { checkPanel, checkStyle, NAMED_PARTS, VIEW_TYPES } from './viewtypes';

describe('view types', () => {
  it('has the six view types of the first release', () => {
    expect([...VIEW_TYPES]).toEqual(['table', 'form', 'card', 'tree', 'rack', 'graph']);
    for (const view of VIEW_TYPES) expect(NAMED_PARTS[view].every((p) => p.startsWith(`${view}.`))).toBe(true);
  });

  it('accepts the settings of a view type', () => {
    expect(checkPanel({ id: 'a', view: 'table', of: 'phy:physical/device@1', columns: ['device.name'], sort: ['device.name'] })).toEqual([]);
    expect(checkPanel({ id: 'r', view: 'rack', of: 'phy:physical/rack@1', faces: 'front', hide: ['rack.zero-u'] })).toEqual([]);
  });

  it('refuses settings of another view type, later settings and unknown parts', () => {
    const errors = checkPanel({ id: 'a', view: 'card', of: 'x', columns: [], group: 'y', hide: ['card.body'] }, 2);
    expect(errors).toEqual([
      { pointer: '/panels/2/columns', message: 'The view type card does not take columns.' },
      { pointer: '/panels/2/group', message: 'The setting group comes in a later release.' },
      { pointer: '/panels/2/hide', message: 'The view type card does not take hide.' },
    ]);
    expect(checkPanel({ id: 't', view: 'tree', of: 'x', hide: ['tree.leaf'] })).toEqual([
      { pointer: '/panels/0/hide', message: 'No named part tree.leaf.' },
    ]);
    expect(checkPanel({ id: 'a', view: 'map', of: 'x' })).toEqual([{ pointer: '/panels/0/view', message: 'Unknown view type map.' }]);
  });

  it('keeps a style inside the allow list', () => {
    const { parts, errors } = checkStyle('rack', {
      'rack.device-face': { colour: 'accent', 'font-weight': 'bold', 'font-size': '1.25rem' },
      'rack.free': { 'font-size': '12px', background: 'red' },
      'rack.hold': { colour: 'pink', gap: 'url(x)' },
      'rack.conflict': { colour: 'ok' },
      'table.row': { colour: 'ok' },
    });
    expect(parts['rack.device-face']).toEqual({
      token: 'accent',
      hidden: false,
      props: [
        ['font-weight', 'bold'],
        ['font-size', '1.25rem'],
      ],
    });
    expect(errors.map((e) => e.pointer)).toEqual([
      '/rack.free/font-size',
      '/rack.free/background',
      '/rack.hold/colour',
      '/rack.hold/gap',
      '/rack.conflict',
      '/table.row',
    ]);
  });

  it('reports style errors with the panel pointer', () => {
    expect(checkPanel({ id: 't', view: 'tree', of: 'x', style: { 'tree.node': { colour: 'blue' } } })).toEqual([
      { pointer: '/panels/0/style/tree.node/colour', message: 'blue is not a theme token.' },
    ]);
  });
});
