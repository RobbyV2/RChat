// Test a fresh issuer with the independent relying party and a second RChat
// instance. Run with bun scripts/identity/provider.ts after building server.
import assert from 'node:assert/strict'
import { freePort, withSite, type Site } from './instance'
import { startRig } from './rp/server'
import { pkcePair } from './rp/oidc'
import type {
  AuthorizationRequest,
  AuthorizationResult,
  RegisteredApplication,
  ExchangeResp,
  Me,
  LogoutResult,
} from '../../apps/web/app/lib/api/gen'

export async function redirect(url: string) {
  const response = await fetch(url, { redirect: 'manual' })
  assert(
    [302, 303].includes(response.status),
    `Expected a redirect from ${new URL(url).pathname}, got ${response.status}`
  )
  const location = response.headers.get('location')
  assert(location)
  return new URL(location, url)
}

export async function decision(site: Site, token: string, page: URL, servers: string[] = []) {
  assert.equal(page.origin, site.base)
  const parts = /^\/authorize\/([^/]+)\/$/.exec(page.pathname)
  assert(parts, 'Expected the consent page')
  const path = '/oauth/requests/' + parts[1]
  const request = await site.api<AuthorizationRequest>(path, 'GET', token)
  const answer = await site.api<AuthorizationResult>(path + '/decision', 'POST', token, {
    approve: true,
    scopes: request.scopes,
    servers,
    reauth: { password: site.password },
  })
  return new URL(answer.redirect_to)
}

export async function until(check: () => Promise<boolean>, description: string) {
  const end = Date.now() + 30000
  do {
    if (await check()) return
    await Bun.sleep(250)
  } while (Date.now() < end)
  throw Error('Timed out waiting for ' + description)
}

async function relyingParty(a: Site, token: string, port: number) {
  const origin = 'http://127.0.0.1:' + port
  const app = await a.api<RegisteredApplication>('/applications', 'POST', token, {
    kind: 'oauth',
    name: 'Reading list',
    client_type: 'public',
    redirect_uris: [origin + '/cb'],
    post_logout_uris: [origin + '/signed_out'],
    backchannel_uri: origin + '/backchannel',
    backchannel_session: true,
  })
  const rig = startRig({ issuer: a.base, clientId: app.client_id, port })
  try {
    const { url } = await rig.rp.begin()
    const destination = await decision(a, token, await redirect(url))
    assert.equal(destination.origin, origin)
    const session = await rig.rp.complete(destination.href)
    const info = await rig.rp.userinfo(session.id)
    assert.equal(info.preferred_username, 'carol')
    assert.equal(info.sub, session.sub)
    const next = await rig.rp.refresh(session.id)
    assert.equal(next.sub, session.sub)
    const logout = await rig.rp.logoutUrl(next.id)
    const page = await redirect(logout.url)
    const handle = /^\/logout\/([^/]+)\/$/.exec(page.pathname)
    assert(handle)
    const result = await a.api<LogoutResult>(
      '/oauth/logout/' + handle[1] + '/decision',
      'POST',
      token,
      { also_site: false }
    )
    assert(result.redirect_to)
    const back = new URL(result.redirect_to)
    assert.equal(back.origin, origin)
    assert.equal(back.searchParams.get('state'), logout.state)
    await until(async () => !!rig.rp.sessions.get(next.id)?.ended, 'the signed logout notice')
    console.log('Relying party passed discovery, consent, user info, refresh and signed logout')
  } finally {
    rig.stop()
  }
}

async function secondInstance(a: Site, token: string, port: number) {
  const origin = 'https://second.example'
  const base = 'http://127.0.0.1:' + port
  const scopes = ['openid', 'profile', 'servers', 'servers.members.read']
  const app = await a.api<RegisteredApplication>('/applications', 'POST', token, {
    kind: 'oauth',
    name: 'Second site',
    scopes,
    redirect_uris: [origin + '/api/auth/oidc/chata/callback'],
    post_logout_uris: [origin + '/login'],
    backchannel_uri: base + '/api/v1/auth/oidc/chata/backchannel_logout',
    backchannel_session: true,
  })
  assert(app.client_secret)
  await a.api('/servers', 'POST', token, { name: 'orchard' })
  await withSite(
    async b => {
      const admin = await b.register('alex')
      await b.api('/servers', 'POST', admin, { name: 'garden' })
      const login = async (confirm: boolean) => {
        const { verifier, challenge } = pkcePair()
        const url =
          b.base +
          '/api/v1/auth/oidc/chata/start?return=web&challenge=' +
          challenge +
          (confirm ? '&confirm=1' : '')
        const begin = await redirect(url)
        assert.equal(begin.origin, a.base, 'B could not discover A')
        const callback = await decision(a, token, await redirect(begin.href), ['orchard'])
        assert.equal(callback.origin, origin)
        // Simulate the TLS terminator by sending only the path to B's local listener.
        const returned = await redirect(b.base + callback.pathname + callback.search)
        assert.equal(returned.origin, origin)
        const code = returned.searchParams.get('code')
        assert(code, 'Second instance did not accept the authorization response')
        const path = '/auth/oidc/exchange' + (confirm ? '/confirmation' : '')
        const result = await b.api<ExchangeResp>(path, 'POST', undefined, {
          code,
          verifier,
          ...(confirm ? { confirm_as: 'carol' } : {}),
        })
        assert(result.kind === 'session')
        if (confirm) assert(result.confirmation)
        return result.token
      }
      const session = await login(false)
      const me = await b.api<Me>('/me', 'GET', session)
      assert.equal(me.username, 'carol')
      assert(
        me.servers.some(server => server.name === 'garden'),
        'Missing mapped membership'
      )
      const confirmation = await login(true)
      await b.api('/me', 'GET', confirmation)
      await a.api('/auth/logout', 'POST', token)
      await until(async () => {
        const status = await Promise.all(
          [session, confirmation].map(async value => {
            const response = await fetch(b.base + '/api/v1/me', {
              headers: { Authorization: 'Bearer ' + value },
            })
            await response.body?.cancel()
            return response.status
          })
        )
        return status.every(s => s === 401)
      }, 'sign-out at A to end B sessions')
      console.log('Two instances passed sign-in, group mapping, confirmation and sign-out')
    },
    {
      port,
      env: {
        APP_MODE: 'api-only',
        PUBLIC_URL: origin,
        OIDC_PROVIDERS: 'chata',
        OIDC_CHATA_ISSUER: a.base,
        OIDC_CHATA_CLIENT_ID: app.client_id,
        OIDC_CHATA_CLIENT_SECRET: app.client_secret,
        OIDC_CHATA_SCOPES: scopes.join(' '),
        OIDC_CHATA_TWO_FACTOR: 'amr',
        OIDC_CHATA_AUTO_CREATE: 'true',
        SSO_GROUP_MAP: JSON.stringify({ orchard: [{ server: 'garden' }] }),
      },
    }
  )
}

export async function provider() {
  const port = await freePort(),
    rig = await freePort(),
    second = await freePort()
  await withSite(
    async a => {
      const token = await a.register('carol')
      await relyingParty(a, token, rig)
      await secondInstance(a, token, second)
    },
    {
      port,
      env: {
        APP_MODE: 'api-only',
        PUBLIC_URL: 'http://127.0.0.1:' + port,
        APP_ALLOW_LOOPBACK_LOGOUT: 'true',
        WEBHOOK_ALLOWED_HOSTS: '127.0.0.1:' + rig + ',127.0.0.1:' + second,
      },
    }
  )
}

if (import.meta.main) await provider()
