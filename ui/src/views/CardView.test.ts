import { render, screen, within } from '@testing-library/svelte';
import { describe, expect, it } from 'vitest';
import { decls, findings, ids, records } from '../../tests/fixtures';
import CardView from './CardView.svelte';

const device = decls.phy.find((d) => d.name === 'physical/device')!;
const srv2 = records().find((r) => r.id === ids.srv2)!;

describe('CardView', () => {
  it('is an article named by its title heading', () => {
    render(CardView, { record: srv2, kind: device, href: '/things/x', level: 3 });
    const card = screen.getByRole('article', { name: 'srv-02' });
    expect(within(card).getByRole('heading', { level: 3, name: 'srv-02' })).toBeInTheDocument();
    expect(within(card).getByRole('link', { name: 'srv-02' })).toHaveAttribute('href', '/things/x');
  });

  it('lists kind, state, sketch, home space and findings with text', () => {
    render(CardView, {
      record: srv2,
      kind: device,
      thing: { id: ids.srv2, home_space: 'phy', kind: 'physical/device', keys: { serial: 'SN9' }, state: 'proposed', spaces: [] },
      findings: [...findings, { ...findings[0], level: 'stop', rule: 'x/y' }],
      lastChange: { seq: 12, type: 'record.updated', time: '2026-03-02T10:00:00Z' },
    });
    const card = screen.getByRole('article');
    expect(card).toHaveTextContent('physical/device sketch');
    expect(card).toHaveTextContent('planned');
    expect(card).toHaveTextContent('serial:SN9');
    expect(card).toHaveTextContent('Stop: 1');
    expect(card).toHaveTextContent('Warning: 1');
    expect(card).toHaveTextContent('seq 12, record.updated');
  });

  it('falls back to the id without a kind', () => {
    render(CardView, { record: srv2 });
    expect(screen.getByRole('heading', { level: 2, name: ids.srv2 })).toBeInTheDocument();
  });
});
