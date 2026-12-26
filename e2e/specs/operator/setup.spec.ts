import type { Page } from '@playwright/test';
import { expect, test } from '../../fixtures/test.js';
import { generateRoll, rollToXlsx } from '../../fixtures/roll.js';
import { confirmClockNow, seedElection } from '../../fixtures/operator.js';
import { VoterPage } from '../../pages/voter.page.js';

async function openSection(page: Page, title: string): Promise<void> {
  const summary = page.locator('details > summary').filter({ hasText: title }).first();
  const details = summary.locator('..');
  if ((await details.getAttribute('open')) === null) await summary.click();
}

async function addReference(page: Page, label: string, name: string): Promise<void> {
  const form = page
    .locator('form')
    .filter({ has: page.getByRole('button', { name: label, exact: true }) });
  await form.locator('input[name="name"]').fill(name);
  await Promise.all([
    page.waitForResponse(
      (res) => res.url().endsWith('/api/operator/references') && res.request().method() === 'POST',
    ),
    form.getByRole('button', { name: label, exact: true }).click(),
  ]);
}

async function listElection(operatorPage: Page, baseUrl: string, electionId: number) {
  const res = await operatorPage.request.get(`${baseUrl}/api/operator/elections/${electionId}`);
  expect(res.status()).toBe(200);
  return res.json();
}

