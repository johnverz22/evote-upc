import { test, expect } from '../../fixtures/test.js';
import { openElectionNow, seedElection, startSession } from '../../fixtures/operator.js';
import { VoterPage } from '../../pages/voter.page.js';
import { assertAxeClean } from '../../helpers/a11y.js';
import {
  assertMinTapSizes,
  assertMinTextSize,
  assertNoHorizontalOverflow,
  assertNoInlineStyles,
} from '../../helpers/guards.js';

test.describe('Quality: Accessibility, Mobile & Elderly UX', () => {
  test.use({ guardOptions: { allowConsoleErrors: [/status of 401/] } });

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

    // Sign-up
    await voter.gotoHome();
    await expect(phone.page.getByRole('heading', { name: 'Sign up to vote' })).toBeVisible();
    await checkPage('sign-up');

    // Confirm and PIN share one screen
    await voter.match(seeded.voters[0].licenseNumber, seeded.voters[0].birthdate);
    await voter.confirmUnchanged();
    await checkPage('confirm-and-pin');

    await voter.setPin('7391');
    await voter.waitUntilSignedUp();
    await checkPage('signed-up');

    // Sign-ups close when voting opens, so open and start only now.
    await openElectionNow(operatorPage, server, seeded.electionId);
    await startSession(operatorPage, server, seeded.electionId, seeded.positionId, 60);

    await voter.waitForUnlock();
    await checkPage('unlock');
    await voter.unlock('7391');
    await voter.waitForBallot();
    await checkPage('ballot');

    // Q-05: the choices are one named group.
    await expect(phone.page.getByRole('group', { name: 'Choose one' })).toBeVisible();

    await voter.choose(0);
    await expect(phone.page.getByText('✓ Selected').filter({ visible: true })).toHaveCount(1);

    // Long heading at 390px and 200% text.
    await phone.page.setViewportSize({ width: 390, height: 844 });
    await phone.page.evaluate(() => {
      document.documentElement.style.fontSize = '200%';
      const heading = document.querySelector('h1');
      if (heading) heading.textContent = 'Stage 1: Forty Character Stage Name Example Test!';
    });
    await assertNoHorizontalOverflow(phone.page);
    await phone.page.evaluate(() => {
      document.documentElement.removeAttribute('style');
    });
    await phone.page.setViewportSize({ width: 320, height: 640 });

    await voter.review();
    await checkPage('review');

    await phone.page.getByRole('button', { name: 'Send my vote' }).click();
    await expect(phone.page.getByRole('heading', { name: 'Your vote is in' })).toBeVisible();
    await checkPage('receipt');
  });

  test('Q-02: Keyboard-only voter path completes sign-up and vote @p0', async ({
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
    const { page } = phone;
    const heading = (name: string) => page.getByRole('heading', { name });
    await page.goto(`${server.baseUrl}/`);

    await page.getByLabel(/License number/).focus();
    await page.keyboard.type(seeded.voters[1].licenseNumber);
    await page.keyboard.press('Tab');
    await page.keyboard.type(seeded.voters[1].birthdate);
    await page.keyboard.press('Enter');

    // Focus moves to each new screen's heading.
    await expect(heading('Is this you?')).toBeFocused();
    await page.locator('input[name="pin"]').focus();
    await page.keyboard.type('7391');
    await page.keyboard.press('Tab');
    await page.keyboard.type('7391');
    await page.keyboard.press('Enter');
    await expect(heading('You are signed up')).toBeVisible();

    await openElectionNow(operatorPage, server, seeded.electionId);
    await startSession(operatorPage, server, seeded.electionId, seeded.positionId, 60);

    await expect(heading('Enter your PIN')).toBeVisible();
    await page.getByLabel('PIN', { exact: true }).focus();
    await page.keyboard.type('7391');
    await page.keyboard.press('Enter');

    await expect(heading('Test Position')).toBeFocused();
    await page.keyboard.press('Tab');
    await page.keyboard.press('Space');
    await expect(page.locator('input[name="choice"]').first()).toBeChecked();
    await page.keyboard.press('Tab');
    await page.keyboard.press('Enter');

    // The dialog opens on "Change"; sending needs a deliberate move.
    await expect(page.getByRole('button', { name: 'Change', exact: true })).toBeFocused();
    await page.keyboard.press('Shift+Tab');
    await page.keyboard.press('Enter');
    await expect(heading('Your vote is in')).toBeFocused();
  });
});
