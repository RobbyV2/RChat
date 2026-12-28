// Handoff pages have no active account. Keep the browser on this origin even
// during a sign-in trust challenge, without consulting saved API endpoints.
import { isJson } from '../api'
import { setupRequired } from '../identity/protections'
import type { InstanceConnection } from '../instances'
import { time } from '../platform/time'
import { arr, bool, lit, obj, str, type Schema } from '../schema'
import { Secret, TO_REQUEST } from '../secret'
import { TrustHolder } from '../trust/holder'
import { decode, ops } from './gen'
import { ACCEPT, isProtobuf } from './protobuf'
import { ApiFormat, readDocument, requestBody } from './representation'

const root = '/api/v1'
const unavailable = () => new Error('Sign-in unavailable')

// Scope discovery and the following trust/consent requests to this page.
// A source and a target do not share a negotiated representation.
const formats = new WeakMap<Location, ApiFormat>()
function pageFormat() {
  const page = window.location
  let format = formats.get(page)
  if (!format) {
    format = new ApiFormat()
    formats.set(page, format)
  }
  return format
}

async function request(
  path: string,
  signal: AbortSignal,
  headers: Record<string, string> = {},
  body?: unknown,
  method = body === undefined ? 'GET' : 'POST'
) {
  const origin = window.location.origin
  const url = new URL(path, origin)
  if (url.protocol !== 'https:' || url.origin !== origin) throw unavailable()
  const format = url.pathname.startsWith(root + '/') ? pageFormat() : null
  const fields = { Accept: format ? ACCEPT : 'application/json', ...headers }
  const response = await fetch(url.href, {
    method,
    credentials: 'omit',
    mode: 'same-origin',
    redirect: 'error',
    cache: 'no-store',
    // Suppress Referer itself. Preserve the real Origin on same-origin POSTs.
    referrer: '',
    referrerPolicy: 'same-origin',
    signal: AbortSignal.any([signal, time().deadline(15000)]),
    headers: fields,
    body: body === undefined ? undefined : requestBody(fields, body, !!format?.protobuf),
  })
  format?.observe(response)
  return response
}

async function answer(response: Response, api = true) {
  if (
    response.status !== 200 ||
    response.redirected ||
    !(isJson(response) || (api && isProtobuf(response)))
  )
    throw unavailable()
  return readDocument(response)
}

async function checked<T>(response: Response, schema: Schema<T>) {
  const read = schema.parse(await answer(response))
  if (!read.ok) throw unavailable()
  return read.value
}

export const localDiscovery = async (signal: AbortSignal) =>
  answer(await request(root + ops.instance.path, signal))

export const localKeys = async (signal: AbortSignal) =>
  answer(await request('/.well-known/jwks.json', signal), false)

const pairSchema = obj({
  mode: lit('ask'),
  host: str({ min: 1, max: 260 }),
  name: str({ max: 256 }),
})
const issued = obj({ code: str({ min: 43, max: 43 }) })
const sessions = obj({
  sessions: arr(obj({ id: str(), current: bool, method: str() }), { max: 50 }),
})

export function handoffRequests(
  conn: InstanceConnection,
  signal: AbortSignal,
  account?: { username: string; token: Secret },
  current: () => boolean = () => true
) {
  if (!conn.isDefault || conn.origin !== window.location.origin) throw unavailable()
  const authorize = (): Record<string, string> =>
    account ? { Authorization: 'Bearer ' + account.token.reveal(TO_REQUEST) } : {}
  const trust = new TrustHolder({
    origin: () => conn.origin,
    info: () => conn.info,
    place: conn,
    signedIn: () => !!account,
    challenge: async (ask, headers, stop) =>
      checked(
        await request(
          root + ops.pow_challenge.path,
          stop ? AbortSignal.any([signal, stop]) : signal,
          ask.class === 'signin' ? headers : { ...headers, ...authorize() },
          ask
        ),
        decode.ChallengeAnswer
      ),
    redeem: async (body, headers, signin, stop) =>
      checked(
        await request(
          root + ops.pow_token.path,
          stop ? AbortSignal.any([signal, stop]) : signal,
          signin ? headers : { ...headers, ...authorize() },
          body
        ),
        decode.TokenAnswer
      ),
  })
  trust.account = () => account?.username ?? null

  function send<T>(
    path: string,
    schema: Schema<T>,
    method: 'POST' | 'GET' | 'DELETE',
    body?: unknown
  ): Promise<T> {
    const url = conn.origin + root + path
    return trust
      .send(
        ({ headers }) => {
          // A trust challenge can outlive a login, the page, or a signed proof.
          if (!current()) throw unavailable()
          return request(url, signal, headers, body, method)
        },
        {
          url,
          headers: authorize(),
          kind: method === 'POST' ? 'signin' : 'general',
        }
      )
      .then(response => checked(response, schema))
  }

  return {
    async pair(to: string) {
      // This is a public read. Solve with general guest trust before
      // selecting an account, and never send a bearer or guest grant.
      if (account) throw unavailable()
      const path = ops.handoff_pair.path + '?' + new URLSearchParams({ to })
      const result = await send(path, pairSchema, 'GET')
      if ('https://' + result.host !== to || !current()) throw unavailable()
      return result
    },
    async mint(to: string, challenge: string) {
      if (!account || !current()) throw unavailable()
      // Refuse a stale book row, a guest or an application grant. The server
      // also checks the direct session and the pair again inside mint.
      const user = await send(ops.me.path, decode.Me, 'GET')
      if (
        user.username !== account.username ||
        user.password_temporary ||
        setupRequired(user) ||
        !current()
      )
        throw unavailable()
      const result = await send(ops.handoff_mint.path, issued, 'POST', {
        to,
        challenge,
        prompt: 'consent',
      })
      return result.code
    },
    async exchange(code: string, verifier: string) {
      if (account) throw unavailable()
      const auth = await send(ops.handoff_exchange.path, decode.AuthResp, 'POST', {
        code,
        verifier,
      })
      if (!/^[0-9a-f]{64}$/.test(auth.token)) throw unavailable()
      return { token: Secret.of(auth.token), user: auth.user, trust: auth.trust }
    },
    async discard() {
      // A normal logout would revoke the source family as well. Delete
      // precisely the newly issued current session on the target instead.
      if (!account) throw unavailable()
      const page = await send(ops.account_sessions.path, sessions, 'GET')
      const own = page.sessions.filter(row => row.current)
      if (own.length !== 1 || own[0].method !== 'handoff' || !/^[0-9a-f]{32}$/.test(own[0].id))
        throw unavailable()
      await send(ops.revoke_session.path.replace('{id}', own[0].id), decode.OkResp, 'DELETE', {})
    },
  }
}
