// Review of a branch: forecast, warnings to accept, approve and join with
// the forecast hash.
import { ids } from '../fixtures';
import { expect, expectAccessible, ready, test } from './helpers';

test('the reviewer accepts the warning, approves and joins', async ({ page, mock }) => {
  await page.goto(`/spaces/phy/branches/${ids.review}`);
  await ready(page, 'Branch move-sw-01');
  await page.getByRole('tab', { name: 'Review' }).click();
  const panel = page.getByRole('tabpanel', { name: 'Review' });
  await expect(panel.getByRole('heading', { name: 'Forecast' })).toBeVisible();
  await expect(panel).toContainText('0 created, 1 changed, 0 retired, 0 deleted.');
  await expect(panel).toContainText('The four-eyes rule applies');

  const approve = panel.getByRole('button', { name: 'Approve' });
  const join = panel.getByRole('button', { name: 'Join' });
  await expect(approve).toBeDisabled();
  await expect(panel.getByRole('listitem').filter({ hasText: 'Accept each new warning.' })).toBeVisible();
  await expectAccessible(page);

  await panel.getByRole('checkbox', { name: /Rack A1 draws more power/ }).check();
  await expect(approve).toBeEnabled();
  await expect(join).toBeDisabled();
  await approve.click();
  await expect.poll(() => mock.approved.length).toBe(1);
  expect(mock.approved[0].body).toEqual({
    forecast_hash: 'sha256:forecast-1',
    accept: [{ thing: ids.sw1, rule: 'physical/rack-power' }],
  });

  await expect(join).toBeEnabled();
  await join.click();
  await expect.poll(() => mock.joined).toEqual([ids.review]);
  expect(mock.writes.find((w) => w.path.endsWith('/join'))!.body).toEqual({ forecast_hash: 'sha256:forecast-1' });
  await expect(page.getByTestId('live')).toContainText(/Joined/);
});

test('the changes tab shows the record diff', async ({ page, mock }) => {
  void mock;
  await page.goto(`/spaces/phy/branches/${ids.review}`);
  await ready(page, 'Branch move-sw-01');
  const panel = page.getByRole('tabpanel', { name: 'Changes' });
  await expect(panel).toContainText('physical/device.position');
  await expect(panel).toContainText('U11');
});

test('a reviewer rejects with a reason', async ({ page, mock }) => {
  await page.goto(`/spaces/phy/branches/${ids.review}?tab=review`);
  await ready(page, 'Branch move-sw-01');
  const panel = page.getByRole('tabpanel', { name: 'Review' });
  await panel.getByLabel('Reason').fill('Wrong rack');
  await panel.getByRole('button', { name: 'Reject' }).click();
  await expect.poll(() => mock.writes.filter((w) => w.path.endsWith('/reject')).map((w) => w.body)).toEqual([{ reason: 'Wrong rack' }]);
});
