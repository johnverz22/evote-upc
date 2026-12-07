import { test, expect } from '../../fixtures/test.js';
import { DEFAULT_KEY_PASSPHRASE } from '../../fixtures/server.js';
import { getCsrfToken, openElectionNow, seedElection } from '../../fixtures/operator.js';
import { VoterPage } from '../../pages/voter.page.js';

test.describe('Live Watchable Demo', () => {
  test.describe.configure({ mode: 'serial' });
  test.use({
    guardOptions: { allowConsoleErrors: [/status of 4(00|01|03|04|22)/] },
  });

  test('Full election demo: operator setup, voters cast ballots, tally, publish & venue display', async ({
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
      ballotDelayMaxSeconds: 0,
    });

    // Voters enroll on their phones first: enrollment closes when voting opens
    // and R counts enrolled voters.
    const phones = [];
    const voterPages: VoterPage[] = [];
    for (let i = 0; i < voterCount; i++) {
      const phone = await createPhone();
      const voter = new VoterPage(phone.page, server.baseUrl);
      await voter.enroll(seeded.voters[i], '7391');
      phones.push(phone);
      voterPages.push(voter);
    }
    await openElectionNow(operatorPage, server, seeded.electionId);

    // Operator starts the voting session and opens the live console
    const csrf = await getCsrfToken(operatorPage);
    await operatorPage.request.post(
      `${server.baseUrl}/operator/elections/${seeded.electionId}/positions/${seeded.positionId}/start`,
      { headers: { origin: server.baseUrl }, form: { seconds: '120', csrf }, maxRedirects: 0 }
    );
    await operatorPage.goto(`${server.baseUrl}/operator/elections/${seeded.electionId}/console`);
    await expect(operatorPage.locator('body')).toContainText(/open|turnout/i);
    await operatorPage.waitForTimeout(pauseMs);

    // Voters unlock and cast ballots on their phones
    for (let i = 0; i < voterCount; i++) {
      const choice = i < Math.ceil((voterCount * 2) / 3) ? 0 : i % 2 === 0 ? 1 : 2;
      const phone = phones[i];
      const voter = voterPages[i];
      await voter.unlock('7391');
      const receipt = await voter.castBallot(choice);
      expect(receipt.inclusionCode.length).toBeGreaterThan(4);
      await phone.page.waitForTimeout(pauseMs);
      await phone.page.locator('#receipt-done').click();
      await phone.context.close();
    }

    // Operator closes session, reconciles, tallies, and publishes
    await operatorPage.goto(`${server.baseUrl}/operator/elections/${seeded.electionId}/console`);
    await operatorPage.waitForTimeout(pauseMs);
    await operatorPage.locator('form[action$="/close"] button').click();

    const recHref = await operatorPage.locator('a[href*="/reconciliation"]').first().getAttribute('href');
    const sessionId = Number(recHref?.match(/\/sessions\/(\d+)\/reconciliation/)?.[1]);
    expect(sessionId).toBeGreaterThan(0);

    await operatorPage.goto(
      `${server.baseUrl}/operator/elections/${seeded.electionId}/sessions/${sessionId}/tally`
    );
    await operatorPage.locator('input[name="passphrase"]').fill(DEFAULT_KEY_PASSPHRASE);
    await operatorPage.getByRole('button', { name: 'Count the ballots' }).click();
    await operatorPage.waitForTimeout(pauseMs);

    await operatorPage.locator('form[action$="/publish"] input[name="reason"]').fill('Demo official count');
    await operatorPage.getByRole('button', { name: 'Publish' }).click();

    // Show venue display & public results
    await operatorPage.goto(`${server.baseUrl}/display`);
    await expect(operatorPage.locator('body')).toContainText(seeded.nomineeNames[0]);
    await operatorPage.waitForTimeout(pauseMs * 2);
    await operatorPage.goto(`${server.baseUrl}/results`);
    await expect(operatorPage.locator('body')).toContainText(seeded.nomineeNames[0]);
    await operatorPage.waitForTimeout(pauseMs * 2);
  });
});
