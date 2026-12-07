// Each view type works with the keyboard alone.
import { ids } from '../fixtures';
import { expect, expectAccessible, path, ready, test } from './helpers';

test('the skip link moves to the content', async ({ page, mock }) => {
  void mock;
  await page.goto('/');
  await ready(page, 'Desk');
  await page.keyboard.press('Tab');
  const skip = page.getByRole('link', { name: 'Skip to the content' });
  await expect(skip).toBeFocused();
  await page.keyboard.press('Enter');
  await expect(page.locator('main')).toBeFocused();
});

test('table: arrow keys, Enter to edit, Escape to cancel, sort from the header', async ({ page, mock }) => {
  await page.goto(`/spaces/phy/kinds/physical/device?context=branch:${ids.mine}`);
  await ready(page, /device/);
  await page.getByLabel('Filter the rows of physical/device records').focus();
  await page.keyboard.press('Tab');
  const grid = page.getByRole('grid', { name: 'physical/device records' });
  await expect(grid.locator('[data-cell="1:0"]')).toBeFocused();
  await page.keyboard.press('ArrowRight');
  await page.keyboard.press('ArrowDown');
  await expect(grid.locator('[data-cell="2:1"]')).toBeFocused();
  await page.keyboard.press('Enter');
  const select = grid.locator('[data-cell="2:1"]').getByRole('combobox');
  await expect(select).toBeFocused();
  await page.keyboard.press('Escape');
  await expect(grid.locator('[data-cell="2:1"]')).toBeFocused();
  await expect(page.getByRole('dialog')).toHaveCount(0);
  await page.keyboard.press('ArrowUp');
  await page.keyboard.press('ArrowUp');
  const header = grid.getByRole('columnheader').nth(1);
  await expect(header.getByRole('button')).toBeFocused();
  await page.keyboard.press('Enter');
  await expect(header).toHaveAttribute('aria-sort', 'ascending');
  // Enter on the first column opens the record.
  await page.keyboard.press('ArrowDown');
  await page.keyboard.press('ArrowLeft');
  await page.keyboard.press('Enter');
  await expect(page).toHaveURL(/\/things\//);
  expect(mock.batches).toEqual([]);
});

test('form: Enter sends; the error summary links to the field', async ({ page, mock }) => {
  await page.goto(`${path.thing(10)}?context=branch:${ids.mine}`);
  await ready(page, 'srv-01');
  const position = page.getByLabel('Position');
  await position.fill('9-3');
  await position.press('Enter');
  const summary = page.getByRole('heading', { name: 'There is a problem' });
  await expect(summary).toBeVisible();
  await expect(page.locator('.summary')).toBeFocused();
  await page.keyboard.press('Tab');
  await expect(page.getByRole('link', { name: 'Position: The last unit is below the first unit.' })).toBeFocused();
  await page.keyboard.press('Enter');
  await expect(position).toBeFocused();
  await expectAccessible(page);
  await position.fill('3-4');
  await position.press('Enter');
  await expect.poll(() => mock.batches.length).toBe(1);
  expect(mock.batches[0].commands).toEqual([
    { op: 'record.update', thing: ids.srv1, expect_seq: 7, set: { 'physical/device.position': { from: 3, to: 4 } } },
  ]);
});

test('tree and card: arrow keys open the tree, Enter selects, M moves', async ({ page, mock }) => {
  await page.goto(`/screens/racks?context=branch:${ids.mine}`);
  await ready(page, 'Racks of Site A');
  const tree = page.getByRole('tree', { name: 'Sites and racks' });
  await expect(page.getByText('Set the parameter rack of the screen.')).toBeVisible();
  await tree.getByRole('treeitem').first().focus();
  await page.keyboard.press('ArrowRight');
  await page.keyboard.press('ArrowRight');
  await expect(tree.getByRole('treeitem', { name: /Room 1/ })).toBeFocused();
  await page.keyboard.press('ArrowRight');
  await page.keyboard.press('ArrowRight');
  await expect(tree.getByRole('treeitem', { name: /Rack A1/ })).toBeFocused();
  await page.keyboard.press('Enter');
  await expect(tree.getByRole('treeitem', { name: /Rack A1/ })).toHaveAttribute('aria-selected', 'true');
  await expect(page).toHaveURL(new RegExp(`p\\.rack=${encodeURIComponent(ids.rack)}`));
  const card = page.getByRole('article', { name: 'Rack A1' });
  await expect(card).toBeVisible();
  await expect(page.getByRole('list', { name: 'Units of Rack A1, top to bottom' })).toBeVisible();
  await expectAccessible(page);

  await tree.getByRole('treeitem', { name: /Rack A1/ }).focus();
  await page.keyboard.press('m');
  const dialog = page.getByRole('dialog', { name: 'Move Rack A1 to…' });
  await expect(dialog).toBeVisible();
  await expect(dialog.getByRole('combobox', { name: 'New parent' })).toBeFocused();
  await page.keyboard.press('Escape');
  await expect(dialog).toHaveCount(0);
  await expect(tree.getByRole('treeitem', { name: /Rack A1/ })).toBeFocused();
  expect(mock.batches).toEqual([]);
});

test('rack: arrow keys move between devices; Enter opens Move; Escape returns', async ({ page, mock }) => {
  await page.goto(`${path.thing(3)}?context=branch:${ids.mine}`);
  await ready(page, 'Rack A1');
  const sw = page.getByRole('button', { name: 'sw-01, U10, front' });
  await sw.focus();
  await page.keyboard.press('ArrowDown');
  const srv = page.getByRole('button', { name: 'srv-01, U1 to U2, full depth' }).first();
  await expect(srv).toBeFocused();
  await page.keyboard.press('ArrowUp');
  await expect(sw).toBeFocused();
  await page.keyboard.press('Enter');
  const dialog = page.getByRole('dialog', { name: 'Move sw-01' });
  await expect(dialog).toBeVisible();
  await expectAccessible(page);
  await page.keyboard.press('Escape');
  await expect(dialog).toHaveCount(0);
  await expect(sw).toBeFocused();

  await page.getByRole('button', { name: 'Place… a device in Rack A1' }).press('Enter');
  const place = page.getByRole('dialog', { name: 'Place a device in Rack A1' });
  await place.getByRole('combobox', { name: 'Device' }).selectOption(ids.srv2);
  await place.getByRole('spinbutton', { name: 'Lowest unit' }).fill('8');
  await place.getByRole('spinbutton', { name: 'Lowest unit' }).press('Enter');
  await expect.poll(() => mock.batches.length).toBe(1);
  expect(mock.batches[0].commands).toEqual([
    { op: 'pool.allocate', pool: `${ids.rack}#front`, holder: ids.srv2, span: { from: 8, to: 8 }, strategy: 'exact', expect_seq: 10 },
  ]);
  await expect(page.getByRole('button', { name: 'srv-02, U8, full depth, sketch' }).first()).toBeVisible();
});

test('rack: the table switch works with the keyboard', async ({ page, mock }) => {
  void mock;
  await page.goto(path.thing(3));
  await ready(page, 'Rack A1');
  const toggle = page.getByRole('button', { name: 'Show as table for Rack A1' });
  await toggle.focus();
  await page.keyboard.press('Space');
  await expect(toggle).toHaveAttribute('aria-pressed', 'true');
  await expect(page.getByRole('table', { name: 'Devices in Rack A1' })).toBeVisible();
  await expectAccessible(page);
});

test('graph: connect two ports and disconnect a cable with the keyboard', async ({ page, mock }) => {
  await page.goto(`${path.thing(10)}?context=branch:${ids.mine}`);
  await ready(page, 'srv-01');
  const connect = page.getByRole('button', { name: 'Connect…' });
  await connect.focus();
  await page.keyboard.press('Enter');
  const dialog = page.getByRole('dialog', { name: 'Connect two ends' });
  await expect(dialog.getByRole('combobox', { name: 'End a' })).toBeFocused();
  await dialog.getByRole('combobox', { name: 'End a' }).selectOption({ label: 'eth1' });
  await page.keyboard.press('Tab');
  await expect(dialog.getByRole('combobox', { name: 'End b' })).toBeFocused();
  await dialog.getByRole('combobox', { name: 'End b' }).selectOption({ label: 'eth2' });
  await dialog.getByRole('textbox', { name: 'Label' }).fill('C-002');
  await dialog.getByRole('textbox', { name: 'Label' }).press('Enter');
  await expect.poll(() => mock.batches.length).toBe(1);
  expect(mock.batches[0].commands).toEqual([
    { op: 'edge.connect', kind: 'physical/cable', a: ids.eth1, b: ids.eth2, set: { 'physical/cable.label': 'C-002' } },
  ]);
  await expect(page.getByRole('table', { name: /edges/ })).toContainText('C-002');
  await page.getByRole('button', { name: 'Disconnect C-001 between eth0 and ge-0/0/1' }).press('Enter');
  await expect.poll(() => mock.batches.length).toBe(2);
  expect(mock.batches[1].commands).toEqual([{ op: 'edge.disconnect', edge: ids.cable1 }]);
});
