import { render, screen, within } from '@testing-library/svelte';
import userEvent from '@testing-library/user-event';
import { describe, expect, it, vi } from 'vitest';
import { holds, ids, records } from '../../tests/fixtures';
import { fakeEditor } from '../../tests/fake-editor';
import { live } from '../lib/live.svelte';
import RackView from './RackView.svelte';

const all = records();
const rack = all.find((r) => r.id === ids.rack)!;
const devices = all.filter((r) => r.kind === 'physical/device');

function setup(editor = fakeEditor(), extra: Record<string, unknown> = {}) {
  const user = userEvent.setup();
  const view = render(RackView, { racks: [rack], devices, holds, space: 'phy', editor, ...extra });
  return { user, editor, ...view };
}

describe('RackView', () => {
  it('lists the units top to bottom', () => {
    setup();
    const units = screen.getByRole('list', { name: 'Units of Rack A1, top to bottom' });
    const items = within(units).getAllByRole('listitem');
    expect(items).toHaveLength(12);
    expect(items[0]).toHaveTextContent('U12');
    expect(items[11]).toHaveTextContent('U1');
  });

  it('makes each device face a button with its units and depth', () => {
    setup();
    expect(screen.getAllByRole('button', { name: 'srv-01, U1 to U2, full depth' })).toHaveLength(2);
    expect(screen.getAllByRole('button', { name: 'sw-01, U10, front' })).toHaveLength(1);
    expect(screen.getByRole('list', { name: '0U strip left of Rack A1' })).toHaveTextContent('pdu-01');
  });

  it('shows a hold of another change set', () => {
    setup();
    expect(screen.getAllByText(/Held by a change set/)).toHaveLength(1);
  });

  it('a hold of the own context counts as free', () => {
    setup(fakeEditor(), { ownHold: () => true });
    expect(screen.queryByText(/Held by/)).toBeNull();
  });

  it('moves between devices with the arrow keys', async () => {
    const { user } = setup();
    const sw = screen.getByRole('button', { name: 'sw-01, U10, front' });
    sw.focus();
    await user.keyboard('{ArrowDown}');
    expect(screen.getAllByRole('button', { name: 'srv-01, U1 to U2, full depth' })[0]).toHaveFocus();
  });

  it('places a device with pool.allocate, strategy exact and expect_seq', async () => {
    const { user, editor } = setup();
    await user.click(screen.getByRole('button', { name: 'Place… a device in Rack A1' }));
    const dialog = screen.getByRole('dialog', { name: 'Place a device in Rack A1' });
    await user.selectOptions(within(dialog).getByRole('combobox', { name: 'Device' }), ids.srv2);
    await user.type(within(dialog).getByRole('spinbutton', { name: 'Lowest unit' }), '4');
    await user.click(within(dialog).getByRole('button', { name: 'Place' }));
    expect(editor.batches).toEqual([
      [{ op: 'pool.allocate', pool: `${ids.rack}#front`, holder: ids.srv2, span: { from: 4, to: 4 }, strategy: 'exact', expect_seq: 10 }],
    ]);
  });

  it('refuses a taken span before it sends', async () => {
    const { user, editor } = setup();
    await user.click(screen.getByRole('button', { name: 'Place… a device in Rack A1' }));
    const dialog = screen.getByRole('dialog');
    await user.selectOptions(within(dialog).getByRole('combobox', { name: 'Device' }), ids.srv2);
    await user.type(within(dialog).getByRole('spinbutton', { name: 'Lowest unit' }), '5');
    await user.click(within(dialog).getByRole('button', { name: 'Place' }));
    expect(within(dialog).getByRole('alert')).toHaveTextContent('U5 front is taken by a hold.');
    expect(editor.batches).toEqual([]);
  });

  it('moves a device with pool.release and pool.allocate in one batch', async () => {
    const { user, editor } = setup();
    await user.click(screen.getByRole('button', { name: 'sw-01, U10, front' }));
    const dialog = screen.getByRole('dialog', { name: 'Move sw-01' });
    const face = within(dialog).getByRole('combobox', { name: 'Face' });
    await user.selectOptions(face, 'rear');
    const from = within(dialog).getByRole('spinbutton', { name: 'Lowest unit' });
    await user.clear(from);
    await user.type(from, '11');
    await user.click(within(dialog).getByRole('button', { name: 'Move' }));
    expect(editor.batches).toEqual([
      [
        { op: 'pool.release', pool: `${ids.rack}#front`, holder: ids.sw1 },
        { op: 'pool.allocate', pool: `${ids.rack}#rear`, holder: ids.sw1, span: { from: 11, to: 11 }, strategy: 'exact', expect_seq: 8 },
      ],
    ]);
  });

  it('switches to a table of devices', async () => {
    const { user } = setup();
    const toggle = screen.getByRole('button', { name: 'Show as table for Rack A1' });
    await user.click(toggle);
    expect(toggle).toHaveAttribute('aria-pressed', 'true');
    const table = screen.getByRole('table', { name: 'Devices in Rack A1' });
    expect(within(table).getAllByRole('row')).toHaveLength(devices.length + 1);
    expect(within(table).getByRole('rowheader', { name: /sw-01/ })).toBeInTheDocument();
    expect(screen.queryByRole('list', { name: /Units of/ })).toBeNull();
  });

  it('says why it cannot edit', async () => {
    const say = vi.spyOn(live, 'say');
    const { user } = setup(fakeEditor({ mode: 'read-only', reason: 'as-of', hint: 'Read only: the page shows 2026-01-01T00:00:00Z.' }));
    await user.click(screen.getByRole('button', { name: 'sw-01, U10, front' }));
    expect(say).toHaveBeenCalledWith('Read only: the page shows 2026-01-01T00:00:00Z.');
    expect(screen.queryByRole('dialog')).toBeNull();
  });

  it('shows one face with a switch on a small screen', async () => {
    const original = window.matchMedia;
    window.matchMedia = ((query: string) => ({ ...original(query), matches: true })) as typeof window.matchMedia;
    try {
      const { user } = setup();
      const group = screen.getByRole('group', { name: 'Face' });
      expect(within(group).getByRole('button', { name: 'Front' })).toHaveAttribute('aria-pressed', 'true');
      expect(screen.getAllByRole('button', { name: 'srv-01, U1 to U2, full depth' })).toHaveLength(1);
      await user.click(within(group).getByRole('button', { name: 'Rear' }));
      expect(screen.queryByRole('button', { name: 'sw-01, U10, front' })).toBeNull();
    } finally {
      window.matchMedia = original;
    }
  });
});
