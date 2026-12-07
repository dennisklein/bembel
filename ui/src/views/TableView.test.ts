import { render, screen, within } from '@testing-library/svelte';
import userEvent from '@testing-library/user-event';
import { describe, expect, it, vi } from 'vitest';
import { decls, ids, records } from '../../tests/fixtures';
import { fakeEditor } from '../../tests/fake-editor';
import { live } from '../lib/live.svelte';
import { lifeCycleOf, listValues, resolveColumn } from '../lib/words';
import TableView from './TableView.svelte';

const phy = decls.phy;
const device = phy.find((d) => d.name === 'physical/device')!;
const devices = records().filter((r) => r.kind === 'physical/device');
const columns = ['device.name', 'state', 'device.height', 'device.role', 'device.power'].map((c) => resolveColumn(c, phy));
columns[4] = { ...columns[4], source: 'computed', id: 'physical/device.power' };

function setup(editor = fakeEditor(), extra: Record<string, unknown> = {}) {
  const user = userEvent.setup();
  render(TableView, {
    records: devices,
    columns,
    label: 'Devices',
    space: 'phy',
    editor,
    transitions: lifeCycleOf(device)!.transitions,
    lists: listValues(phy),
    ...extra,
  });
  return { user, editor, grid: screen.getByRole('grid', { name: 'Devices' }) };
}

const cell = (grid: HTMLElement, row: number, col: number) => grid.querySelector<HTMLElement>(`[data-cell="${row}:${col}"]`)!;

