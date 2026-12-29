// Run with a production web build on RCHAT_WEB_PORT and RCHAT_SERVER set
// to the server binary. The browser and native client use separate sessions.
import assert from 'node:assert/strict'
import { mkdtemp, readFile, rm } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import type { Page } from 'playwright-core'
import { openAccountSettings } from '../browser_account'
import { scenarios } from './browser'

import type { Site } from './instance'

export async function encryptedPair(
  { base, api, register, password }: Site,
  first: Page,
  anotherPage: () => Promise<Page>
) {
  const owner = await register('owner')
  const alice = await register('alice')
  await register('bob')
  const dm = await api<{ id: number }>('/dms', 'POST', alice, { username: 'bob' })
  const login = async (page: Page, name: string) => {
    page.setDefaultTimeout(30_000)
    await page.goto(base + '/login/')
    await page.getByRole('textbox', { name: 'Username' }).fill(name)
    await page.getByLabel('Password', { exact: true }).fill(password)
    const registered = page.waitForResponse(
      response =>
        response.url().endsWith('/e2ee/devices') &&
        response.ok() &&
        response.request().method() === 'POST'
    )
    await page.locator('form button[type=submit]').last().click()
    await registered
    return page
  }
  const a = await login(first, 'alice')
  const b = await login(await anotherPage(), 'bob')
  await Promise.all(
    [a, b].map(async page => {
      const synced = page.waitForResponse(
        response => new URL(response.url()).pathname.endsWith('/e2ee/welcomes') && response.ok()
      )
      await page.goto(base + '/dm/' + dm.id + '/')
      await synced
    })
  )
  for (const page of [a, b]) {
    const lock = page.locator('[data-dm-lock="off"]:visible, [data-dm-lock="on"]:visible').first()
    await lock.waitFor()
    if ((await lock.getAttribute('data-dm-lock')) === 'off') await lock.click()
    await page.locator('[data-dm-lock="on"]:visible').first().waitFor({ timeout: 90_000 })
  }
  const send = async (page: Page, text: string) => {
    const field = page.locator('textarea[data-composer="hosted"]:visible').first()
    await field.fill(text)
    await field.press('Enter')
    const confirm = page.getByRole('dialog').getByRole('button', { name: 'Send encrypted' })
    const sent = page.locator('[data-row]', { hasText: text }).last()
    await confirm.or(sent).first().waitFor()
    if (await confirm.isVisible()) await confirm.click()
  }
  const read = (page: Page, text: string) =>
    page
      .locator('[data-row]', { hasText: text })
      .last()
      .locator('[data-e2ee-body="ok"]')
      .waitFor({ timeout: 90_000 })
  await send(a, 'begin encrypted conversation')
  await read(b, 'begin encrypted conversation')
  console.log('Browser devices joined the encrypted DM')

  return { owner, a, b, alice, dm, send, read }
}

async function run() {
  await scenarios(
    'Encrypted Rust client',
    async (site, first, mobile, anotherPage) => {
      const dir = await mkdtemp(join(tmpdir(), 'rchat-devices-'))
      try {
        const { base, password, api } = site
        const { a, b, alice, dm, send, read } = await encryptedPair(site, first, anotherPage)
        const child = Bun.spawn(
          process.env.RCHAT_DEVICE_BIN
            ? [process.env.RCHAT_DEVICE_BIN, '--ignored', '--nocapture']
            : [
                'cargo',
                'test',
                '--locked',
                '-p',
                'rchat-client',
                '--features',
                'e2ee',
                '--test',
                'browser_device',
                '--',
                '--ignored',
                '--nocapture',
              ],
          {
            env: {
              ...process.env,
              RCHAT_DEVICE_SITE: base,
              RCHAT_DEVICE_TEST: dir,
              RCHAT_DEVICE_PASSWORD: password,
            },
            stdout: 'inherit',
            stderr: 'inherit',
          }
        )
        try {
          const limit = Date.now() + 240_000
          const file = join(dir, 'qr')
          while (!(await Bun.file(file).exists())) {
            assert(
              child.exitCode === null && Date.now() < limit,
              'Native device did not request approval'
            )
            await Bun.sleep(250)
          }
          const code = await readFile(file, 'utf8')
          assert(code.startsWith('rchat-approve:2:alice:'))
          await a.getByRole('button', { name: 'Approve', exact: true }).first().click()
          await a.getByPlaceholder('rchat-approve:...').fill(code)
          await a.getByRole('button', { name: 'Continue', exact: true }).click()
          await a.getByRole('dialog').getByRole('button', { name: 'Approve', exact: true }).click()
          await a.getByText('can now read your encrypted messages').waitFor()
          await a.keyboard.press('Escape')
          console.log('Browser approved the native device')
          await send(b, 'from the browser')
          await read(a, 'from the browser')
          await read(b, 'from the library')
          await read(a, 'from the library')
          console.log('Both browsers read the encrypted reply')
          if (mobile) {
            await a.goto(base + '/')
            await a.getByRole('tab', { name: 'You' }).click()
            await a.getByRole('button', { name: 'Settings', exact: true }).click()
          } else await openAccountSettings(a)
          await a.locator('[data-settings-section="security"]:visible').first().click()
          const rows = a.locator('[data-e2ee-devices] [data-e2ee-device="active"]')
          await rows
            .filter({ hasText: 'Library' })
            .getByRole('button', { name: 'Device actions' })
            .click()
          await a.getByText('Revoke device', { exact: true }).last().click()
          await a.getByRole('dialog').getByRole('button', { name: 'Revoke', exact: true }).click()
          await rows.filter({ hasText: 'Library' }).waitFor({ state: 'detached' })
          assert.equal(await child.exited, 0)
          const history = await api<{ content: string; e2ee?: unknown }[]>(
            '/dms/' + dm.id + '/messages',
            'GET',
            alice
          )
          assert.equal(history.length, 3)
          assert(history.every(message => message.e2ee))
          for (const text of [
            'begin encrypted conversation',
            'from the browser',
            'from the library',
            'must stay private',
          ]) {
            assert(!JSON.stringify(history).includes(text))
          }
          console.log('Removal stopped reading and sending, and the server holds no message text')
        } finally {
          if (child.exitCode === null) child.kill()
          await child.exited
        }
      } finally {
        await rm(dir, { recursive: true, force: true })
      }
    },
    { E2EE: 'on', RATE_LIMIT_BURST: '600' }
  )
}
if (import.meta.main) await run()
