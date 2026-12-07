import { describe, expect, it } from 'vitest';
import { match, screenParams } from './router.svelte';

describe('routes', () => {
  it('matches each built-in page', () => {
    expect(match('/')).toEqual({ name: 'desk', params: {} });
    expect(match('/spaces/phy')).toEqual({ name: 'space', params: { space: 'phy' } });
    expect(match('/spaces/phy/kinds/physical/rack')).toEqual({
      name: 'kind',
      params: { space: 'phy', team: 'physical', name: 'rack' },
    });
    expect(match('/spaces/phy/branches/br_1').name).toBe('branch');
    expect(match('/things/01JF3Y00000000000000000003')).toEqual({
      name: 'thing',
      params: { ulid: '01JF3Y00000000000000000003' },
    });
    expect(match('/screens/racks').name).toBe('screen');
    expect(match('/admin/grants').name).toBe('admin-grants');
    expect(match('/nothing/here').name).toBe('not-found');
  });

  it('decodes path parts and refuses bad encoding', () => {
    expect(match('/screens/a%20b').params.name).toBe('a b');
    expect(match('/screens/%E0%A4%A').name).toBe('not-found');
  });

  it('reads screen parameters from p. keys', () => {
    expect(screenParams(new URLSearchParams('p.rack=r1&context=main&p.=x'))).toEqual({ rack: 'r1' });
  });
});
