import { render, screen, within } from '@testing-library/svelte';
import userEvent from '@testing-library/user-event';
import { describe, expect, it, vi } from 'vitest';
import { decls, ids, records } from '../../tests/fixtures';
import { fakeEditor } from '../../tests/fake-editor';
import TreeView from './TreeView.svelte';

const kinds = decls.phy.filter((d) => d.word === 'kind');
const tree = records().filter((r) => ['physical/site', 'physical/room', 'physical/rack'].includes(r.kind));

function setup(extra: Record<string, unknown> = {}) {
  const user = userEvent.setup();
  const editor = fakeEditor();
  render(TreeView, { records: tree, kinds, label: 'Sites', space: 'phy', editor, ...extra });
  return { user, editor, root: screen.getByRole('tree', { name: 'Sites' }) };
}

describe('TreeView', () => {
  it('is an ARIA tree with levels and set sizes', () => {
    const { root } = setup();
    const items = within(root).getAllByRole('treeitem');
    expect(items).toHaveLength(1);
    expect(items[0]).toHaveAttribute('aria-level', '1');
    expect(items[0]).toHaveAttribute('aria-expanded', 'false');
    expect(items[0]).toHaveAttribute('tabindex', '0');
    expect(root).toHaveAccessibleDescription('Arrow keys move and open nodes. M moves the node to another parent.');
  });

  it('opens and moves with the arrow keys', async () => {
    const { user, root } = setup();
    within(root).getAllByRole('treeitem')[0].focus();
    await user.keyboard('{ArrowRight}');
    expect(within(root).getAllByRole('treeitem')).toHaveLength(2);
    await user.keyboard('{ArrowRight}');
    const room = within(root).getAllByRole('treeitem')[1];
    expect(room).toHaveFocus();
    expect(room).toHaveAttribute('aria-level', '2');
    await user.keyboard('{ArrowRight}{ArrowRight}');
    const racks = within(root).getAllByRole('treeitem').slice(2);
    expect(racks.map((r) => r.getAttribute('aria-posinset'))).toEqual(['1', '2']);
    expect(racks[0]).toHaveAttribute('aria-setsize', '2');
    expect(racks[0]).toHaveFocus();
    await user.keyboard('{ArrowDown}');
    expect(racks[1]).toHaveFocus();
    await user.keyboard('{Home}');
    expect(within(root).getAllByRole('treeitem')[0]).toHaveFocus();
    await user.keyboard('{End}');
    expect(racks[1]).toHaveFocus();
    await user.keyboard('{ArrowLeft}');
    expect(room).toHaveFocus();
    await user.keyboard('{ArrowLeft}');
    expect(within(root).getAllByRole('treeitem')).toHaveLength(2);
  });

  it('selects with Enter', async () => {
    const onselect = vi.fn();
    const { user, root } = setup({ onselect });
    within(root).getAllByRole('treeitem')[0].focus();
    await user.keyboard('{Enter}');
    expect(onselect).toHaveBeenCalledWith(expect.objectContaining({ id: ids.site }));
  });

  it('M moves a node to another parent', async () => {
    const extraRoom = { ...tree[1], id: ids.room.replace(/02$/, '05'), values: { 'physical/room.name': 'Room 2', 'physical/room.site': ids.site } };
    const { user, root, editor } = setup({ records: [...tree, extraRoom] });
    within(root).getAllByRole('treeitem')[0].focus();
    await user.keyboard('{ArrowRight}{ArrowDown}{ArrowRight}{ArrowDown}');
    expect(document.activeElement).toHaveTextContent('Rack A1');
    await user.keyboard('m');
    const dialog = screen.getByRole('dialog', { name: 'Move Rack A1 to…' });
    const select = within(dialog).getByRole('combobox', { name: 'New parent' });
    expect(select).toHaveValue(ids.room);
    await user.selectOptions(select, extraRoom.id);
    await user.click(within(dialog).getByRole('button', { name: 'Move' }));
    expect(editor.batches).toEqual([
      [{ op: 'record.update', thing: ids.rack, set: { 'physical/rack.room': extraRoom.id }, expect_seq: 5 }],
    ]);
  });

  it('hides the child count when asked', () => {
    setup({ hide: ['tree.count'] });
    expect(screen.queryByText('children')).toBeNull();
  });
});
