import { test, expect } from '../../fixtures/test.js';
import {
  consoleState,
  openElectionNow,
  reviewSession,
  seedElection,
  startSession,
} from '../../fixtures/operator.js';
import { VoterPage } from '../../pages/voter.page.js';
import { assertSecrecyInvariants } from '../../helpers/secrecy.js';

test.describe('Golden journey J-01 @p0', () => {
  test.describe.configure({ mode: 'serial' });

  test('J-01: Full small election (60 voters, 25 ballots, count, publish, display, secrecy)', async ({
    operatorPage,
    createPhone,
    page,
    server,
  }) => {
    test.setTimeout(240_000);

    const seeded = await seedElection(operatorPage, server, {
      voterCount: 60,
      nomineeCount: 3,
      s1Seconds: 120,
    });
    const { electionId, positionId } = seeded;

    // Sign-ups close when voting opens and R counts enrolled voters.
    const phones = [];
    for (let i = 0; i < 25; i++) {
      const phone = await createPhone();
      const voter = new VoterPage(phone.page, server.baseUrl);
      await voter.enroll(seeded.voters[i], '7391');
      phones.push({ context: phone.context, voter });
    }
    await openElectionNow(operatorPage, server, electionId);
    const started = await startSession(operatorPage, server, electionId, positionId, 120);
    const sessionId = started.session_id!;
    expect((await consoleState(operatorPage, server, electionId)).session?.id).toBe(sessionId);

    // Nothing is public while voting is open.
    await page.goto(`${server.baseUrl}/results`);
    await expect(page.getByText('No results published yet')).toBeVisible();

    // 17 for the first row (3*17 >= 2*25, a stage 1 win), 5 and 3 for the others.
    const codes: string[] = [];
    for (let i = 0; i < 25; i++) {
      const { context, voter } = phones[i];
      await voter.unlock('7391');
      const receipt = await voter.castBallot(i < 17 ? 0 : i < 22 ? 1 : 2);
      codes.push(receipt.inclusionCode);
      await context.close();
    }

    await operatorPage.goto(`${server.baseUrl}/operator/run`);
    await expect(operatorPage.getByText('25 of 25 have voted')).toBeVisible();
    await operatorPage.getByRole('button', { name: 'Close voting', exact: true }).click();

    // OP-25 and OP-30: checks pass and the count runs by itself; publishing is manual.
    const publish = operatorPage.getByRole('button', { name: 'Publish', exact: true });
    await expect(publish).toBeEnabled({ timeout: 30_000 });
    const checks = await operatorPage.request.get(
      `${server.baseUrl}/api/operator/elections/${electionId}/sessions/${sessionId}/reconciliation`,
    );
    expect(await checks.json()).toMatchObject({
      r1: { pass: true },
      r2: { pass: true },
      r3: { pass: true },
      flags: [],
    });
    const review = await reviewSession(operatorPage, server, electionId, sessionId);
    expect(review.counts.map((c) => c.votes).sort((a, b) => b - a)).toEqual([17, 5, 3]);
    await page.reload();
    await expect(page.getByText('No results published yet')).toBeVisible();

    await publish.click();
    await expect(operatorPage.getByRole('heading', { name: 'All positions done' })).toBeVisible();

    // VO-34: public results and venue display.
    const winner = review.counts.find((c) => c.votes === 17)!.name;
    await page.reload();
    await expect(page.getByText(`${winner} is elected`)).toBeVisible();
    for (const count of review.counts) {
      await expect(page.getByRole('row').filter({ hasText: count.name })).toContainText(
        String(count.votes),
      );
    }
    await page.goto(`${server.baseUrl}/display`);
    await expect(page.getByText(`${winner} is elected`)).toBeVisible();

    // VO-33: the operator checks a receipt; the choice is never shown.
    await operatorPage.goto(`${server.baseUrl}/operator/verify`);
    await operatorPage.getByLabel('Type the code').fill(codes[0]);
    await operatorPage.getByRole('button', { name: 'Check', exact: true }).click();
    await expect(operatorPage.getByRole('status')).toContainText('Counted: Test Position');
    for (const name of seeded.nomineeNames) {
      await expect(operatorPage.locator('body')).not.toContainText(name);
    }

    // OP-33: audit chain.
    await operatorPage.goto(`${server.baseUrl}/operator/audit`);
    await expect(operatorPage.getByText(/Audit chain verified/)).toBeVisible();
    const chainRes = await operatorPage.request.get(
      `${server.baseUrl}/api/operator/audit/chain.json`,
    );
    expect(chainRes.status()).toBe(200);
    expect((await chainRes.json()).length).toBeGreaterThan(5);

    assertSecrecyInvariants(server, { inclusionCodes: codes });
  });
});
