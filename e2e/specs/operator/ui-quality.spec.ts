import { test, expect } from '../../fixtures/test.js';
import { seedElection } from '../../fixtures/operator.js';
import { assertAxeClean } from '../../helpers/a11y.js';
import { assertNoHorizontalOverflow, assertNoInlineStyles } from '../../helpers/guards.js';

test.describe('Operator UI quality, density, axe, and screenshots', () => {
  test('All operator pages use ui-operator density, pass axe, and capture 1280px & 390px screenshots', async ({
    operatorPage,
    page,
    server,
  }, testInfo) => {
    test.setTimeout(180_000);

    // Check login page before signing in
    await page.setViewportSize({ width: 1280, height: 800 });
    await page.goto(`${server.baseUrl}/operator/login`);
    await assertAxeClean(page, 'operator-login');
    await assertNoInlineStyles(page);
    await expect(page.locator('body')).toHaveClass(/ui-operator/);
    await expect(page.locator('body')).not.toHaveClass(/ui-voter/);

    const seeded = await seedElection(operatorPage, server, {
      voterCount: 10,
      nomineeCount: 2,
      s1Seconds: 60,
    });

    const pages: [string, string][] = [
      ['elections', '/operator/elections'],
      ['elections-new', '/operator/elections/new'],
      ['setup-details', `/operator/elections/${seeded.electionId}/setup/details`],
      ['setup-positions', `/operator/elections/${seeded.electionId}/setup/positions`],
      ['setup-requirements', `/operator/elections/${seeded.electionId}/setup/requirements`],
      ['setup-voters', `/operator/elections/${seeded.electionId}/setup/voters`],
      ['setup-enrollment', `/operator/elections/${seeded.electionId}/setup/enrollment`],
      ['setup-qr', `/operator/elections/${seeded.electionId}/setup/qr`],
      ['setup-launch', `/operator/elections/${seeded.electionId}/setup/launch`],
      ['positions', `/operator/elections/${seeded.electionId}/positions`],
      ['roll', `/operator/elections/${seeded.electionId}/roll`],
      ['references', '/operator/roll/references'],
      ['enrollments', `/operator/elections/${seeded.electionId}/enrollments`],
      ['corrections', `/operator/elections/${seeded.electionId}/corrections`],
      ['console', `/operator/elections/${seeded.electionId}/console`],
      ['results-overview', `/operator/elections/${seeded.electionId}/results`],
      ['print', `/operator/elections/${seeded.electionId}/print`],
      ['settings', '/operator/settings'],
      ['startup', '/operator/startup'],
      ['audit', '/operator/audit'],
    ];

    for (const [name, route] of pages) {
      await operatorPage.setViewportSize({ width: 1280, height: 800 });
      await operatorPage.goto(`${server.baseUrl}${route}`);

      // No voter-density on operator pages
      await expect(operatorPage.locator('body'), `${name} has ui-operator`).toHaveClass(/ui-operator/);
      await expect(operatorPage.locator('body'), `${name} lacks ui-voter`).not.toHaveClass(/ui-voter/);
      const rootFontPx = await operatorPage.evaluate(() =>
        parseFloat(getComputedStyle(document.documentElement).fontSize)
      );
      expect(rootFontPx, `${name} root font-size should be 16px (not voter 20px)`).toBe(16);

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
  });
});
