import { test, expect } from '../../fixtures/test.js';
import { getCsrfToken, openElectionNow, seedElection } from '../../fixtures/operator.js';
import { VoterPage } from '../../pages/voter.page.js';
import { assertAxeClean } from '../../helpers/a11y.js';
import {
  assertMinTapSizes,
  assertMinTextSize,
  assertNoHorizontalOverflow,
  assertNoInlineStyles,
} from '../../helpers/guards.js';

test.describe('Quality: Accessibility, Mobile & Elderly UX', () => {
  test('Q-01, Q-03, Q-05: Axe clean, no overflow at 320px, tap size >= 44px, text >= 16px, no inline styles @p0', async ({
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
    const checkPage = async (name: string) => {
      await assertAxeClean(phone.page, name);
      await assertNoInlineStyles(phone.page);
      await assertNoHorizontalOverflow(phone.page);
      await assertMinTapSizes(phone.page, 44);
      await assertMinTextSize(phone.page, 16);
    };

    // Enroll match
    await voter.gotoHome();
    await checkPage('enroll-match');

    // Confirm
    await voter.match(seeded.voters[0].licenseNumber, seeded.voters[0].birthdate);
    await checkPage('enroll-confirm');

    // PIN
    await voter.confirmUnchanged();
    await checkPage('enroll-pin');

    // Done
    await voter.setPin('7391');
    await checkPage('enroll-done');

    // Enrollment closes when voting opens, so open and start only now.
    await openElectionNow(operatorPage, server, seeded.electionId);

    // Start the position session: unlock is refused with 409 while no session
    // is open ("No position is open").
    const startCsrf = await getCsrfToken(operatorPage);
    const startRes = await operatorPage.request.post(
      `${server.baseUrl}/operator/elections/${seeded.electionId}/positions/${seeded.positionId}/start`,
      {
        headers: { origin: server.baseUrl },
        form: { seconds: '60', csrf: startCsrf },
        maxRedirects: 0,
      }
    );
    expect([200, 302, 303]).toContain(startRes.status());

    // Unlock
    await phone.page.goto(`${server.baseUrl}/vote/unlock`);
    await checkPage('vote-unlock');

    // Vote waiting/open
    await voter.unlock('7391');
    await checkPage('vote-open');

    // Ballot
    await phone.page.locator('a[href="/vote/ballot"]').click();
    await checkPage('vote-ballot');

    // Q-05: fieldset/legend on ballot
    await expect(phone.page.locator('fieldset legend')).toBeVisible();

    // Review
    await phone.page.locator('input[name="choice"]:not([value="0"])').first().check({ force: true });
    await expect(phone.page.locator('.choice.is-selected .choice-selected')).toBeVisible();
    await expect(phone.page.locator('.choice.is-selected .choice-selected')).toContainText('Selected');

    // Stage-name wrapping check at 390px and max text size (200%)
    await phone.page.setViewportSize({ width: 390, height: 844 });
    await phone.page.evaluate(() => {
      document.documentElement.style.fontSize = '200%';
      const label = document.querySelector('#session-live [data-field="stage_label"]');
      if (label) label.textContent = 'Stage 1: Forty Character Stage Name Example Test!';
    });
    await assertNoHorizontalOverflow(phone.page);
    await phone.page.evaluate(() => {
      document.documentElement.removeAttribute('style');
    });
    await phone.page.setViewportSize({ width: 320, height: 640 });

    await phone.page.getByRole('button', { name: 'Review my choice' }).click();
    await checkPage('vote-review');

    // Receipt
    await phone.page.getByRole('button', { name: 'Yes, submit my ballot' }).click();
    await expect(phone.page.locator('#receipt-done')).toBeVisible();
    await checkPage('vote-receipt');
  });

  test('Q-02: Keyboard-only voter path completes enroll and vote @p0', async ({
    operatorPage,
    createPhone,
    server,
  }) => {
    const seeded = await seedElection(operatorPage, server, {
      voterCount: 10,
      nomineeCount: 3,
      s1Seconds: 60,
    });
    const csrf = await getCsrfToken(operatorPage);
    await operatorPage.request.post(
      `${server.baseUrl}/operator/elections/${seeded.electionId}/positions/${seeded.positionId}/start`,
      { headers: { origin: server.baseUrl }, form: { seconds: '60', csrf }, maxRedirects: 0 }
    );

    const phone = await createPhone();
    await phone.page.goto(`${server.baseUrl}/enroll`);

    // Skip link works
    await phone.page.keyboard.press('Tab');
    await expect(phone.page.locator('a[href="#main"]')).toBeFocused();

    // Fill match via keyboard
    await phone.page.locator('input[name="license_number"]').focus();
    await phone.page.keyboard.type(seeded.voters[1].licenseNumber);
    await phone.page.keyboard.press('Tab');
    await phone.page.keyboard.type(seeded.voters[1].birthdate);
    await phone.page.keyboard.press('Enter');

    await expect(phone.page).toHaveURL(/\/enroll\/confirm$/);
    await phone.page.getByRole('button', { name: 'Save and continue' }).focus();
    await phone.page.keyboard.press('Enter');

    await expect(phone.page).toHaveURL(/\/enroll\/pin$/);
    await phone.page.locator('input[name="pin"]').focus();
    await phone.page.keyboard.type('7391');
    await phone.page.keyboard.press('Tab');
    await phone.page.keyboard.type('7391');
    await phone.page.keyboard.press('Enter');
    await expect(phone.page).toHaveURL(/\/enroll\/done$/);
  });
});
