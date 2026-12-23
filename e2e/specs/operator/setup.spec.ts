import { test, expect } from '../../fixtures/test.js';
import { DEFAULT_OPERATOR, EvoteServer } from '../../fixtures/server.js';
import { generateRoll, rollToCsv, rollToXlsx } from '../../fixtures/roll.js';
import { getCsrfToken } from '../../fixtures/operator.js';
import { VoterPage } from '../../pages/voter.page.js';

test.describe('Operator setup flows', () => {
  test('OP-06 & OP-08: Startup clock and settings', async ({
    operatorPage,
    server,
  }) => {
    // OP-06: Start-up gate
    await operatorPage.goto(`${server.baseUrl}/operator/startup`);
    await expect(operatorPage.getByRole('heading', { level: 1 })).toContainText(/start-up/i);
    await operatorPage.getByRole('button', { name: 'Time is correct' }).click();
    await expect(operatorPage.locator('body')).toContainText(/confirmed/i);

    // OP-08: Admin settings
    await operatorPage.goto(`${server.baseUrl}/operator/settings`);
    await operatorPage.locator('input[name="s1_default_seconds"]').fill('15');
    await operatorPage.locator('input[name="s2_default_seconds"]').fill('20');
    await operatorPage.locator('input[name="approve_enrollments"]').check();
    await operatorPage.getByRole('button', { name: 'Save settings' }).click();

    await expect(operatorPage.locator('input[name="s1_default_seconds"]')).toHaveValue('15');
    await expect(operatorPage.locator('input[name="approve_enrollments"]')).toBeChecked();

    // Audit log reflects settings changes
    await operatorPage.goto(`${server.baseUrl}/operator/audit`);
    await expect(operatorPage.locator('body')).toContainText(/chain/i);
  });

  test('OP-07: Missing backup media requires typed override and resets on restart', async ({
    browser,
  }) => {
    const srv = await EvoteServer.create({ withBackupDir: false });
    try {
      const ctx = await browser.newContext({ viewport: { width: 1280, height: 800 } });
      const page = await ctx.newPage();
      await page.goto(`${srv.baseUrl}/operator/login`);
      await page.getByLabel('Username').fill(DEFAULT_OPERATOR.username);
      await page.getByLabel('Password').fill(DEFAULT_OPERATOR.password);
      await page.getByRole('button', { name: 'Sign in' }).click();
      await page.waitForURL('**/operator/elections');

      await page.goto(`${srv.baseUrl}/operator/startup`);
      await expect(page.locator('body')).toContainText(/backup/i);

      await page.locator('form[action="/operator/startup/backup-override"] input[name="reason"]').fill(
        'Spare USB pending'
      );
      await page.locator('form[action="/operator/startup/backup-override"] button').click();
      await expect(page.locator('body')).toContainText(/Spare USB pending/i);

      // Restart clears in-memory override
      await srv.restart();
      await page.goto(`${srv.baseUrl}/operator/login`);
      await page.getByLabel('Username').fill(DEFAULT_OPERATOR.username);
      await page.getByLabel('Password').fill(DEFAULT_OPERATOR.password);
      await page.getByRole('button', { name: 'Sign in' }).click();
      await page.goto(`${srv.baseUrl}/operator/startup`);
      await expect(page.locator('body')).not.toContainText(/Spare USB pending/i);
      await ctx.close();
    } finally {
      await srv.dispose();
    }
  });

  test('OP-10, OP-11, OP-13, OP-14, OP-15, OP-16, OP-17: Full UI election setup @p0', async ({
    operatorPage,
    createPhone,
    server,
  }) => {
    // Confirm startup first
    await operatorPage.goto(`${server.baseUrl}/operator/startup`);
    await operatorPage.getByRole('button', { name: 'Time is correct' }).click();

    // OP-10: Create election
    await operatorPage.goto(`${server.baseUrl}/operator/elections/new`);
    await operatorPage.locator('input[name="name"]').fill('2026 Assembly');
    await operatorPage.getByLabel('Date').fill('2026-12-07');
    await operatorPage.getByLabel('Scope').selectOption('national');
    await operatorPage.getByRole('button', { name: 'Save and continue' }).click();
    await expect(operatorPage.locator('body')).toContainText('2026 Assembly');

    const electionId = Number(operatorPage.url().match(/\/elections\/(\d+)\/setup/)?.[1]);
    expect(electionId).toBeGreaterThan(0);

    // Seed license levels on /operator/roll/references
    await operatorPage.goto(`${server.baseUrl}/operator/roll/references`);
    for (const level of ['Student', 'Non-Professional', 'Professional']) {
      await operatorPage.locator('form:has(input[value="level"]) input[name="name"]').fill(level);
      await operatorPage.locator('form:has(input[value="level"]) button').click();
    }

    // OP-11: Excel workbook preview with bad rows then commit valid roll
    const voters = generateRoll(20);
    const badVoters = voters.map((v, i) => (i === 0 ? { ...v, licenseNumber: '' } : v));
    await operatorPage.goto(`${server.baseUrl}/operator/elections/${electionId}/roll`);
    await operatorPage
      .locator(`form[action="/operator/elections/${electionId}/roll/import-xlsx/preview"] input[name="file"]`)
      .setInputFiles({
        name: 'bad.xlsx',
        mimeType: 'application/vnd.openxmlformats-officedocument.spreadsheetml.sheet',
        buffer: rollToXlsx(badVoters),
      });
    await operatorPage.getByRole('button', { name: 'Preview workbook' }).click();
    await expect(operatorPage.locator('body')).toContainText(/rejected/i);

    // Commit clean workbook
    const goodXlsx = rollToXlsx(voters);
    await operatorPage.goto(`${server.baseUrl}/operator/elections/${electionId}/roll`);
    await operatorPage
      .locator(`form[action="/operator/elections/${electionId}/roll/import-xlsx/preview"] input[name="file"]`)
      .setInputFiles({
        name: 'roll.xlsx',
        mimeType: 'application/vnd.openxmlformats-officedocument.spreadsheetml.sheet',
        buffer: goodXlsx,
      });
    await operatorPage
      .locator(`form[action="/operator/elections/${electionId}/roll/import-xlsx/preview"] input[name="confirm_new_references"]`)
      .check();
    await operatorPage.getByRole('button', { name: 'Preview workbook' }).click();
    await operatorPage
      .locator(`form[action="/operator/elections/${electionId}/roll/import-xlsx/commit"] input[name="file"]`)
      .setInputFiles({
        name: 'roll.xlsx',
        mimeType: 'application/vnd.openxmlformats-officedocument.spreadsheetml.sheet',
        buffer: goodXlsx,
      });
    await operatorPage.getByRole('button', { name: 'Commit valid rows atomically' }).click();

    // OP-14: Roll export matches
    const csvRes = await operatorPage.request.get(`${server.baseUrl}/operator/elections/${electionId}/roll.csv`);
    expect(csvRes.status()).toBe(200);
    const exportedCsv = await csvRes.text();
    expect(exportedCsv).toContain(voters[0].licenseNumber);

    // OP-15: Create position + add roll nominees + outside nominee + mark ready
    await operatorPage.goto(`${server.baseUrl}/operator/elections/${electionId}/positions`);
    await operatorPage.locator('form[action$="/positions"] input[name="title"]').fill('Chair');
    await operatorPage.locator('form[action$="/positions"] input[name="s1_seconds"]').fill('10');
    await operatorPage.locator('form[action$="/positions"] input[name="s2_seconds"]').fill('10');
    await operatorPage.locator('form[action$="/positions"] button').last().click();
    await expect(operatorPage.locator('body')).toContainText('Chair');

    await operatorPage.locator('a[href*="/nominees"]').last().click();
    await operatorPage.locator('form[action$="/nominees/roll"] button').click();
    await operatorPage.locator('form[action$="/nominees/outside"] input[name="name"]').fill('Guest Nominee');
    await operatorPage.locator('form[action$="/nominees/outside"] input[name="exception_reason"]').fill('Board invite');
    await operatorPage.locator('form[action$="/nominees/outside"] button').click();
    await expect(operatorPage.locator('body')).toContainText('Guest Nominee');
    await operatorPage.getByRole('button', { name: 'Mark position ready' }).click();

    // Start registration, import keys (OP-16), open election (OP-17)
    await operatorPage.goto(`${server.baseUrl}/operator/elections/${electionId}/setup/voters`);
    await operatorPage.getByRole('button', { name: 'Start enrollment' }).click();
    await operatorPage.goto(`${server.baseUrl}/operator/elections/${electionId}/setup/launch`);

    // OP-16: Keys and backup recipient auto-import from the server key dir
    // when the launch page loads, so the forms are replaced by badges.
    await expect(operatorPage.locator('body')).toContainText('Tally public key imported');
    await expect(operatorPage.locator('body')).toContainText('Signing key imported');
    await expect(operatorPage.locator('body')).toContainText('Backup recipient set');

    // Opening needs one enrolled phone (R counts enrolled voters), so one voter enrolls first.
    const phone = await createPhone();
    await new VoterPage(phone.page, server.baseUrl).enroll(voters[0], '7391');
    await operatorPage.goto(`${server.baseUrl}/operator/elections/${electionId}/setup/launch`);

    await operatorPage.getByRole('button', { name: 'Open voting' }).click();
    await expect(operatorPage.locator('body')).toContainText('open');

    // OP-17: Roll is frozen after open
    const csrf = await getCsrfToken(operatorPage);
    const frozenRes = await operatorPage.request.post(
      `${server.baseUrl}/operator/elections/${electionId}/roll/import-commit`,
      {
        headers: { origin: server.baseUrl },
        form: { csv: rollToCsv(voters), csrf },
        failOnStatusCode: false,
      }
    );
    expect(frozenRes.status()).toBeGreaterThanOrEqual(400);
  });
});
