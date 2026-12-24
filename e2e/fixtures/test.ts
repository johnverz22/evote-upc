import { BrowserContext, Page, test as base } from '@playwright/test';
import { DEFAULT_OPERATOR, EvoteServer } from './server.js';
import { attachPageGuards, GuardOptions, PageGuards } from '../helpers/guards.js';

export interface EvoteFixtures {
  server: EvoteServer;
  guards: PageGuards;
  guardOptions: GuardOptions;
  operatorPage: Page;
  createPhone: () => Promise<{ context: BrowserContext; page: Page; guards: PageGuards }>;
}

export const test = base.extend<EvoteFixtures>({
  guardOptions: [{}, { option: true }],

  server: async ({}, use) => {
    const srv = await EvoteServer.create();
    try {
      await use(srv);
    } finally {
      await srv.dispose();
    }
  },

  guards: async ({ page, server, guardOptions }, use) => {
    const g = attachPageGuards(page, server.baseUrl, guardOptions);
    await use(g);
    await g.assertClean();
  },

  page: async ({ page, server, guardOptions }, use) => {
    const g = attachPageGuards(page, server.baseUrl, guardOptions);
    await use(page);
    await g.assertClean();
  },

  operatorPage: async ({ browser, server, guardOptions }, use) => {
    const context = await browser.newContext({
      viewport: { width: 1280, height: 800 },
    });
    const page = await context.newPage();
    const g = attachPageGuards(page, server.baseUrl, guardOptions);
    await page.goto(`${server.baseUrl}/operator`);
    await page.getByLabel('Username', { exact: true }).fill(DEFAULT_OPERATOR.username);
    await page.getByLabel('Password', { exact: true }).fill(DEFAULT_OPERATOR.password);
    await page.getByRole('button', { name: 'Sign in', exact: true }).click();
    await page.waitForURL('**/operator/run');

    await use(page);
    await g.assertClean();
    await context.close();
  },

  createPhone: async ({ browser, server, guardOptions }, use) => {
    const created: { context: BrowserContext; guards: PageGuards }[] = [];
    await use(async () => {
      const context = await browser.newContext({
        viewport: { width: 412, height: 915 },
        hasTouch: true,
        isMobile: true,
      });
      const page = await context.newPage();
      const g = attachPageGuards(page, server.baseUrl, guardOptions);
      created.push({ context, guards: g });
      return { context, page, guards: g };
    });
    for (const item of created) {
      await item.guards.assertClean();
      try {
        await item.context.close();
      } catch {
        // Already closed by the test
      }
    }
  },
});

export { expect } from '@playwright/test';
