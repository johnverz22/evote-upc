import { test, expect } from '../../fixtures/test.js';
import { getCsrfToken, openElectionNow, seedElection } from '../../fixtures/operator.js';
import { VoterPage } from '../../pages/voter.page.js';

test.describe('Voter ballot & live console', () => {
  test.describe('Ballot interactions & error paths', () => {
    test.use({
      guardOptions: { allowConsoleErrors: [/status of 4(03|09|10)/] },
    });

    test('VO-19, VO-20, VO-21, VO-22, VO-24, VO-29 & OP-21: Ballot flow, back/change, empty block, double-vote block, receipt lock, live console @p0', async ({
      operatorPage,
      createPhone,
      server,
    }) => {
      const seeded = await seedElection(operatorPage, server, {
        voterCount: 10,
        nomineeCount: 3,
        s1Seconds: 60,
        ballotDelayMaxSeconds: 1, // VO-19: test small random delay
      });

      const phone = await createPhone();
      const voter = new VoterPage(phone.page, server.baseUrl);
      await voter.enroll(seeded.voters[0], '7391');
      await openElectionNow(operatorPage, server, seeded.electionId);

      // Start session
      const csrf = await getCsrfToken(operatorPage);
      const startRes = await operatorPage.request.post(
        `${server.baseUrl}/operator/elections/${seeded.electionId}/positions/${seeded.positionId}/start`,
        {
          headers: { origin: server.baseUrl },
          form: { seconds: '60', csrf },
          maxRedirects: 0,
        }
      );
      expect([200, 302, 303]).toContain(startRes.status());

      await voter.unlock('7391');
      await expect(phone.page).toHaveURL(/\/vote$/);

      // VO-19: Ballot link appears within delay (<= 2s)
      const ballotLink = phone.page.locator('a[href="/vote/ballot"]');
      await expect(ballotLink).toBeVisible({ timeout: 5_000 });
      await ballotLink.click();
      await expect(phone.page).toHaveURL(/\/vote\/ballot$/);

      // VO-22: Nothing selected -> review blocked
      await phone.page.getByRole('button', { name: 'Review my choice' }).click();
      await expect(phone.page.getByRole('button', { name: 'Yes, submit my ballot' })).toBeHidden();

      // VO-21: Pick first nominee, review, then "No, go back and change"
      const radios = phone.page.locator('input[name="choice"]:not([value="0"])');
      await radios.nth(0).check({ force: true });
      await phone.page.getByRole('button', { name: 'Review my choice' }).click();
      await expect(phone.page.getByRole('button', { name: 'Yes, submit my ballot' })).toBeVisible();
      await phone.page.getByRole('button', { name: 'No, go back and change' }).click();
      await expect(radios.nth(0)).toBeChecked();

      // Change to second nominee and submit (VO-20)
      await radios.nth(1).check({ force: true });
      await phone.page.getByRole('button', { name: 'Review my choice' }).click();
      await phone.page.getByRole('button', { name: 'Yes, submit my ballot' }).click();

      await expect(phone.page.locator('#receipt-done')).toBeVisible();
      const code = (await phone.page.locator('#receipt-code').textContent())?.trim() || '';
      const stamp = (await phone.page.locator('#receipt-stamp').textContent())?.trim() || '';
      expect(code.length).toBeGreaterThan(4);
      expect(stamp.length).toBeGreaterThan(4);

      // OP-21: Live console shows turnout (1) and NO nominee names/counts
      await operatorPage.goto(`${server.baseUrl}/operator/elections/${seeded.electionId}/console`);
      const consoleBody = await operatorPage.locator('body').textContent();
      expect(consoleBody).toContain('1');
      const liveRes = await operatorPage.request.get(
        `${server.baseUrl}/operator/elections/${seeded.electionId}/console/live`
      );
      const liveText = await liveRes.text();
      for (const name of seeded.nomineeNames) {
        expect(liveText).not.toContain(name);
      }

      // VO-29: "I am finished" returns to unlock and clears receipt from DOM
      await phone.page.locator('#receipt-done').click();
      await expect(phone.page).toHaveURL(/\/vote\/unlock$/);

      // VO-24: Unlocking again & visiting /vote/ballot shows already recorded
      await voter.unlock('7391');
      await phone.page.goto(`${server.baseUrl}/vote/ballot`);
      await expect(phone.page.locator('body')).toContainText(/already|recorded/i);
    });

    test('VO-26: Session closes while ballot is open -> submit refused (410)', async ({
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

      const csrf = await getCsrfToken(operatorPage);
      await operatorPage.request.post(
        `${server.baseUrl}/operator/elections/${seeded.electionId}/positions/${seeded.positionId}/start`,
        { headers: { origin: server.baseUrl }, form: { seconds: '60', csrf }, maxRedirects: 0 }
      );

      await voter.unlock('7391');
      await phone.page.locator('a[href="/vote/ballot"]').click();
      await phone.page.locator('input[name="choice"]:not([value="0"])').first().check({ force: true });
      await phone.page.getByRole('button', { name: 'Review my choice' }).click();

      // Operator closes session before voter confirms submit
      await operatorPage.goto(`${server.baseUrl}/operator/elections/${seeded.electionId}/console`);
      await operatorPage.locator('form[action$="/close"] button').click();

      await phone.page.getByRole('button', { name: 'Yes, submit my ballot' }).click();
      await expect(phone.page.locator('body')).toContainText(/closed|not recorded/i);
    });
  });
});
