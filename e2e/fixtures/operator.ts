import { expect, Page } from '@playwright/test';
import { EvoteServer } from './server.js';
import { generateRoll, rollToXlsx, TestVoter } from './roll.js';

export interface SeedOptions {
  voterCount?: number;
  nomineeCount?: number;
  s1Seconds?: number;
  s2Seconds?: number;
  approveEnrollments?: boolean;
  /** Opens voting at the end of seeding. Off by default: enroll phones first, then open. */
  openElection?: boolean;
  confirmStartup?: boolean;
}

export interface SeededElection {
  electionId: number;
  positionId: number;
  voters: TestVoter[];
  nomineeNames: string[];
}

export interface StartedSession {
  session_id: number | null;
  unopposed: boolean;
}

export interface ConsoleResponse {
  election: { id: number; status: string };
  session: { id: number; position_id: number; phase: string; suspended: boolean } | null;
  positions: {
    id: number;
    title: string;
    state: string;
    closed_session: number | null;
    counted: boolean;
  }[];
}

export interface ReviewResponse {
  stage: number;
  published: boolean;
  counts: { nominee_id: number; name: string; votes: number }[];
  abstain: number;
  invalid: number;
}

async function parse<T>(res: Awaited<ReturnType<Page['request']['post']>>, what: string): Promise<T> {
  if (!res.ok()) {
    throw new Error(`${what} failed: HTTP ${res.status()} ${await res.text()}`);
  }
  return (await res.json()) as T;
}

async function getJson<T>(page: Page, server: EvoteServer, path: string): Promise<T> {
  const res = await page.request.get(`${server.baseUrl}${path}`);
  return parse<T>(res, `GET ${path}`);
}

async function postJson<T>(
  page: Page,
  server: EvoteServer,
  path: string,
  body: unknown = {},
): Promise<T> {
  const res = await page.request.post(`${server.baseUrl}${path}`, {
    data: body,
    headers: { origin: server.baseUrl },
  });
  return parse<T>(res, `POST ${path}`);
}

export async function confirmClockNow(page: Page, server: EvoteServer): Promise<void> {
  await postJson(page, server, '/api/operator/clock/confirm');
}

export async function openElectionNow(
  page: Page,
  server: EvoteServer,
  electionId: number,
): Promise<void> {
  const result = await page.request.post(
    `${server.baseUrl}/api/operator/elections/${electionId}/open`,
    { data: {}, headers: { origin: server.baseUrl } },
  );
  expect(result.status(), await result.text()).toBe(200);
}

export async function startSession(
  page: Page,
  server: EvoteServer,
  electionId: number,
  positionId: number,
  seconds: number,
): Promise<StartedSession> {
  return postJson<StartedSession>(
    page,
    server,
    `/api/operator/elections/${electionId}/positions/${positionId}/start`,
    { seconds },
  );
}

export async function consoleState(
  page: Page,
  server: EvoteServer,
  electionId: number,
): Promise<ConsoleResponse> {
  return getJson<ConsoleResponse>(page, server, `/api/operator/elections/${electionId}/console`);
}

export async function closeCurrentSession(
  page: Page,
  server: EvoteServer,
  electionId: number,
): Promise<number> {
  const state = await consoleState(page, server, electionId);
  if (!state.session) throw new Error('No open session to close');
  const sessionId = state.session.id;
  await postJson(
    page,
    server,
    `/api/operator/elections/${electionId}/sessions/${sessionId}/close`,
  );
  return sessionId;
}

export async function reviewSession(
  page: Page,
  server: EvoteServer,
  electionId: number,
  sessionId: number,
): Promise<ReviewResponse> {
  return getJson<ReviewResponse>(
    page,
    server,
    `/api/operator/elections/${electionId}/sessions/${sessionId}/review`,
  );
}

export async function waitForCount(
  page: Page,
  server: EvoteServer,
  electionId: number,
  sessionId: number,
  timeout = 30_000,
): Promise<ReviewResponse> {
  let latest: ReviewResponse | null = null;
  await expect
    .poll(
      async () => {
        latest = await reviewSession(page, server, electionId, sessionId);
        return latest.counts.length > 0;
      },
      { timeout },
    )
    .toBe(true);
  return latest!;
}

