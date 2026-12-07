// Signs in through the OIDC provider of the server, keeps the session for
// the tests and writes the test landscape. Without `BEMBEL_URL` it writes an
// empty session, and the tests skip.
import { chromium, request, type FullConfig } from '@playwright/test';
import fs from 'node:fs';
import { SESSION_FILE } from '../../playwright.server.config';
import { Contract, SEED_FILE, seed } from './landscape';

export default async function setup(config: FullConfig): Promise<void> {
  fs.mkdirSync('test-results', { recursive: true });
  const url = process.env.BEMBEL_URL?.replace(/\/$/, '');
  if (!url) {
    fs.writeFileSync(SESSION_FILE, JSON.stringify({ cookies: [], origins: [] }));
    return;
  }
  const user = process.env.BEMBEL_E2E_USER ?? 'admin1';
  const password = process.env.BEMBEL_E2E_PASSWORD ?? 'dev';
  const browser = await chromium.launch(config.projects[0].use.launchOptions);
  const page = await browser.newPage();
  await page.goto(`${url}/auth/login?return_to=%2F`);
  // The login form of the OIDC provider, for example Keycloak.
  await page.locator('input[name="username"]').fill(user);
  await page.locator('input[name="password"]').fill(password);
  await page.locator('[type="submit"]').first().click();
  await page.waitForURL(`${url}/**`);
  await page.getByRole('heading', { level: 1, name: 'Desk' }).waitFor();
  await page.context().storageState({ path: SESSION_FILE });
  await browser.close();

  const context = await request.newContext({ storageState: SESSION_FILE });
  const me = await (await context.get(`${url}/v1/me`)).json();
  const api = new Contract(context, url, me.csrf);
  const team = process.env.BEMBEL_E2E_TEAM ?? me.teams[0].handle;
  fs.writeFileSync(SEED_FILE, JSON.stringify(await seed(api, team), null, 2));
  await context.dispose();
}
