import { test, expect } from '../../fixtures/test.js';
import { seedElection } from '../../fixtures/operator.js';
import { VoterPage } from '../../pages/voter.page.js';

/**
 * A slow, watchable end-to-end run for screen recording.
 *
 *   cd e2e && npx playwright test recording-demo --project=demo
 *
 * Knobs: DEMO_VOTERS (default 4), DEMO_BEAT ms between beats (default 2500),
 * DEMO_SLOW_MO ms per action (default 700, set in playwright.config.ts).
 * Each beat is logged with elapsed time so you can narrate.
 */
test.describe('Recording demo', () => {
  test.describe.configure({ mode: 'serial' });
  test.use({ guardOptions: { allowConsoleErrors: [/status of 4(01|03|09|10|22|23)/] } });

  test('Full election, paced for screen recording', async ({
    operatorPage,
    createPhone,
    page,
    server,
  }) => {
    const voterCount = Number(process.env.DEMO_VOTERS ?? 4);
    const beatMs = Number(process.env.DEMO_BEAT ?? 2500);
    const t0 = Date.now();
    const mark = (s: string) => console.log(`[+${((Date.now() - t0) / 1000).toFixed(0)}s] ${s}`);
    const beat = () => operatorPage.waitForTimeout(beatMs);
    test.setTimeout(420_000);

    // ---- Setup (via API for speed; the screens are shown below) ----
    mark('seeding election');
    const seeded = await seedElection(operatorPage, server, {
      voterCount: 20,
      nomineeCount: 3,
      s1Seconds: 120,
      confirmStartup: false, // the clock check is part of the demo
    });
    const { electionId } = seeded;

    // ---- 1. Prepare: tour the sections ----
    mark('touring Prepare');
    await operatorPage.goto(`${server.baseUrl}/operator/prepare`);
    await expect(operatorPage.getByRole('heading', { name: 'Prepare the election' })).toBeVisible();
    for (const title of [
      '1. Event',
      '2. Positions and nominees',
      'Test Position', // the position's own section
      '3. Voter list',
      'Districts, sections and license levels',
      '4. Phone sign-ups',
    ]) {
      const summary = operatorPage.locator('details > summary').filter({ hasText: title }).first();
      if ((await summary.locator('..').getAttribute('open')) === null) await summary.click();
      await beat();
    }

    // ---- 2. QR page ----
    mark('showing QR page');
    await operatorPage.goto(`${server.baseUrl}/operator/qr`);
    await expect(operatorPage.getByAltText('Sign-up QR code')).toBeVisible();
    await beat();
    await beat();

    // ---- 3. Voters enroll on their phones ----
    mark(`${voterCount} voters enrolling`);
    const phones: { page: import('@playwright/test').Page; voter: VoterPage }[] = [];
    for (let i = 0; i < voterCount; i++) {
      const phone = await createPhone();
      phones.push({ ...phone, voter: new VoterPage(phone.page, server.baseUrl) });
    }
    for (let i = 0; i < voterCount; i++) {
      const { voter } = phones[i];
      const v = seeded.voters[i];
      await voter.gotoHome();
      await beat();
      await voter.match(v.licenseNumber.replaceAll('-', ''), v.birthdate.replaceAll('-', ''));
      await beat();
      await voter.setPin('7391');
      await voter.waitUntilSignedUp();
      await beat();
      mark(`voter ${i + 1} signed up`);
    }
    await operatorPage.goto(`${server.baseUrl}/operator/prepare`);
    await expect(
      operatorPage.locator('summary').filter({ hasText: '4. Phone sign-ups' }),
    ).toContainText(`${voterCount} of 20`);
    await beat();

    // ---- 4. Confirm clock, open voting ----
    mark('confirming clock and opening voting');
    await operatorPage.goto(`${server.baseUrl}/operator/run`);
    await operatorPage.getByRole('button', { name: 'Time is correct', exact: true }).click();
    await beat();
    await operatorPage.goto(`${server.baseUrl}/operator/prepare`);
    await operatorPage.getByRole('button', { name: 'Open voting', exact: true }).click();
    await operatorPage.getByRole('dialog').getByRole('button', { name: 'Open voting' }).click();
    await beat();

    // ---- 5. Start the position ----
    mark('starting the position');
    await operatorPage.goto(`${server.baseUrl}/operator/run`);
    await operatorPage.getByRole('button', { name: 'Start voting' }).click();
    await expect(operatorPage.getByText(`0 of ${voterCount} have voted`)).toBeVisible();
    await beat();
    await beat();

    // ---- 6. Voters cast ballots ----
    // Enough votes for the first nominee to win stage 1 outright.
    const winVotes = Math.ceil((voterCount * 2) / 3);
    let firstCode = '';
    for (let i = 0; i < voterCount; i++) {
      const { voter } = phones[i];
      mark(`voter ${i + 1} voting`);
      await voter.unlock('7391');
      await voter.waitForBallot();
      await beat();
      await voter.choose(i < winVotes ? 0 : 1);
      await beat();
      const receipt = await voter.send();
      if (i === 0) firstCode = receipt.inclusionCode;
      await beat(); // linger on the receipt QR
      await voter.dismissReceipt();
      await beat();
    }

    await expect(operatorPage.getByText(`${voterCount} of ${voterCount} have voted`)).toBeVisible();
    await beat();

    // ---- 7. Close, count, publish ----
    mark('closing voting');
    await operatorPage.getByRole('button', { name: 'Close voting' }).click();
    const publish = operatorPage.getByRole('button', { name: 'Publish', exact: true });
    await expect(publish).toBeEnabled({ timeout: 30_000 });
    await beat();
    await beat();
    mark('publishing');
    await publish.click();
    await expect(operatorPage.getByRole('heading', { name: 'All positions done' })).toBeVisible();
    await beat();

    // ---- 8. Public results and venue display ----
    mark('public results');
    for (const name of ['results', 'display']) {
      await page.goto(`${server.baseUrl}/${name}`);
      await expect(page.getByText(/is elected/)).toBeVisible();
      await beat();
      await beat();
    }

    // ---- 9. Check a receipt ----
    mark('checking a receipt');
    await operatorPage.goto(`${server.baseUrl}/operator/verify`);
    await operatorPage.getByLabel('Type the code').fill(firstCode);
    await operatorPage.getByRole('button', { name: 'Check', exact: true }).click();
    await expect(operatorPage.getByRole('status')).toContainText('Counted');
    await beat();
    await beat();

    // ---- 10. Audit ----
    mark('audit log');
    await operatorPage.goto(`${server.baseUrl}/operator/audit`);
    await expect(operatorPage.getByText(/Audit chain verified/)).toBeVisible();
    await beat();
    await beat();

    mark('demo complete');
  });
});
