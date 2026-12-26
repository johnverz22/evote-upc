import { test, expect } from '../../fixtures/test.js';
import { DEFAULT_OPERATOR } from '../../fixtures/server.js';
import { OperatorLoginPage } from '../../pages/operator-login.page.js';
import { assertSecurityHeaders } from '../../helpers/guards.js';

test.describe('Operator authentication & security @p0', () => {
  test('Health check and security headers', async ({ page, server }) => {
    const healthRes = await page.request.get(`${server.baseUrl}/health`);
    expect(healthRes.status()).toBe(200);
    expect(await healthRes.text()).toBe('ok');

    const loginRes = await page.goto(`${server.baseUrl}/operator`);
    expect(loginRes).not.toBeNull();
    assertSecurityHeaders(loginRes!.headers());
  });

  test.describe('Sign in and out', () => {
    // Signing out makes the mounted queries refetch once and collect 401s.
    test.use({ guardOptions: { allowConsoleErrors: [/status of 401/] } });

    test('OP-01: Sign in and sign out; back button does not restore session', async ({
      page,
      server,
    }) => {
      const login = new OperatorLoginPage(page, server.baseUrl);
      await login.goto();
      await login.signIn(DEFAULT_OPERATOR.username, DEFAULT_OPERATOR.password);

      await expect(page).toHaveURL(/\/operator\/run$/);
      await expect(page.getByRole('heading', { level: 1 })).toBeVisible();

      // Visit another screen so history has an in-app entry to go back to.
      await page.getByRole('link', { name: 'Prepare', exact: true }).click();
      await expect(page).toHaveURL(/\/operator\/prepare$/);

      await page.getByRole('button', { name: 'Sign out', exact: true }).click();
      await expect(page.getByRole('heading', { name: 'Operator sign in' })).toBeVisible();

      // The session cookie is cleared on the server, so leaving and returning
      // or using browser history cannot restore authenticated content.
      const me = await page.request.get(`${server.baseUrl}/api/auth/me`);
      expect(me.status()).toBe(401);
      expect((await me.json()).code).toBe('not_signed_in');
      await page.goBack();
      await expect(page.getByRole('heading', { name: 'Operator sign in' })).toBeVisible();
      await page.goto(`${server.baseUrl}/operator/run`);
      await expect(page.getByRole('heading', { name: 'Operator sign in' })).toBeVisible();
    });
  });

  test.describe('Wrong credentials', () => {
    test.use({
      guardOptions: { allowConsoleErrors: [/status of 401/] },
    });

    test('OP-02: Wrong username or wrong password gives identical generic message', async ({
      page,
      server,
    }) => {
      const login = new OperatorLoginPage(page, server.baseUrl);

      await login.goto();
      await login.signIn('wrong_user', DEFAULT_OPERATOR.password);
      await login.expectError('Invalid credentials.');
      const msgWrongUser = await page.getByRole('alert').textContent();

      await login.signIn(DEFAULT_OPERATOR.username, 'wrong-password-123');
      await login.expectError('Invalid credentials.');
      const msgWrongPass = await page.getByRole('alert').textContent();

      expect(msgWrongUser).toBe(msgWrongPass);
    });
  });

  test('OP-03: Unauthenticated operator API access is refused and UI shows sign in', async ({
    page,
    server,
  }) => {
    const routes = [
      '/api/operator/elections',
      '/api/operator/settings',
      '/api/operator/references',
      '/api/operator/audit',
      '/api/operator/audit/chain.json',
      '/api/operator/elections/1/roll.csv',
    ];
    for (const route of routes) {
      const res = await page.request.get(`${server.baseUrl}${route}`);
      expect(res.status(), `Route ${route} should require sign in`).toBe(401);
      expect(await res.json(), route).toMatchObject({
        code: 'not_signed_in',
        message: 'Sign in to continue.',
      });
    }

    await page.goto(`${server.baseUrl}/operator/run`);
    await expect(page.getByRole('heading', { name: 'Operator sign in' })).toBeVisible();
  });

  test('OP-05: Cross-origin POST is rejected and same-origin JSON POST needs no CSRF token', async ({
    operatorPage,
    server,
  }) => {
    const settingsRes = await operatorPage.request.get(`${server.baseUrl}/api/operator/settings`);
    expect(settingsRes.status()).toBe(200);
    const settings = await settingsRes.json();

    const badRes = await operatorPage.request.post(`${server.baseUrl}/api/operator/settings`, {
      headers: { origin: 'https://evil.example' },
      data: settings,
      failOnStatusCode: false,
    });
    expect(badRes.status()).toBe(403);
    expect((await badRes.json()).code).toBe('cross_site');

    const goodRes = await operatorPage.request.post(`${server.baseUrl}/api/operator/settings`, {
      headers: { origin: server.baseUrl },
      data: settings,
    });
    expect(goodRes.status()).toBe(200);
    expect((await goodRes.json()).ok).toBe(true);
  });
});
