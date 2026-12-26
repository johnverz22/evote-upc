import { test, expect } from '../../fixtures/test.js';
import { openElectionNow, seedElection } from '../../fixtures/operator.js';
import { VoterPage } from '../../pages/voter.page.js';
import { assertAxeClean } from '../../helpers/a11y.js';
import { assertNoHorizontalOverflow, assertNoInlineStyles } from '../../helpers/guards.js';

test.describe('Display & Results TV screens', () => {
  test.use({ guardOptions: { allowConsoleErrors: [/status of 401/] } });

  test('Venue /display and /results render cleanly at 1920x1080', async ({
    operatorPage,
    createPhone,
    page,
    server,
  }) => {
    const seeded = await seedElection(operatorPage, server, { voterCount: 10, nomineeCount: 3 });
    // Opening needs one enrolled phone (R counts enrolled voters).
    const phone = await createPhone();
    await new VoterPage(phone.page, server.baseUrl).enroll(seeded.voters[0], '7391');
    await openElectionNow(operatorPage, server, seeded.electionId);

    await page.goto(`${server.baseUrl}/display`);
    await expect(page.getByRole('heading', { name: 'Waiting for the next position' })).toBeVisible();
    await assertAxeClean(page, 'display-tv');
    await assertNoInlineStyles(page);
    await assertNoHorizontalOverflow(page);

    await page.goto(`${server.baseUrl}/results`);
    await assertNoInlineStyles(page);
    await assertNoHorizontalOverflow(page);
    await expect(page.getByText('No results published yet')).toBeVisible();
  });

  test('Results page passes axe-core color-contrast on empty state', async ({
    operatorPage,
    page,
    server,
  }) => {
    await seedElection(operatorPage, server, { voterCount: 10, nomineeCount: 3 });
    await page.goto(`${server.baseUrl}/results`);
    await expect(page.getByText('No results published yet')).toBeVisible();
    await assertAxeClean(page, 'results-tv');
  });
});
