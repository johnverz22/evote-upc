import { test, expect } from '../../fixtures/test.js';
import { DEFAULT_OPERATOR } from '../../fixtures/server.js';
import { getCsrfToken, openElectionNow, seedElection } from '../../fixtures/operator.js';
import { VoterPage } from '../../pages/voter.page.js';

test.describe('Journey J-04: Restart mid-session @p0', () => {
  test.describe.configure({ mode: 'serial' });
  test.use({
    guardOptions: {
      allowConsoleErrors: [
        /status of 409|ERR_CONNECTION_REFUSED|ERR_INCOMPLETE_CHUNKED_ENCODING|ERR_EMPTY_RESPONSE|EventSource/i,
      ],
    },
  });

  test('J-04: Server restart suspends session, voter sees paused, operator resumes, no double vote', async ({
    operatorPage,
    createPhone,
    server,
  }) => {
    const seeded = await seedElection(operatorPage, server, {
      voterCount: 10,
      nomineeCount: 3,
      s1Seconds: 60,
    });

    // Both phones enroll first: enrollment closes when voting opens.
    const phone0 = await createPhone();
    const voter0 = new VoterPage(phone0.page, server.baseUrl);
    await voter0.enroll(seeded.voters[0], '7391');
    const phone1 = await createPhone();
    const voter1 = new VoterPage(phone1.page, server.baseUrl);
    await voter1.enroll(seeded.voters[1], '7391');
    await openElectionNow(operatorPage, server, seeded.electionId);

    const csrf = await getCsrfToken(operatorPage);
    await operatorPage.request.post(
      `${server.baseUrl}/operator/elections/${seeded.electionId}/positions/${seeded.positionId}/start`,
      { headers: { origin: server.baseUrl }, form: { seconds: '60', csrf }, maxRedirects: 0 }
    );

    // Voter 0 casts a ballot before restart
    await voter0.unlock('7391');
    const receipt0 = await voter0.castBallot(0);
    expect(receipt0.inclusionCode.length).toBeGreaterThan(4);

    // Voter 1 unlocks, sees open ballot link
    await voter1.unlock('7391');
    await expect(phone1.page.locator('a[href="/vote/ballot"]')).toBeVisible();

    // Restart server mid-session
    await server.restart();

    // Operator logs back in, confirms startup clock, and resumes suspended session
    await operatorPage.goto(`${server.baseUrl}/operator/login`);
    await operatorPage.getByLabel('Username').fill(DEFAULT_OPERATOR.username);
    await operatorPage.getByLabel('Password').fill(DEFAULT_OPERATOR.password);
    await operatorPage.getByRole('button', { name: 'Sign in' }).click();
    await operatorPage.waitForURL('**/operator/elections');

    await operatorPage.goto(`${server.baseUrl}/operator/startup`);
    await operatorPage.getByRole('button', { name: 'Time is correct' }).click();

    await operatorPage.goto(`${server.baseUrl}/operator/elections/${seeded.electionId}/console`);
    await expect(operatorPage.locator('body')).toContainText(/suspended/i);
    await operatorPage.locator('a[href*="/resume"]').click();
    await operatorPage.locator('input[name="reason"]').fill('Power restored');
    await operatorPage.locator('input[name="seconds"]').fill('60');
    await operatorPage.getByRole('button', { name: /resume/i }).click();

    // Voter 1 re-unlocks and casts ballot
    await voter1.unlock('7391');
    const receipt1 = await voter1.castBallot(1);
    expect(receipt1.inclusionCode.length).toBeGreaterThan(4);

    // Voter 0 cannot vote twice after restart
    await voter0.unlock('7391');
    await phone0.page.goto(`${server.baseUrl}/vote/ballot`);
    await expect(phone0.page.locator('body')).toContainText(/already|recorded/i);
  });
});
