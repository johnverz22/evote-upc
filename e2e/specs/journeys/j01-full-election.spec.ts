import { test, expect } from '../../fixtures/test.js';
import { DEFAULT_KEY_PASSPHRASE } from '../../fixtures/server.js';
import { getCsrfToken, openElectionNow, seedElection } from '../../fixtures/operator.js';
import { VoterPage } from '../../pages/voter.page.js';
import { assertSecrecyInvariants } from '../../helpers/secrecy.js';

test.describe('Golden journey J-01 @p0', () => {
  test.describe.configure({ mode: 'serial' });
  test.use({
    guardOptions: { allowConsoleErrors: [/status of 4(00|01|03|22)/] },
  });

  test('J-01: Full small election (60 voters, 25 ballots, tally, publish, display, secrecy)', async ({
    operatorPage,
    createPhone,
    server,
  }) => {
    test.setTimeout(240_000);

    const seeded = await seedElection(operatorPage, server, {
      voterCount: 60,
      nomineeCount: 3,
      s1Seconds: 120,
    });

    // Enrollment closes when voting opens and R counts enrolled voters, so the
    // 25 voters enroll first, then voting opens.
    const voterPages: VoterPage[] = [];
    const phones = [];
    for (let i = 0; i < 25; i++) {
      const phone = await createPhone();
      const voter = new VoterPage(phone.page, server.baseUrl);
      await voter.enroll(seeded.voters[i], '7391');
      phones.push(phone);
      voterPages.push(voter);
    }
    await openElectionNow(operatorPage, server, seeded.electionId);

    const csrf = await getCsrfToken(operatorPage);
    const startRes = await operatorPage.request.post(
      `${server.baseUrl}/operator/elections/${seeded.electionId}/positions/${seeded.positionId}/start`,
      { headers: { origin: server.baseUrl }, form: { seconds: '120', csrf }, maxRedirects: 0 }
    );
    expect([200, 302, 303]).toContain(startRes.status());

    // 25 voters enroll and cast ballots (above 20-ballot batch threshold):
    // 17 for nominee 0 (3*17 = 51 >= 2*25 = 50 -> Stage 1 direct win!), 5 for nominee 1, 3 for nominee 2
    const receipts: { inclusionCode: string; stamp: string }[] = [];
    for (let i = 0; i < 25; i++) {
      const choice = i < 17 ? 0 : i < 22 ? 1 : 2;
      const phone = phones[i];
      const voter = voterPages[i];
      await voter.unlock('7391');
      const receipt = await voter.castBallot(choice);
      expect(receipt.inclusionCode.length).toBeGreaterThan(4);
      expect(receipt.stamp.length).toBeGreaterThan(4);
      receipts.push(receipt);
      // Close context immediately so we don't hold 25 contexts open
      await phone.context.close();
    }

    // Operator closes session
    await operatorPage.goto(`${server.baseUrl}/operator/elections/${seeded.electionId}/console`);
    await operatorPage.locator('form[action$="/close"] button').click();

    // Find session ID from console or tally link
    const recHref = await operatorPage.locator('a[href*="/reconciliation"]').first().getAttribute('href');
    const sessionId = Number(recHref?.match(/\/sessions\/(\d+)\/reconciliation/)?.[1]);
    expect(sessionId).toBeGreaterThan(0);

    // OP-25: Reconciliation passes
    await operatorPage.goto(
      `${server.baseUrl}/operator/elections/${seeded.electionId}/sessions/${sessionId}/reconciliation`
    );
    await operatorPage.getByRole('button', { name: 'Run again' }).click();
    await expect(operatorPage.locator('body')).toContainText(/25/);

    // OP-26 & OP-27: Tally (wrong passphrase refused, right passphrase succeeds with Stage 1 winner)
    await operatorPage.goto(
      `${server.baseUrl}/operator/elections/${seeded.electionId}/sessions/${sessionId}/tally`
    );
    await operatorPage.locator('input[name="passphrase"]').fill('wrong-passphrase-1234');
    await operatorPage.getByRole('button', { name: 'Count the ballots' }).click();
    await expect(operatorPage.locator('body')).toContainText(/passphrase|incorrect|wrong|failed/i);
    await operatorPage.getByRole('link', { name: 'Back' }).click();

    await operatorPage.locator('input[name="passphrase"]').fill(DEFAULT_KEY_PASSPHRASE);
    await operatorPage.getByRole('button', { name: 'Count the ballots' }).click();
    // Tally table is sorted most votes first: 17, 5, 3 for the three choices.
    const tallyRows = operatorPage.locator('table tbody tr');
    await expect(tallyRows.nth(0)).toContainText('17');
    await expect(tallyRows.nth(1)).toContainText('5');
    await expect(tallyRows.nth(2)).toContainText('3');
    const winnerName =
      (await tallyRows.nth(0).locator('td').first().textContent())?.trim() || '';
    expect(winnerName.length).toBeGreaterThan(0);

    // OP-30: Before publish, /results shows nothing; after publish, /results & /display show winner
    await operatorPage.goto(`${server.baseUrl}/results`);
    await expect(operatorPage.locator('body')).not.toContainText(winnerName);

    await operatorPage.goto(
      `${server.baseUrl}/operator/elections/${seeded.electionId}/sessions/${sessionId}/tally`
    );
    await operatorPage.locator('form[action$="/publish"] input[name="reason"]').fill('Official count');
    await operatorPage.getByRole('button', { name: 'Publish' }).click();

    // VO-34: Public results & display
    await operatorPage.goto(`${server.baseUrl}/results`);
    await expect(operatorPage.locator('body')).toContainText(winnerName);
    await operatorPage.goto(`${server.baseUrl}/display`);
    await expect(operatorPage.locator('body')).toContainText(winnerName);

    // VO-33: Receipt check
    await operatorPage.goto(`${server.baseUrl}/results/${sessionId}/check`);
    await operatorPage.locator('form[action$="/check/code"] input[name="code"]').fill(receipts[0].inclusionCode);
    await operatorPage.locator('form[action$="/check/code"] button').click();
    await expect(operatorPage.locator('body')).toContainText(/published ballot list|counted/i);

    // OP-33: Audit chain intact
    await operatorPage.goto(`${server.baseUrl}/operator/audit`);
    await expect(operatorPage.locator('body')).toContainText(/Audit chain verified/i);
    const chainRes = await operatorPage.request.get(`${server.baseUrl}/operator/audit/chain.json`);
    expect(chainRes.status()).toBe(200);
    const chain = await chainRes.json();
    expect(Array.isArray(chain)).toBe(true);
    expect(chain.length).toBeGreaterThan(5);

    // 6.4: Secrecy & integrity DB/log checks
    assertSecrecyInvariants(server, {
      inclusionCodes: receipts.map((r) => r.inclusionCode),
      nomineeNames: seeded.nomineeNames,
    });
  });
});
