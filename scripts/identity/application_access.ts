// Run with bun scripts/identity/application_access.ts after building server.
// All accounts, applications, codes and messages live only on the temporary site.
import assert from 'node:assert/strict'
import { setTimeout as delay } from 'node:timers/promises'
import type {
  ApprovedServer,
  AuthorizationRequest,
  AuthorizationResult,
  ConnectedApplication,
  CreatedServer,
  DeviceAuthorization,
  DeviceReview,
  GrantActivity,
  Me,
  RegisteredApplication,
  TokenResponse,
} from '../../apps/web/app/lib/api/gen'
import { freePort, withSite, type Site } from './instance'
import { redirect } from './provider'
import { parseCallback, pkcePair, randomToken } from './rp/oidc'

async function form<T>(
  site: Site,
  path: string,
  fields: Record<string, string>,
  authorization?: string,
  status = 200
): Promise<T> {
  const reply = await fetch(site.base + '/oauth/' + path, {
    method: 'POST',
    redirect: 'error',
    headers: authorization ? { Authorization: authorization } : {},
    body: new URLSearchParams(fields),
  })
  assert.equal(reply.status, status, path + ' returned ' + reply.status)
  return reply.json() as Promise<T>
}

async function application(site: Site, developer: string, alice: string, bob: string) {
  const { api, base } = site
  const channel = async (name: string) =>
    '/channels/' +
    (await api<CreatedServer>('/servers', 'POST', alice, { name })).channels[0].id +
    '/messages'
  const orchard = await channel('orchard')
  const garden = await channel('garden')
  const read = ['openid', 'profile', 'servers', 'servers.members.read', 'messages.read']
  const write = [...read, 'messages.send']
  // Parse the issuer's return value locally. No request goes to this callback.
  const callback = 'https://127.0.0.1/return'
  const app = await api<RegisteredApplication>('/applications', 'POST', developer, {
    kind: 'oauth',
    name: 'Local journal',
    redirect_uris: [callback],
    require_par: true,
    scopes: write,
    optional_scopes: ['messages.send'],
  })
  assert(app.client_secret)
  const auth = 'Basic ' + Buffer.from(app.client_id + ':' + app.client_secret).toString('base64')
  const grants = (session: string) => api<ConnectedApplication[]>('/me/grants', 'GET', session)
  const inspect = (token: string) =>
    form<{ active: boolean; scope?: string }>(site, 'introspect', { token }, auth)
  const refresh = (token: TokenResponse, status = 200) => {
    assert(token.refresh_token)
    return form<TokenResponse & { error?: string }>(
      site,
      'token',
      { grant_type: 'refresh_token', refresh_token: token.refresh_token },
      auth,
      status
    )
  }
  const check = async (token: TokenResponse, scopes: string[], servers: string[]) => {
    const info = await inspect(token.access_token)
    assert(info.active)
    assert.deepEqual(new Set(info.scope?.split(' ')), new Set(scopes))
    const visible = await api<ApprovedServer[]>('/oauth/servers', 'GET', token.access_token)
    assert.deepEqual(new Set(visible.map(s => s.key)), new Set(servers))
  }
  const ended = async (token: TokenResponse) => {
    assert(!(await inspect(token.access_token)).active)
    await api('/oauth/servers', 'GET', token.access_token, undefined, 401)
    assert.equal((await refresh(token, 400)).error, 'invalid_grant')
  }
  const begin = async (session: string) => {
    const state = randomToken()
    const { verifier, challenge } = pkcePair()
    const par = await form<{ request_uri: string }>(
      site,
      'par',
      {
        client_id: app.client_id,
        response_type: 'code',
        redirect_uri: callback,
        scope: write.join(' '),
        state,
        nonce: randomToken(),
        prompt: 'consent',
        code_challenge_method: 'S256',
        code_challenge: challenge,
      },
      auth,
      201
    )
    const query = new URLSearchParams({ client_id: app.client_id, request_uri: par.request_uri })
    const page = await redirect(base + '/oauth/authorize?' + query)
    assert.equal(page.origin, base)
    const handle = /^\/authorize\/([^/]+)\/$/.exec(page.pathname)
    assert(handle)
    const path = '/oauth/requests/' + handle[1]
    const consent = await api<AuthorizationRequest>(path, 'GET', session)
    assert.equal(consent.application.id, app.client_id)
    assert.deepEqual(consent.optional_scopes, ['messages.send'])
    assert.deepEqual(new Set(consent.selected_scopes), new Set(read))
    const decide = async (approve: boolean, scopes: string[], servers: string[]) => {
      const result = await api<AuthorizationResult>(path + '/decision', 'POST', session, {
        approve,
        scopes,
        servers,
      })
      const url = new URL(result.redirect_to)
      assert(url.origin + url.pathname === callback)
      assert(url.searchParams.get('state') === state && url.searchParams.get('iss') === base)
      return url
    }
    const approve = async (scopes: string[], servers: string[]) => {
      const response = await decide(true, scopes, servers)
      const { code } = parseCallback(response.href, { state, issuer: base })
      return {
        grant_type: 'authorization_code',
        code,
        redirect_uri: callback,
        code_verifier: verifier,
      }
    }
    return {
      covered: consent.covered,
      approve,
      deny: async () => {
        const response = await decide(false, [], [])
        assert.equal(response.searchParams.get('error'), 'access_denied')
        assert(!response.searchParams.has('code'))
      },
      allow: async (scopes: string[], servers: string[]) => {
        const issued = await form<TokenResponse>(
          site,
          'token',
          await approve(scopes, servers),
          auth
        )
        assert(issued.id_token && issued.refresh_token)
        await check(issued, scopes, servers)
        return issued
      },
    }
  }

  const denied = await begin(alice)
  assert(!denied.covered)
  await denied.deny()
  assert.equal((await grants(alice)).length, 0)
  const both = ['orchard', 'garden']
  const first = await (await begin(alice)).allow(read, both)
  const blocked = (token: TokenResponse) =>
    api(orchard, 'POST', token.access_token, { content: 'Not approved' }, 403)
  await blocked(first)
  const second = await (await begin(alice)).allow(write, both)
  await blocked(first)
  const message = await api<{ id: number }>(orchard, 'POST', second.access_token, {
    content: 'Approved entry',
  })
  await api(garden, 'GET', second.access_token)
  const other = await (await begin(bob)).allow(read, [])
  const [grant] = await grants(alice)
  assert.equal(grant.devices, 2)
  const path = '/me/grants/' + grant.id
  const activity = await api<GrantActivity>(path + '/activity', 'GET', alice)
  assert(activity.writes.length > 0)
  assert(activity.reads.some(entry => entry.scope === 'messages.read' && entry.count > 0))
  await api('/me/grants', 'GET', second.access_token, undefined, 403)
  await api(path + '/activity', 'GET', bob, undefined, 404)
  console.log('Declining, optional consent, independent accounts and two token families passed.')

  const reduced = await api<ConnectedApplication>(path, 'PATCH', alice, {
    scopes: read,
    servers: ['orchard'],
  })
  assert.deepEqual(reduced.servers, ['orchard'])
  await check(second, read, ['orchard'])
  await blocked(second)
  await api(garden, 'GET', second.access_token, undefined, 404)
  await api(path, 'PATCH', alice, { scopes: write }, 400)
  await api(path, 'PATCH', alice, { servers: both }, 400)
  const next = await refresh(second)
  await check(next, read, ['orchard'])
  await blocked(next)
  const again = await begin(alice)
  assert(!again.covered)
  const renewed = await again.allow(write, ['orchard'])
  await blocked(next)
  await api(orchard, 'POST', renewed.access_token, { content: 'Second approved entry' })
  console.log(
    'Narrowing took effect immediately. Refresh and fresh consent kept older tokens narrow.'
  )

  await api(path + '/sign_out', 'POST', alice)
  await ended(renewed)
  await ended(next)
  assert.equal((await grants(alice))[0].devices, 0)
  const returning = await begin(alice)
  assert(returning.covered)
  const last = await returning.allow(write, ['orchard'])
  const manage = '/applications/' + app.client_id
  await api(manage, 'PATCH', developer, { change: 'remove_scope', scope: 'messages.send' })
  await check(last, read, ['orchard'])
  await api(manage, 'PATCH', developer, {
    change: 'add_scope',
    scope: 'messages.send',
    optional: true,
  })
  await blocked(last)
  const pending = await (await begin(alice)).approve(write, ['orchard'])
  await api(path, 'DELETE', alice)
  const cancelled = await form<{ error: string }>(site, 'token', pending, auth, 400)
  assert.equal(cancelled.error, 'invalid_grant')
  await ended(last)
  assert.equal((await grants(alice)).length, 0)
  const after = await begin(alice)
  assert(!after.covered)
  await after.deny()
  await check(other, read, [])
  const history = await api<{ id: number; content: string }[]>(orchard, 'GET', alice)
  assert(history.some(m => m.id === message.id && m.content === 'Approved entry'))
  assert(!history.some(m => m.content === 'Not approved'))
  console.log(
    'Sign-out kept consent. Disconnect removed it and preserved messages and the other account.'
  )
}

