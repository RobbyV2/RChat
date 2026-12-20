// Run against a production web build with RCHAT_WEB_PORT and RCHAT_SERVER set.
import assert from 'node:assert/strict'
import type { Page } from 'playwright-core'
import type { PowAdmin } from '../../apps/web/app/lib/api/gen'
import { layoutCheck, scenarios } from '../identity/browser'
import type { Site } from '../identity/instance'

async function check(site: Site, page: Page, mobile: boolean, another: () => Promise<Page>) {
  const { base, api, register, password } = site
  const admin = await register('morgan')
  const member = await register('sasha')
  const read = () => api<PowAdmin>('/admin/pow', 'GET', admin)
  const login = async (client: Page, username: string) => {
    await client.goto(base + '/login/')
    await client.getByRole('textbox', { name: 'Username' }).fill(username)
    await client.getByLabel('Password', { exact: true }).fill(password)
    await client.locator('form button[type=submit]').last().click()
    await client.waitForURL(url => !url.pathname.startsWith('/login'))
    await client.goto(base + '/admin/pow/')
  }
  const button = (name: string) => page.getByRole('button', { name, exact: true }).last()
  const save = async (group: string) => {
    const response = page.waitForResponse(
      r => r.request().method() === 'PATCH' && r.url().endsWith('/admin/pow')
    )
    await button('Save ' + group).click()
    assert.equal((await response).status(), 200)
    await button('Save ' + group).waitFor({ state: 'hidden' })
  }
  await login(page, 'morgan')
  await button('Copy network check').waitFor()
  await page.getByText('127.0.0.1', { exact: true }).first().waitFor()
  await page.getByRole('radio', { name: /Without an account/ }).click()
  await save('Who solves')
  assert.equal((await read()).values.pow_who, 'guests')
  if (mobile) await button('Puzzle strength').click()
  const exact = page.getByLabel('Strength in tries', { exact: true })
  await exact.fill('65536')
  await save('Puzzle strength')
  assert.equal((await read()).values.pow_work_general, '65536')
  if (mobile) await button('Action classes').click()
  const cost = page.getByLabel('Read cost', { exact: true })
  await cost.clear()
  assert.equal(await cost.inputValue(), '')
  await cost.fill('10001')
  assert.equal(await cost.inputValue(), '10001')
  assert.equal(await cost.evaluate(el => (el as HTMLInputElement).checkValidity()), false)
  await cost.fill('3')
  await save('Action classes')
  assert.match((await read()).values.pow_classes, /"read":\s*\{[^}]*"cost":\s*3/)
  await layoutCheck(page)
  const before = (await read()).keys.map(k => k.kid)
  await button('End all trust tokens').click()
  await page.getByRole('dialog').last().getByRole('button', { name: 'Cancel', exact: true }).click()
  assert.deepEqual(
    (await read()).keys.map(k => k.kid),
    before
  )
  await button('End all trust tokens').click()
  const rotation = page.waitForResponse(
    r => r.request().method() === 'POST' && r.url().endsWith('/admin/pow/rotate')
  )
  await button('End all tokens').click()
  assert.equal((await rotation).status(), 204)
  assert.notDeepEqual(
    (await read()).keys.map(k => k.kid),
    before
  )
  const second = await another()
  await login(second, 'sasha')
  await api('/admin/network', 'GET', member, undefined, 404)
  await api('/admin/pow', 'GET', member, undefined, 404)
  await second
    .locator(
      'textarea[data-composer]:visible, [aria-label="Menu"]:visible, [aria-label="User settings"]:visible'
    )
    .first()
    .waitFor()
  assert.equal(await second.getByText('End all trust tokens', { exact: true }).count(), 0)
}

await scenarios('proof of work and network check', check)
