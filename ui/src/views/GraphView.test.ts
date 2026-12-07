import { render, screen, within } from '@testing-library/svelte';
import userEvent from '@testing-library/user-event';
import { describe, expect, it, vi } from 'vitest';
import { decls, ids, records } from '../../tests/fixtures';
import { fakeEditor } from '../../tests/fake-editor';
import { live } from '../lib/live.svelte';
import type { Record as Rec } from '../lib/api/ops';
import GraphView from './GraphView.svelte';

const cable = decls.phy.find((d) => d.name === 'physical/cable')!;
const all = records();
const ports = all.filter((r) => r.kind === 'physical/port');
const edges = all.filter((r) => r.kind === 'physical/cable');
const nodeLabel = (r: Rec) => String(r.values['physical/port.name']);

function setup(editor = fakeEditor(), extra: Record<string, unknown> = {}) {
  const user = userEvent.setup();
  const view = render(GraphView, { nodes: ports, edges, edgeKind: cable, label: 'Cables', space: 'phy', editor, nodeLabel, ...extra });
  return { user, editor, ...view };
}

describe('GraphView', () => {
  it('shows the edges as a table with both ends', () => {
    setup();
    const table = screen.getByRole('table', { name: 'Cables: edges' });
    expect(within(table).getAllByRole('columnheader').map((h) => h.textContent?.trim())).toEqual([
      'Label',
      'A (end a)',
      'B (end b)',
      'State',
      'Actions',
    ]);
    const row = within(table).getAllByRole('row')[1];
    expect(within(row).getByRole('rowheader')).toHaveTextContent('C-001');
    expect(row).toHaveTextContent('eth0');
    expect(row).toHaveTextContent('ge-0/0/1');
    expect(screen.getByText('1 edges, 3 free ends')).toBeInTheDocument();
  });

  it('hides the drawing from assistive technology', () => {
    const { container } = setup();
    expect(container.querySelector('svg')).toHaveAttribute('aria-hidden', 'true');
  });

  it('connects two free ends with edge.connect', async () => {
    const { user, editor } = setup();
    await user.click(screen.getByRole('button', { name: 'Connect…' }));
    const dialog = screen.getByRole('dialog', { name: 'Connect two ends' });
    const a = within(dialog).getByRole('combobox', { name: 'End a' });
    expect(within(a).getAllByRole('option').map((o) => o.textContent)).toEqual(['Choose a free end', 'eth1', 'eth2', 'ge-0/0/2']);
    await user.selectOptions(a, ids.eth1);
    await user.selectOptions(within(dialog).getByRole('combobox', { name: 'End b' }), ids.ge2);
    await user.type(within(dialog).getByRole('textbox', { name: 'Label' }), 'C-002');
    await user.click(within(dialog).getByRole('button', { name: 'Connect' }));
    expect(editor.batches).toEqual([
      [{ op: 'edge.connect', kind: 'physical/cable', a: ids.eth1, b: ids.ge2, set: { 'physical/cable.label': 'C-002' } }],
    ]);
  });

  it('asks for two ends', async () => {
    const { user, editor } = setup();
    await user.click(screen.getByRole('button', { name: 'Connect…' }));
    await user.click(screen.getByRole('button', { name: 'Connect' }));
    expect(screen.getByRole('alert')).toHaveTextContent('Choose two different ends.');
    expect(editor.batches).toEqual([]);
  });

  it('disconnects an edge with edge.disconnect', async () => {
    const { user, editor } = setup();
    await user.click(screen.getByRole('button', { name: 'Disconnect C-001 between eth0 and ge-0/0/1' }));
    expect(editor.batches).toEqual([[{ op: 'edge.disconnect', edge: ids.cable1 }]]);
  });

  it('says why it cannot edit', async () => {
    const say = vi.spyOn(live, 'say');
    const { user, editor } = setup(fakeEditor({ mode: 'read-only', reason: 'no-permission', hint: 'Read only. Owned by the team dc-ops.' }));
    await user.click(screen.getByRole('button', { name: 'Connect…' }));
    expect(say).toHaveBeenCalledWith('Read only. Owned by the team dc-ops.');
    expect(screen.queryByRole('dialog')).toBeNull();
    expect(editor.batches).toEqual([]);
  });

  it('can hide the edge table', () => {
    setup(fakeEditor(), { hide: ['graph.edge-table'] });
    expect(screen.queryByRole('table')).toBeNull();
  });
});
