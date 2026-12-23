import fs from 'node:fs';
import path from 'node:path';
import { expect, Page } from '@playwright/test';
import { EvoteServer } from './server.js';
import { generateRoll, rollToXlsx, TestVoter } from './roll.js';

export interface SeedOptions {
  voterCount?: number;
  nomineeCount?: number;
  s1Seconds?: number;
  s2Seconds?: number;
  approveEnrollments?: boolean;
  /** Opens voting at the end of seeding. Off by default: enroll phones first, then call openElectionNow. */
  openElection?: boolean;
  confirmStartup?: boolean;
}

export interface SeededElection {
  electionId: number;
  positionId: number;
  voters: TestVoter[];
  nomineeNames: string[];
}

export async function getCsrfToken(page: Page): Promise<string> {
  // Every page carries the token in the body's hx-headers; a hidden input is
  // only injected into pages that actually contain a post form.
  const hxHeaders = await page.locator('body').getAttribute('hx-headers');
  const token = hxHeaders
    ? (JSON.parse(hxHeaders)['X-CSRF-Token'] as string | undefined)
    : undefined;
  if (token) return token;
  const input = await page.locator('input[name="csrf"]').first().inputValue();
  if (!input) throw new Error('No CSRF token found on page');
  return input;
}

async function postForm(
  page: Page,
  baseUrl: string,
  route: string,
  csrf: string,
  form: Record<string, string>
) {
  const res = await page.request.post(`${baseUrl}${route}`, {
    headers: { origin: baseUrl },
    form: { ...form, csrf },
    maxRedirects: 0,
  });
  return res;
}

/**
 * Opens voting through the operator route. Enrollment closes at open and the
 * registered-voter count `R` counts enrolled voters only, so at least one phone
 * must be enrolled (and none waiting for approval) before this call.
 */
export async function openElectionNow(
  operatorPage: Page,
  server: EvoteServer,
  electionId: number
): Promise<void> {
  const baseUrl = server.baseUrl;
  await operatorPage.goto(`${baseUrl}/operator/elections`);
  const csrf = await getCsrfToken(operatorPage);
  const openRes = await postForm(operatorPage, baseUrl, `/operator/elections/${electionId}/open`, csrf, {
    reason: 'E2E test election opening',
  });
  expect([200, 302, 303]).toContain(openRes.status());
}

/**
 * Fast-path election setup through authenticated HTTP calls using the operator's
 * session cookie and CSRF token.
 */
