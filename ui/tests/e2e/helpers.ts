// Test fixtures for the browser tests: the mocked API, a check for
// script errors and policy violations, and the axe-core check.
import AxeBuilder from '@axe-core/playwright';
import { test as base, expect, type Page } from '@playwright/test';
import { ulid } from '../fixtures';
import { MockApi, type MockOptions } from './mock';

export { expect };

export const test = base.extend<{ mockOptions: MockOptions; mock: MockApi; problems: string[]; axe: void }>({
  mockOptions: [{}, { option: true }],
  mock: async ({ page, mockOptions }, use) => {
    const mock = new MockApi(mockOptions);
    await mock.install(page);
    await use(mock);
  },
  problems: [
    async ({ page }, use) => {
      const problems: string[] = [];
      page.on('pageerror', (error) => problems.push(`page error: ${error.message}`));
      page.on('console', (message) => {
        // A 4xx answer of the mock logs "Failed to load resource"; pages handle it.
        if (message.type() === 'error' && !message.text().startsWith('Failed to load resource')) {
          problems.push(message.text());
        }
      });
      await page.addInitScript(() => {
        document.addEventListener('securitypolicyviolation', (event) => {
          console.error(`policy violation: ${event.violatedDirective} ${event.blockedURI} ${event.sourceFile}:${event.lineNumber}`);
        });
      });
      await use(problems);
      expect(problems, 'script errors and policy violations').toEqual([]);
    },
    { auto: true },
  ],
  // axe-core runs at the end of each test on the page as the test left it.
  axe: [
    async ({ page }, use) => {
      await use();
      if (new URL(page.url()).pathname.startsWith('/auth/')) return;
      await expectAccessible(page);
    },
    { auto: true },
  ],
});

/** Runs axe-core with the WCAG 2.2 AA rules. */
export async function expectAccessible(page: Page): Promise<void> {
  const results = await new AxeBuilder({ page })
    .withTags(['wcag2a', 'wcag2aa', 'wcag21a', 'wcag21aa', 'wcag22aa', 'best-practice'])
    .analyze();
  const found = results.violations.map((v) => `${v.id} (${v.impact}): ${v.nodes.map((n) => n.target.join(' ')).join(' | ')}`);
  expect(found, 'axe-core violations').toEqual([]);
}

/** Waits until a page shows its heading and no loading text. */
export async function ready(page: Page, heading: string | RegExp): Promise<void> {
  await expect(page.getByRole('heading', { level: 1, name: heading })).toBeVisible();
  await expect(page.locator('[aria-busy="true"]')).toHaveCount(0);
}

export const path = {
  thing: (n: number) => `/things/${ulid(n)}`,
};
