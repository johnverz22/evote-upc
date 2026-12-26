import { expect, Page } from '@playwright/test';

export interface GuardOptions {
  allowConsoleErrors?: RegExp[];
  allowFailedRequests?: boolean;
}

/**
 * The app asks these before anyone is signed in or enrolling; a 401 is the
 * normal answer, and Chromium still logs it as a console error.
 */
const SIGNED_OUT_PROBES = ['/api/auth/me', '/api/voter/enroll/confirm'];

export interface PageGuards {
  violations: string[];
  externalRequests: string[];
  consoleErrors: string[];
  pageErrors: string[];
  assertClean: () => Promise<void>;
}

/**
 * Attaches CSP, external-request, and console/pageerror guards to a Page.
 * Call `assertClean()` at the end of a test (or automatically in a fixture).
 */
export function attachPageGuards(page: Page, baseUrl: string, opts: GuardOptions = {}): PageGuards {
  const allowedOrigin = new URL(baseUrl).origin;
  const violations: string[] = [];
  const externalRequests: string[] = [];
  const consoleErrors: string[] = [];
  const pageErrors: string[] = [];

  page.on('request', (req) => {
    const url = req.url();
    if (url.startsWith('data:') || url.startsWith('blob:') || url.startsWith('about:')) {
      return;
    }
    try {
      const origin = new URL(url).origin;
      if (origin !== allowedOrigin) {
        externalRequests.push(`${req.method()} ${url}`);
      }
    } catch {
      externalRequests.push(`${req.method()} ${url}`);
    }
  });

  page.on('console', (msg) => {
    if (msg.type() === 'error') {
      const text = msg.text();
      const url = msg.location().url;
      const expectedProbe =
        /status of 401/.test(text) &&
        SIGNED_OUT_PROBES.some((path) => url === `${allowedOrigin}${path}`);
      const allowed =
        expectedProbe || (opts.allowConsoleErrors?.some((re) => re.test(text)) ?? false);
      if (!allowed) {
        consoleErrors.push(text);
      }
    }
  });

  page.on('pageerror', (err) => {
    pageErrors.push(err.message);
  });

  // Listen for securitypolicyviolation in every document loaded by this page
  void page.addInitScript(() => {
    window.addEventListener('securitypolicyviolation', (e) => {
      const win = window as unknown as { __evoteCspViolations?: string[] };
      win.__evoteCspViolations = win.__evoteCspViolations || [];
      win.__evoteCspViolations.push(`${e.violatedDirective}: ${e.blockedURI}`);
    });
  });

  return {
    violations,
    externalRequests,
    consoleErrors,
    pageErrors,
    async assertClean() {
      try {
        const pageViolations = await page.evaluate(() => {
          const win = window as unknown as { __evoteCspViolations?: string[] };
          return win.__evoteCspViolations ?? [];
        });
        violations.push(...pageViolations);
      } catch {
        // Page might be closed or navigated away
      }
      expect(externalRequests, 'External requests must not occur (offline invariant)').toEqual([]);
      expect(violations, 'CSP violations must not occur').toEqual([]);
      expect(consoleErrors, 'Console errors must not occur').toEqual([]);
      expect(pageErrors, 'Uncaught page errors must not occur').toEqual([]);
    },
  };
}

/**
 * Checks that no element in the current DOM has an inline `style` attribute.
 */
export async function assertNoInlineStyles(page: Page): Promise<void> {
  const count = await page.locator('[style]').count();
  expect(count, 'No element should have an inline style attribute (CSP style-src self)').toBe(0);
}

/**
 * Checks that there is no horizontal overflow at the current viewport.
 */
export async function assertNoHorizontalOverflow(page: Page): Promise<void> {
  const { scrollWidth, innerWidth } = await page.evaluate(() => ({
    scrollWidth: document.documentElement.scrollWidth,
    innerWidth: window.innerWidth,
  }));
  expect(
    scrollWidth,
    `Horizontal overflow detected: scrollWidth=${scrollWidth} > innerWidth=${innerWidth}`
  ).toBeLessThanOrEqual(innerWidth);
}

/**
 * Checks that visible interactive voter controls meet the 44px minimum height.
 */
export async function assertMinTapSizes(page: Page, minPx = 44): Promise<void> {
  const tooSmall = await page.evaluate((min) => {
    const els = Array.from(
      document.querySelectorAll(
        'button, input:not([type="hidden"]):not([type="radio"]):not([type="checkbox"]), a.button, label.choice, .nominee-card, summary'
      )
    );
    const failures: string[] = [];
    for (const el of els) {
      const style = window.getComputedStyle(el);
      if (style.display === 'none' || style.visibility === 'hidden') continue;
      const rect = el.getBoundingClientRect();
      if (rect.width === 0 && rect.height === 0) continue;
      if (rect.height < min) {
        failures.push(`${el.tagName.toLowerCase()}("${(el.textContent || '').trim().slice(0, 30)}"): height=${rect.height.toFixed(1)}px`);
      }
    }
    return failures;
  }, minPx);
  expect(tooSmall, `Interactive elements below ${minPx}px height`).toEqual([]);
}

/**
 * Checks that visible rendered text (excluding QR canvas/svg and screen-reader-only) is >= 16px.
 */
export async function assertMinTextSize(page: Page, minPx = 16): Promise<void> {
  const tooSmall = await page.evaluate((min) => {
    const walker = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT);
    const failures: string[] = [];
    let node: Node | null;
    while ((node = walker.nextNode())) {
      const text = (node.textContent || '').trim();
      if (!text) continue;
      const el = node.parentElement;
      if (!el) continue;
      if (el.closest('canvas, svg, noscript, .sr-only, .visually-hidden')) continue;
      const style = window.getComputedStyle(el);
      if (style.display === 'none' || style.visibility === 'hidden') continue;
      const fontSize = parseFloat(style.fontSize);
      if (fontSize < min) {
        failures.push(`${el.tagName.toLowerCase()}("${text.slice(0, 25)}"): ${fontSize}px`);
      }
    }
    return failures.slice(0, 10);
  }, minPx);
  expect(tooSmall, `Rendered text below ${minPx}px`).toEqual([]);
}

/**
 * Checks required security headers on an HTML response.
 */
export function assertSecurityHeaders(headers: Record<string, string>): void {
  const lower: Record<string, string> = {};
  for (const [k, v] of Object.entries(headers)) {
    lower[k.toLowerCase()] = v;
  }
  expect(lower['content-security-policy']).toContain("style-src 'self'");
  expect(lower['content-security-policy']).toContain("default-src 'self'");
  expect(lower['x-content-type-options']).toBe('nosniff');
  expect(lower['x-frame-options']).toBe('DENY');
  expect(lower['referrer-policy']).toBe('no-referrer');
  expect(lower['cache-control']).toBe('no-store');
}
