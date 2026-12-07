import fs from 'node:fs';
import { defineConfig, devices } from '@playwright/test';

const localChromeAvailable = fs.existsSync('/Applications/Google Chrome.app');

export default defineConfig({
  testDir: './specs',
  fullyParallel: false,
  workers: process.env.CI ? 2 : 2,
  retries: process.env.CI ? 1 : 0,
  timeout: 60_000,
  expect: { timeout: 10_000 },
  reporter: [['html', { open: 'never' }], ['list']],
  use: {
    trace: 'retain-on-failure',
    video: 'retain-on-failure',
  },
  projects: [
    {
      name: 'operator-desktop',
      testMatch: /operator\/.*\.spec\.ts/,
      use: { ...devices['Desktop Chrome'], viewport: { width: 1280, height: 800 } },
    },
    {
      name: 'voter-phone',
      testMatch: /(voter|journeys)\/.*\.spec\.ts/,
      use: { ...devices['Pixel 7'] },
    },
    {
      name: 'voter-small',
      testMatch: /quality\/.*\.spec\.ts/,
      use: { ...devices['Pixel 7'], viewport: { width: 320, height: 640 } },
    },
    {
      name: 'voter-ios',
      testMatch: /voter\/(happy|pin).*\.spec\.ts/,
      use: { ...devices['iPhone 14'] },
    },
    {
      name: 'display-tv',
      testMatch: /quality\/display\.spec\.ts/,
      use: { viewport: { width: 1920, height: 1080 } },
    },
    {
      name: 'demo',
      testMatch: /demo\/.*\.spec\.ts/,
      use: {
        ...devices['Desktop Chrome'],
        viewport: { width: 1280, height: 800 },
        headless: false,
        ...(localChromeAvailable ? { channel: 'chrome' } : {}),
        launchOptions: {
          slowMo: Number(process.env.DEMO_SLOW_MO ?? 250),
        },
      },
    },
  ],
});
