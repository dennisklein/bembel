// Browser tests of the built-in pages against a running Bembel server with
// a real OIDC login. Each test has the tag @server and skips without
// `BEMBEL_URL`, so CI without a server runs only `playwright.config.ts`.
//
//   BEMBEL_URL=http://localhost:8080 npm run test:server
//
// The setup signs in as `BEMBEL_E2E_USER` (default admin1, password `dev`
// of `deploy/dev/realm.json`) and writes the spaces `e2ephy` and `e2enet`.
// Run it only against a development server.
import { defineConfig, devices } from '@playwright/test';

export const SESSION_FILE = 'test-results/server-session.json';

export default defineConfig({
  testDir: 'tests/server',
  fullyParallel: false,
  workers: 1,
  retries: 0,
  reporter: 'list',
  globalSetup: './tests/server/setup.ts',
  timeout: 60_000,
  use: {
    baseURL: process.env.BEMBEL_URL ?? 'http://localhost:8080',
    storageState: SESSION_FILE,
    trace: 'retain-on-failure',
  },
  projects: [
    {
      name: 'chromium',
      use: {
        ...devices['Desktop Chrome'],
        launchOptions: process.env.BEMBEL_CHROMIUM ? { executablePath: process.env.BEMBEL_CHROMIUM } : {},
      },
    },
  ],
});
