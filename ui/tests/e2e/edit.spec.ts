// The edit flow of `design/screens#context`: main opens a branch, a branch
// takes edits, another space opens a change set, as_of is read only.
import { ids } from '../fixtures';
import { expect, expectAccessible, path, ready, test } from './helpers';
import type { Page } from '@playwright/test';

const kindPage = '/spaces/phy/kinds/physical/device';
const grid = (page: Page) => page.getByRole('grid', { name: 'physical/device records' });
const cell = (page: Page, row: number, col: number) => grid(page).locator(`[data-cell="${row}:${col}"]`);

async function columnOf(page: Page, label: string): Promise<number> {
  const headers = await grid(page).getByRole('columnheader').allTextContents();
  return headers.findIndex((h) => h.trim() === label);
}

test('an edit on main opens a branch and sends the command there', async ({ page, mock }) => {
  await page.goto(kindPage);
  await ready(page, /device/);
  const height = await columnOf(page, 'Height');
  await cell(page, 1, height).click();
  await page.keyboard.press('Enter');
  const input = cell(page, 1, height).getByRole('textbox', { name: 'Height' });
  await input.fill('3');
  await input.press('Enter');

  const dialog = page.getByRole('dialog', { name: 'Open a branch in phy' });
  await expect(dialog).toBeVisible();
  await expectAccessible(page);
  await dialog.getByLabel('Branch name').fill('srv-height');
  await dialog.getByRole('button', { name: 'Open the branch' }).click();

  await expect.poll(() => mock.batches.length).toBe(1);
  const created = mock.branches.find((b) => b.name === 'srv-height')!;
  expect(mock.batches[0]).toEqual({
    space: 'phy',
    branch: created.id,
    commands: [{ op: 'record.update', thing: ids.srv1, set: { 'physical/device.height': 3 }, expect_seq: 7 }],
  });
  const write = mock.writes.find((w) => w.path.endsWith('/commands'))!;
  expect(write.headers['bembel-origin']).toBe('ui');
  expect(write.headers['x-bembel-csrf']).toBe('csrf-token-1');
  expect(write.headers['idempotency-key']).toMatch(/^[0-9a-f-]{36}$/);

  await expect(page).toHaveURL(new RegExp(`context=branch%3A${created.id}|context=branch:${created.id}`));
  await expect(page.getByTestId('context-kind')).toHaveText('Branch');
  await expect(page.getByRole('region', { name: 'Context' })).toContainText('srv-height');
  await expect(page).toHaveTitle(/· Branch srv-height in phy · Bembel$/);
});

test('on a branch of the space an edit goes to the branch at once', async ({ page, mock }) => {
  await page.goto(`${kindPage}?context=branch:${ids.mine}`);
  await ready(page, /device/);
  await expect(page.getByTestId('context-kind')).toHaveText('Branch');
  const role = await columnOf(page, 'Role');
  await cell(page, 2, role).click();
  await page.keyboard.press('F2');
  await cell(page, 2, role).getByRole('combobox', { name: 'Role' }).selectOption('server');
  await page.keyboard.press('Enter');
  await expect.poll(() => mock.batches.length).toBe(1);
  expect(mock.batches[0]).toEqual({
    space: 'phy',
    branch: ids.mine,
    commands: [{ op: 'record.update', thing: ids.sw1, set: { 'physical/device.role': 'server' }, expect_seq: 8 }],
  });
  await expect(page.getByRole('dialog')).toHaveCount(0);
  await expect(page.getByTestId('live')).toContainText('Saved on the branch: 1 change.');
});

test('a branch of another space is read only and offers a change set', async ({ page, mock }) => {
  await page.goto(`${kindPage}?context=branch:${ids.netInSet}`);
  await ready(page, /device/);
  const height = await columnOf(page, 'Height');
  await expect(cell(page, 1, height)).toHaveAttribute('aria-readonly', 'true');
  await expect(cell(page, 1, height)).toHaveAttribute('title', 'Owned by phy. Open a change set to edit.');
  await page.getByRole('button', { name: 'Open a change set to edit phy' }).click();
  const dialog = page.getByRole('dialog', { name: 'Open a change set' });
  await dialog.getByLabel('Title').fill('Racks and VLANs');
  await dialog.getByRole('button', { name: 'Open the change set' }).click();
  await expect(page.getByTestId('context-kind')).toHaveText('Change set');
  const set = mock.changeSets.find((c) => c.title === 'Racks and VLANs')!;
  expect(mock.writes.find((w) => w.path === '/change-sets')!.body).toEqual({ title: 'Racks and VLANs', branches: [ids.netInSet] });

  // The set has no branch in phy yet: the first edit adds the space.
  await cell(page, 1, height).click();
  await page.keyboard.press('Enter');
  const input = cell(page, 1, height).getByRole('textbox', { name: 'Height' });
  await input.fill('4');
  await input.press('Enter');
  const confirm = page.getByRole('alertdialog', { name: 'Add phy to the change set' });
  await confirm.getByRole('button', { name: 'Add the space' }).click();
  await expect.poll(() => mock.batches.length).toBe(1);
  const added = set.branches.find((b) => b.space === 'phy')!;
  expect(mock.batches[0].branch).toBe(added.id);
});