export async function publishSession(
  page: Page,
  server: EvoteServer,
  electionId: number,
  sessionId: number,
): Promise<void> {
  await postJson(
    page,
    server,
    `/api/operator/elections/${electionId}/sessions/${sessionId}/publish`,
  );
}

export async function countedAndPublished(
  page: Page,
  server: EvoteServer,
  electionId: number,
  sessionId: number,
): Promise<ReviewResponse> {
  await waitForCount(page, server, electionId, sessionId);
  await publishSession(page, server, electionId, sessionId);
  return reviewSession(page, server, electionId, sessionId);
}

/**
 * Fast-path election setup through the authenticated JSON API. Enrollment
 * closes at open and `R` counts enrolled voters only, so `openElection` stays
 * off until the phones the test needs have enrolled.
 */
export async function seedElection(
  page: Page,
  server: EvoteServer,
  opts: SeedOptions = {},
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

  if (confirmStartup) await confirmClockNow(page, server);

  const settings = await getJson<Record<string, unknown>>(page, server, '/api/operator/settings');
  await postJson(page, server, '/api/operator/settings', {
    ...settings,
    s1_default_seconds: s1Seconds,
    s2_default_seconds: s2Seconds,
    approve_enrollments: approveEnrollments,
  });

  const { id: electionId } = await postJson<{ id: number }>(
    page,
    server,
    '/api/operator/elections',
    {
      name: 'Test General Election',
      date: '2026-12-07',
      scope: 'national',
      district: null,
      new_district: null,
      section: null,
      new_section: null,
    },
  );

  const refs = await getJson<{ license_levels: string[] }>(
    page,
    server,
    '/api/operator/references',
  );
  for (const level of ['Student', 'Non-Professional', 'Professional']) {
    if (!refs.license_levels.some((name) => name.toLowerCase() === level.toLowerCase())) {
      await postJson(page, server, '/api/operator/references', {
        action: 'level',
        name: level,
        district: null,
        old_name: null,
        levels: null,
      });
    }
  }

  const voters = generateRoll(voterCount);
  const importRes = await page.request.post(
    `${server.baseUrl}/api/operator/elections/${electionId}/roll/import/commit`,
    {
      headers: { origin: server.baseUrl },
      multipart: {
        update_matches: 'false',
        confirm_new_references: 'true',
        file: {
          name: 'roll.xlsx',
          mimeType: 'application/vnd.openxmlformats-officedocument.spreadsheetml.sheet',
          buffer: rollToXlsx(voters),
        },
      },
    },
  );
  await parse(importRes, 'roll import');

  const { id: positionId } = await postJson<{ id: number }>(
    page,
    server,
    `/api/operator/elections/${electionId}/positions`,
    {
      title: 'Test Position',
      scope: 'national',
      district: null,
      section: null,
      min_license_rank: null,
      min_age: null,
      max_age: null,
      sex_rule: 'any',
      s1_seconds: s1Seconds,
      s2_seconds: s2Seconds,
    },
  );

  const nomineePool = await getJson<{
    voters: { id: number; name: string; qualified: boolean }[];
  }>(page, server, `/api/operator/elections/${electionId}/positions/${positionId}/nominees`);
  const nomineeNames: string[] = [];
  for (const voter of nomineePool.voters.slice(0, Math.min(nomineeCount, nomineePool.voters.length))) {
    await postJson(
      page,
      server,
      `/api/operator/elections/${electionId}/positions/${positionId}/nominees/roll`,
      { voter_id: voter.id, confirm_exception: !voter.qualified },
    );
    nomineeNames.push(voter.name);
  }

  await postJson(
    page,
    server,
    `/api/operator/elections/${electionId}/positions/${positionId}/ready`,
  );
  await postJson(
    page,
    server,
    `/api/operator/elections/${electionId}/registration`,
  );

  if (openElection) await openElectionNow(page, server, electionId);

  return { electionId, positionId, voters, nomineeNames };
}
