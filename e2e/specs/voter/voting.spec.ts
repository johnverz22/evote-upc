import { test, expect } from '../../fixtures/test.js';
import { openElectionNow, seedElection, startSession } from '../../fixtures/operator.js';
import { VoterPage } from '../../pages/voter.page.js';

test.describe('Voter ballot & live console', () => {
  test.describe('Ballot interactions & error paths', () => {
    test.use({
      guardOptions: { allowConsoleErrors: [/status of 4(01|03|09|10)/] },
    });

    test('VO-19, VO-20, VO-21, VO-22, VO-24, VO-29 & OP-21: Ballot flow, change, double-vote block, receipt, live console @p0', async ({
      operatorPage,
      createPhone,
      server,
    }) => {
      const seeded = await seedElection(operatorPage, server, {
        voterCount: 10,
        nomineeCount: 3,
        s1Seconds: 60,
      });

      const phone = await createPhone();
      const voter = new VoterPage(phone.page, server.baseUrl);
      await voter.enroll(seeded.voters[0], '7391');
      await openElectionNow(operatorPage, server, seeded.electionId);
      await startSession(operatorPage, server, seeded.electionId, seeded.positionId, 60);

      await voter.unlock('7391');
      await voter.waitForBallot();

      // VO-22: Nothing selected -> review does not open.
      await phone.page.getByRole('button', { name: 'Continue', exact: true }).click();
      await expect(phone.page.getByText('Choose a name or Abstain first.')).toBeVisible();
      await expect(phone.page.getByRole('dialog')).toBeHidden();

      // VO-21: Pick first nominee, review, then change back before sending.
      const radios = phone.page.locator('input[name="choice"]');
      await voter.choose(0);
      await voter.review();
      await phone.page.getByRole('dialog').getByRole('button', { name: 'Change', exact: true }).click();
      await expect(radios.nth(0)).toBeChecked();

      // Change to second nominee and submit (VO-20).
      const receipt = await voter.castBallot(1);
      expect(receipt.inclusionCode.length).toBeGreaterThan(4);

      // OP-21: Live console shows turnout (1) and the public live state holds no nominee names.
      await operatorPage.goto(`${server.baseUrl}/operator/run`);
      await expect(operatorPage.locator('body')).toContainText('1 of 1 have voted');
      const liveRes = await operatorPage.request.get(`${server.baseUrl}/api/session/state`);
      expect(liveRes.status()).toBe(200);
      const liveText = await liveRes.text();
      for (const name of seeded.nomineeNames) {
        expect(liveText).not.toContain(name);
      }

      // VO-29: Done closes the receipt and returns to unlock for the same session.
      await voter.dismissReceipt();
      await voter.voteAgain();

      // VO-24: A second attempt for the same position is refused and says it was recorded.
      await voter.unlock('7391');
      await voter.waitForBallot();
      await voter.choose(0);
      await voter.review();
      await phone.page.getByRole('dialog').getByRole('button', { name: 'Send my vote' }).click();
      await expect(phone.page.getByRole('alert')).toContainText(/already been recorded/i);
    });

    test('VO-26: Session closes while ballot is open -> submission is blocked', async ({
      operatorPage,
      createPhone,
      server,
    }) => {
      const seeded = await seedElection(operatorPage, server, {
        voterCount: 10,
        nomineeCount: 3,
        s1Seconds: 60,
      });

      const phone = await createPhone();
      const voter = new VoterPage(phone.page, server.baseUrl);
      await voter.enroll(seeded.voters[0], '7391');
      await openElectionNow(operatorPage, server, seeded.electionId);
      await startSession(operatorPage, server, seeded.electionId, seeded.positionId, 60);

      await voter.unlock('7391');
      await voter.waitForBallot();
      await voter.choose(0);
      await voter.review();

      // Operator closes the session before the voter confirms.
      await operatorPage.goto(`${server.baseUrl}/operator/run`);
      await expect(operatorPage.locator('body')).toContainText('0 of 1 have voted');
      await operatorPage.getByRole('button', { name: 'Close voting', exact: true }).click();

      // Closing ends the unlock, so the ballot and its dialog leave the screen.
      await expect(phone.page.getByRole('heading', { name: 'You are signed up' })).toBeVisible();
      await expect(phone.page.getByRole('dialog')).toBeHidden();
      await expect(phone.page.getByRole('button', { name: 'Send my vote' })).toBeHidden();
    });
  });
});
