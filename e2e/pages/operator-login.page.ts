import { expect, Page } from '@playwright/test';

export class OperatorLoginPage {
  constructor(private readonly page: Page, private readonly baseUrl: string) {}

  async goto(): Promise<void> {
    await this.page.goto(`${this.baseUrl}/operator`);
  }

  async signIn(username: string, password: string): Promise<void> {
    await this.page.getByLabel('Username', { exact: true }).fill(username);
    await this.page.getByLabel('Password', { exact: true }).fill(password);
    await this.page.getByRole('button', { name: 'Sign in', exact: true }).click();
  }

  async expectError(text = 'Invalid credentials.'): Promise<void> {
    await expect(this.page.getByRole('alert')).toContainText(text);
  }
}