async function device(site: Site, alice: string) {
  const client_id = 'rchat'
  const codes = await form<DeviceAuthorization>(site, 'device_authorization', {
    client_id,
    scope: 'session',
  })
  assert.equal(codes.verification_uri, site.base + '/device/')
  const input = { user_code: codes.user_code }
  const review = await site.api<DeviceReview>('/oauth/device', 'POST', alice, input)
  assert(!review.application && review.reauthenticate)
  const decide = (confirmed: boolean, status: number) =>
    site.api(
      '/oauth/device/decision',
      'POST',
      alice,
      {
        ...input,
        decision: { approve: true, ...(confirmed && { reauth: { password: site.password } }) },
      },
      status
    )
  await decide(false, 401)
  await decide(true, 200)
  await delay(codes.interval * 1000)
  const issued = await form<TokenResponse>(site, 'token', {
    grant_type: 'urn:ietf:params:oauth:grant-type:device_code',
    device_code: codes.device_code,
    client_id,
  })
  assert.equal(issued.scope, 'session')
  assert.equal((await site.api<Me>('/me', 'GET', issued.access_token)).username, 'alice')
  await site.api('/auth/logout', 'POST', issued.access_token)
  await site.api('/me', 'GET', issued.access_token, undefined, 401)
  await site.api('/me', 'GET', alice)
  assert.equal((await site.api<ConnectedApplication[]>('/me/grants', 'GET', alice)).length, 0)
  console.log('First-party device sign-in required confirmation and ended independently.')
}

if (import.meta.main) {
  const port = await freePort()
  await withSite(
    async site => {
      await site.register('owner')
      const developer = await site.register('developer')
      const alice = await site.register('alice')
      const bob = await site.register('bob')
      await application(site, developer, alice, bob)
      await device(site, alice)
    },
    {
      port,
      env: {
        APP_MODE: 'api-only',
        PUBLIC_URL: 'http://127.0.0.1:' + port,
        FEATURE_OAUTH_PROVIDER: 'on',
        DEVICE_SIGN_IN: 'on',
        ENCRYPTION_KEYS: 'site:' + randomToken(),
        RATE_LIMIT_BURST: '600',
        RUST_LOG: 'off',
      },
    }
  )
}
