import type { Page } from '@playwright/test';
import { test, expect } from '../../fixtures/test.js';
import { generateRoll, rollToXlsx } from '../../fixtures/roll.js';
import { VoterPage } from '../../pages/voter.page.js';

async function openSection(page: Page, title: string): Promise<void> {
  const summary = page.locator('details > summary').filter({ hasText: title }).first();
  if ((await summary.locator('..').getAttribute('open')) === null) await summary.click();
}

test.describe('Prepare journey J-05 @p0', () => {
  test.use({ guardOptions: { allowConsoleErrors: [/status of 401/] } });

  test('District event: presets, XLSX, QR sign-up, R = enrolled, stage names, publish', async ({
    operatorPage,
    createPhone,
    page,
    server,
  }) => {
    test.setTimeout(180_000);
    const api = async (path: string) =>
      (await operatorPage.request.get(`${server.baseUrl}${path}`)).json();

    await operatorPage.goto(`${server.baseUrl}/operator/run`);
    await expect(operatorPage.getByText('No election yet')).toBeVisible();
    await operatorPage.goto(`${server.baseUrl}/operator/prepare`);
    await openSection(operatorPage, '1. Event');
    await operatorPage.getByLabel('Event name').fill('2026 North District Assembly');
    await operatorPage.getByLabel('Voting date').fill('2026-12-07');
    await operatorPage.getByLabel('Who votes').selectOption('district');
    await operatorPage.getByLabel('District', { exact: true }).first().fill('North');
    await operatorPage.getByRole('button', { name: 'Save event' }).click();
    await expect.poll(async () => (await api('/api/operator/elections')).elections.length).toBe(1);
    const electionId: number = (await api('/api/operator/elections')).elections[0].id;
    const detail = () => api(`/api/operator/elections/${electionId}`);

    // One preset position, with two outside nominees so it is contested.
    const preset: string = (await detail()).presets[0].title;
    await openSection(operatorPage, '2. Positions and nominees');
    await operatorPage.getByRole('button', { name: `Add ${preset}`, exact: true }).click();
    await openSection(operatorPage, preset);
    for (const name of ['On The Fly Nominee', 'Second Nominee']) {
      await operatorPage.getByLabel('Or a person not on the list').fill(name);
      await operatorPage.getByRole('button', { name: 'Add outside nominee' }).click();
      await expect(operatorPage.getByRole('listitem').filter({ hasText: name })).toBeVisible();
    }
    const markReady = operatorPage.getByRole('button', { name: 'Mark ready' });
    if (await markReady.isVisible()) await markReady.click();
    await expect.poll(async () => (await detail()).positions[0].state).toBe('ready');

    // Stage names and duration survive a reload.
    await openSection(operatorPage, '1. Event');
    await operatorPage.getByLabel('First stage name').fill('First Ballot');
    await operatorPage.getByLabel('Second stage name').fill('Runoff');
    await operatorPage.getByLabel('Minutes per round').fill('1');
    await operatorPage.getByRole('button', { name: 'Save rounds' }).click();
    await expect.poll(async () => (await detail()).stage1_name).toBe('First Ballot');
    await operatorPage.reload();
    await openSection(operatorPage, '1. Event');
    await expect(operatorPage.getByLabel('First stage name')).toHaveValue('First Ballot');

    // License levels must exist before import; districts and sections are created on commit.
    await openSection(operatorPage, 'Districts, sections and license levels');
    for (const level of ['Student', 'Non-Professional', 'Professional']) {
      const form = operatorPage
        .locator('form')
        .filter({ has: operatorPage.getByRole('button', { name: 'Add level', exact: true }) });
      await form.locator('input[name="name"]').fill(level);
      await Promise.all([
        operatorPage.waitForResponse(
          (res) => res.url().endsWith('/api/operator/references') && res.request().method() === 'POST',
        ),
        form.getByRole('button', { name: 'Add level', exact: true }).click(),
      ]);
    }

    const voters = generateRoll(10);
    await openSection(operatorPage, '3. Voter list');
    await operatorPage.getByLabel('Voter list file').setInputFiles({
      name: 'roll.xlsx',
      mimeType: 'application/vnd.openxmlformats-officedocument.spreadsheetml.sheet',
      buffer: rollToXlsx(voters),
    });
    await operatorPage.getByLabel('Accept new districts, sections and license levels').check();
    await operatorPage.getByRole('button', { name: 'Check file' }).click();
    await operatorPage.getByRole('button', { name: 'Import 10 voters' }).click();
    await expect.poll(async () => (await detail()).roll_voters).toBe(10);

    await operatorPage.getByRole('button', { name: 'Start phone sign-ups' }).click();
    await expect.poll(async () => (await detail()).election.status).toBe('registration');

    // The QR page shows the address phones open.
    await operatorPage.goto(`${server.baseUrl}/operator/qr`);
    await expect(operatorPage.getByAltText('Sign-up QR code')).toBeVisible();
    const qr = await api(`/api/operator/elections/${electionId}/qr`);
    expect(qr.url).toBe(`${server.baseUrl}/`);

    // voters[0] is in North; license number and birthdate typed without dashes.
    const phone = await createPhone();
    const voter = new VoterPage(phone.page, server.baseUrl);
    await voter.enroll(voters[0], '7391');

    await operatorPage.goto(`${server.baseUrl}/operator/prepare`);
    await openSection(operatorPage, '4. Phone sign-ups');
    await expect(
      operatorPage.locator('summary').filter({ hasText: '4. Phone sign-ups' }),
    ).toContainText('1 of 10');
    // Opening needs the start-up clock confirmed; the banner lives on Run.
    await operatorPage.goto(`${server.baseUrl}/operator/run`);
    await operatorPage.getByRole('button', { name: 'Time is correct', exact: true }).click();
    await operatorPage.goto(`${server.baseUrl}/operator/prepare`);
    await operatorPage.getByRole('button', { name: 'Open voting', exact: true }).click();
    await operatorPage.getByRole('dialog').getByRole('button', { name: 'Open voting' }).click();
    await expect.poll(async () => (await detail()).election.status).toBe('open');

    await operatorPage.goto(`${server.baseUrl}/operator/run`);
    await operatorPage.getByRole('button', { name: 'Start voting' }).click();
    // R is the 1 enrolled voter, not the 10 on the roll.
    await expect(operatorPage.getByText('0 of 1 have voted')).toBeVisible();

    await voter.unlock('7391');
    await expect(phone.page.getByText(/Stage 1: First Ballot/)).toBeVisible();
    await page.goto(`${server.baseUrl}/display`);
    await expect(page.getByText('Stage 1: First Ballot')).toBeVisible();

    await voter.chooseNamed('On The Fly Nominee');
    await voter.send();
    await expect(operatorPage.getByText('1 of 1 have voted')).toBeVisible();
    await operatorPage.getByRole('button', { name: 'Close voting' }).click();
    const publish = operatorPage.getByRole('button', { name: 'Publish', exact: true });
    await expect(publish).toBeEnabled({ timeout: 30_000 });
    await publish.click();

    await expect(page.getByText('On The Fly Nominee is elected')).toBeVisible();
    await page.goto(`${server.baseUrl}/results`);
    await expect(page.getByText('Stage 1: First Ballot')).toBeVisible();
    await expect(page.getByText('On The Fly Nominee is elected')).toBeVisible();
  });
});