test.describe('Operator setup flows', () => {
  test('OP-06 & OP-08: Startup clock and settings', async ({ operatorPage, server }) => {
    const seeded = await seedElection(operatorPage, server, {
      voterCount: 10,
      confirmStartup: false,
    });

    // OP-06: startup clock is confirmed from the banner on the Live screen.
    await operatorPage.goto(`${server.baseUrl}/operator/run`);
    await expect(operatorPage.getByText(/clock looks wrong|Check the time/)).toBeVisible();
    await operatorPage.getByRole('button', { name: 'Time is correct', exact: true }).click();
    await expect(operatorPage.getByRole('button', { name: 'Time is correct', exact: true })).toBeHidden();

    // OP-08: round names/duration and sign-up settings are edited on Prepare.
    await operatorPage.goto(`${server.baseUrl}/operator/prepare`);
    await openSection(operatorPage, '1. Event');
    await operatorPage.getByLabel('First stage name').fill('First Ballot');
    await operatorPage.getByLabel('Second stage name').fill('Runoff');
    await operatorPage.getByLabel('Minutes per round').fill('2');
    await operatorPage.getByRole('button', { name: 'Save rounds', exact: true }).click();
    await operatorPage.reload();
    await openSection(operatorPage, '1. Event');
    await expect(operatorPage.getByLabel('First stage name')).toHaveValue('First Ballot');
    await expect(operatorPage.getByLabel('Second stage name')).toHaveValue('Runoff');
    await expect(operatorPage.getByLabel('Minutes per round')).toHaveValue('2');

    await openSection(operatorPage, '4. Phone sign-ups');
    await operatorPage.getByLabel('Voter address').fill('http://192.168.50.10:8080');
    await operatorPage.getByLabel('Approve each sign-up').check();
    await operatorPage.getByRole('button', { name: 'Save', exact: true }).click();
    await expect(operatorPage.getByLabel('Approve each sign-up')).toBeChecked();

    const settings = await operatorPage.request.get(`${server.baseUrl}/api/operator/settings`);
    await expect(settings.json()).resolves.toMatchObject({
      approve_enrollments: true,
      voter_address: 'http://192.168.50.10:8080',
      s1_default_seconds: 10,
      s2_default_seconds: 10,
    });

    // Audit log shows the verified chain and the settings changes.
    await operatorPage.goto(`${server.baseUrl}/operator/audit`);
    await expect(operatorPage.getByRole('heading', { name: 'Audit log' })).toBeVisible();
    await expect(operatorPage.locator('body')).toContainText('Audit chain verified');
    await expect(operatorPage.locator('body')).toContainText('settings_updated');
    expect(seeded.electionId).toBeGreaterThan(0);
  });

  test('OP-10, OP-11, OP-13, OP-14, OP-15, OP-16, OP-17: Full UI election setup @p0', async ({
    operatorPage,
    createPhone,
    server,
  }) => {
    await confirmClockNow(operatorPage, server);

    // OP-10: Create election on Prepare.
    await operatorPage.goto(`${server.baseUrl}/operator/prepare`);
    await openSection(operatorPage, '1. Event');
    await operatorPage.getByLabel('Event name').fill('2026 Assembly');
    await operatorPage.getByLabel('Voting date').fill('2026-12-07');
    await operatorPage.getByLabel('Who votes').selectOption('national');
    await operatorPage.getByRole('button', { name: 'Save event', exact: true }).click();

    await expect
      .poll(async () => {
        const res = await operatorPage.request.get(`${server.baseUrl}/api/operator/elections`);
        return ((await res.json()).elections as unknown[]).length;
      })
      .toBe(1);
    const created = await (await operatorPage.request.get(`${server.baseUrl}/api/operator/elections`)).json();
    const electionId = Number(created.elections[0].id);
    expect(electionId).toBeGreaterThan(0);
    await expect(operatorPage.getByLabel('Event name')).toHaveValue('2026 Assembly');

    // Add license levels needed by the workbook.
    await openSection(operatorPage, 'Districts, sections and license levels');
    for (const level of ['Student', 'Non-Professional', 'Professional']) {
      await addReference(operatorPage, 'Add level', level);
    }
    await expect(operatorPage.locator('body')).toContainText('Professional');

    // OP-11: Excel workbook preview rejects bad rows, then commit valid roll.
    const voters = generateRoll(20);
    const badVoters = voters.map((v, i) => (i === 0 ? { ...v, licenseNumber: '' } : v));
    await openSection(operatorPage, '3. Voter list');
    const fileInput = operatorPage.getByLabel('Voter list file');
    await fileInput.setInputFiles({
      name: 'bad.xlsx',
      mimeType: 'application/vnd.openxmlformats-officedocument.spreadsheetml.sheet',
      buffer: rollToXlsx(badVoters),
    });
    await operatorPage.getByRole('button', { name: 'Check file', exact: true }).click();
    await expect(operatorPage.locator('body')).toContainText(/rejected/i);

    await fileInput.setInputFiles({
      name: 'roll.xlsx',
      mimeType: 'application/vnd.openxmlformats-officedocument.spreadsheetml.sheet',
      buffer: rollToXlsx(voters),
    });
    await operatorPage.getByLabel('Accept new districts, sections and license levels').check();
    await operatorPage.getByRole('button', { name: 'Check file', exact: true }).click();
    await expect(operatorPage.locator('body')).toContainText('20 new, 0 changed, 0 unchanged, 0 rejected');
    await operatorPage.getByRole('button', { name: 'Import 20 voters', exact: true }).click();
    await expect(operatorPage.locator('body')).toContainText('Imported 20 new');

    // OP-14: Roll export matches the imported roll.
    const csvRes = await operatorPage.request.get(
      `${server.baseUrl}/api/operator/elections/${electionId}/roll.csv`,
    );
    expect(csvRes.status()).toBe(200);
    expect(await csvRes.text()).toContain(voters[0].licenseNumber);

    // OP-15: Create position + add roll nominee + outside nominee + mark ready.
    await openSection(operatorPage, '2. Positions and nominees');
    await openSection(operatorPage, 'Other position');
    await operatorPage.getByLabel('Position title').fill('Chair');
    await operatorPage.getByLabel('Stage 1 (seconds)').fill('10');
    await operatorPage.getByLabel('Stage 2 (seconds)').fill('10');
    await operatorPage.getByRole('button', { name: 'Add position', exact: true }).click();
    await expect(operatorPage.locator('body')).toContainText('Chair');

    const detailAfterPosition = await listElection(operatorPage, server.baseUrl, electionId);
    const positionId = Number(detailAfterPosition.positions[0].id);
    expect(positionId).toBeGreaterThan(0);

    await openSection(operatorPage, 'Chair');
    await operatorPage.getByLabel('Add from voter list').selectOption({ index: 1 });
    await operatorPage.getByRole('button', { name: 'Add nominee', exact: true }).click();
    await expect
      .poll(async () => {
        const res = await operatorPage.request.get(
          `${server.baseUrl}/api/operator/elections/${electionId}/positions/${positionId}/nominees`,
        );
        return ((await res.json()).nominees as unknown[]).length;
      })
      .toBe(1);
    await operatorPage.getByLabel('Or a person not on the list').fill('Guest Nominee');
    await operatorPage.getByRole('button', { name: 'Add outside nominee', exact: true }).click();
    await expect(operatorPage.locator('body')).toContainText('Guest Nominee');
    await operatorPage.getByRole('button', { name: 'Mark ready', exact: true }).click();
    await expect
      .poll(async () => (await listElection(operatorPage, server.baseUrl, electionId)).positions[0].state)
      .toBe('ready');

    // OP-16: Start registration, enroll one phone, then open voting.
    await operatorPage.getByRole('button', { name: 'Start phone sign-ups', exact: true }).click();
    await expect
      .poll(async () => (await listElection(operatorPage, server.baseUrl, electionId)).election.status)
      .toBe('registration');

    const phone = await createPhone();
    await new VoterPage(phone.page, server.baseUrl).enroll(voters[0], '7391');

    await operatorPage.reload();
    await expect(operatorPage.getByRole('button', { name: 'Open voting', exact: true })).toBeEnabled();
    await operatorPage.getByRole('button', { name: 'Open voting', exact: true }).click();
    await operatorPage
      .getByRole('dialog')
      .getByRole('button', { name: 'Open voting', exact: true })
      .click();
    await expect
      .poll(async () => (await listElection(operatorPage, server.baseUrl, electionId)).election.status)
      .toBe('open');

    // OP-17: Roll is frozen after open.
    const frozenRes = await operatorPage.request.post(
      `${server.baseUrl}/api/operator/elections/${electionId}/roll`,
      {
        headers: { origin: server.baseUrl },
        data: {
          first_name: 'Frozen',
          middle_name: null,
          last_name: 'Voter',
          license_number: 'FROZEN-999999',
          birth_date: '1990-01-01',
          sex: 'M',
          district: 'North',
          section: 'Alpha',
          license_level: 'Professional',
        },
        failOnStatusCode: false,
      },
    );
    expect(frozenRes.status()).toBe(409);
    expect((await frozenRes.json()).code).toBe('conflict');
    expect(typeof positionId).toBe('number');
  });
});
