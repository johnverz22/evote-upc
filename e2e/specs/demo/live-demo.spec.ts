import { test, expect } from '../../fixtures/test.js';
import { openElectionNow, seedElection, startSession } from '../../fixtures/operator.js';
import { VoterPage } from '../../pages/voter.page.js';

test.describe('Live Watchable Demo', () => {
  test.describe.configure({ mode: 'serial' });
  test.use({ guardOptions: { allowConsoleErrors: [/status of 401/] } });

  test('Full election demo: setup, voting, count, publish and venue display', async ({
    operatorPage,
    createPhone,
    server,
  }) => {
    const voterCount = Number(process.env.DEMO_VOTERS ?? 4);
    const pauseMs = Number(process.env.DEMO_PAUSE_MS ?? 1500);
    test.setTimeout(240_000);

    const seeded = await seedElection(operatorPage, server, {
      voterCount: 20,
      nomineeCount: 3,
      s1Seconds: 120,
    });

    const phones = [];
    for (let i = 0; i < voterCount; i++) {
      const phone = await createPhone();
      const voter = new VoterPage(phone.page, server.baseUrl);
      await voter.enroll(seeded.voters[i], '7391');
      phones.push({ ...phone, voter });
    }
    await openElectionNow(operatorPage, server, seeded.electionId);
    await startSession(operatorPage, server, seeded.electionId, seeded.positionId, 120);
    await operatorPage.goto(`${server.baseUrl}/operator/run`);
    await expect(operatorPage.getByText(`0 of ${voterCount} have voted`)).toBeVisible();
    await operatorPage.waitForTimeout(pauseMs);

    // Two thirds or more for the first row, so stage 1 has a winner.
    for (let i = 0; i < voterCount; i++) {
      const { page, context, voter } = phones[i];
      await voter.unlock('7391');
      await voter.castBallot(i < Math.ceil((voterCount * 2) / 3) ? 0 : 1);
      await page.waitForTimeout(pauseMs);
      await voter.dismissReceipt();
      await context.close();
    }

    await expect(operatorPage.getByText(`${voterCount} of ${voterCount} have voted`)).toBeVisible();
    await operatorPage.getByRole('button', { name: 'Close voting' }).click();
    const publish = operatorPage.getByRole('button', { name: 'Publish', exact: true });
    await expect(publish).toBeEnabled({ timeout: 30_000 });
    await operatorPage.waitForTimeout(pauseMs);
    await publish.click();
    await expect(operatorPage.getByRole('heading', { name: 'All positions done' })).toBeVisible();

    for (const name of ['display', 'results']) {
      await operatorPage.goto(`${server.baseUrl}/${name}`);
      await expect(operatorPage.getByText(/is elected/)).toBeVisible();
      await operatorPage.waitForTimeout(pauseMs * 2);
    }
  });
});
