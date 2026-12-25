import {
  absentWindows, ID, installQuotaSettledFixtures, latestRow, LONG_MODEL,
  NOW, quotaSnapshot, rawMeter,
} from './quotaSettledStatesFixture';
import { expect, type Locator, type Page, test, } from './ui-sdk';

function quota(page: Page) {
  return page.getByRole('region', { name: 'Limits', exact: true });
}
async function openQuota(page: Page) {
  await page.goto(`/upstreams?selectedId=${ID}`);
  await expect(quota(page)).toBeVisible();
}
async function expectNoOverflow(page: Page) {
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth)).toBe(true);
  const section = quota(page);
  expect(await section.evaluate((el) => el.scrollWidth <= el.clientWidth)).toBe(true);
  for (const row of await section.getByRole('listitem').all()) {
    expect(await row.evaluate((el) => el.scrollWidth <= el.clientWidth)).toBe(true);
  }
}
async function expectReadable(rowsLocator: Locator, leafSelector: string) {
  const ratios = await rowsLocator.evaluateAll((rows, selector) => {
    const canvas = document.createElement('canvas');
    canvas.width = canvas.height = 1;
    const ctx = canvas.getContext('2d');
    if (!ctx) throw new Error('Canvas color conversion unavailable');
    function rgba(color: string): number[] {
      ctx!.clearRect(0, 0, 1, 1);
      ctx!.fillStyle = color;
      ctx!.fillRect(0, 0, 1, 1);
      return [...ctx!.getImageData(0, 0, 1, 1).data].map((v) => v / 255);
    }
    function luminance(rgb: number[]) {
      const linear = rgb.slice(0, 3).map((c) => c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4);
      return linear[0] * 0.2126 + linear[1] * 0.7152 + linear[2] * 0.0722;
    }
    return rows.flatMap((row) => [...row.querySelectorAll<HTMLElement>(selector)]
      .filter((el) => el.textContent?.trim() && el.childElementCount === 0)
      .map((el) => {
        const ancestors: Element[] = [];
        for (let node: Element | null = el; node; node = node.parentElement) ancestors.unshift(node);
        let background = [1, 1, 1];
        for (const node of ancestors) {
          const color = rgba(getComputedStyle(node).backgroundColor);
          background = background.map((v, i) => color[i] * color[3] + v * (1 - color[3]));
        }
        const color = rgba(getComputedStyle(el).color);
        const foreground = background.map((v, i) => color[i] * color[3] + v * (1 - color[3]));
        const a = luminance(foreground);
        const b = luminance(background);
        return { text: el.textContent, ratio: (Math.max(a, b) + 0.05) / (Math.min(a, b) + 0.05) };
      }));
  }, leafSelector);
  expect(ratios.length).toBeGreaterThan(0);
  for (const result of ratios) expect(result.ratio, result.text ?? '').toBeGreaterThanOrEqual(4.5);
}

const limit = (page: Page, window: string) =>
  quota(page).locator(`li[data-window="${window}"]`);

for (const width of [390, 768, 1440]) {
  for (const theme of ['light', 'dark'] as const) {
    test(`named and unnamed limits fit and stay readable: ${width}px ${theme}`, async ({
      page,
    }, testInfo) => {
      await page.setViewportSize({ width, height: 900 });
      await installQuotaSettledFixtures(page, {
        theme,
        latest: latestRow(
          [quotaSnapshot()],
          [
            rawMeter(),
            rawMeter({
              group: 'third_party',
              model_id: null,
              bucket_id: 'provider-bucket-with-a-long-identifier',
              origin: 'retrieve_user_quota_summary',
              remaining_fraction: 0,
              utilization: 1,
              reset_time_unix_secs: null,
            }),
          ],
        ),
      });
      await openQuota(page);
      const section = quota(page);
      // One reported window, its weekly sibling without a reading, two meters.
      await expect(section.locator('li[data-window]')).toHaveCount(4);
      await expect(limit(page, 'gemini_7d')).toContainText(/No reading/i);
      await expect(limit(page, 'gemini_7d').getByRole('meter')).toHaveCount(0);
      await expect(
        section.getByRole('meter', { name: new RegExp(LONG_MODEL) }),
      ).toHaveAttribute('aria-valuetext', /^99% used/);
      await expectNoOverflow(page);
      await expectReadable(section.locator('li[data-window]'), 'span');
      await page.screenshot({
        path: testInfo.outputPath('limits.png'),
        fullPage: true,
      });
    });
  }
}

