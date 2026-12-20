import { testApplicationForm, testAuthorization, type PublicRequest } from '../api/public'
import { Secret } from '../secret'
import { challengeOf, newVerifier } from '../sso'
import { authorizationHandle } from './authorization'
import { fillTemplate, linkTemplate, type LinkInput } from './link_template'

export const TEST_REDIRECT = 'http://127.0.0.1/rchat-test'

type Input = Pick<LinkInput, 'issuer' | 'clientId' | 'scopes' | 'joinServers'> & {
  publicClient: boolean
  requirePar: boolean
}
type Send = (request: PublicRequest) => Promise<Response>

export type Trial = {
  handle: string
  clientId: string
  complete: (address: string) => Promise<string>
}

export async function testSignIn(
  input: Input,
  send: Send = request => request.send()
): Promise<Trial> {
  const { issuer, clientId, publicClient, requirePar } = input
  if (requirePar && !publicClient)
    throw new Error(
      'Start this test from your service. A pushed request requires its client secret.'
    )
  const raw = newVerifier()
  const verifier = Secret.of(raw)
  const state = newVerifier()
  const challenge = await challengeOf(raw)
  const { template } = linkTemplate({ ...input, redirect: TEST_REDIRECT, initiateLoginUri: null })
  let query = new URL(fillTemplate(template, state, challenge)).searchParams
  query.set('prompt', 'consent')
  if (requirePar) {
    const result = await send(testApplicationForm('par', Object.fromEntries(query)))
    const uri: unknown = result.ok ? (await result.json()).request_uri : null
    if (typeof uri !== 'string' || !uri.startsWith('urn:ietf:params:oauth:request_uri:'))
      throw new Error('The service could not start the pushed request.')
    query = new URLSearchParams({ client_id: clientId, request_uri: uri })
  }
  const response = await send(testAuthorization(query))
  const end = response.ok && response.url ? new URL(response.url) : null
  const handle = end?.origin === issuer && authorizationHandle(end.pathname)
  await response.body?.cancel()
  if (!handle) throw new Error('The service could not start this test. Check the sign-in settings.')
  let finished = false
  return {
    handle,
    clientId,
    async complete(address) {
      const url = new URL(address)
      const q = url.searchParams
      if (
        finished ||
        !address.startsWith(TEST_REDIRECT + '?') ||
        url.hash ||
        q.getAll('state').length !== 1 ||
        q.get('state') !== state ||
        q.getAll('iss').length !== 1 ||
        q.get('iss') !== issuer
      )
        throw new Error('The test return address changed. Start a new test.')
      finished = true
      if (q.has('error')) return 'Sign-in was declined.'
      const code = q.get('code')
      if (q.getAll('code').length !== 1 || !code)
        throw new Error('The service returned no authorization code.')
      // A confidential exchange belongs on the application's server. Never ask the
      // developer for its secret. Webhooks would also create a permanent resource.
      if (!publicClient || input.scopes.includes('webhook.incoming'))
        return 'Consent succeeded. The authorization code was discarded without exchanging it.'
      const exchange = await send(
        testApplicationForm('token', {
          grant_type: 'authorization_code',
          client_id: clientId,
          redirect_uri: TEST_REDIRECT,
          code: Secret.of(code),
          code_verifier: verifier,
        })
      )
      if (!exchange.ok) throw new Error('The test authorization code could not be exchanged.')
      const tokens: unknown = await exchange.json()
      if (
        !tokens ||
        typeof tokens !== 'object' ||
        !('access_token' in tokens) ||
        typeof tokens.access_token !== 'string'
      )
        throw new Error('The service returned no test access token.')
      // Revoking the refresh token also revokes this trial's access token.
      const token =
        'refresh_token' in tokens &&
        typeof tokens.refresh_token === 'string' &&
        tokens.refresh_token
          ? tokens.refresh_token
          : tokens.access_token
      const revoked = await send(
        testApplicationForm('revoke', { client_id: clientId, token: Secret.of(token) })
      ).catch(() => null)
      if (!revoked?.ok)
        throw new Error(
          'Sign-in worked but the test token could not be revoked. Disconnect the application in Connected applications.'
        )
      return 'Sign-in worked. The test tokens have been revoked.'
    },
  }
}
