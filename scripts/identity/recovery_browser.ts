// With the web build on RCHAT_WEB_PORT, run bun scripts/identity/recovery_browser.ts.
import assert from 'node:assert/strict'
import type { Page } from 'playwright-core'
import type { ApiErrorBody, AuthResp, TwoFactorStatus } from '../../apps/web/app/lib/api/gen'
import { accountTile, openAccountSettings } from '../browser_account'
import { layoutCheck, scenarios } from './browser'
import { codeFor } from './totp'

const button = (page: Page, name: string) => page.getByRole('button', { name, exact: true }).last()

async function paste(page: Page, words: string) {
  await page.getByLabel('Word 1', { exact: true }).evaluate((field, text) => {
    const clip = new DataTransfer()
    clip.setData('text/plain', text)
    field.dispatchEvent(
      new ClipboardEvent('paste', { clipboardData: clip, bubbles: true, cancelable: true })
    )
  }, words)
}

await scenarios(
  'backup phrase and lost phone',
  async ({ base, password, api, register }, first, mobile, anotherPage) => {
    const username = 'bob'
    const alias = 'b\u043eb'
    await register('alice')
    await register(username)
    const ready = async (page: Page) => {
      if (mobile) await page.getByRole('tab', { name: 'You' }).click()
      await (mobile ? button(page, 'Settings') : accountTile(page)).waitFor()
    }
    const security = async (page: Page) => {
      if (mobile) await button(page, 'Settings').click()
      else await openAccountSettings(page)
      await page.locator('[data-settings-section="security"]').click()
    }
    const login = async (page: Page, name: string) => {
      await page.goto(base + '/login/')
      await page.getByRole('textbox', { name: 'Username' }).fill(name)
      await page.getByLabel('Password', { exact: true }).fill(password)
      await page.locator('form button[type=submit]').last().click()
    }
    // A fresh password check for the same account is allowed every three seconds.
    const nextCheck = () => Bun.sleep(3100)
    const confirm = async () => {
      await first
        .getByRole('dialog')
        .last()
        .getByLabel('Current password', { exact: true })
        .fill(password)
      await button(first, 'Confirm password').click()
    }
    await login(first, username)
    await ready(first)
    await security(first)
    await button(first, 'Set up backup phrase').click()
    const dialog = first.getByRole('dialog').last()
    const list = dialog.locator('ol[aria-label="Backup phrase"] li')
    await list.first().waitFor()
    const words = (await list.allTextContents()).map(s => s.split(' ').at(-1))
    assert.equal(words.length, 12)
    await button(first, 'I saved the words').click()
    await button(first, 'Skip').click()
    await nextCheck()
    await confirm()
    await button(first, 'Change backup phrase').waitFor()
    await button(first, 'Set up two-factor').click()
    await nextCheck()
    await confirm()
    await first.getByRole('img', { name: 'Authenticator setup QR code' }).waitFor()
    await first.getByText(/your backup phrase alone/).waitFor()
    const key = await dialog.locator('code').first().innerText()
    const code = codeFor(key)
    assert(code)
    await first.getByLabel('Authenticator code', { exact: true }).fill(code)
    await button(first, 'Turn on').click()
    await first.getByRole('heading', { name: 'Save your recovery codes' }).waitFor()
    const codes = await dialog.locator('li code').allTextContents()
    assert.equal(new Set(codes).size, 10)
    await first.getByText('I saved them somewhere safe').click()
    await button(first, 'Done').click()
    await button(first, 'Turn off two-factor').waitFor()
    await first.keyboard.press('Escape')
    const second = await anotherPage()
    await nextCheck()
    await login(second, alias)
    await button(second, 'Use your backup phrase instead').click()
    await paste(second, words.join(' '))
    await layoutCheck(second)
    await button(second, 'Log in').click()
    await first
      .getByText(/Someone signed in with your backup phrase/)
      .first()
      .waitFor()
    await ready(second)

    // Use genuine challenges to reach the low-code threshold without editing the database.
    for (const recovery_code of codes.slice(0, 7)) {
      await nextCheck()
      const challenge = await api<ApiErrorBody>(
        '/auth/login',
        'POST',
        undefined,
        { username, password },
        401
      )
      const step = challenge.second_factor
      assert(step && step.username === username)
      const session = await api<AuthResp>('/auth/second_factor', 'POST', undefined, {
        username,
        pending: step.pending,
        recovery_code,
      })
      assert.equal(session.user.username, username)
    }
    const third = await anotherPage()
    await nextCheck()
    await login(third, alias)
    await button(third, 'Use a recovery code').click()
    await third.getByLabel('Enter a recovery code').fill(codes[7])
    await button(third, 'Log in').click()
    await first
      .getByText(/Someone signed in with a recovery code/)
      .first()
      .waitFor()
    await ready(third)
    await third.getByText('You have 2 recovery codes left.').first().waitFor()
    await button(third, 'Get new ones').click()
    await third.getByText('Your old recovery codes will stop working immediately.').waitFor()
    await third.keyboard.press('Escape')
    await button(third, 'Turn off two-factor').click()
    await button(third, 'Use backup phrase').click()
    await third
      .getByRole('dialog')
      .last()
      .getByLabel('Current password', { exact: true })
      .fill(password)
    await paste(third, words.join(' '))
    await layoutCheck(third)
    await nextCheck()
    await button(third, 'Confirm password and backup phrase').click()
    await button(third, 'Set up two-factor').waitFor()
    await nextCheck()
    const again = await api<AuthResp>('/auth/login', 'POST', undefined, { username, password })
    const status = await api<TwoFactorStatus>('/me/two_factor', 'GET', again.token)
    assert.equal(status.on, false)
    assert.equal(status.recovery_codes_left, 0)
    assert.equal(status.remembered_devices, 0)
  }
)
