import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { Page } from '@playwright/test';
import { test, expect } from '../../fixtures/test.js';
import { DEFAULT_KEY_PASSPHRASE, DEFAULT_OPERATOR, EvoteServer } from '../../fixtures/server.js';
import { getCsrfToken, openElectionNow, seedElection } from '../../fixtures/operator.js';
import { VoterPage } from '../../pages/voter.page.js';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const SHOT_DIR = path.resolve(__dirname, '../../screenshots');

/**
 * Walks every operator, voter and public page of a full election and saves a
 * labeled screenshot of each to e2e/screenshots/. Run with:
 *   npx playwright test screenshots --project=voter-phone
 */
test.describe('Screenshot tour of every page', () => {
  test('captures all pages in order', async ({ server, browser }) => {
    test.setTimeout(300_000);
    fs.mkdirSync(SHOT_DIR, { recursive: true });

    let n = 0;
    const shot = async (page: Page, label: string) => {
      n += 1;
      const file = `${String(n).padStart(2, '0')}-${label}.png`;
      await page.screenshot({ path: path.join(SHOT_DIR, file), fullPage: true });
    };
    const shotIfOk = async (page: Page, url: string, label: string) => {
      const res = await page.goto(url);
      if (res && res.status() === 200) await shot(page, label);
    };

    // ---- Operator desktop context ----
    const opCtx = await browser.newContext({ viewport: { width: 1280, height: 800 } });
    const op = await opCtx.newPage();
    const base = server.baseUrl;

    await op.goto(`${base}/operator/login`);
    await shot(op, 'operator-login');
    await op.getByLabel('Username').fill(DEFAULT_OPERATOR.username);
    await op.getByLabel('Password').fill(DEFAULT_OPERATOR.password);
    await op.getByRole('button', { name: 'Sign in' }).click();
    await op.waitForURL('**/operator/elections');
    await shot(op, 'operator-elections-list');

    await op.goto(`${base}/operator/startup`);
    await shot(op, 'operator-startup');
    await op.getByRole('button', { name: 'Time is correct' }).click();

    await op.goto(`${base}/operator/settings`);
    await shot(op, 'operator-settings');
    await op.goto(`${base}/operator/audit`);
    await shot(op, 'operator-audit-early');
    await op.goto(`${base}/operator/elections/new`);
    await shot(op, 'operator-setup-new');

    // Full seeded election (roll, position, nominees, enrollment, keys, launch).
    const seeded = await seedElection(op, server, {
      voterCount: 8,
      nomineeCount: 3,
      s1Seconds: 120,
      confirmStartup: false,
    });
    const { electionId, positionId } = seeded;

    // Setup wizard step pages (election is in "registration", so all render).
    for (const [step, label] of [
      ['details', 'operator-setup-details'],
      ['positions', 'operator-setup-positions'],
      ['requirements', 'operator-setup-requirements'],
      ['voters', 'operator-setup-voters'],
      ['enrollment', 'operator-setup-enrollment'],
      ['launch', 'operator-setup-launch'],
    ] as const) {
      await op.goto(`${base}/operator/elections/${electionId}/setup/${step}`);
      await shot(op, label);
    }
    await op.goto(`${base}/operator/elections/${electionId}/setup/qr`);
    await shot(op, 'operator-setup-qr');

    await op.goto(`${base}/operator/elections/${electionId}/positions`);
    await shot(op, 'operator-positions');
    await op.goto(`${base}/operator/elections/${electionId}/positions/${positionId}/nominees`);
    await shot(op, 'operator-position-nominees');
    await op.goto(`${base}/operator/elections/${electionId}/roll`);
    await shot(op, 'operator-roll');
    await op.goto(`${base}/operator/roll/references`);
    await shot(op, 'operator-roll-references');
    await op.goto(`${base}/operator/elections/${electionId}/corrections`);
    await shot(op, 'operator-corrections');
    await op.goto(`${base}/operator/elections/${electionId}/enrollments`);
    await shot(op, 'operator-enrollments');
    await op.goto(`${base}/operator/elections/${electionId}/console`);
    await shot(op, 'operator-console');
    await op.goto(`${base}/operator/elections/${electionId}/print`);
    await shot(op, 'operator-print');
    await op.goto(`${base}/operator/elections/${electionId}/results`);
    await shot(op, 'operator-results-overview');

    // ---- Voter phone context ----
    const phoneCtx = await browser.newContext({
      viewport: { width: 412, height: 915 },
      hasTouch: true,
      isMobile: true,
    });
    const phone = await phoneCtx.newPage();
    const voter = new VoterPage(phone, base);
    const v0 = seeded.voters[0];

    await phone.goto(`${base}/`);
    await expect(phone).toHaveURL(/\/enroll$/);
    await shot(phone, 'voter-enroll-match');
    await voter.match(v0.licenseNumber, v0.birthdate);
    await expect(phone).toHaveURL(/\/enroll\/confirm$/);
    await shot(phone, 'voter-enroll-confirm');
    await voter.confirmUnchanged();
    await shot(phone, 'voter-enroll-pin');
    await voter.setPin('7391');
    await expect(phone).toHaveURL(/\/enroll\/done$/);
    await shot(phone, 'voter-enroll-done');

    // ---- Open election and start the voting session ----
    await openElectionNow(op, server, electionId);
    await op.goto(
      `${base}/operator/elections/${electionId}/positions/${positionId}/start`
    );
    await shot(op, 'operator-session-start');
    const csrf = await getCsrfToken(op);
    const startRes = await op.request.post(
      `${base}/operator/elections/${electionId}/positions/${positionId}/start`,
      {
        headers: { origin: base },
        form: { seconds: '120', csrf },
        maxRedirects: 0,
      }
    );
    expect([200, 302, 303]).toContain(startRes.status());

    // ---- Voter unlocks and votes ----
    await phone.goto(`${base}/vote/unlock`);
    await shot(phone, 'voter-unlock');
    await voter.unlock('7391');
    await expect(phone).toHaveURL(/\/vote$/);
    await shot(phone, 'voter-vote');
    await phone.locator('a[href="/vote/ballot"]').click();
    await expect(phone).toHaveURL(/\/vote\/ballot$/);
    await shot(phone, 'voter-ballot');
    await phone.locator('input[name="choice"]:not([value="0"])').nth(0).check({ force: true });
    await phone.getByRole('button', { name: 'Review my choice' }).click();
    await expect(
      phone.getByRole('button', { name: 'Yes, submit my ballot' })
    ).toBeVisible();
    await shot(phone, 'voter-ballot-review');
    await phone.getByRole('button', { name: 'Yes, submit my ballot' }).click();
    await expect(phone.locator('#receipt-done')).toBeVisible();
    await shot(phone, 'voter-receipt');

    // ---- Operator: live console, close, reconcile, tally, publish ----
    await op.goto(`${base}/operator/elections/${electionId}/console`);
    await shot(op, 'operator-console-live');
    await op.locator('form[action$="/close"] button').click();

    const recHref = await op
      .locator('a[href*="/reconciliation"]')
      .first()
      .getAttribute('href');
    const sessionId = Number(recHref?.match(/\/sessions\/(\d+)\/reconciliation/)?.[1]);
    expect(sessionId).toBeGreaterThan(0);

    await shotIfOk(
      op,
      `${base}/operator/elections/${electionId}/sessions/${sessionId}/extend`,
      'operator-session-extend'
    );
    await shotIfOk(
      op,
      `${base}/operator/elections/${electionId}/sessions/${sessionId}/resume`,
      'operator-session-resume'
    );

    await op.goto(
      `${base}/operator/elections/${electionId}/sessions/${sessionId}/reconciliation`
    );
    await shot(op, 'operator-reconciliation');
    await op.getByRole('button', { name: 'Run again' }).click();

    await op.goto(
      `${base}/operator/elections/${electionId}/sessions/${sessionId}/tally`
    );
    await shot(op, 'operator-tally');
    await op.locator('input[name="passphrase"]').fill(DEFAULT_KEY_PASSPHRASE);
    await op.getByRole('button', { name: 'Count the ballots' }).click();
    await op.locator('form[action$="/publish"] input[name="reason"]').fill('Official count');
    await op.getByRole('button', { name: 'Publish' }).click();

    await op.goto(`${base}/operator/audit`);
    await shot(op, 'operator-audit-final');

    // ---- Public pages ----
    const pubCtx = await browser.newContext({ viewport: { width: 1280, height: 800 } });
    const pub = await pubCtx.newPage();
    await pub.goto(`${base}/results`);
    await shot(pub, 'public-results');
    await pub.goto(`${base}/results/${sessionId}/ballots`);
    await shot(pub, 'public-published-ballots');
    await pub.goto(`${base}/results/${sessionId}/check`);
    await shot(pub, 'public-receipt-check');

    const tvCtx = await browser.newContext({ viewport: { width: 1920, height: 1080 } });
    const tv = await tvCtx.newPage();
    await tv.goto(`${base}/display`);
    await shot(tv, 'venue-display');
    await tv.goto(`${base}/results`);
    await shot(tv, 'venue-results');

    await opCtx.close();
    await phoneCtx.close();
    await pubCtx.close();
    await tvCtx.close();
  });
});
