import { expect, Page } from '@playwright/test';
import { TestVoter } from '../fixtures/roll.js';

export class VoterPage {
  constructor(private readonly page: Page, private readonly baseUrl: string) {}

  async gotoHome(): Promise<void> {
    await this.page.goto(`${this.baseUrl}/`);
  }

  async match(licenseNumber: string, birthdate: string): Promise<void> {
    await this.page.locator('input[name="license_number"]').fill(licenseNumber);
    await this.page.locator('input[name="birth_date"]').fill(birthdate);
    await this.page.getByRole('button', { name: 'Continue' }).click();
  }

  async confirmUnchanged(): Promise<void> {
    await expect(this.page).toHaveURL(/\/enroll\/confirm$/);
    await this.page.getByRole('button', { name: 'Correct, continue' }).click();
  }

  async setPin(pin: string, confirmPin = pin): Promise<void> {
    await expect(this.page).toHaveURL(/\/enroll\/pin$/);
    await this.page.locator('input[name="pin"]').fill(pin);
    await this.page.locator('input[name="pin_confirm"]').fill(confirmPin);
    await this.page.getByRole('button', { name: 'Complete Enrollment' }).click();
  }

  async enroll(voter: TestVoter, pin = '7391'): Promise<void> {
    await this.gotoHome();
    await expect(this.page).toHaveURL(/\/enroll$/);
    await this.match(voter.licenseNumber, voter.birthdate);
    await this.confirmUnchanged();
    await this.setPin(pin);
    await expect(this.page).toHaveURL(/\/enroll\/done$/);
  }

  async unlock(pin = '7391'): Promise<void> {
    await this.page.goto(`${this.baseUrl}/vote/unlock`);
    await this.page.locator('input[name="pin"]').fill(pin);
    await this.page.getByRole('button', { name: 'Unlock' }).click();
  }

  async castBallot(choiceIndexOrAbstain: number | 'abstain'): Promise<{
    inclusionCode: string;
    stamp: string;
  }> {
    if (!this.page.url().endsWith('/vote/ballot')) {
      await this.page.locator('a[href="/vote/ballot"]').click();
    }
    await expect(this.page).toHaveURL(/\/vote\/ballot$/);

    if (choiceIndexOrAbstain === 'abstain') {
      await this.page.locator('input[name="choice"][value="0"]').check({ force: true });
    } else {
      const radios = this.page.locator('input[name="choice"]:not([value="0"])');
      await radios.nth(choiceIndexOrAbstain).check({ force: true });
    }

    await this.page.getByRole('button', { name: 'Review my choice' }).click();
    await expect(this.page.getByRole('button', { name: 'Yes, submit my ballot' })).toBeVisible();
    await this.page.getByRole('button', { name: 'Yes, submit my ballot' }).click();

    await expect(this.page.locator('#receipt-done')).toBeVisible();
    const inclusionCode = (await this.page.locator('#receipt-code').textContent())?.trim() || '';
    const stamp = (await this.page.locator('#receipt-stamp').textContent())?.trim() || '';
    return { inclusionCode, stamp };
  }
}
