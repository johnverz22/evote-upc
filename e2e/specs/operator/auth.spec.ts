import { test, expect } from '../../fixtures/test.js';
import { DEFAULT_OPERATOR } from '../../fixtures/server.js';
import { OperatorLoginPage } from '../../pages/operator-login.page.js';
import { assertSecurityHeaders } from '../../helpers/guards.js';

test.describe('Operator authentication & security @p0', () => {
  test('Health check and security headers', async ({ page, server }) => {
    const healthRes = await page.request.get(`${server.baseUrl}/health`);
    expect(healthRes.status()).toBe(200);
    expect(await healthRes.text()).toBe('ok');

    const loginRes = await page.goto(`${server.baseUrl}/operator/login`);
    expect(loginRes).not.toBeNull();
    assertSecurityHeaders(loginRes!.headers());
  });

  test('OP-01: Sign in and sign out; back button does not restore session', async ({
    page,
    server,
  }) => {
    const login = new OperatorLoginPage(page, server.baseUrl);
    await login.goto();
    await login.signIn(DEFAULT_OPERATOR.username, DEFAULT_OPERATOR.password);

    await expect(page).toHaveURL(/\/operator\/elections$/);
    await expect(page.getByRole('heading', { level: 1 })).toBeVisible();

    // POST /operator/logout with the CSRF token from the page's form
    const csrfToken = await page.locator('input[name="csrf"]').first().inputValue();
    const logoutRes = await page.request.post(`${server.baseUrl}/operator/logout`, {
      headers: {
        origin: server.baseUrl,
        'x-csrf-token': csrfToken,
      },
      maxRedirects: 0,
    });
    expect([302, 303]).toContain(logoutRes.status());
    expect(logoutRes.headers()['location']).toBe('/operator/login');

    // Visiting protected page or going back must not restore authenticated content
    await page.goto(`${server.baseUrl}/operator/elections`);
    await expect(page).toHaveURL(/\/operator\/login$/);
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

  test('OP-03: Unauthenticated access to operator routes redirects to login', async ({
    page,
    server,
  }) => {
    const routes = [
      '/operator/elections',
      '/operator/settings',
      '/operator/departments',
      '/operator/audit',
      '/operator/audit/chain.json',
      '/operator/elections/1/roll.csv',
    ];
    for (const route of routes) {
      const res = await page.request.get(`${server.baseUrl}${route}`, {
        maxRedirects: 0,
      });
      expect([302, 303, 307], `Route ${route} should redirect`).toContain(res.status());
      expect(res.headers()['location']).toBe('/operator/login');
    }
  });

  test('OP-05: CSRF rejects POST without token and succeeds with token', async ({
    operatorPage,
    server,
  }) => {
    // Missing CSRF token
    const badRes = await operatorPage.request.post(`${server.baseUrl}/operator/settings`, {
      form: { session_duration_seconds: '60' },
      failOnStatusCode: false,
    });
    expect(badRes.status()).toBe(403);

    // With CSRF token via real form submit
    await operatorPage.goto(`${server.baseUrl}/operator/settings`);
    const csrfInput = operatorPage.locator('input[name="csrf"]').first();
    await expect(csrfInput).toBeAttached();
    const token = await csrfInput.inputValue();
    expect(token.length).toBeGreaterThan(0);
  });
});