test('polls move between no data, no limits, meters and windows without a reload', async ({
  page,
}) => {
  let navigations = 0;
  page.on('framenavigated', (frame) => {
    if (frame === page.mainFrame()) navigations += 1;
  });
  const fixtures = await installQuotaSettledFixtures(page, {
    latest: latestRow([]),
  });
  await openQuota(page);
  const section = quota(page);
  await expect(section.getByText('No limit reading yet')).toBeVisible();
  const loaded = navigations;

  await fixtures.poll(latestRow(absentWindows('gemini')));
  await expect(
    section.getByText('This plan has no limits to report'),
  ).toBeVisible();

  await fixtures.poll(latestRow(absentWindows('gemini'), [rawMeter()]));
  await expect(section.locator('li[data-window]')).toHaveCount(1);
  // Without a known period there is no pace to compare with.
  await expect(section.locator('[data-slot="pace-marker"]')).toHaveCount(0);

  await fixtures.poll(latestRow([quotaSnapshot()]));
  await expect(limit(page, 'gemini_5h').getByRole('meter')).toBeVisible();
  await expect(section.locator('[data-slot="pace-marker"]')).toHaveCount(1);

  await fixtures.poll(latestRow(absentWindows('gemini')));
  await expect(
    section.getByText('This plan has no limits to report'),
  ).toBeVisible();
  expect(navigations).toBe(loaded);
  await expectNoOverflow(page);
});

