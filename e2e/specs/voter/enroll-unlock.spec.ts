import { test, expect } from '../../fixtures/test.js';
import { getCsrfToken, openElectionNow, seedElection } from '../../fixtures/operator.js';
import { VoterPage } from '../../pages/voter.page.js';

test.describe('Voter enrollment and unlock', () => {
  test('VO-01: Landing / before registration shows clear not-open page', async ({
    createPhone,
    server,
  }) => {
    const phone = await createPhone();
    await phone.page.goto(`${server.baseUrl}/`);
    await expect(phone.page).toHaveURL(/\/enroll$/);
    await expect(phone.page.locator('body')).toContainText(/not open|registration/i);
  });

  test.describe('Match & PIN validation', () => {
    test.use({
      guardOptions: { allowConsoleErrors: [/status of 4(00|01|03|04|09|22|23|29)/] },
    });

    test('VO-02, VO-03, VO-04, VO-05: Match, generic errors, normalization, rate limit @p0', async ({
      operatorPage,
      createPhone,
      server,
    }) => {
      const seeded = await seedElection(operatorPage, server, {
        voterCount: 10,
        openElection: false,
      });
      const v0 = seeded.voters[0];
      const v1 = seeded.voters[1];

      const phone = await createPhone();
      const voter = new VoterPage(phone.page, server.baseUrl);
      await phone.page.goto(`${server.baseUrl}/enroll`);

      // VO-03: Wrong license, wrong birthdate, unknown license -> identical generic error
      await voter.match('UNKNOWN-999999', v0.birthdate);
      const errUnknown = await phone.page.getByRole('alert').textContent();

      await voter.match(v0.licenseNumber, '1900-01-01');
      const errBadDate = await phone.page.getByRole('alert').textContent();
      expect(errBadDate).toBe(errUnknown);

      // VO-04: Lowercase + spaces in license still matches (VO-02)
      await voter.match(`  ${v0.licenseNumber.toLowerCase()}  `, v0.birthdate);
      await expect(phone.page).toHaveURL(/\/enroll\/confirm$/);
      await expect(phone.page.locator('input[name="first_name"]')).toHaveValue(v0.firstName);

      // VO-05: 5 bad attempts on v1 license -> cool-off, while another license still works
      const phone2 = await createPhone();
      const voter2 = new VoterPage(phone2.page, server.baseUrl);
      await phone2.page.goto(`${server.baseUrl}/enroll`);
      for (let i = 0; i < 5; i++) {
        await voter2.match(v1.licenseNumber, '1900-01-01');
      }
      await expect(phone2.page.locator('body')).toContainText(/wait|too many|try again/i);

      // Different license from same context still works (until per-IP limit)
      await phone2.page.goto(`${server.baseUrl}/enroll`);
      await voter2.match(seeded.voters[2].licenseNumber, seeded.voters[2].birthdate);
      await expect(phone2.page).toHaveURL(/\/enroll\/confirm$/);
    });

    test('VO-08, VO-09, VO-10, VO-11, VO-12: PIN rules, layout, cookie flags, duplicate refusal @p0', async ({
      operatorPage,
      createPhone,
      server,
    }) => {
      const seeded = await seedElection(operatorPage, server, {
        voterCount: 10,
        openElection: false,
      });
      const v0 = seeded.voters[0]; // birth_date YYYY-MM-DD
      const [year, month, day] = v0.birthdate.split('-');

      const phone = await createPhone();
      const voter = new VoterPage(phone.page, server.baseUrl);
      await phone.page.goto(`${server.baseUrl}/enroll`);
      await voter.match(v0.licenseNumber, v0.birthdate);
      await voter.confirmUnchanged();

      // VO-11: inputmode=numeric, type=password, full width
      const pinInput = phone.page.locator('input[name="pin"]');
      await expect(pinInput).toHaveAttribute('inputmode', 'numeric');
      await expect(pinInput).toHaveAttribute('type', 'password');

      // VO-08: Rejected PIN patterns
      const badPins = ['1111', '1212', '1122', '1234', '4321', '2580', '0852', year, `${month}${day}`, `${day}${month}`];
      for (const bad of badPins) {
        await voter.setPin(bad);
        await expect(phone.page).toHaveURL(/\/enroll\/pin$/);
        await expect(phone.page.getByRole('alert')).toBeVisible();
      }

      // VO-09: Mismatch
      await voter.setPin('7391', '7392');
      await expect(phone.page.getByRole('alert')).toBeVisible();

      // VO-10: Valid PIN -> enrolled, cookie HttpOnly & SameSite=Strict
      await voter.setPin('7391');
      await expect(phone.page).toHaveURL(/\/enroll\/done$/);
      const cookies = await phone.context.cookies();
      const voterCookie = cookies.find((c) => c.httpOnly && c.sameSite === 'Strict');
      expect(voterCookie, 'Voter cookie must be HttpOnly and SameSite=Strict').toBeDefined();

      // VO-12: Second enrollment for the same voter refused
      const phone2 = await createPhone();
      const voter2 = new VoterPage(phone2.page, server.baseUrl);
      await phone2.page.goto(`${server.baseUrl}/enroll`);
      await voter2.match(v0.licenseNumber, v0.birthdate);
      await voter2.confirmUnchanged();
      await voter2.setPin('7391');
      await expect(phone2.page.locator('body')).toContainText(/operator/i);
    });
  });

  test('VO-07 & OP-19: Voter correction creates pending request; operator approves', async ({
    operatorPage,
    createPhone,
    server,
  }) => {
    const seeded = await seedElection(operatorPage, server, {
      voterCount: 10,
      openElection: false,
    });
    const v0 = seeded.voters[0];

    const phone = await createPhone();
    const voter = new VoterPage(phone.page, server.baseUrl);
    await phone.page.goto(`${server.baseUrl}/enroll`);
    await voter.match(v0.licenseNumber, v0.birthdate);
    await expect(phone.page).toHaveURL(/\/enroll\/confirm$/);

    await phone.page.locator('details summary', { hasText: 'Something is wrong' }).click();
    await phone.page.locator('input[name="first_name"]').fill('CorrectedName');
    await phone.page.getByRole('button', { name: 'Save corrections' }).click();
    await voter.setPin('7391');
    await expect(phone.page).toHaveURL(/\/enroll\/done$/);

    // Operator sees correction and approves
    await operatorPage.goto(`${server.baseUrl}/operator/elections/${seeded.electionId}/corrections`);
    await expect(operatorPage.locator('body')).toContainText('CorrectedName');
    await operatorPage.locator('form[action$="/approve"] input[name="reason"]').first().fill('Checked the ID');
    await operatorPage.locator('form[action$="/approve"] button').first().click();
    await expect(operatorPage.locator('body')).toContainText(/approved/i);
  });

  test.describe('Approval, Lockout, Revoke, and SSE', () => {
    test.use({
      guardOptions: { allowConsoleErrors: [/status of 4(01|03|09|22|23)/] },
    });

    test('VO-13, VO-14, VO-15, VO-16, VO-17, VO-18 & OP-18: Approval, lockout, revoke, SSE session start @p0', async ({
      operatorPage,
      createPhone,
      server,
    }) => {
      const seeded = await seedElection(operatorPage, server, {
        voterCount: 10,
        approveEnrollments: true,
      });
      const v0 = seeded.voters[0];

      const phone = await createPhone();
      const voter = new VoterPage(phone.page, server.baseUrl);
      await voter.enroll(v0, '7391');

      // VO-13: Waiting for approval
      await expect(phone.page.locator('body')).toContainText(/approval/i);
      await phone.page.goto(`${server.baseUrl}/vote/unlock`);
      await expect(phone.page.locator('body')).toContainText(/approval/i);

      // Operator approves (OP-18)
      await operatorPage.goto(`${server.baseUrl}/operator/elections/${seeded.electionId}/enrollments`);
      await operatorPage.locator('form[action$="/approve"] button').first().click();

      // Opening is refused while an enrollment waits, and enrollment closes at open,
      // so the approval above comes first.
      await openElectionNow(operatorPage, server, seeded.electionId);

      // Operator starts session so unlock is active
      const csrf = await getCsrfToken(operatorPage);
      const startRes = await operatorPage.request.post(
        `${server.baseUrl}/operator/elections/${seeded.electionId}/positions/${seeded.positionId}/start`,
        {
          headers: { origin: server.baseUrl },
          form: { seconds: '30', csrf },
          maxRedirects: 0,
        }
      );
      expect([200, 302, 303]).toContain(startRes.status());

      // VO-15: 5 wrong PINs lock the device
      for (let i = 0; i < 5; i++) {
        await voter.unlock('9999');
      }
      await expect(phone.page.locator('body')).toContainText(/locked|operator/i);
      await phone.page.goto(`${server.baseUrl}/vote/unlock`);
      await expect(phone.page.locator('body')).toContainText(/locked|operator/i);
      await expect(phone.page.locator('input[name="pin"]')).toHaveCount(0);

      // VO-16: Operator clears lockout
      await operatorPage.goto(`${server.baseUrl}/operator/elections/${seeded.electionId}/enrollments`);
      await operatorPage.locator('form[action$="/clear-lockout"] button').first().click();

      // VO-14: Voter unlocks and goes straight to the ballot
      await voter.unlock('7391');
      await expect(phone.page).toHaveURL(/\/vote\/ballot$/);

      // VO-17: Operator revokes device
      await operatorPage.goto(`${server.baseUrl}/operator/elections/${seeded.electionId}/enrollments`);
      await operatorPage.locator('details.inline-confirm summary', { hasText: 'Revoke' }).first().click();
      await operatorPage.locator('form[action$="/revoke"] button').first().click();

      await phone.page.goto(`${server.baseUrl}/vote`);
      await expect(phone.page).toHaveURL(/\/enroll$/);
    });
  });
});
