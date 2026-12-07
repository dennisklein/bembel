// Sign-in, no access and the first steps of an admin.
import { expect, expectAccessible, ready, test } from './helpers';

test.describe('signed out', () => {
  test.use({ mockOptions: { signedOut: true } });

  test('a page without a session goes to the login with the way back', async ({ page, mock }) => {
    void mock;
    await page.route('**/auth/login**', (route) =>
      route.fulfill({ contentType: 'text/html', body: '<!doctype html><title>Sign in</title><h1>Sign in</h1>' }),
    );
    await page.goto('/spaces/phy?context=main');
    await expect(page).toHaveURL(/\/auth\/login\?return_to=%2Fspaces%2Fphy%3Fcontext%3Dmain$/);
  });
});

test.describe('no readable space', () => {
  test.use({ mockOptions: { noSpaces: true, permissions: { '': [] } } });

  test('shows the no-access page with the help link', async ({ page, mock }) => {
    void mock;
    await page.goto('/');
    await ready(page, 'No access yet');
    await expect(page.getByText('You are signed in as avery.')).toBeVisible();
    await expect(page.getByRole('main').getByRole('link', { name: 'Help' })).toHaveAttribute('href', 'https://help.example.org/bembel');
    await expectAccessible(page);
  });

  test('the Me page still works', async ({ page, mock }) => {
    void mock;
    await page.goto('/me');
    await ready(page, 'Me');
    await expect(page.getByRole('button', { name: 'Sign out' })).toBeVisible();
  });
});

test.describe('first admin', () => {
  test.use({ mockOptions: { firstAdmin: true } });

  test('the desk shows the first steps; the admin creates a team', async ({ page, mock }) => {
    await page.goto('/');
    await ready(page, 'Desk');
    const steps = page.getByRole('region', { name: 'Set up the landscape' });
    await expect(steps).toBeVisible();
    await expectAccessible(page);
    await steps.getByRole('link', { name: 'Create a team' }).click();
    await ready(page, 'Teams');
    await page.getByLabel('Handle').fill('dc-ops2');
    await page.getByLabel('Title').fill('Second operations team');
    await page.getByLabel('OIDC group').fill('dc-ops2');
    await page.getByRole('button', { name: 'Create' }).click();
    await expect.poll(() => mock.writes.filter((w) => w.path === '/teams').length).toBe(1);
    const write = mock.writes.find((w) => w.path === '/teams')!;
    expect(write.body).toEqual({ handle: 'dc-ops2', title: 'Second operations team', oidc_group: 'dc-ops2' });
    expect(write.headers['idempotency-key']).toBeTruthy();
    expect(write.headers['x-bembel-csrf']).toBe('csrf-token-1');
  });
});
