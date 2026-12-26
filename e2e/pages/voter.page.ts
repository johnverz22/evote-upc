import { expect, Page } from '@playwright/test';
import { TestVoter } from '../fixtures/roll.js';

/** Drives the single-address React voter app by its visible state, not URLs. */
export class VoterPage {
  constructor(private readonly page: Page, private readonly baseUrl: string) {}

  async gotoHome(): Promise<void> {
    await this.page.goto(`${this.baseUrl}/`);
  }

  async match(licenseNumber: string, birthdate: string): Promise<void> {
    await this.page.getByLabel(/License number/).fill(licenseNumber);
    await this.page.getByLabel(/Birthdate/).fill(birthdate);
    await this.page.getByRole('button', { name: 'Continue', exact: true }).click();
  }

  async confirmUnchanged(): Promise<void> {
    await expect(this.page.getByRole('heading', { name: 'Is this you?' })).toBeVisible();
  }

  async setPin(pin: string, confirmPin = pin): Promise<void> {
    await expect(this.page.getByRole('heading', { name: 'Is this you?' })).toBeVisible();
    await this.page.locator('input[name="pin"]').fill(pin);
    await this.page.locator('input[name="pin_confirm"]').fill(confirmPin);
    await this.page.getByRole('button', { name: 'Save and finish' }).click();
  }

  async enroll(voter: TestVoter, pin = '7391'): Promise<void> {
    await this.gotoHome();
    await expect(this.page.getByRole('heading', { name: 'Sign up to vote' })).toBeVisible();
    await this.match(voter.licenseNumber.replaceAll('-', ''), voter.birthdate.replaceAll('-', ''));
    await this.confirmUnchanged();
    await this.setPin(pin);
    await this.waitUntilSignedUp();
  }

  async waitUntilSignedUp(): Promise<void> {
    await expect(
      this.page.getByRole('heading', { name: /You are signed up|Waiting for approval/ }),
    ).toBeVisible();
  }

  async unlock(pin = '7391'): Promise<void> {
    await expect(this.page.getByRole('heading', { name: 'Enter your PIN' })).toBeVisible();
    await this.page.getByLabel('PIN', { exact: true }).fill(pin);
    await this.page.getByRole('button', { name: 'Show my ballot' }).click();
  }

  async waitForUnlock(): Promise<void> {
    await expect(this.page.getByRole('heading', { name: 'Enter your PIN' })).toBeVisible();
  }

  async waitForBallot(): Promise<void> {
    await expect(this.page.getByRole('heading', { level: 1 })).toBeVisible();
    await expect(this.page.getByRole('button', { name: 'Continue', exact: true })).toBeVisible();
  }

  /** The ballot rows: nominees first, Abstain last. The radios are visually hidden. */
  private rows() {
    return this.page.locator('label:has(input[name="choice"])');
  }

  async choose(choiceIndexOrAbstain: number | 'abstain'): Promise<void> {
    const row =
      choiceIndexOrAbstain === 'abstain'
        ? this.rows().filter({ hasText: 'Choose nobody' })
        : this.rows().nth(choiceIndexOrAbstain);
    await row.click();
    await expect(row.locator('input')).toBeChecked();
  }

  async chooseNamed(name: string): Promise<void> {
    const row = this.rows().filter({ hasText: name });
    await row.click();
    await expect(row.locator('input')).toBeChecked();
  }

  async review(): Promise<void> {
    await this.page.getByRole('button', { name: 'Continue', exact: true }).click();
    await expect(this.page.getByRole('dialog')).toBeVisible();
  }

  async castBallot(choiceIndexOrAbstain: number | 'abstain'): Promise<{ inclusionCode: string }> {
    await this.choose(choiceIndexOrAbstain);
    return this.send();
  }

  /** Reviews and sends the choice already made. */
  async send(): Promise<{ inclusionCode: string }> {
    await this.review();
    await this.page.getByRole('button', { name: 'Send my vote' }).click();
    await expect(this.page.getByRole('heading', { name: 'Your vote is in' })).toBeVisible();
    await expect(this.page.getByAltText('Receipt QR code')).toBeVisible();
    const inclusionCode =
      (await this.page.locator('img[alt="Receipt QR code"] + p').textContent())?.replace(/\s/g, '') ?? '';
    expect(inclusionCode.length).toBeGreaterThan(4);
    return { inclusionCode };
  }

  async dismissReceipt(): Promise<void> {
    await this.page.getByRole('button', { name: 'Done', exact: true }).click();
    await expect(this.page.getByRole('heading', { name: 'Your vote is in' })).toBeHidden();
  }

  /** After the receipt, the same round needs the PIN again. */
  async voteAgain(): Promise<void> {
    await expect(this.page.getByRole('heading', { name: 'You have voted' })).toBeVisible();
    await this.page.getByRole('button', { name: 'Enter PIN again' }).click();
  }
}
