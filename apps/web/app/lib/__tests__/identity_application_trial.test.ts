import { expect, test } from 'bun:test'
import type { PublicRequest } from '../api/public'
import { TEST_REDIRECT, testSignIn } from '../identity/application_trial'
import { challengeOf } from '../sso'

const issuer = 'https://chat.example.com'
const handle = 'rcs_' + 'z'.repeat(43)
const input = {
  issuer,
  clientId: 'application_test',
  publicClient: true,
  requirePar: false,
  scopes: ['openid', 'profile', 'servers', 'servers.join'],
  joinServers: ['lobby', 'club'],
}
const rig = (failRevoke = false) => {
  const forms: Record<string, URLSearchParams> = {}
  const send = (request: PublicRequest) =>
    request.send(async (url, init) => {
      expect(init?.credentials).toBe('omit')
      expect(init?.mode).toBe('same-origin')
      expect(init?.cache).toBe('no-store')
      expect(init?.referrerPolicy).toBe('no-referrer')
      const { pathname, searchParams } = new URL(url, issuer)
      if (pathname === '/oauth/authorize') {
        expect(init?.redirect).toBe('follow')
        forms.authorize = searchParams
        const response = new Response('consent')
        Object.defineProperty(response, 'url', { value: issuer + '/authorize/' + handle + '/' })
        return response
      }
      expect(init?.redirect).toBe('error')
      expect(init?.method).toBe('POST')
      expect(new Headers(init?.headers).get('Content-Type')).toBe(
        'application/x-www-form-urlencoded'
      )
      const name = pathname.split('/')[2]
      forms[name] = new URLSearchParams(String(init?.body))
      if (name === 'par')
        return Response.json({ request_uri: 'urn:ietf:params:oauth:request_uri:pushed' })
      if (name === 'token')
        return Response.json({ access_token: 'trial_access', refresh_token: 'trial_refresh' })
      if (name === 'revoke') return new Response(null, { status: failRevoke ? 403 : 200 })
      throw new Error('Unexpected request')
    })
  const callback = () =>
    TEST_REDIRECT +
    '?' +
    new URLSearchParams({
      code: 'test_code',
      state: (forms.par ?? forms.authorize).get('state')!,
      iss: issuer,
    })
  return { send, callback, forms }
}

test('the sign-in test binds consent to a fresh request and revokes only the test family', async () => {
  const { forms, callback, send } = rig()
  const trial = await testSignIn(input, send)
  expect(trial.handle).toBe(handle)
  const query = forms.authorize
  expect(query.get('redirect_uri')).toBe(TEST_REDIRECT)
  expect(query.get('join_servers')).toBe('lobby club')
  expect(query.get('prompt')).toBe('consent')
  expect(query.get('code_challenge_method')).toBe('S256')
  expect(await trial.complete(callback())).toContain('revoked')
  expect(await challengeOf(forms.token.get('code_verifier')!)).toBe(query.get('code_challenge')!)
  expect(forms.token.get('redirect_uri')).toBe(TEST_REDIRECT)
  expect(forms.token.get('code')).toBe('test_code')
  expect([...forms.revoke]).toEqual([
    ['client_id', input.clientId],
    ['token', 'trial_refresh'],
  ])
  await expect(trial.complete(callback())).rejects.toThrow('Start a new test')
})

test('a public application can also test a pushed authorization request', async () => {
  const { forms, callback, send } = rig()
  const trial = await testSignIn({ ...input, requirePar: true }, send)
  expect(forms.par.get('client_id')).toBe(input.clientId)
  expect([...forms.authorize.keys()]).toEqual(['client_id', 'request_uri'])
  expect(await trial.complete(callback())).toContain('worked')
})

test('confidential clients never need a secret in the browser and webhooks are not created', async () => {
  for (const fields of [
    { publicClient: false },
    { scopes: ['openid', 'profile', 'webhook.incoming'] },
  ]) {
    const { forms, callback, send } = rig()
    const trial = await testSignIn({ ...input, ...fields }, send)
    expect(await trial.complete(callback())).toContain('without exchanging')
    expect(forms.token).toBeUndefined()
  }
})
test('a different issuer, state or redirect, and a denied request cannot start an exchange', async () => {
  const { forms, callback, send } = rig()
  const trial = await testSignIn(input, send)
  for (const address of [
    callback() + '&state=second',
    callback().replace('iss=', 'iss=other'),
    callback().replace('rchat-test', 'other'),
  ])
    await expect(trial.complete(address)).rejects.toThrow('Start a new test')
  expect(
    await trial.complete(callback().replace('code=test_code', 'error=access_denied'))
  ).toContain('declined')
  expect(forms.token).toBeUndefined()
})

test('a revocation failure tells the developer where to disconnect', async () => {
  const { callback, send } = rig(true)
  const trial = await testSignIn(input, send)
  await expect(trial.complete(callback())).rejects.toThrow('Connected applications')
})