export async function seedElection(
  operatorPage: Page,
  server: EvoteServer,
  opts: SeedOptions = {}
): Promise<SeededElection> {
  const {
    voterCount = 60,
    nomineeCount = 3,
    s1Seconds = 10,
    s2Seconds = 10,
    approveEnrollments = false,
    openElection = false,
    confirmStartup = true,
  } = opts;

  const baseUrl = server.baseUrl;
  await operatorPage.goto(`${baseUrl}/operator/elections`);
  const csrf = await getCsrfToken(operatorPage);

  if (confirmStartup) {
    const r = await postForm(operatorPage, baseUrl, '/operator/startup/confirm', csrf, {});
    expect([200, 302, 303]).toContain(r.status());
  }

  // Settings
  const settingsForm: Record<string, string> = {
    s1_default_seconds: String(s1Seconds),
    s2_default_seconds: String(s2Seconds),
  };
  if (approveEnrollments) {
    settingsForm.approve_enrollments = 'true';
  }
  const sRes = await postForm(operatorPage, baseUrl, '/operator/settings', csrf, settingsForm);
  expect([200, 302, 303]).toContain(sRes.status());

  // Step 1: Create draft election via wizard
  const eRes = await postForm(operatorPage, baseUrl, '/operator/elections/new', csrf, {
    name: 'Test General Election',
    date: '2026-12-07',
    scope: 'national',
    district: '',
    section: '',
  });
  expect([200, 302, 303]).toContain(eRes.status());

  const loc = eRes.headers()['location'] || '';
  const electionId = Number(loc.match(/\/operator\/elections\/(\d+)\/setup\/positions/)?.[1]);
  if (!electionId) throw new Error(`Could not determine electionId from location "${loc}"`);

  // Step 2: Add position via wizard
  const pRes = await postForm(
    operatorPage,
    baseUrl,
    `/operator/elections/${electionId}/setup/positions`,
    csrf,
    { preset0: 'true' }
  );
  expect([200, 302, 303]).toContain(pRes.status());

  await operatorPage.goto(`${baseUrl}/operator/elections/${electionId}/positions`);
  const nomHref = await operatorPage
    .locator('a[href*="/nominees"]')
    .last()
    .getAttribute('href');
  const positionId = Number(nomHref?.match(/\/positions\/(\d+)\/nominees/)?.[1]);
  if (!positionId) throw new Error(`Could not determine positionId from ${nomHref}`);

  // Seed license levels so roll rows with Student/Non-Professional/Professional are valid
  for (const level of ['Student', 'Non-Professional', 'Professional']) {
    const lRes = await postForm(operatorPage, baseUrl, '/operator/roll/references', csrf, {
      action: 'level',
      name: level,
    });
    expect([200, 302, 303]).toContain(lRes.status());
  }

  // Step 3: Import roll Excel workbook
  const voters = generateRoll(voterCount);
  const importRes = await operatorPage.request.post(
    `${baseUrl}/operator/elections/${electionId}/roll/import-xlsx/commit`,
    {
      headers: { origin: baseUrl, 'x-csrf-token': csrf },
      multipart: {
        confirm_new_references: 'true',
        file: {
          name: 'roll.xlsx',
          mimeType: 'application/vnd.openxmlformats-officedocument.spreadsheetml.sheet',
          buffer: rollToXlsx(voters),
        },
      },
      maxRedirects: 0,
    }
  );
  expect([200, 302, 303]).toContain(importRes.status());

  // Step 5: Start enrollment
  const regRes = await postForm(
    operatorPage,
    baseUrl,
    `/operator/elections/${electionId}/setup/enrollment`,
    csrf,
    {}
  );
  expect([200, 302, 303]).toContain(regRes.status());

  // Step 6: Import keys + backup recipient + set stage names and duration
  const pubKey = fs.readFileSync(path.join(server.keyDir, 'election.pub'), 'utf8').trim();
  const fp = fs.readFileSync(path.join(server.keyDir, 'election.fingerprint'), 'utf8').trim();
  const sigKey = fs.readFileSync(path.join(server.keyDir, 'signing.pub'), 'utf8').trim();
  const recipient = fs.readFileSync(path.join(server.keyDir, 'backup.recipient'), 'utf8').trim();

  const pkRes = await postForm(
    operatorPage,
    baseUrl,
    `/operator/elections/${electionId}/public-key`,
    csrf,
    { public_key_hex: pubKey, expected_fingerprint: fp }
  );
  expect([200, 302, 303]).toContain(pkRes.status());

  const skRes = await postForm(
    operatorPage,
    baseUrl,
    `/operator/elections/${electionId}/signing-key`,
    csrf,
    { value: sigKey }
  );
  expect([200, 302, 303]).toContain(skRes.status());

  const brRes = await postForm(
    operatorPage,
    baseUrl,
    `/operator/elections/${electionId}/backup-recipient`,
    csrf,
    { value: recipient }
  );
  expect([200, 302, 303]).toContain(brRes.status());

  const launchRes = await postForm(
    operatorPage,
    baseUrl,
    `/operator/elections/${electionId}/setup/launch`,
    csrf,
    {
      stage1_name: 'Nomination',
      stage2_name: 'Election',
      seconds: String(s1Seconds),
    }
  );
  expect([200, 302, 303]).toContain(launchRes.status());

  // Add nominees from roll
  await operatorPage.goto(`${baseUrl}/operator/elections/${electionId}/positions/${positionId}/nominees`);
  const nomineeNames: string[] = [];
  const optionLocators = operatorPage.locator('select[name="voter_id"] option');
  const available = await optionLocators.count();
  const toAdd = Math.min(nomineeCount, available);
  for (let i = 0; i < toAdd; i++) {
    const opt = optionLocators.nth(i);
    const voterId = await opt.getAttribute('value');
    const text = (await opt.textContent()) || '';
    nomineeNames.push(text.split(' (')[0].trim());
    if (voterId) {
      const nRes = await postForm(
        operatorPage,
        baseUrl,
        `/operator/elections/${electionId}/positions/${positionId}/nominees/roll`,
        csrf,
        { voter_id: voterId, exception_reason: 'e2e seed' }
      );
      expect([200, 302, 303]).toContain(nRes.status());
    }
  }

  // Mark position ready
  const readyRes = await postForm(
    operatorPage,
    baseUrl,
    `/operator/elections/${electionId}/positions/${positionId}/ready`,
    csrf,
    {}
  );
  expect([200, 302, 303]).toContain(readyRes.status());

  if (openElection) {
    const openRes = await postForm(
      operatorPage,
      baseUrl,
      `/operator/elections/${electionId}/open`,
      csrf,
      { reason: 'E2E test election opening' }
    );
    expect([200, 302, 303]).toContain(openRes.status());
  }

  return { electionId, positionId, voters, nomineeNames };
}
