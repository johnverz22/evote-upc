import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { Page } from '@playwright/test';
import { test, expect } from '../../fixtures/test.js';
import { DEFAULT_OPERATOR } from '../../fixtures/server.js';
import { openElectionNow, seedElection, startSession } from '../../fixtures/operator.js';
import { OperatorLoginPage } from '../../pages/operator-login.page.js';
import { VoterPage } from '../../pages/voter.page.js';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const SHOT_DIR = path.resolve(__dirname, '../../screenshots');

/**
 * Saves a labeled screenshot of each screen of one election to e2e/screenshots/:
 *   npx playwright test screenshots --project=voter-phone
 */
test.describe('Screenshot tour of every screen', () => {
  test('captures all screens in order', async ({ server, browser }) => {
    test.setTimeout(180_000);
    fs.mkdirSync(SHOT_DIR, { recursive: true });
    const base = server.baseUrl;
    let n = 0;
    const shot = async (page: Page, label: string) => {
      // Waits out the loading state before the picture.
      await expect(page.getByText(/^(Loading|Connecting)…$/)).toHaveCount(0);
      n += 1;
      const file = `${String(n).padStart(2, '0')}-${label}.png`;
      await page.screenshot({ path: path.join(SHOT_DIR, file), fullPage: true });
    };

    const opCtx = await browser.newContext({ viewport: { width: 1280, height: 800 } });
    const op = await opCtx.newPage();
    await op.goto(`${base}/operator`);
    await expect(op.getByRole('heading', { name: 'Operator sign in' })).toBeVisible();
    await shot(op, 'operator-sign-in');
    await new OperatorLoginPage(op, base).signIn(DEFAULT_OPERATOR.username, DEFAULT_OPERATOR.password);
    await op.waitForURL('**/operator/run');
    await shot(op, 'operator-run-empty');

    const seeded = await seedElection(op, server, { voterCount: 8, nomineeCount: 3, s1Seconds: 120 });
    const tabs = async (stage: string, names: string[]) => {
      for (const name of names) {
        await op.goto(`${base}/operator/${name}`);
        await expect(op.getByRole('navigation')).toBeVisible();
        await shot(op, `operator-${name}-${stage}`);
      }
    };
    await tabs('signups', ['prepare', 'qr', 'run']);

    const phoneCtx = await browser.newContext({
      viewport: { width: 412, height: 915 },
      hasTouch: true,
      isMobile: true,
    });
    const phone = await phoneCtx.newPage();
    const voter = new VoterPage(phone, base);
    const v0 = seeded.voters[0];
    await voter.gotoHome();
    await expect(phone.getByRole('heading', { name: 'Sign up to vote' })).toBeVisible();
    await shot(phone, 'voter-sign-up');
    await voter.match(v0.licenseNumber, v0.birthdate);
    await voter.confirmUnchanged();
    await shot(phone, 'voter-confirm-and-pin');
    await voter.setPin('7391');
    await voter.waitUntilSignedUp();
    await shot(phone, 'voter-signed-up');

    await openElectionNow(op, server, seeded.electionId);
    await startSession(op, server, seeded.electionId, seeded.positionId, 120);
    await voter.waitForUnlock();
    await shot(phone, 'voter-unlock');
    await voter.unlock('7391');
    await voter.waitForBallot();
    await shot(phone, 'voter-ballot');
    await voter.choose(0);
    await voter.review();
    await shot(phone, 'voter-review');
    await phone.getByRole('button', { name: 'Send my vote' }).click();
    await expect(phone.getByRole('heading', { name: 'Your vote is in' })).toBeVisible();
    await shot(phone, 'voter-receipt');

    await op.goto(`${base}/operator/run`);
    await expect(op.getByText('1 of 1 have voted')).toBeVisible();
    await shot(op, 'operator-run-open');
    await op.getByRole('button', { name: 'Close voting' }).click();
    const publish = op.getByRole('button', { name: 'Publish', exact: true });
    await expect(publish).toBeEnabled({ timeout: 30_000 });
    await shot(op, 'operator-run-counted');
    await publish.click();
    await expect(op.getByRole('heading', { name: 'All positions done' })).toBeVisible();
    await tabs('published', ['run', 'verify', 'audit', 'print']);

    const tvCtx = await browser.newContext({ viewport: { width: 1920, height: 1080 } });
    const tv = await tvCtx.newPage();
    for (const name of ['results', 'display']) {
      await tv.goto(`${base}/${name}`);
      await expect(tv.getByText(/is elected/)).toBeVisible();
      await shot(tv, `public-${name}`);
    }

    await opCtx.close();
    await phoneCtx.close();
    await tvCtx.close();
  });
});
