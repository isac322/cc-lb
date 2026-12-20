import { ID, installFixtures, scenarios } from './codexCreditsFixture';
import { expect, type Page, test, uiSdkFor } from './ui-sdk';

async function expectNoOverflow(page: Page, testId: string) {
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth)).toBe(true);
  const facts = page.getByTestId(testId);
  expect(await facts.evaluate((element) => element.scrollWidth <= element.clientWidth)).toBe(true);
}

for (const theme of ['dark', 'light'] as const) {
  for (const width of [390, 768, 1440]) {
    for (const scenario of scenarios) {
      test(
        `Credits: ${scenario.name} at ${width}px ${theme} theme`,
        async ({ page }, testInfo) => {
          await page.setViewportSize({ width, height: 900 });
          const latestRequests = await installFixtures(
            page,
            scenario.observations,
            theme,
          );
          await page.goto('/');
          const overview = page.getByTestId('upstream-usage-row');
          const mini = page.getByTestId('codex-credit-mini');
          await expect(mini).toHaveCount(1);
          await expect(mini.locator('svg')).toHaveCount(0);
          await expect(overview.getByTestId('codex-credit-facts')).toHaveCount(0);
          await expect(overview.getByRole('meter')).toHaveCount(2);
          await expect(
            overview.getByRole('meter', {
              name: '5h window used',
              exact: true,
            }),
          ).toHaveAttribute('aria-valuenow', '25');
          await expect(
            overview.getByRole('meter', {
              name: '7d window used',
              exact: true,
            }),
          ).toHaveAttribute('aria-valuenow', '50');
          await expectNoOverflow(page, 'codex-credit-mini');
          const poolCard = page.getByTestId('pool-quota-card');
          await expect(poolCard).toBeVisible();
          await expect(poolCard.locator('svg.recharts-surface')).toHaveCount(1);
          const chartBox = await poolCard.locator('.recharts-wrapper').boundingBox();
          expect(chartBox).not.toBeNull();
          if (chartBox != null) {
            await page.mouse.move(
              chartBox.x + chartBox.width * 0.7,
              chartBox.y + chartBox.height * 0.5,
            );
          }
          // Credits are a legend row now; the % chart carries no credit line.
          const creditsRow = poolCard.getByTestId('pool-quota-legend-credits');
          await expect(creditsRow).toBeVisible();
          await expect(creditsRow).not.toContainText(/\d+\.\d+/);
          await expect(poolCard.locator('path.recharts-line-curve')).toHaveCount(0);
          await expect(poolCard.locator('[data-slot="pool-tooltip-row"]').filter({ hasText: 'Credits' })).toHaveCount(0);
          await expect(poolCard).not.toContainText(/snapshots ·|→/);
          await page.screenshot({
            path: testInfo.outputPath('overview.png'),
            fullPage: true,
          });
          expect(
            latestRequests.some((url) => {
              const requested =
                url.searchParams.get('windows')?.split(',') ?? [];
              return requested.includes('overage') && requested.includes('unified');
            }),
          ).toBe(true);

          await overview.click();
          await expect(page).toHaveURL(
            (url) =>
              url.pathname === '/upstreams' &&
              url.searchParams.get('selectedId') === ID,
          );
          const detail = page.getByTestId('quota-snapshot-grid');
          await expect(detail).toBeVisible();
          await expect(detail.getByRole('listitem')).toHaveCount(3);
          const facts = page.getByTestId('codex-credit-facts');
          await expect(facts).toHaveCount(1);
          await expect(facts).toHaveText(scenario.reading);
          await expect(facts.getByRole('meter')).toHaveCount(0);
          await expect(detail.getByRole('meter')).toHaveCount(2);
          await expect(
            detail.getByRole('meter', { name: '5h', exact: true }),
          ).toHaveAttribute('aria-valuenow', '25');
          await expect(
            detail.getByRole('meter', { name: '7d', exact: true }),
          ).toHaveAttribute('aria-valuenow', '50');
          await expectNoOverflow(page, 'codex-credit-facts');
          const history = page.getByRole('region', { name: 'Quota history', exact: true });
          await expect(history).toBeVisible();
          await expect(history).not.toContainText('→');
          await expect.poll(() => uiSdkFor(page).read({
            component: 'radio',
            label: 'Quota history range',
            selectedLabel: '7d',
          })).toMatchObject([{ actions: expect.arrayContaining(['setValue']) }]);
          // The fixture's first balance sits alone before a null gap: it keeps
          // its own marker, and the later step line starts after the gap.
          const credits = page.getByTestId('quota-history-credits');
          const dot = credits.locator('[data-slot="credit-isolated-dot"]');
          await expect(dot).toHaveCount(1);
          // A lone point is a zero-length `M…Z` subpath; the next numeric run
          // must start its own subpath to the right of the marker.
          const dotX = Number(await dot.getAttribute('cx'));
          const path =
            (await credits.locator('.recharts-line-curve').getAttribute('d')) ??
            '';
          const runStarts = [...path.matchAll(/M\s*([-\d.]+)/g)].map((m) =>
            Number(m[1]),
          );
          expect(runStarts.length).toBeGreaterThanOrEqual(2);
          expect(runStarts[0]).toBeCloseTo(dotX, 0);
          expect(runStarts[1]).toBeGreaterThan(dotX);
          await page.screenshot({
            path: testInfo.outputPath('detail.png'),
            fullPage: true,
          });

          if (theme === 'dark' && width === 1440 && scenario.name === 'available') {
            const sdk = uiSdkFor(page);
            const range = { component: 'radio', label: 'Quota history range' };
            const creditHistory = page.waitForResponse((response) => {
              const url = new URL(response.url());
              return url.pathname === '/admin/v1/subscription-quotas/credit-history' &&
                url.searchParams.get('upstream_ids') === ID &&
                url.searchParams.get('relative_range_secs') === '21600';
            });
            expect(await sdk.act({
              target: range,
              action: 'setValue',
              args: ['6h'],
            })).toEqual({ ok: true });
            expect((await creditHistory).status()).toBe(200);
            await expect(history.getByRole('radio', { name: '6h', exact: true })).toBeChecked();
            await expect(facts).toHaveText(scenario.reading);
          }

          await page.goto('/upstreams');
          const row = page.getByRole('list', { name: 'Upstreams', exact: true })
            .getByRole('button', { name: /Codex credit fixture/ });
          await expect(row).toBeVisible();
          await expect(row.getByTestId('codex-credit-mini')).toHaveCount(0);
          const caption = row.getByTestId('upstream-row-quota');
          const balance = caption.locator('[data-slot="upstream-row-credits"]');
          if (scenario.balance == null) {
            await expect(balance).toHaveCount(0);
          } else {
            await expect(balance).toHaveText(`Credits: ${scenario.balance}`);
            await expect(balance.locator('svg')).toHaveCount(1);
            const week = caption.locator('[data-window="7d"]');
            await expect(week).toContainText('50%');
            const weekBox = await week.boundingBox();
            const balanceBox = await balance.boundingBox();
            expect(balanceBox?.y).toBe(weekBox?.y);
            expect(balanceBox?.x ?? 0).toBeGreaterThan(weekBox?.x ?? 0);
          }
        },
      );
    }
  }
}
