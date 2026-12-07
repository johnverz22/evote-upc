import AxeBuilder from '@axe-core/playwright';
import { expect, Page } from '@playwright/test';

export async function assertAxeClean(page: Page, contextName = 'page'): Promise<void> {
  const results = await new AxeBuilder({ page }).analyze();
  const seriousOrCritical = results.violations.filter(
    (v) => v.impact === 'serious' || v.impact === 'critical'
  );
  expect(
    seriousOrCritical,
    `Axe serious/critical violations on ${contextName}: ${JSON.stringify(seriousOrCritical, null, 2)}`
  ).toEqual([]);
}