test('a joined branch in the URL opens as main with a notice', async ({ page, mock }) => {
  void mock;
  await page.goto(`/spaces/phy?context=branch:${ids.joined}`);
  await ready(page, /Physical/);
  await expect(page.getByRole('status').filter({ hasText: 'The branch old-work is joined. The page shows main.' })).toBeVisible();
  await expect(page).not.toHaveURL(/context=/);
  await expect(page.getByTestId('context-kind')).toHaveText('Main');
});

test('as_of makes every field read only', async ({ page, mock }) => {
  await page.goto(`${kindPage}?as_of=2026-01-01T00:00:00Z`);
  await ready(page, /device/);
  await expect(page.getByRole('region', { name: 'Context' })).toContainText('read only');
  const height = await columnOf(page, 'Height');
  await cell(page, 1, height).click();
  await page.keyboard.press('Enter');
  await expect(cell(page, 1, height).getByRole('textbox')).toHaveCount(0);
  await expect(page.getByTestId('live')).toContainText('Read only: the page shows 2026-01-01T00:00:00Z.');
  expect(mock.batches).toEqual([]);
});

test('the context bar switches to a branch', async ({ page, mock }) => {
  void mock;
  await page.goto('/spaces/phy');
  await ready(page, /Physical/);
  await page.getByRole('button', { name: /^Switch context/ }).click();
  const dialog = page.getByRole('dialog', { name: 'Switch the context' });
  await dialog.getByRole('radio', { name: /new-rack/ }).check();
  await expectAccessible(page);
  await dialog.getByRole('button', { name: 'Switch' }).click();
  await expect(page).toHaveURL(new RegExp(`context=branch(:|%3A)${ids.mine}`));
  await expect(page.getByTestId('context-kind')).toHaveText('Branch');
});

test('a branch link on a thing page reads the branch by id', async ({ page, mock }) => {
  void mock;
  const reads: string[] = [];
  page.on('request', (request) => {
    if (request.method() === 'GET') reads.push(new URL(request.url()).pathname);
  });
  await page.goto(`${path.thing(10)}?context=branch:${ids.mine}`);
  await ready(page, 'srv-01');
  await expect(page.getByTestId('context-kind')).toHaveText('Branch');
  await expect(page.getByRole('region', { name: 'Context' })).toContainText('new-rack');
  expect(reads).toContain(`/v1/branches/${ids.mine}`);
  // No probe of each space for the branch.
  expect(reads.filter((p) => p.endsWith(`/branches/${ids.mine}`) && p.startsWith('/v1/spaces/'))).toEqual([]);
});

test('a ref field searches the records of its target kind', async ({ page, mock }) => {
  await page.goto(`${path.thing(10)}?context=branch:${ids.mine}`);
  await ready(page, 'srv-01');
  const rack = page.getByRole('combobox', { name: 'Rack' });
  await expect(rack).toHaveValue(ids.rack);
  await expect(page.getByText('Record: Rack A1')).toBeVisible();
  await rack.fill('Rack');
  const list = page.getByRole('listbox', { name: 'Records of physical/rack' });
  await expect(list.getByRole('option')).toHaveCount(2);
  await expectAccessible(page);
  await rack.press('ArrowDown');
  await rack.press('ArrowDown');
  await expect(rack).toHaveAttribute('aria-activedescendant', /-options-1$/);
  await rack.press('Enter');
  await expect(list).toBeHidden();
  await expect(rack).toHaveValue(ids.rack2);
  await expect(page.getByText('Record: Rack A2')).toBeVisible();
  await page.getByRole('button', { name: 'Save' }).click();
  await expect.poll(() => mock.batches.length).toBe(1);
  expect(mock.batches[0].commands).toEqual([
    { op: 'record.update', thing: ids.srv1, set: { 'physical/device.rack': ids.rack2 }, expect_seq: 7 },
  ]);
});
