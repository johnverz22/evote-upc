import fs from 'node:fs';
import path from 'node:path';
import { test, expect } from '../../fixtures/test.js';
import { DEFAULT_KEY_PASSPHRASE } from '../../fixtures/server.js';
import { rollToXlsx, generateRoll } from '../../fixtures/roll.js';
import { VoterPage } from '../../pages/voter.page.js';

test.describe('Guided setup wizard journey J-05 @p0', () => {
  test('Steps 1-6, reloads, locked-step redirect, XLSX, QR dash-free enrollment, R=enrolled, nominee on the fly, stage names on voter notice & display', async ({
    operatorPage,
    createPhone,
    page,
    server,
  }) => {
    test.setTimeout(180_000);

    // Confirm start-up clock
    await operatorPage.goto(`${server.baseUrl}/operator/startup`);
    await operatorPage.getByRole('button', { name: 'Time is correct' }).click();

    // Seed extra license levels and districts used by generateRoll / district event
    await operatorPage.goto(`${server.baseUrl}/operator/roll/references`);
    for (const district of ['North', 'South']) {
      await operatorPage.locator('form:has(input[value="district"]) input[name="name"]').fill(district);
      await operatorPage.locator('form:has(input[value="district"]) button').click();
    }
    for (const level of ['Student', 'Non-Professional', 'Professional']) {
      await operatorPage.locator('form:has(input[value="level"]) input[name="name"]').fill(level);
      await operatorPage.locator('form:has(input[value="level"]) button').click();
    }

    // Step 1: Event details (District: North)
    await operatorPage.goto(`${server.baseUrl}/operator/elections/new`);
    await operatorPage.getByLabel('Name').fill('2026 North District Assembly');
    await operatorPage.getByLabel('Date').fill('2026-12-07');
    await operatorPage.getByLabel('Scope').selectOption('district');
    await operatorPage.locator('select[name="district"]').selectOption('North');
    await operatorPage.getByRole('button', { name: 'Save and continue' }).click();
    await expect(operatorPage).toHaveURL(/\/operator\/elections\/\d+\/setup\/positions$/);

    const electionId = Number(operatorPage.url().match(/\/elections\/(\d+)\/setup\/positions/)?.[1]);
    expect(electionId).toBeGreaterThan(0);

    // Reload mid-step on Step 1 (details) and verify saved values persist
    await operatorPage.goto(`${server.baseUrl}/operator/elections/${electionId}/setup/details`);
    await operatorPage.reload();
    await expect(operatorPage.getByLabel('Name')).toHaveValue('2026 North District Assembly');
    await expect(operatorPage.locator('select[name="district"]')).toHaveValue('North');

    // Locked-step redirect: before any position exists, steps 3-6 redirect to step 2
    for (const locked of ['requirements', 'voters', 'enrollment', 'launch']) {
      await operatorPage.goto(`${server.baseUrl}/operator/elections/${electionId}/setup/${locked}`);
      await expect(operatorPage).toHaveURL(
        new RegExp(`/operator/elections/${electionId}/setup/positions$`)
      );
    }

    // Step 2: Tick common position (Presbyter, prefilled with "District North Presbyter") + custom position
    const presbyterOption = operatorPage.locator('.option-list .option', { hasText: 'Presbyter' });
    await presbyterOption.locator('input[type="checkbox"]').check();
    await expect(presbyterOption.getByLabel('Title for Presbyter')).toHaveValue(
      'District North Presbyter'
    );
    await operatorPage.locator('input[name="custom"]').fill('Music Coordinator');
    await operatorPage.getByRole('button', { name: 'Add' }).click();

    // Reload mid-step on Step 2 and verify both positions persist
    await operatorPage.reload();
    await expect(operatorPage.locator('body')).toContainText('District North Presbyter');
    await expect(operatorPage.locator('body')).toContainText('Music Coordinator');
    await operatorPage.getByRole('link', { name: 'Continue' }).click();

    // Step 3: Requirements — reload mid-step, then save and continue
    await expect(operatorPage).toHaveURL(
      new RegExp(`/operator/elections/${electionId}/setup/requirements$`)
    );
    await operatorPage.reload();
    await expect(operatorPage.locator('body')).toContainText('District North Presbyter');
    await operatorPage.getByRole('button', { name: 'Save and continue' }).click();

    // Step 4: Voters — upload XLSX workbook, preview, commit, reload mid-step
    await expect(operatorPage).toHaveURL(
      new RegExp(`/operator/elections/${electionId}/setup/voters$`)
    );
    const voters = generateRoll(10);
    const xlsxBuffer = rollToXlsx(voters);

    await operatorPage
      .locator(`form[action="/operator/elections/${electionId}/roll/import-xlsx/preview"] input[name="file"]`)
      .setInputFiles({
        name: 'roll.xlsx',
        mimeType: 'application/vnd.openxmlformats-officedocument.spreadsheetml.sheet',
        buffer: xlsxBuffer,
      });
    await operatorPage
      .locator(
        `form[action="/operator/elections/${electionId}/roll/import-xlsx/preview"] input[name="confirm_new_references"]`
      )
      .check();
    await operatorPage.getByRole('button', { name: 'Preview workbook' }).click();
    await expect(operatorPage.locator('body')).toContainText('New');

    await operatorPage
      .locator(`form[action="/operator/elections/${electionId}/roll/import-xlsx/commit"] input[name="file"]`)
      .setInputFiles({
        name: 'roll.xlsx',
        mimeType: 'application/vnd.openxmlformats-officedocument.spreadsheetml.sheet',
        buffer: xlsxBuffer,
      });
    await operatorPage.getByRole('button', { name: 'Commit valid rows atomically' }).click();

    await operatorPage.goto(`${server.baseUrl}/operator/elections/${electionId}/setup/voters`);
    await operatorPage.reload();
    await expect(operatorPage.locator('.facts')).toContainText('10');
    await operatorPage.getByRole('link', { name: 'Continue' }).click();

    // Step 5: Enrollment — start enrollment, reload, enroll one North voter via QR URL without dashes
    await expect(operatorPage).toHaveURL(
      new RegExp(`/operator/elections/${electionId}/setup/enrollment$`)
    );
    await operatorPage.getByRole('button', { name: 'Start enrollment' }).click();
    await operatorPage.reload();
    await expect(operatorPage.locator('.qr svg')).toBeVisible();

    const qrUrl = (await operatorPage.locator('.qr code, .qr a').first().textContent())?.trim() || server.baseUrl;
    const enrollOrigin = qrUrl.startsWith('http') ? qrUrl : server.baseUrl;

    // voters[0] is in North district; type license number and birth date without dashes
    const northVoter = voters[0];
    const phone = await createPhone();
    await phone.page.goto(enrollOrigin);
    await expect(phone.page).toHaveURL(/\/enroll$/);
    const voter = new VoterPage(phone.page, server.baseUrl);
    await voter.match(
      northVoter.licenseNumber.replaceAll('-', ''),
      northVoter.birthdate.replaceAll('-', '')
    );
    await voter.confirmUnchanged();
    await voter.setPin('7391');
    await expect(phone.page).toHaveURL(/\/enroll\/done$/);

    // Reload Step 5 and verify enrolled count is 1 of 10
    await operatorPage.reload();
    await expect(operatorPage.locator('#enrollment-counts')).toContainText('1 of 10');
    await operatorPage.getByRole('link', { name: 'Continue' }).click();

    // Step 6: Launch — check readiness checklist links resolve
    await expect(operatorPage).toHaveURL(
      new RegExp(`/operator/elections/${electionId}/setup/launch$`)
    );
    const checkLinks = operatorPage.locator('.checklist a');
    const linkCount = await checkLinks.count();
    expect(linkCount).toBeGreaterThan(0);
    for (let i = 0; i < linkCount; i++) {
      const href = await checkLinks.nth(i).getAttribute('href');
      expect(href).toBeTruthy();
      if (href!.startsWith('#')) {
        await expect(operatorPage.locator(href!)).toBeAttached();
      } else {
        const res = await operatorPage.request.get(`${server.baseUrl}${href}`);
        expect(res.status()).toBe(200);
      }
    }

    // Import keys and backup recipient
    const pubKey = fs.readFileSync(path.join(server.keyDir, 'election.pub'), 'utf8').trim();
    const fp = fs.readFileSync(path.join(server.keyDir, 'election.fingerprint'), 'utf8').trim();
    const sigKey = fs.readFileSync(path.join(server.keyDir, 'signing.pub'), 'utf8').trim();
    const recipient = fs.readFileSync(path.join(server.keyDir, 'backup.recipient'), 'utf8').trim();

    await operatorPage.locator('input[name="public_key_hex"]').fill(pubKey);
    await operatorPage.locator('input[name="expected_fingerprint"]').fill(fp);
    await operatorPage.getByRole('button', { name: 'Import public key' }).click();

    await operatorPage.locator('form[action$="/signing-key"] input[name="value"]').fill(sigKey);
    await operatorPage.getByRole('button', { name: 'Import signing key' }).click();
    await operatorPage.getByRole('link', { name: 'Back' }).click();

    await operatorPage.locator('form[action$="/backup-recipient"] input[name="value"]').fill(recipient);
    await operatorPage.getByRole('button', { name: 'Import backup recipient' }).click();
    await operatorPage.getByRole('link', { name: 'Back' }).click();

    // Edit stage names and duration, save, reload mid-step
    await operatorPage.locator('input[name="stage1_name"]').fill('First Ballot');
    await operatorPage.locator('input[name="stage2_name"]').fill('Runoff');
    await operatorPage.locator('input[name="seconds"]').fill('60');
    await operatorPage.getByRole('button', { name: 'Save' }).click();
    await operatorPage.reload();

    await expect(operatorPage.locator('input[name="stage1_name"]')).toHaveValue('First Ballot');
    await expect(operatorPage.locator('input[name="stage2_name"]')).toHaveValue('Runoff');
    await expect(operatorPage.locator('#stage-name-preview')).toContainText(
      'Stage 1: First Ballot, Stage 2: Runoff'
    );
    // R = enrolled count (1), not roll count (10)
    await expect(operatorPage.locator('#launch-plan')).toContainText('1');

    // Open voting
    await operatorPage.locator('form[action$="/open"] input[name="reason"]').fill('Wizard open');
    await operatorPage.getByRole('button', { name: 'Open voting' }).click();
    await expect(operatorPage).toHaveURL(
      new RegExp(`/operator/elections/${electionId}/console$`)
    );

    // Start first position -> Confirm nominees screen -> add roll nominee + outside nominee on the fly -> start
    await operatorPage.locator('main').getByRole('link', { name: 'Start', exact: true }).first().click();
    await expect(operatorPage.locator('body')).toContainText('Confirm nominees');
    await operatorPage.locator('form[action$="/nominees/roll"] button').first().click();
    await operatorPage.locator('form[action$="/nominees/outside"] input[name="name"]').fill('On The Fly Nominee');
    await operatorPage
      .locator('form[action$="/nominees/outside"] input[name="exception_reason"]')
      .fill('Nominated from floor');
    await operatorPage.getByRole('button', { name: 'Add outside nominee' }).click();
    await expect(operatorPage.locator('body')).toContainText('On The Fly Nominee');
    await operatorPage.getByRole('button', { name: 'Confirm nominees and start' }).click();
    await expect(operatorPage).toHaveURL(
      new RegExp(`/operator/elections/${electionId}/console$`)
    );

    // Verify stage name appears on voter notice (/vote) and venue display (/display)
    await voter.unlock('7391');
    await expect(phone.page.locator('#session-live')).toContainText('Stage 1: First Ballot');

    await page.goto(`${server.baseUrl}/display`);
    await expect(page.locator('#session-live')).toContainText('Stage 1: First Ballot');

    // Cast 1 ballot (since R = 1, 3*1 >= 2*1 -> Stage 1 direct win!) and verify R = 1 in tally
    await voter.castBallot(0);
    await operatorPage.goto(`${server.baseUrl}/operator/elections/${electionId}/console`);
    await operatorPage.locator('form[action$="/close"] button').click();

    const recHref = await operatorPage.locator('a[href*="/reconciliation"]').first().getAttribute('href');
    const sessionId = Number(recHref?.match(/\/sessions\/(\d+)\/reconciliation/)?.[1]);
    await operatorPage.goto(
      `${server.baseUrl}/operator/elections/${electionId}/sessions/${sessionId}/tally`
    );
    await operatorPage.locator('input[name="passphrase"]').fill(DEFAULT_KEY_PASSPHRASE);
    await operatorPage.getByRole('button', { name: 'Count the ballots' }).click();
    await expect(operatorPage.locator('body')).toContainText('"1":1');

    // Publish and verify stage name & nominees on /results (1 of 1 = 100% >= 2/3 -> Elected in Stage 1)
    await operatorPage.locator('form[action$="/publish"] input[name="reason"]').fill('Official count');
    await operatorPage.getByRole('button', { name: 'Publish' }).click();
    await page.goto(`${server.baseUrl}/results`);
    await expect(page.locator('body')).toContainText('Stage 1: First Ballot');
    await expect(page.locator('body')).toContainText('On The Fly Nominee');
    await expect(page.locator('body')).toContainText('Elected:');
  });
});
