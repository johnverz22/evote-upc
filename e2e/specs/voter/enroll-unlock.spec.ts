import { test, expect } from '../../fixtures/test.js';
import { openElectionNow, seedElection, startSession } from '../../fixtures/operator.js';
import { VoterPage } from '../../pages/voter.page.js';

test.describe('Voter enrollment and unlock', () => {
  test('VO-01: Landing / before registration shows a clear sign-up-closed screen', async ({
    createPhone,
    server,
  }) => {
    const phone = await createPhone();
    await phone.page.goto(`${server.baseUrl}/`);
    await expect(phone.page).toHaveURL(`${server.baseUrl}/`);
    await expect(phone.page.getByRole('heading', { name: 'Sign-up is closed' })).toBeVisible();
    await expect(phone.page.locator('body')).toContainText(/helper|updates by itself/i);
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
      await voter.gotoHome();
      await expect(phone.page.getByRole('heading', { name: 'Sign up to vote' })).toBeVisible();

      // VO-03: Wrong license, wrong birthdate, unknown license -> identical generic error
      await voter.match('UNKNOWN-999999', v0.birthdate);
      await expect(phone.page.getByRole('alert')).toBeVisible();
      const errUnknown = await phone.page.getByRole('alert').textContent();

      await voter.match(v0.licenseNumber, '1900-01-01');
      await expect(phone.page.getByRole('alert')).toBeVisible();
      const errBadDate = await phone.page.getByRole('alert').textContent();
      expect(errBadDate).toBe(errUnknown);

      // VO-04: Lowercase + spaces in license still matches (VO-02)
      await voter.match(`  ${v0.licenseNumber.toLowerCase()}  `, v0.birthdate);
      await voter.confirmUnchanged();
      await expect(phone.page.locator('input[name="first_name"]')).toHaveValue(v0.firstName);

      // VO-05: 5 bad attempts on v1 license -> cool-off, while another license still works
      const phone2 = await createPhone();
      const voter2 = new VoterPage(phone2.page, server.baseUrl);
      await voter2.gotoHome();
      for (let i = 0; i < 5; i++) {
        await voter2.match(v1.licenseNumber, '1900-01-01');
        await expect(phone2.page.getByRole('alert')).toBeVisible();
      }
      await expect(phone2.page.locator('body')).toContainText(/wait|too many|try again/i);

      // Different license from same context still works (until per-IP limit)
      await voter2.gotoHome();
      await voter2.match(seeded.voters[2].licenseNumber, seeded.voters[2].birthdate);
      await voter2.confirmUnchanged();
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
      await voter.gotoHome();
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
        await expect(phone.page.getByRole('alert')).toContainText(/PIN/i);
        await expect(phone.page.getByRole('heading', { name: 'Is this you?' })).toBeVisible();
      }

      // VO-09: Mismatch
      await voter.setPin('7391', '7392');
      await expect(phone.page.getByRole('alert')).toBeVisible();

      // VO-10: Valid PIN -> enrolled, cookie HttpOnly & SameSite=Strict
      await voter.setPin('7391');
      await voter.waitUntilSignedUp();
      const cookies = await phone.context.cookies();
      const voterCookie = cookies.find((c) => c.httpOnly && c.sameSite === 'Strict');
      expect(voterCookie, 'Voter cookie must be HttpOnly and SameSite=Strict').toBeDefined();

      // VO-12: Second enrollment for the same voter refused
      const phone2 = await createPhone();
      const voter2 = new VoterPage(phone2.page, server.baseUrl);
      await voter2.gotoHome();
      await voter2.match(v0.licenseNumber, v0.birthdate);
      await voter2.confirmUnchanged();
      await voter2.setPin('7391');
      await expect(phone2.page.locator('body')).toContainText(/operator/i);
      await expect(phone2.page.locator('body')).toContainText(/already has an enrolled device/i);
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
    await voter.gotoHome();
    await voter.match(v0.licenseNumber, v0.birthdate);
    await voter.confirmUnchanged();

    await phone.page.locator('details summary', { hasText: 'Something is wrong' }).click();
    await phone.page.locator('input[name="first_name"]').fill('CorrectedName');
    await phone.page.getByRole('button', { name: 'Save corrections', exact: true }).click();
    await expect(phone.page.getByRole('status')).toContainText('Saved');
    await voter.setPin('7391');
    await voter.waitUntilSignedUp();

    // Operator sees the correction and approves it with a typed reason.
    await operatorPage.goto(`${server.baseUrl}/operator/prepare`);
    const summary = operatorPage.locator('details > summary').filter({ hasText: '4. Phone sign-ups' }).first();
    if ((await summary.locator('..').getAttribute('open')) === null) await summary.click();
    await expect(operatorPage.locator('body')).toContainText('CorrectedName');
    await operatorPage.getByLabel('Reason (required)').fill('Checked the ID');
    await operatorPage.getByRole('button', { name: /^approve$/i }).click();
    await expect
      .poll(async () => {
        const res = await operatorPage.request.get(
          `${server.baseUrl}/api/operator/elections/${seeded.electionId}/corrections`,
        );
        const rows = (await res.json()).corrections as { status: string }[];
        return rows.filter((row) => row.status === 'pending').length;
      })
      .toBe(0);
  });

  test.describe('Approval, Lockout, Revoke, and live update', () => {
    test.use({
      guardOptions: { allowConsoleErrors: [/status of 4(01|03|09|22|23)/] },
    });

    test('VO-13, VO-14, VO-15, VO-16, VO-17 & OP-18: Approval, lockout, revoke, live ballot unlock @p0', async ({
      operatorPage,
      createPhone,
      server,
    }) => {
      const seeded = await seedElection(operatorPage, server, {
        voterCount: 10,
        approveEnrollments: true,
      });
      const v0 = seeded.voters[0];
      const voterName = [v0.firstName, v0.middleName, v0.lastName].join(' ');

      const phone = await createPhone();
      const voter = new VoterPage(phone.page, server.baseUrl);
      await voter.enroll(v0, '7391');

      // VO-13: Waiting for approval, including after reload.
      await expect(phone.page.getByRole('heading', { name: 'Waiting for approval' })).toBeVisible();
      await phone.page.reload();
      await expect(phone.page.getByRole('heading', { name: 'Waiting for approval' })).toBeVisible();

      // Operator approves (OP-18). Scope to section 4: the same voter can also
      // appear as a nominee under section 2.
      await operatorPage.goto(`${server.baseUrl}/operator/prepare`);
      const summary = operatorPage.locator('details > summary').filter({ hasText: '4. Phone sign-ups' }).first();
      if ((await summary.locator('..').getAttribute('open')) === null) await summary.click();
      const signUps = operatorPage
        .locator('details')
        .filter({ has: operatorPage.locator('summary').filter({ hasText: '4. Phone sign-ups' }) });
      const row = signUps.locator('li').filter({ hasText: voterName }).first();
      await row.getByRole('button', { name: 'Approve', exact: true }).click();
      await expect
        .poll(async () => {
          const res = await operatorPage.request.get(
            `${server.baseUrl}/api/operator/elections/${seeded.electionId}/enrollments`,
          );
          const rows = (await res.json()).rows as { voter_name: string; status: string }[];
          return rows.find((r) => r.voter_name === voterName)?.status;
        })
        .toBe('active');

      // Opening is refused while an enrollment waits, and enrollment closes at open.
      await openElectionNow(operatorPage, server, seeded.electionId);
      await startSession(operatorPage, server, seeded.electionId, seeded.positionId, 180);

      // VO-15: 5 wrong PINs lock the device.
      for (let i = 0; i < 5; i++) {
        await voter.unlock('9999');
        // The app clears the field once a PIN is refused. The fifth locks the phone.
        if (i < 4) await expect(phone.page.getByLabel('PIN', { exact: true })).toHaveValue('');
      }
      await expect(phone.page.getByRole('heading', { name: 'Phone locked' })).toBeVisible();
      await phone.page.reload();
      await expect(phone.page.getByRole('heading', { name: 'Phone locked' })).toBeVisible();
      await expect(phone.page.locator('input[name="pin"]')).toHaveCount(0);

      // VO-16: Operator clears lockout from the sign-ups section.
      await operatorPage.goto(`${server.baseUrl}/operator/prepare`);
      const lockSummary = operatorPage.locator('details > summary').filter({ hasText: '4. Phone sign-ups' }).first();
      if ((await lockSummary.locator('..').getAttribute('open')) === null) await lockSummary.click();
      const lockedRow = signUps.locator('li').filter({ hasText: voterName }).first();
      await lockedRow.getByRole('button', { name: 'Unlock', exact: true }).click();
      await expect
        .poll(async () => {
          const res = await operatorPage.request.get(
            `${server.baseUrl}/api/operator/elections/${seeded.electionId}/enrollments`,
          );
          const rows = (await res.json()).rows as { voter_name: string; locked: boolean }[];
          return rows.find((r) => r.voter_name === voterName)?.locked;
        })
        .toBe(false);

      // VO-14: Voter unlocks and sees the ballot.
      await phone.page.reload();
      await voter.unlock('7391');
      await voter.waitForBallot();

      // VO-17: Operator revokes the device; the phone returns to sign-up closed.
      await operatorPage.goto(`${server.baseUrl}/operator/prepare`);
      const revokeSummary = operatorPage.locator('details > summary').filter({ hasText: '4. Phone sign-ups' }).first();
      if ((await revokeSummary.locator('..').getAttribute('open')) === null) await revokeSummary.click();
      const activeRow = signUps.locator('li').filter({ hasText: voterName }).first();
      await activeRow.getByRole('button', { name: 'Revoke', exact: true }).click();
      await expect
        .poll(async () => {
          const res = await operatorPage.request.get(
            `${server.baseUrl}/api/operator/elections/${seeded.electionId}/enrollments`,
          );
          const rows = (await res.json()).rows as { voter_name: string; status: string }[];
          return rows.find((r) => r.voter_name === voterName)?.status;
        })
        .toBe('revoked');

      await phone.page.goto(`${server.baseUrl}/`);
      await expect(phone.page.getByRole('heading', { name: 'Sign-up is closed' })).toBeVisible();
      await expect(phone.page.locator('body')).toContainText(/removed|sign up again/i);
    });
  });
});