for (const { width, hasUsage } of [
  { width: 390, hasUsage: false },
  { width: 1440, hasUsage: true },
]) {
  test(`OpenAI spends the limit reset that expires first, with ${hasUsage ? 'low or stale' : 'missing'} usage at ${width}px`, async ({ page }) => {
    await page.setViewportSize({ width, height: 900 });
    const resetAt = NOW + 10 * 3600;
    const weekly = quotaSnapshot({ window: '7d', utilization: 0.2, resets_at_unix_secs: resetAt });
    const fixtures = await installQuotaSettledFixtures(page, {
      provider: 'openai',
      latest: hasUsage ? latestRow([weekly]) : null,
    });
    const accountId = 'fixture-openai-account';
    const sooner = 'coupon-expiring-first';
    const statusPath = `/admin/v1/upstreams/${ID}/limit-resets`;
    const reason = 'The selected coupon is not redeemable on this account.';
    const claims: unknown[] = [];

    await page.route(`**${statusPath}`, (route) => route.fulfill({
      json: {
        provider: 'openai',
        account_id: accountId,
        organization_id: null,
        cedar_ember: null,
        openai: {
          available_count: 2,
          manual_redemption: {
            // Older servers may still send a usage-based gate. It is not authoritative.
            ...(hasUsage ? { eligible: false, reason: 'below_redemption_threshold' } : {}),
            windows: hasUsage ? [{
              window: '7d',
              used_percent: 20,
              resets_at_unix_secs: resetAt,
              duration_seconds: 7 * 86400,
            }] : [],
          },
          credits: [
            { id: 'coupon-expiring-later', expiresInSecs: 14 * 86400 },
            { id: sooner, expiresInSecs: 13 * 3600 },
          ].map(({ id, expiresInSecs }) => ({
            id,
            reset_type: 'codex_rate_limits',
            status: 'available',
            is_supported_by_plan: true,
            granted_at: null,
            expires_at: new Date((NOW + expiresInSecs) * 1000).toISOString(),
            title: null,
            description: null,
          })),
        },
      },
    }));
    await page.route(`**${statusPath}/claim`, (route) => {
      claims.push(route.request().postDataJSON());
      return route.fulfill({
        status: 422,
        json: { error: 'provider_rejected', provider_status: 400, reason },
      });
    });

    await openQuota(page);
    const header = page.locator('[data-detail-header]');
    await expect(header.getByText('one expires in ~13h')).toBeVisible();
    await expectNoOverflow(page);
    await header
      .getByRole('button', { name: 'Use a limit reset, 2 left' })
      .click();
    const dialog = page.getByRole('alertdialog', {
      name: /^Use a limit reset on/,
    });
    const submit = dialog.getByRole('button', { name: 'Use 1 limit reset' });
    await expect(dialog).toContainText('This spends 1 limit reset for good.');
    // What cannot be undone is confirmed in `danger-solid`.
    await expect(submit).toHaveClass(/(^|\s)bg-danger-solid(\s|$)/);
    await expect(submit).toBeEnabled();
    expect(claims).toHaveLength(0);

    if (hasUsage) {
      await fixtures.poll(latestRow([{
        ...weekly, state: 'stale', observed_at_unix_millis: (NOW - 600) * 1000, age_secs: 600,
      }]));
      await expect(submit).toBeEnabled();
    }
    await submit.click();
    // The provider's own reason stays until the operator closes the dialog.
    await expect(dialog.getByText('OpenAI rejected the reset')).toBeVisible();
    await expect(dialog.getByText(reason, { exact: true })).toBeVisible();
    await expect(dialog).toBeInViewport({ ratio: 1 });
    expect(await dialog.evaluate((el) => el.scrollWidth <= el.clientWidth)).toBe(true);
    await fixtures.poll(null);
    await expect(dialog.getByText(reason, { exact: true })).toBeVisible();
    await dialog.getByRole('button', { name: 'Cancel' }).click();
    await expect(dialog).toBeHidden();
    expect(claims).toEqual([{
      account_id: accountId,
      organization_id: null,
      grant_id: sooner,
      request_id: expect.any(String),
    }]);
  });
}

const weekly = (window: 'gemini_7d' | 'third_party_7d') =>
  quotaSnapshot({ window, utilization: 1, resets_at_unix_secs: NOW + 3 * 86400 });

// A t2 poll with weekly 100% and an unlabeled bucket per group omits 5h; the
// backend keeps the t1 5h rows, which must read as stale, never current.
function retainedPoll(fiveHourObservedAt: number) {
  const fiveHour = (window: 'gemini_5h' | 'third_party_5h') => quotaSnapshot({
    window, utilization: 0.2, observed_at_unix_millis: fiveHourObservedAt,
    age_secs: NOW - fiveHourObservedAt / 1000,
  });
  return latestRow(
    [fiveHour('gemini_5h'), weekly('gemini_7d'), fiveHour('third_party_5h'), weekly('third_party_7d')],
    [rawMeter({ reset_time_unix_secs: null }), rawMeter({ group: 'third_party', reset_time_unix_secs: null })],
  );
}

test('a 5-hour reading the latest poll left out reads as old, never as current', async ({
  page,
}) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  const fixtures = await installQuotaSettledFixtures(page, {
    latest: retainedPoll(NOW * 1000),
  });
  await openQuota(page);
  for (const window of ['gemini_5h', 'third_party_5h']) {
    await expect(limit(page, window)).toContainText('20%');
    await expect(limit(page, window)).not.toContainText('Last read');
  }
  await fixtures.poll(retainedPoll((NOW - 7200) * 1000));
  for (const window of ['gemini_5h', 'third_party_5h']) {
    await expect(limit(page, window)).toContainText('Last read 2h ago');
    await expect(
      limit(page, window).locator('[data-slot="pace-marker"]'),
    ).toHaveCount(0);
  }
  await expectNoOverflow(page);
});
