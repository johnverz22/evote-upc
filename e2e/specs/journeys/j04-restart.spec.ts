import { test, expect } from '../../fixtures/test.js';
import { DEFAULT_OPERATOR } from '../../fixtures/server.js';
import { openElectionNow, seedElection, startSession } from '../../fixtures/operator.js';
import { OperatorLoginPage } from '../../pages/operator-login.page.js';
import { VoterPage } from '../../pages/voter.page.js';

test.describe('Journey J-04: Restart mid-session @p0', () => {
  test.describe.configure({ mode: 'serial' });
  test.use({
    guardOptions: {
      allowConsoleErrors: [
        /status of 4(01|09)|ERR_CONNECTION_REFUSED|ERR_INCOMPLETE_CHUNKED_ENCODING|ERR_EMPTY_RESPONSE|EventSource/i,
      ],
    },
  });

  test('J-04: Restart suspends the round, operator resumes, no double vote', async ({
    operatorPage,
    createPhone,
    server,
  }) => {
    test.setTimeout(180_000);
    const seeded = await seedElection(operatorPage, server, {
      voterCount: 10,
      nomineeCount: 3,
      s1Seconds: 120,
    });

    const phone0 = await createPhone();
    const voter0 = new VoterPage(phone0.page, server.baseUrl);
    await voter0.enroll(seeded.voters[0], '7391');
    const phone1 = await createPhone();
    const voter1 = new VoterPage(phone1.page, server.baseUrl);
    await voter1.enroll(seeded.voters[1], '7391');
    await openElectionNow(operatorPage, server, seeded.electionId);
    await startSession(operatorPage, server, seeded.electionId, seeded.positionId, 120);

    // Voter 0 votes before the restart; voter 1 is on the ballot.
    await voter0.unlock('7391');
    await voter0.castBallot(0);
    await voter0.dismissReceipt();
    await voter1.unlock('7391');
    await voter1.waitForBallot();

    await server.restart();

    // The restart ends the unlock and the operator's sign-in.
    await expect(phone1.page.getByRole('heading', { name: 'Voting is paused' })).toBeVisible({
      timeout: 30_000,
    });

    // Phone 0 must see the pause too, or it stays on "You have voted".
    await expect(phone0.page.getByRole('heading', { name: 'Voting is paused' })).toBeVisible({
      timeout: 30_000,
    });

    await operatorPage.goto(`${server.baseUrl}/operator`);
    await new OperatorLoginPage(operatorPage, server.baseUrl).signIn(
      DEFAULT_OPERATOR.username,
      DEFAULT_OPERATOR.password,
    );
    await operatorPage.waitForURL('**/operator/run');
    await expect(operatorPage.getByText(/suspended/)).toBeVisible();
    const clock = operatorPage.getByRole('button', { name: 'Time is correct', exact: true });
    await clock.click();
    await expect(clock).toBeHidden();
    await operatorPage.getByRole('button', { name: 'Resume with 1 minute' }).click();
    await expect(operatorPage.getByRole('button', { name: 'Close voting' })).toBeVisible();

    await expect(phone1.page.getByRole('heading', { name: 'Enter your PIN' })).toBeVisible({
      timeout: 30_000,
    });
    await voter1.unlock('7391');
    await voter1.castBallot(1);

    // Voter 0 cannot vote twice.
    await expect(phone0.page.getByRole('heading', { name: 'Enter your PIN' })).toBeVisible({
      timeout: 30_000,
    });
    await voter0.unlock('7391');
    await voter0.waitForBallot();
    await voter0.choose(0);
    await voter0.review();
    await phone0.page.getByRole('dialog').getByRole('button', { name: 'Send my vote' }).click();
    await expect(phone0.page.getByRole('alert')).toContainText(/already been recorded/i);
  });
});
