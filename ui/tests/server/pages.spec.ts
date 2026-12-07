// The built-in pages against a running server: each page loads with no
// failed call and no script error, and passes axe-core. The thing page
// reads its facets from `things.get`; the rack view marks a branch.
import { expect, test, type ConsoleMessage, type Page, type Response } from '@playwright/test';
import { expectAccessible } from '../e2e/helpers';
import { readSeed, type Seed } from './landscape';

test.skip(!process.env.BEMBEL_URL, 'needs a running server: set BEMBEL_URL');

const ulid = (id: string) => id.slice(id.lastIndexOf('/') + 1);

/** Opens a page and gives the failed calls and script errors. */
async function visit(page: Page, path: string): Promise<string[]> {
  const problems: string[] = [];
  const answer = (r: Response) => {
    if (r.status() >= 400) problems.push(`${r.status()} ${r.request().method()} ${new URL(r.url()).pathname}`);
  };
  const error = (e: Error) => problems.push(`page error: ${e.message}`);
  const message = (m: ConsoleMessage) => {
    if (m.type() === 'error' && !m.text().startsWith('Failed to load resource')) problems.push(m.text());
  };
  page.on('response', answer);
  page.on('pageerror', error);
  page.on('console', message);
  try {
    await page.goto(path);
    await expect(page.locator('main h1')).toBeVisible();
    await page.waitForLoadState('networkidle');
    await expect(page.locator('[aria-busy="true"]')).toHaveCount(0);
  } finally {
    page.off('response', answer);
    page.off('pageerror', error);
    page.off('console', message);
  }
  return problems;
}

function routes(s: Seed): [string, string][] {
  return [
    ['desk', '/'],
    ['search', '/search?q=srv'],
    ['find', '/find?key=serial:E2E-0001'],
    ['space', '/spaces/e2ephy'],
    ['kind', '/spaces/e2ephy/kinds/physical/device'],
    ['kind in a branch', `/spaces/e2ephy/kinds/physical/device?context=branch:${s.branch}`],
    ['thing', `/things/${ulid(s.switch)}`],
    ['rack', `/things/${ulid(s.rack)}`],
    ['rack in a branch', `/things/${ulid(s.rack)}?context=branch:${s.branch}`],
    ['prefix', `/things/${ulid(s.prefix)}`],
    ['open branch', `/spaces/e2ephy/branches/${s.branch}`],
    ['joined branch', `/spaces/e2ephy/branches/${s.joined}`],
    ['words', '/spaces/e2enet/words'],
    ['me', '/me'],
    ['admin', '/admin'],
    ['admin teams', '/admin/teams'],
    ['admin spaces', '/admin/spaces'],
    ['admin grants', '/admin/grants'],
    ['admin exports', '/admin/exports'],
    ['not found', '/no/such/page'],
  ];
}

test('@server each built-in page loads without a failed call and passes axe-core', async ({ page }) => {
  const s = readSeed();
  for (const [name, path] of routes(s)) {
    await test.step(name, async () => {
      expect(await visit(page, path), path).toEqual([]);
      await expectAccessible(page);
    });
  }
});

test('@server the thing page reads only the spaces that things.get lists', async ({ page }) => {
  const s = readSeed();
  const reads: string[] = [];
  page.on('request', (r) => {
    if (r.url().includes(`/records/${ulid(s.switch)}`) && !r.url().includes('/records/query')) reads.push(new URL(r.url()).pathname);
  });
  expect(await visit(page, `/things/${ulid(s.switch)}`)).toEqual([]);
  await expect(page.getByRole('heading', { name: 'In e2enet' })).toBeVisible();
  const spaces = [...new Set(reads.filter((p) => /\/records\/[^/]+$/.test(p)).map((p) => p.split('/')[3]))].sort();
  expect(spaces).toEqual(['e2enet', 'e2ephy']);
});

test('@server the rack view marks the moved and added devices of a branch', async ({ page }) => {
  const s = readSeed();
  // A person comes to the context from the branch page. A branch id alone
  // does not name its space: without the branch page the lookup asks each
  // space in turn.
  expect(await visit(page, `/spaces/e2ephy/branches/${s.branch}`)).toEqual([]);
  expect(await visit(page, `/things/${ulid(s.rack)}?context=branch:${s.branch}`)).toEqual([]);
  const rack = page.getByRole('region', { name: /^E1/ });
  await expect(rack.getByRole('button', { name: 'srv-a Moved, U20 to U21, full depth, from U10 to U11' })).toHaveCount(2);
  await expect(rack.getByRole('button', { name: 'srv-b Added, U30 to U31, full depth' })).toHaveCount(2);
  // The switch is half depth: it takes only the front face.
  await expect(rack.getByRole('button', { name: /^sw-a, U40, front/ })).toHaveCount(1);
  await expect(page.locator('.legend')).toContainText('Moved');
  await expect(page.locator('.legend')).toContainText('Added');
});

test('@server a 42 U rack keeps the proportions of a rack', async ({ page }) => {
  const s = readSeed();
  await visit(page, `/things/${ulid(s.rack)}`);
  const box = await page.locator('.rack .frame').first().boundingBox();
  expect(box).not.toBeNull();
  // Two faces of a 42 U rack: about one wide to two and a half high.
  expect(box!.width / box!.height).toBeGreaterThan(0.3);
});