describe('TableView', () => {
  it('is a grid with one header row and one row per record', () => {
    const { grid } = setup();
    expect(grid).toHaveAttribute('aria-rowcount', String(devices.length + 1));
    expect(within(grid).getAllByRole('columnheader').map((h) => h.textContent?.trim())).toEqual([
      'Name',
      'State',
      'Height',
      'Role',
      'Power',
    ]);
    expect(within(grid).getAllByRole('row')).toHaveLength(devices.length + 1);
  });

  it('has one tab stop and moves with the arrow keys', async () => {
    const { user, grid } = setup();
    const stops = grid.querySelectorAll('[tabindex="0"]');
    expect(stops).toHaveLength(1);
    cell(grid, 0, 0).focus();
    await user.keyboard('{ArrowDown}');
    expect(cell(grid, 1, 0)).toHaveFocus();
    await user.keyboard('{ArrowRight}{ArrowRight}');
    expect(cell(grid, 1, 2)).toHaveFocus();
    await user.keyboard('{End}');
    expect(cell(grid, 1, 4)).toHaveFocus();
    await user.keyboard('{Control>}{End}{/Control}');
    expect(cell(grid, devices.length, 4)).toHaveFocus();
    await user.keyboard('{Home}');
    expect(cell(grid, devices.length, 0)).toHaveFocus();
    expect(grid.querySelectorAll('[tabindex="0"]')).toHaveLength(1);
  });

  it('sorts by a column header and sets aria-sort', async () => {
    const { user, grid } = setup();
    const header = within(grid).getAllByRole('columnheader')[0];
    expect(header).toHaveAttribute('aria-sort', 'none');
    await user.click(within(header).getByRole('button'));
    expect(header).toHaveAttribute('aria-sort', 'ascending');
    expect(cell(grid, 1, 0)).toHaveTextContent('pdu-01');
    await user.click(within(header).getByRole('button'));
    expect(header).toHaveAttribute('aria-sort', 'descending');
    expect(cell(grid, 1, 0)).toHaveTextContent('sw-01');
  });

  it('filters the rows', async () => {
    const { user, grid } = setup();
    await user.type(screen.getByLabelText('Filter the rows of Devices'), 'srv');
    expect(within(grid).getAllByRole('row')).toHaveLength(3);
  });

  it('edits a cell with Enter and sends record.update with expect_seq', async () => {
    const { user, grid, editor } = setup();
    cell(grid, 1, 2).focus();
    await user.keyboard('{Enter}');
    const input = within(cell(grid, 1, 2)).getByRole('textbox', { name: 'Height' });
    expect(input).toHaveFocus();
    await user.clear(input);
    await user.type(input, '3{Enter}');
    expect(editor.batches).toEqual([
      [{ op: 'record.update', thing: ids.srv1, set: { 'physical/device.height': 3 }, expect_seq: 7 }],
    ]);
    expect(cell(grid, 1, 2)).toHaveFocus();
  });

  it('Escape cancels an edit and keeps the value', async () => {
    const { user, grid, editor } = setup();
    cell(grid, 1, 2).focus();
    await user.keyboard('{F2}');
    await user.keyboard('9{Escape}');
    expect(editor.batches).toEqual([]);
    expect(cell(grid, 1, 2)).toHaveFocus();
    expect(cell(grid, 1, 2)).toHaveTextContent('2');
  });

  it('shows a parse error at the cell', async () => {
    const { user, grid, editor } = setup(fakeEditor(), {
      columns: [columns[0], { ...resolveColumn('device.position', phy) }],
    });
    cell(grid, 1, 1).focus();
    await user.keyboard('{Enter}');
    const input = within(cell(grid, 1, 1)).getByRole('textbox', { name: 'Position' });
    await user.clear(input);
    await user.type(input, '9-3{Enter}');
    expect(input).toHaveAttribute('aria-invalid', 'true');
    expect(input).toHaveAccessibleDescription('The last unit is below the first unit.');
    expect(editor.batches).toEqual([]);
  });

  it('changes the state through the allowed transitions', async () => {
    const { user, grid, editor } = setup();
    cell(grid, 1, 1).focus();
    await user.keyboard('{Enter}');
    const select = within(cell(grid, 1, 1)).getByRole('combobox', { name: /New state of srv-01/ });
    expect(within(select).getAllByRole('option').map((o) => o.textContent)).toEqual(['active', 'removed']);
    await user.selectOptions(select, 'removed');
    await user.keyboard('{Enter}');
    expect(editor.batches).toEqual([[{ op: 'record.set-state', thing: ids.srv1, state: 'removed' }]]);
  });

  it('a computed column is read only and says why', async () => {
    const say = vi.spyOn(live, 'say');
    const { user, grid, editor } = setup();
    expect(cell(grid, 1, 4)).toHaveAttribute('aria-readonly', 'true');
    expect(cell(grid, 1, 4)).toHaveTextContent('200');
    cell(grid, 1, 4).focus();
    await user.keyboard('{Enter}');
    expect(say).toHaveBeenCalledWith('Read only: the engine or a source gives this value.');
    expect(editor.batches).toEqual([]);
  });

  it('a branch of another space offers a change set', async () => {
    const editor = fakeEditor({
      mode: 'read-only',
      reason: 'other-space',
      hint: 'Owned by phy. Open a change set to edit.',
      action: { kind: 'open-change-set', branch: 'br_01JF3Y00000000000000000103', space: 'phy' },
    });
    const { user } = setup(editor);
    await user.click(screen.getByRole('button', { name: 'Open a change set to edit phy' }));
    expect(editor.openChangeSet).toHaveBeenCalledWith('br_01JF3Y00000000000000000103', 'phy');
  });

  it('Space selects a row', async () => {
    const onselect = vi.fn();
    const { user, grid } = setup(fakeEditor(), { onselect, selected: ids.sw1 });
    expect(within(grid).getAllByRole('row')[2]).toHaveAttribute('aria-selected', 'true');
    cell(grid, 1, 0).focus();
    await user.keyboard(' ');
    expect(onselect).toHaveBeenCalledWith(expect.objectContaining({ id: ids.srv1 }));
  });

  it('marks an observed value that differs', () => {
    const { grid } = setup(fakeEditor(), { columns: [columns[0], resolveColumn('device.firmware', phy)] });
    expect(cell(grid, 1, 1)).toHaveTextContent('Warning: observed 1.3');
  });

  it('colours a row with a token and a text', () => {
    const { grid } = setup(fakeEditor(), {
      columns: [columns[0], { ...columns[4] }],
      colour: { value: 'physical/device.power', map: { '200': 'warning' } },
    });
    const row = within(grid).getAllByRole('row')[1];
    expect(row).toHaveClass('tok-warning');
    expect(cell(grid, 1, 0)).toHaveTextContent('Warning');
  });
});
