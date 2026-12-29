// Use a production web build on RCHAT_WEB_PORT and a local server in RCHAT_SERVER.
import assert from 'node:assert/strict'
import { randomBytes } from 'node:crypto'
import { mkdtemp, rename, rm, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import type { Page } from 'playwright-core'
import { openAccountSettings } from '../browser_account'
import { responseBody } from '../browser_api'
import type { RegisteredApplication } from '../../apps/web/app/lib/api/gen'
import { encryptedPair } from './encrypted_client'
import { layoutCheck, scenarios } from './browser'
import type { Site } from './instance'
import { redirect } from './provider'
import { pkcePair } from './rp/oidc'

const callback = 'https://reader.example/return'
const permissions = [
  'openid',
  'profile',
  'dms.read',
  'dms.send',
  'realtime',
  'encrypted.read',
  'encrypted.send',
]

async function run(site: Site, first: Page, mobile: boolean, anotherPage: () => Promise<Page>) {
  const scopes = mobile ? permissions.filter(s => s !== 'realtime') : permissions
  const { base, api, password } = site
  const dir = await mkdtemp(join(tmpdir(), 'rchat-application-'))
  try {
    const { owner, a, b, dm, read } = await encryptedPair(site, first, anotherPage)
    const registered = await api<RegisteredApplication>('/applications', 'POST', owner, {
      kind: 'oauth',
      name: 'Reading list',
      redirect_uris: [callback],
      require_par: true,
      scopes,
    })
    const { client_id, client_secret } = registered
    assert(client_secret)
    const headers = {
      Authorization: 'Basic ' + Buffer.from(client_id + ':' + client_secret).toString('base64'),
      'Content-Type': 'application/x-www-form-urlencoded',
    }
    const post = async (path: string, body: Record<string, string>) => {
      const response = await fetch(base + path, {
        method: 'POST',
        headers,
        body: new URLSearchParams(body).toString(),
        redirect: 'error',
      })
      const result = await response.json()
      if (!response.ok) {
        const problem = result as { error?: string; error_description?: string }
        throw new Error([path, response.status, problem.error, problem.error_description].join(' '))
      }
      return result
    }
    const child = Bun.spawn(
      process.env.RCHAT_APPLICATION_BIN
        ? [process.env.RCHAT_APPLICATION_BIN, '--ignored', '--nocapture']
        : [
            'cargo',
            'test',
            '--locked',
            '-p',
            'rchat-client',
            '--features',
            'e2ee',
            '--test',
            'application_device',
            '--',
            '--ignored',
            '--nocapture',
          ],
      {
        env: {
          ...process.env,
          RCHAT_DEVICE_SITE: base,
          RCHAT_DEVICE_TEST: dir,
          RCHAT_DEVICE_APP: client_id,
          RCHAT_DEVICE_DM: String(dm.id),
        },
        stdout: 'inherit',
        stderr: 'inherit',
      }
    )
    const publish = async (name: string, value = '') => {
      await writeFile(join(dir, 'pending'), value, { mode: 0o600 })
      await rename(join(dir, 'pending'), join(dir, name))
    }
    const wait = async (name: string) => {
      const until = Date.now() + 120000
      const file = join(dir, name)
      while (!(await Bun.file(file).exists())) {
        assert(
          child.exitCode === null && Date.now() < until,
          'Native application did not reach ' + name
        )
        await Bun.sleep(150)
      }
      return Bun.file(file).text()
    }
    try {
      const keys = await wait('public')
      const { verifier, challenge } = pkcePair()
      const state = crypto.randomUUID()
      const pushed = (await post('/oauth/par', {
        client_id,
        response_type: 'code',
        redirect_uri: callback,
        scope: scopes.join(' '),
        code_challenge_method: 'S256',
        code_challenge: challenge,
        state,
        nonce: crypto.randomUUID(),
        prompt: 'consent',
        e2ee_device: keys,
      })) as { request_uri: string }
      const url = await redirect(
        base +
          '/oauth/authorize?' +
          new URLSearchParams({ client_id, request_uri: pushed.request_uri })
      )
      assert.equal(url.origin, base)
      await a.route('https://reader.example/**', route =>
        route.fulfill({ contentType: 'text/html', body: 'Callback received' })
      )
      await a.goto(url.href)
      await a.getByRole('checkbox', { name: /bob/ }).check()
      await layoutCheck(a)
      await a.getByRole('button', { name: 'Allow Reading list', exact: true }).click()
      await a.getByLabel('Current password', { exact: true }).fill(password)
      const decision = a.waitForResponse(
        response => {
          const url = new URL(response.url())
          return (
            response.ok() &&
            response.request().method() === 'POST' &&
            /\/oauth\/requests\/[^/]+\/decision$/.test(url.pathname)
          )
        },
        { timeout: 120_000 }
      )
      const encryptedApproval = a.waitForResponse(
        response => {
          const url = new URL(response.url())
          return (
            response.request().method() === 'POST' &&
            url.pathname.endsWith('/e2ee/application_devices')
          )
        },
        { timeout: 120_000 }
      )
      await a.getByRole('button', { name: 'Confirm password', exact: true }).click()
      const result = await responseBody<{ redirect_to: string }>(await decision)
      const encryptedResponse = await encryptedApproval
      if (!encryptedResponse.ok()) {
        const detail = await encryptedResponse.text().catch(() => '')
        throw new Error(
          `Encrypted application registration returned ${encryptedResponse.status}: ${detail}`
        )
      }
      const destination = new URL(result.redirect_to)
      await a.waitForURL(u => u.href === destination.href, {
        timeout: 120_000,
        waitUntil: 'commit',
      })
      const returned = new URL(a.url())
      assert.equal(returned.searchParams.get('state'), state)
      const code = returned.searchParams.get('code')
      assert(code)
      const tokens = (await post('/oauth/token', {
        grant_type: 'authorization_code',
        code,
        code_verifier: verifier,
        redirect_uri: callback,
      })) as { access_token: string; refresh_token: string; scope: string }
      assert(tokens.scope.split(' ').includes('encrypted.send'))
      await a.goto(base + '/dm/' + dm.id + '/')
      await read(a, 'begin encrypted conversation')
      await publish('issued', tokens.access_token)
      await wait('joined')
      console.log('The approved application joined without receiving earlier DM text')
      const composer = b.locator('textarea[data-composer="hosted"]:visible').first()
      await composer.fill('from the peer')
      await composer.press('Enter')
      const hold = b.getByRole('dialog', { name: 'New application in this chat' })
      await hold.getByText('Reading list', { exact: true }).waitFor()
      await hold.getByRole('button', { name: 'Send anyway' }).click()
      await read(a, 'from the peer')
      const attribution = (text: string) =>
        b.locator('[data-e2ee-body="ok"]', { hasText: text }).locator('[data-e2ee-application]')
      await read(b, 'from the peer')
      assert.equal(await attribution('from the peer').count(), 0)
      assert.equal(await attribution('begin encrypted conversation').count(), 0)
      await publish('sent')
      await wait('reply')
      await read(b, 'from the application')
      assert.equal(await attribution('from the application').innerText(), 'through Reading list')
      console.log('Both sides read the new messages after the peer confirmed the named application')
      const refreshed = (await post('/oauth/token', {
        grant_type: 'refresh_token',
        refresh_token: tokens.refresh_token,
      })) as { access_token: string; scope: string }
      assert(refreshed.scope.split(' ').includes('encrypted.read'))
      await publish('refreshed', refreshed.access_token)
      await wait('reconnected')
      await read(b, 'after reconnect')
      assert.equal(await attribution('after reconnect').innerText(), 'through Reading list')
      console.log('Device survived refresh, restart, rotation and resync')
      if (mobile) {
        await a.goto(base + '/')
        await a.getByRole('tab', { name: 'You' }).click()
        await a.getByRole('button', { name: 'Settings', exact: true }).click()
      } else await openAccountSettings(a)
      await a.locator('[data-settings-section="applications"]:visible').first().click()
      const edit = a.getByRole('button', { name: 'Change encrypted access' })
      await edit.click()
      await a.getByRole('checkbox', { name: /bob/ }).uncheck()
      await a.getByRole('button', { name: 'Remove encrypted access' }).click()
      await edit.waitFor({ state: 'detached' })
      await publish('removed')
      assert.equal(await child.exited, 0)
      console.log('Removal stopped decryption, sending and reopening')
    } finally {
      if (child.exitCode === null) child.kill()
      await child.exited
    }
  } finally {
    await rm(dir, { recursive: true, force: true })
  }
}

if (import.meta.main) {
  await scenarios('Encrypted application', run, port => ({
    PUBLIC_URL: 'http://127.0.0.1:' + port,
    E2EE: 'on',
    FEATURE_OAUTH_PROVIDER: 'on',
    APP_ENCRYPTED_ACCESS: 'on',
    ENCRYPTION_KEYS: 'site:' + randomBytes(32).toString('base64url'),
    RATE_LIMIT_BURST: '600',
  }))
}
