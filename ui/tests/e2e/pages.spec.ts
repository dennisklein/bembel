// Each built-in page loads from the mocked API and passes axe-core.
import { ids, ME } from '../fixtures';
import { expect, expectAccessible, path, ready, test } from './helpers';

const pages: [string, string, RegExp | string][] = [
  ['desk', '/', 'Desk'],
  ['search', '/search?q=srv', 'Search: srv'],
  ['space', '/spaces/phy', /Physical/],
  ['kind', '/spaces/phy/kinds/physical/device', /device/],
  ['thing', path.thing(10), 'srv-01'],
  ['rack thing', path.thing(3), 'Rack A1'],
  ['branch', `/spaces/phy/branches/${ids.review}`, 'Branch move-sw-01'],
  ['change set', `/change-sets/${ids.changeSet}`, 'Change set Rack refresh'],
  ['words', '/spaces/phy/words', 'Words of phy'],
  ['screen', '/screens/racks', 'Racks of Site A'],
  ['me', '/me', 'Me'],
  ['admin', '/admin', 'Admin'],
  ['admin teams', '/admin/teams', 'Teams'],
  ['admin spaces', '/admin/spaces', 'Spaces'],
  ['admin grants', '/admin/grants', 'Grants'],
  ['admin exports', '/admin/exports', 'Exports'],
  ['not found', '/no/such/page', 'Page not found'],
];

for (const [name, url, heading] of pages) {
  test(`${name} page loads and passes axe-core`, async ({ page, mock }) => {
    void mock;
    await page.goto(url);
    await ready(page, heading);
    await expect(page.getByRole('region', { name: 'Context' })).toBeVisible();
    await expectAccessible(page);
  });
}

test('the page title names the page and the context', async ({ page, mock }) => {
  void mock;
  await page.goto(path.thing(10));
  await ready(page, 'srv-01');
  await expect(page).toHaveTitle('srv-01 · Main · Bembel');
});

test('find opens the thing of a single hit', async ({ page, mock }) => {
  void mock;
  await page.goto('/find?key=name:srv-01');
  await ready(page, 'srv-01');
  await expect(page).toHaveURL(new RegExp(`/things/${ids.srv1.split('/').pop()}`));
});

test('a link moves the focus to the heading of the new page', async ({ page, mock }) => {
  void mock;
  await page.goto('/spaces/phy');
  await ready(page, /Physical/);
  await page.getByRole('link', { name: 'Desk' }).click();
  await ready(page, 'Desk');
  await expect(page.getByRole('heading', { level: 1, name: 'Desk' })).toBeFocused();
});

test('the thing page shows facets, observed values, history and backlinks', async ({ page, mock }) => {
  void mock;
  await page.goto(path.thing(10));
  await ready(page, 'srv-01');
  await expect(page.getByRole('heading', { name: 'Observed values' })).toBeVisible();
  await expect(page.getByRole('table', { name: 'Latest observed value per source' })).toContainText('inventory');
  await expect(page.getByRole('heading', { name: 'History' })).toBeVisible();
  await expect(page.getByRole('heading', { name: 'Backlinks' })).toBeVisible();
  // Names, not ids: the actor, the branch and the records of the backlinks.
  const history = page.getByRole('region', { name: 'History' });
  await expect(history).toContainText('by avery');
  await expect(history).not.toContainText(ME);
  await expect(history.getByRole('link', { name: 'new-rack' })).toHaveAttribute('href', `/spaces/phy/branches/${ids.mine}`);
  const backlinks = page.getByRole('region', { name: 'Backlinks' });
  await expect(backlinks.getByRole('link', { name: 'eth0' })).toBeVisible();
  await expect(backlinks).not.toContainText(ids.eth0);
  await expect(page.getByRole('heading', { name: 'Ports and cables' })).toBeVisible();
  await expect(page.getByRole('table', { name: /edges/ })).toContainText('C-001');
});

test('the theme follows the dark scheme and keeps axe-core clean', async ({ page, mock }) => {
  void mock;
  await page.emulateMedia({ colorScheme: 'dark' });
  await page.goto(`/spaces/phy/branches/${ids.review}`);
  await ready(page, 'Branch move-sw-01');
  await expectAccessible(page);
});

test('the small screen layout keeps axe-core clean', async ({ page, mock }) => {
  void mock;
  await page.setViewportSize({ width: 375, height: 800 });
  await page.goto(path.thing(3));
  await ready(page, 'Rack A1');
  await expect(page.getByRole('group', { name: 'Face' })).toBeVisible();
  await expectAccessible(page);
});
