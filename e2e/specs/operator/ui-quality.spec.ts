import { test, expect } from '../../fixtures/test.js';
import { seedElection } from '../../fixtures/operator.js';
import { assertAxeClean } from '../../helpers/a11y.js';
import { assertNoHorizontalOverflow, assertNoInlineStyles } from '../../helpers/guards.js';

test.describe('Operator UI quality, accessibility, and screenshots', () => {
  test('All operator screens pass axe and capture 1280px & 390px screenshots', async ({
    operatorPage,
    page,
    server,
  }, testInfo) => {
    test.setTimeout(180_000);

    // Login screen before signing in.
    await page.setViewportSize({ width: 1280, height: 800 });
    await page.goto(`${server.baseUrl}/operator`);
    await expect(page.getByRole('heading', { name: 'Operator sign in' })).toBeVisible();
    await assertAxeClean(page, 'operator-login');
    await assertNoInlineStyles(page);
    await assertNoHorizontalOverflow(page);
    await page.screenshot({ path: testInfo.outputPath('operator-login-1280.png'), fullPage: true });
    await page.setViewportSize({ width: 390, height: 844 });
    await assertNoHorizontalOverflow(page);
    await page.screenshot({ path: testInfo.outputPath('operator-login-390.png'), fullPage: true });

    const seeded = await seedElection(operatorPage, server, {
      voterCount: 10,
      nomineeCount: 2,
      s1Seconds: 60,
    });

    const screens: [string, string][] = [
      ['run', '/operator/run'],
      ['prepare', '/operator/prepare'],
      ['qr', '/operator/qr'],
      ['verify', '/operator/verify'],
      ['print', '/operator/print'],
      ['audit', '/operator/audit'],
    ];

    for (const [name, route] of screens) {
      await operatorPage.setViewportSize({ width: 1280, height: 800 });
      await operatorPage.goto(`${server.baseUrl}${route}`);
      await expect(operatorPage.getByRole('navigation')).toBeVisible();

      await assertAxeClean(operatorPage, `operator-${name}`);
      await assertNoInlineStyles(operatorPage);
      await assertNoHorizontalOverflow(operatorPage);
      await operatorPage.screenshot({
        path: testInfo.outputPath(`operator-${name}-1280.png`),
        fullPage: true,
      });

      await operatorPage.setViewportSize({ width: 390, height: 844 });
      await assertNoHorizontalOverflow(operatorPage);
      await operatorPage.screenshot({
        path: testInfo.outputPath(`operator-${name}-390.png`),
        fullPage: true,
      });
    }
    expect(seeded.electionId).toBeGreaterThan(0);
  });
});
