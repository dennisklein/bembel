// The thing page reads only the spaces that hold a record of the thing, and
// the views show the marks of a branch context with text.
import { ids, ulid } from '../fixtures';
import { expect, path, ready, test } from './helpers';

test('the thing page reads the facets that things.get lists', async ({ page, mock }) => {
  const home = mock.records.find((r) => r.id === ids.srv1)!;
  mock.records.push({ ...structuredClone(home), space: 'net', is_home: false, values: { 'net/mgmt.vlan': 7 } });
  await page.goto(path.thing(10));
  await ready(page, 'srv-01');
  await expect(page.getByRole('heading', { name: 'In net' })).toBeVisible();
  await expect(page.locator('dl.values')).toContainText('net/mgmt.vlan');
  const reads = mock.calls.filter((c) => c.startsWith('GET /spaces/') && c.endsWith(`/records/${ulid(10)}`));
  expect(reads.sort()).toEqual([`GET /spaces/net/records/${ulid(10)}`, `GET /spaces/phy/records/${ulid(10)}`]);
});

test('the thing page asks no other space for a thing without facets', async ({ page, mock }) => {
  await page.goto(path.thing(11));
  await ready(page, 'sw-01');
  await expect(page.getByRole('heading', { name: 'Facets' })).toHaveCount(0);
  const reads = mock.calls.filter((c) => c.endsWith(`/records/${ulid(11)}`));
  expect(reads).toEqual([`GET /spaces/phy/records/${ulid(11)}`]);
});

test('the rack shows added, moved and removed devices of a branch with text', async ({ page, mock }) => {
  // The branch moves sw-01 from U10 to U11, adds srv-02 at U5 and removes srv-01.
  const sw1 = mock.records.find((r) => r.id === ids.sw1)!;
  sw1.values['physical/device.position'] = { from: 11, to: 11 };
  const srv2 = mock.records.find((r) => r.id === ids.srv2)!;
  srv2.values['physical/device.mount'] = 'rack';
  srv2.values['physical/device.position'] = { from: 5, to: 5 };
  mock.diffs[ids.review].push(
    { thing: ids.srv1, kind: 'physical/device', base: { 'physical/device.name': 'srv-01' }, ours: null, theirs: { 'physical/device.name': 'srv-01' } },
    { thing: ids.srv2, kind: 'physical/device', base: null, ours: srv2.values, theirs: null },
  );
  await page.goto(`${path.thing(3)}?context=branch:${ids.review}`);
  await ready(page, 'Rack A1');
  const rack = page.getByRole('region', { name: /^Rack A1/ });
  await expect(rack.getByRole('button', { name: /^sw-01 Moved, U11, front, from U10$/ })).toHaveCount(1);
  await expect(rack.getByRole('button', { name: /^srv-02 sketch Added, U5, full depth$/ })).toHaveCount(2);
  await expect(rack.getByRole('button', { name: /^srv-01 Removed, U1 to U2, full depth$/ }).first()).toHaveAttribute('aria-disabled', 'true');
  await expect(page.getByText('Marks against main:')).toBeVisible();
  const legend = page.locator('.legend');
  await expect(legend).toContainText('Added');
  await expect(legend).toContainText('Moved');
  await expect(legend).toContainText('Removed');
  // The table switch lists each mark as text.
  await rack.getByRole('button', { name: /Show as table/ }).click();
  const table = rack.getByRole('table', { name: 'Devices in Rack A1' });
  await expect(table.getByRole('row', { name: /sw-01/ })).toContainText('Moved: from U10');
  await expect(table.getByRole('row', { name: /srv-01/ })).toContainText('Removed');
});

test('the default table marks the changed rows of a branch', async ({ page, mock }) => {
  void mock;
  await page.goto(`/spaces/phy/kinds/physical/device?context=branch:${ids.review}`);
  await ready(page, /device/);
  const grid = page.getByRole('grid', { name: 'physical/device records' });
  await expect(grid.getByRole('row', { name: /sw-01/ })).toContainText('Changed');
  await expect(grid.getByRole('row', { name: /srv-01/ })).not.toContainText('Changed');
});

test('main shows no marks', async ({ page, mock }) => {
  void mock;
  await page.goto(path.thing(3));
  await ready(page, 'Rack A1');
  await expect(page.getByText('Marks against main:')).toHaveCount(0);
  expect(mock.calls.some((c) => c.endsWith('/diff'))).toBe(false);
});
