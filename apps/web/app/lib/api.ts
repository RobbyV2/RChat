import { readStart } from './api/read_start'
import { waitForNetwork } from './platform/network_status'
import { shellInfo } from './platform/desktop'
import type { WidgetConfig } from './widgets'
import { reasonOf } from './reasons'
import {
  decode,
  ops,
  type ApiErrorBody,
  type ModAction,
  type Status as ReportStatus,
} from './api/gen'
import type { ArgsOf, CallOptions, Op, ResultOf } from './api/ops'
import { sendWatched, watchable, type Sent } from './api/watched'
import type { ChallengeAnswer, ChallengeAsk, E2eeSend, SolutionBody, TokenAnswer } from './api/gen'
import type { TrustHolder } from './trust/holder'
import { isProxyPage } from './trust/html_guard'
import { bodyUsername, isExemptRoute, isSigninRoute } from './trust/routes'
import type {
  LoginReq as LoginRequest,
  P2pAttachment,
  PollReq,
  RegisterReq as RegisterRequest,
  RolePatch,
} from './api/gen'
export type {
  Assertion,
  BulkDeleteReq,
  BulkDeleteResp,
  ConfigShare,
  LoginReq as LoginRequest,
  MeUpdated,
  P2pAttachment,
  PollOptionReq,
  PollReq,
  RegisterReq as RegisterRequest,
  RolePatch,
  ScheduleReq,
  ScheduledPatch,
  SharedConfig,
} from './api/gen'
import { Refused, unavailable } from './refusal'
import { apiRoot, versionedBase, type ApiPrefix } from './api_version'
import { localUntil } from './timeouts'
import { DEFAULT_DM_QUERY, type DmQuery } from './dm_list'
import { ALL_PERMS, ROLE_BITS } from './types'
import { resetBody, type LockSecs, type ResetField } from './profile_reset'
import type {
  AccountFilter,
  AuthResponse,
  InboxFilter,
  CategoryStyle,
  ChannelKind,
  InstanceInfo,
  ReAuthBody,
  ExchangeRequest,
  ExchangeResponse,
  Me,
  ServerSummary,
  RichEmbed,
} from './types'
import type { AvatarCrop } from './avatar_images'
import { retrySeconds } from './rate_limit'
import { TO_REQUEST, type Secret as Sealed } from './secret'
import type { Secret } from './password'
import { time } from './platform/time'
import { readJson, writeJson } from './api/masks'
import { ACCEPT, encodeBody, isProtobuf, MEDIA_TYPE, readProtobuf } from './api/protobuf'
import type { HasKind } from './search_query'

// The API root (`.../api`); clients call it through `versionedBase` (see `api_version.ts`).
export function resolveApiBase(
  url: string | undefined,
  hasWindow: boolean,
  host?: string,
  port?: string
): string {
  if (url) return `${url.replace(/\/+$/, '')}/api`
  if (hasWindow) return '/api'
  return `http://${host || '127.0.0.1'}:${port || '3000'}/api`
}

export class ApiError extends Error {
  // The error body read against its schema; null for one that is not the API's (a proxy's page,
  // an older server's plain text, a reason of a kind this build has no name for).
  readonly refusal: ApiErrorBody | null

  constructor(
    message: string,
    public status: number,
    public data?: unknown,
    // Seconds the server asked to wait, on a 429 or 503 that says so.
    public retryAfter: number | null = null
  ) {
    super(message)
    this.name = 'ApiError'
    const read = decode.ApiErrorBody.parse(data)
    this.refusal = read.ok ? read.value : null
  }
}

const WAITS = new Set([429, 503])

export function responseError(response: Response, data: unknown): ApiError {
  const line = typeof data === 'object' && data !== null && 'error' in data ? data.error : null
  const message = String(line || response.statusText || `HTTP ${response.status}`)
  const wait = WAITS.has(response.status)
    ? retrySeconds(response.headers.get('Retry-After'), message)
    : null
  return new ApiError(message, response.status, data, wait)
}

async function failed(response: Response): Promise<never> {
  const data = await bodyOf<unknown>(response).catch(() => ({ error: response.statusText }))
  throw responseError(response, data)
}

// How the client waits between attempts. Tests pass their own.
export interface Pace {
  wait: (ms: number, signal?: AbortSignal) => Promise<void>
}

const realPace: Pace = {
  wait: (ms, signal) =>
    new Promise((resolve, reject) => {
      if (signal?.aborted) return reject(signal.reason)
      const stop = () => {
        timer()
        reject(signal?.reason)
      }
      const timer = time().after(ms, () => {
        signal?.removeEventListener('abort', stop)
        resolve()
      })
      signal?.addEventListener('abort', stop, { once: true })
    }),
}

// Waits before a request that changes nothing is sent again after the network failed.
export const RETRY_AFTER_MS: readonly number[] = [250, 1000]
// The longest wait a 429 or 503 answer may ask for that the client sits out itself.
export const RETRY_WAIT_MAX_S = 5

export interface SendOptions {
  headers?: Record<string, string>
  // Only for an operation whose instance has already answered in Protobuf.
  protobuf?: boolean
  keepalive?: boolean
  timeoutMs?: number
  signal?: AbortSignal
  // Whose credentials go along: the session's (the token, or every guest grant), a file's (the
  // token, or the guest grant for one server, and no cookie beside a token), or nobody's.
  as?: 'session' | 'nobody' | { file: string | undefined }
  // Below the versioned base, or the unversioned root every version serves.
  under?: 'base' | 'root'
  cookies?: RequestCredentials
  redirect?: RequestRedirect
  cache?: RequestCache
  referrerPolicy?: ReferrerPolicy
  // False for a request that must answer or fail at once.
  retry?: boolean
  // Hears how the body leaves: how much of it is sent, of how much.
  sent?: Sent
  // How it goes with trust tokens: a file is free for accounts, a sign-in's token is bound to
  // the username it names, and the trust calls themselves carry none.
  trust?: 'none' | { media?: boolean; username?: string }
}

export const isJson = (res: Response) =>
  /^application\/(?:[\w.+-]*\+)?json\b/i.test(res.headers.get('content-type') ?? '')

const bodyOf = async <T>(response: Response) => {
  if (!isProtobuf(response)) return readJson(await response.text()) as T
  try {
    return (await readProtobuf(response)) as T
  } catch {
    throw new Refused(unavailable('answer', UNREADABLE))
  }
}

// The answer of an operation sent outside `call`, read against the operation's schema.
async function answered<R>(response: Response, o: Op<never, never, unknown, R, false>): Promise<R> {
  if (!response.ok) return failed(response)
  if (!o.ok) throw new Refused(unavailable('answer', UNREADABLE))
  const read = o.ok.parse(await bodyOf<unknown>(response))
  if (!read.ok) throw new Refused(unavailable('answer', UNREADABLE))
  return read.value
}

const NEXT_CURSOR = 'X-Next-Cursor'

// The line of a refusal for an answer that does not fit its operation's schema.
export const UNREADABLE = "This server's answer could not be read."

// Requests the app makes on its own, so they don't keep an idle session alive.
export const BACKGROUND: Readonly<Record<string, string>> = Object.freeze({ 'X-Background': '1' })

// The channel a member list shows in, as a query part to append.

export const withCursor = (path: string, cursor: string | null) =>
  cursor ? `${path}${path.includes('?') ? '&' : '?'}cursor=${seg(cursor)}` : path

const seg = encodeURIComponent

// Why a moderator does something, for the server's audit log (percent-encoded).
export const reasonHeader = (reason?: string): Record<string, string> => {
  const text = reasonOf(reason)
  return text ? { 'X-Audit-Reason': encodeURIComponent(text) } : {}
}

export interface ScheduledQuery {
  scope?: string
  status?: 'waiting' | 'failed'
  after?: string | null
  limit?: number
}

export const scheduledParams = (q: ScheduledQuery) => {
  const p = new URLSearchParams()
  if (q.scope) p.set('scope', q.scope)
  if (q.status) p.set('status', q.status)
  if (q.after) p.set('after', q.after)
  if (q.limit) p.set('limit', String(q.limit))
  const text = p.toString()
  return text ? `?${text}` : ''
}

export interface InboxQuery {
  unread?: boolean
  kind?: InboxFilter
  server?: string
  dms?: boolean
  limit?: number
}

export const inboxParams = (q: InboxQuery) => {
  const p = new URLSearchParams()
  if (q.unread) p.set('unread', 'true')
  if (q.kind) p.set('kind', q.kind)
  if (q.server) p.set('server', q.server)
  if (q.dms) p.set('dms', 'true')
  p.set('limit', String(q.limit ?? 30))
  return p.toString()
}

const sessionPaths = new Set([
  ops.login.path,
  ops.finish.path,
  ops.register.path,
  ops.recover.path,
  '/auth/oidc/exchange',
])

// Incoming integration requests have their own public body contracts.
const webhookPaths = new Set([ops.execute.path, ops.execute_hook.path, ops.edit_hook_message.path])

export class ApiClient {
  labelsSessions = false
  // The connection's trust tokens; none for a client that never solves.
  trust: TrustHolder | null = null
  private token: Sealed | null = null
  private grants: Record<string, Sealed> = {}
  private root = ''
  private transport = { protobuf: false }
  // Set from the instance's discovery document (see `api_version.ts`).
  prefix: ApiPrefix = 'unversioned'

  constructor(
    base: string,
    private readonly cookieMode: RequestCredentials = 'same-origin',
    private readonly pace: Pace = realPace
  ) {
    this.setBase(base)
  }

  get base() {
    return versionedBase(this.root, this.prefix)
  }

  setBase(base: string) {
    this.root = apiRoot(base)
    this.transport = { protobuf: false }
  }

  // Negotiate on the real operation. A legacy instance simply returns JSON.
  // Snapshot the connection so an old answer cannot opt a new instance in.
  private async operation(
    method: string,
    path: string,
    body: unknown,
    opts: SendOptions,
    answer = true
  ): Promise<Response> {
    if (Object.keys(opts.headers ?? {}).some(k => /^(accept|content-type)$/i.test(k)))
      return this.send(method, path, body, opts)
    const transport = this.transport
    const response = await this.send(method, path, body, {
      ...opts,
      headers: answer ? { ...opts.headers, Accept: ACCEPT } : opts.headers,
      protobuf: transport.protobuf,
    })
    if (!response.redirected) {
      if (response.status === 415) transport.protobuf = false
      else if (answer && isProtobuf(response)) transport.protobuf = true
    }
    return response
  }

  async ssoExchange(body: ExchangeRequest): Promise<ExchangeResponse> {
    const confirmation = body.confirm_as !== undefined
    const factor = 'factor' in body
    const forward = !factor && body.forward === true
    const path = factor
      ? ops.finish.path
      : forward
        ? ops.forward_exchange.path
        : confirmation
          ? ops.exchange_confirmation.path
          : ops.exchange.path
    // The exchange code is already spent. Only the one-use handle and local proof
    // belong on the second-factor endpoint, including on a saved-account return.
    const payload = factor
      ? body.factor
      : forward
        ? { code: body.code, verifier: body.verifier, username: body.username }
        : body
    const response = await this.operation('POST', path, payload, {
      under: forward ? 'base' : 'root',
      as: 'nobody',
      cookies: 'omit',
      redirect: 'error',
      cache: 'no-store',
    })
    if (
      confirmation &&
      (response.status === 404 ||
        response.status === 405 ||
        (response.ok && !isJson(response) && !isProtobuf(response)))
    )
      throw new ApiError(
        'Confirmation sign-in is unavailable. Go back to sign in with a normal login method.',
        response.status
      )
    if (factor) {
      const { user, token, trust, confirmation, end_session } = await answered(response, ops.finish)
      return {
        kind: 'session',
        token,
        user,
        trust,
        confirmation,
        end_session: end_session ?? false,
        to: null,
      }
    }
    return answered(
      response,
      forward ? ops.forward_exchange : confirmation ? ops.exchange_confirmation : ops.exchange
    )
  }

  // The instance's discovery document, on the unversioned path every version serves. Only an API
  // answer counts. A redirect (into the web app on older instances) is not followed. The boot
  // waits for it, so it gives up after 3 s.
  async discovery(timeoutMs = 3000, cache?: RequestCache): Promise<InstanceInfo> {
    const res = await this.operation('GET', '/instance', undefined, {
      under: 'root',
      as: 'nobody',
      redirect: 'manual',
      timeoutMs,
      cache,
      retry: false,
    })
    if (!isJson(res) && !isProtobuf(res)) throw new ApiError('No instance document', res.status)
    const doc = await answered(res, ops.instance)
    return doc as InstanceInfo
  }

  // The instance's discovery document as it came, for a page that reads only part of it (the
  // widget reads its `trust`); null when the instance gives none.
  async instanceDocument(timeoutMs = 3000): Promise<unknown> {
    const res = await this.send('GET', '/instance', undefined, {
      under: 'root',
      as: 'nobody',
      headers: { Accept: 'application/json' },
      redirect: 'manual',
      timeoutMs,
      retry: false,
      trust: 'none',
    })
    return res.ok && isJson(res) ? bodyOf<unknown>(res) : null
  }

  // The one place a socket to this instance is opened. Credentials go in its first message,
  // never in the address.
  socket(url: string, protocol?: string): WebSocket {
    return protocol ? new WebSocket(url, protocol) : new WebSocket(url)
  }

  // Whether the instance answers at its health address. Carries no credentials.
  async reachable(url: string): Promise<boolean> {
    return (await fetch(url, { credentials: 'omit' })).ok
  }

  setToken(token: Sealed | null) {
    this.token = token
  }

  setGrants(grants: Record<string, Sealed>) {
    this.grants = grants
  }

  origin(href = typeof window === 'undefined' ? 'http://localhost/' : window.location.href) {
    return new URL(this.base, href).origin
  }

  private credentials(as: SendOptions['as'] = 'session'): Record<string, string> {
    if (as === 'nobody') return {}
    if (this.token) return { Authorization: `Bearer ${this.token.reveal(TO_REQUEST)}` }
    if (as === 'session') {
      const grants = Object.values(this.grants).map(g => g.reveal(TO_REQUEST))
      return grants.length ? { 'X-Guest-Grant': grants.join(',') } : {}
    }
    const grant = as.file === undefined ? undefined : this.grants[as.file]
    return grant ? { 'X-Guest-Grant': grant.reveal(TO_REQUEST) } : {}
  }

  // Every request to this instance leaves here. It carries the connection's trust token where
  // the instance asks for one. A GET is sent again after a network failure, and once after a 429
  // or 503 that asks for a short wait.
  send(method: string, path: string, body?: unknown, opts: SendOptions = {}): Promise<Response> {
    const { as = 'session', under = 'base' } = opts
    const headers: Record<string, string> = { ...opts.headers }
    try {
      if (this.labelsSessions && method === 'POST' && sessionPaths.has(path)) {
        const shell = shellInfo()
        if (shell)
          headers['X-RChat-Client'] =
            shell.os === 'android' || shell.os === 'ios' ? shell.os : `desktop-${shell.os}`
      }
      if (headers.Authorization === undefined) Object.assign(headers, this.credentials(as))
    } catch (e) {
      return Promise.reject(e)
    }
    const url = `${under === 'root' ? this.root : this.base}${path}`
    const trust = this.trust
    // An instance that asks for no token gets the request as it is.
    if (!trust || opts.trust === 'none' || !trust.advertised() || isExemptRoute(method, path))
      return this.attempt(method, url, body, headers, opts)
    return this.trusted(trust, method, path, url, body, headers, opts)
  }

  private async trusted(
    trust: TrustHolder,
    method: string,
    path: string,
    url: string,
    body: unknown,
    headers: Record<string, string>,
    opts: SendOptions
  ): Promise<Response> {
    const signin = method === 'POST' && isSigninRoute(path)
    const options = opts.trust === 'none' ? undefined : opts.trust
    const named = signin ? (options?.username ?? bodyUsername(body)) : undefined
    const res = await trust.send(req => this.attempt(method, url, body, req.headers ?? {}, opts), {
      url,
      headers,
      ...(signin ? { kind: 'signin' as const } : {}),
      ...(options?.media ? { media: true } : {}),
      ...(named !== undefined ? { username: named } : {}),
    })
    if (res.status === 429 && res.headers.get('x-trust-required') !== null && trust.failure) {
      const why = trust.failure
      trust.failure = null
      if (why instanceof ApiError) throw why
    }
    return res
  }

  private async attempt(
    method: string,
    url: string,
    body: unknown,
    headers: Record<string, string>,
    opts: SendOptions
  ): Promise<Response> {
    const { keepalive = false, timeoutMs = 0 } = opts
    const init: RequestInit = keepalive ? { method, headers, keepalive } : { method, headers }
    const file = typeof opts.as === 'object'
    init.credentials = opts.cookies ?? (file && this.token ? 'omit' : this.cookieMode)
    if (opts.redirect) init.redirect = opts.redirect
    if (opts.cache) init.cache = opts.cache
    if (opts.referrerPolicy) init.referrerPolicy = opts.referrerPolicy
    const stops = [opts.signal, timeoutMs ? time().deadline(timeoutMs) : undefined].filter(
      s => s !== undefined
    )
    const stop = stops.length > 1 ? AbortSignal.any(stops) : stops[0]
    if (stop) init.signal = stop
    if (body instanceof FormData || body instanceof URLSearchParams) {
      init.body = body
    } else if (body instanceof Blob) {
      headers['Content-Type'] = body.type || 'application/octet-stream'
      init.body = body
    } else if (body !== undefined) {
      const wire = opts.protobuf ? encodeBody(body) : null
      if (wire && (!keepalive || wire.length <= 65536)) {
        headers['Content-Type'] = MEDIA_TYPE
        init.body = wire
      } else {
        headers['Content-Type'] = 'application/json'
        init.body = writeJson(body)
      }
    }
    // A request that refuses redirects fails like the network does when it meets one.
    const again =
      method === 'GET' &&
      body === undefined &&
      !keepalive &&
      opts.retry !== false &&
      opts.redirect !== 'error'
    const unreachable = () => new ApiError("Can't reach the server", 0)
    let waited = false
    for (let attempt = 0; ; attempt += 1) {
      let response: Response
      try {
        response = await this.carry(url, init, headers, opts.sent)
        this.trust?.noteProxyPage(isProxyPage({ url, headers: response.headers }))
      } catch {
        if (!again || stop?.aborted || attempt >= RETRY_AFTER_MS.length) throw unreachable()
        await this.pace.wait(RETRY_AFTER_MS[attempt], stop).catch(() => {
          throw unreachable()
        })
        continue
      }
      if (!again || waited || !WAITS.has(response.status)) return response
      const wait = retrySeconds(response.headers.get('Retry-After'))
      if (wait === null || wait > RETRY_WAIT_MAX_S) return response
      waited = true
      await response.body?.cancel().catch(() => {})
      await this.pace.wait(wait * 1000, stop).catch(() => {
        throw unreachable()
      })
    }
  }

  // The trust calls: a challenge and its token. They carry no token; a caller without a session,
  // and every sign-in, names the device's client id.
  async trustChallenge(
    ask: ChallengeAsk,
    headers: Record<string, string>,
    signal?: AbortSignal
  ): Promise<ChallengeAnswer> {
    const res = await this.operation('POST', ops.pow_challenge.path, ask, {
      headers,
      signal,
      as: ask.class === 'signin' ? 'nobody' : 'session',
      trust: 'none',
      retry: false,
    })
    return answered(res, ops.pow_challenge)
  }

  async trustToken(
    body: SolutionBody,
    headers: Record<string, string>,
    signin: boolean,
    signal?: AbortSignal
  ): Promise<TokenAnswer> {
    const res = await this.operation('POST', ops.pow_token.path, body, {
      headers,
      signal,
      as: signin ? 'nobody' : 'session',
      trust: 'none',
      retry: false,
    })
    return answered(res, ops.pow_token)
  }

  // One try of a request. A body someone watches leaves through the watched transport, which
  // says how much of it is sent; where that cannot keep the request's cookie rule, and for every
  // other request, it leaves through fetch.
  private carry(
    url: string,
    init: RequestInit,
    headers: Record<string, string>,
    sent: Sent | undefined
  ): Promise<Response> {
    const held = waitForNetwork(url, init.signal)
    if (held) return held.then(() => this.carry(url, init, headers, sent))
    const credentials = init.credentials ?? 'same-origin'
    const page = typeof location === 'undefined' ? null : location.href
    const body = init.body
    const watched =
      sent !== undefined &&
      page !== null &&
      (body instanceof FormData || body instanceof Blob) &&
      watchable(url, credentials, page)
    if (!watched) return fetch(url, init)
    const signal = init.signal ?? undefined
    return sendWatched(
      url,
      { method: init.method ?? 'GET', headers, body, credentials, signal },
      sent
    )
  }

  // The instance's description of its API (`/openapi.json`), as it is.
  async description(): Promise<unknown> {
    const response = await this.send('GET', '/openapi.json')
    if (!response.ok) return failed(response)
    return bodyOf<unknown>(response)
  }

  // The one typed request: an operation of the generated table with its arguments. The answer
  // is read against the operation's decoder; one that does not read is refused as unavailable.
  async call<O extends Op<unknown, unknown, unknown, unknown, boolean>>(
    o: O,
    args: ArgsOf<O>
  ): Promise<ResultOf<O>> {
    const a = args as {
      path?: Record<string, unknown>
      query?: Record<string, unknown>
      body?: unknown
    } & CallOptions
    const path = o.path.replace(/\{(\w+)\}/g, (_, name: string) => seg(String(a.path?.[name])))
    const query = new URLSearchParams()
    for (const [name, value] of Object.entries(a.query ?? {}))
      for (const item of Array.isArray(value) ? value : [value])
        if (item !== undefined && item !== null) query.append(name, String(item))
    const url = query.size ? `${path}?${query}` : path
    const options = {
      signal: a.signal,
      headers: a.headers,
      keepalive: a.keepalive,
      timeoutMs: a.timeoutMs,
      sent: a.sent,
    }
    const response = webhookPaths.has(o.path)
      ? await this.send(o.method, url, a.body, options)
      : await this.operation(o.method, url, a.body, options, o.ok !== null)
    if (!response.ok) return failed(response)
    if (!o.ok) return response as ResultOf<O>
    const read = o.ok.parse(await bodyOf<unknown>(response))
    if (!read.ok) throw new Refused(unavailable('answer', UNREADABLE))
    const value = o.paged
      ? { items: read.value, next: response.headers.get(NEXT_CURSOR) || null }
      : read.value
    return value as ResultOf<O>
  }

  mediaUrl(id: string) {
    return `${this.base}/media/${seg(id)}`
  }

  avatarUrl(id: string, size: number) {
    return `${this.base}/avatars/${seg(id)}/${size}`
  }

  avatarAnimatedUrl(id: string, size: number) {
    return `${this.base}/avatars/${seg(id)}/${size}/animated`
  }

  hasToken(candidate: Sealed | null) {
    return this.token !== null && this.token.same(candidate)
  }

  signedIn() {
    return this.token !== null
  }

  // Guests can't load media by URL: their grant goes in a header, never in a link that could be
  // copied or kept in history, and where guests pay for files their token goes along too. See
  // `media_src.ts`.
  guestMedia(server?: string) {
    if (this.token) return false
    return (
      this.trust?.guestsPay() === true ||
      (server !== undefined && this.grants[server] !== undefined)
    )
  }

  // A link preview's image, always from this instance (see `previewPath`).
  previewUrl(path: string) {
    return `${this.base}${path}`
  }

  // The path of an address below this API's root (any version), or null for anywhere else: the
  // token and grants go nowhere but here.
  private below(url: string) {
    const page = typeof window === 'undefined' ? 'http://localhost/' : window.location.href
    try {
      const at = new URL(url, page)
      const root = new URL(`${this.root}/`, page)
      if (at.origin !== root.origin || !at.pathname.startsWith(root.pathname)) return null
      return {
        path: at.pathname.slice(root.pathname.length),
        search: at.search,
        plain: !at.search && !at.hash,
      }
    } catch {
      return null
    }
  }

  // The id in the address of one of this instance's media files, or null for anything else.
  mediaId(url: string) {
    const at = this.below(url)
    const m = at?.plain ? /^(?:v1\/)?media\/([^/]+)$/.exec(at.path) : null
    try {
      return m ? decodeURIComponent(m[1]) : null
    } catch {
      return null
    }
  }

  async mediaBlob(id: string, server?: string, signal?: AbortSignal, maxBytes?: number) {
    return this.authedBlob(this.mediaUrl(id), server, signal, maxBytes)
  }

  // A file of this instance, fetched with the account's token or the guest's grant for `server`
  // in a header. An address outside the API is refused and a redirect is never followed, so
  // neither is ever sent anywhere else.
  async authedBlob(url: string, server?: string, signal?: AbortSignal, maxBytes?: number) {
    const at = this.below(url)
    if (!at) throw new ApiError('Could not load the file', 0)
    const res = await this.file(`/${at.path}${at.search}`, server, signal, 'root')
    if (!res.ok) throw new ApiError('Could not load the file', res.status)
    if (maxBytes === undefined) return res.blob()
    const tooLarge = () => new ApiError('The file exceeds the available copy size.', 413)
    if (Number(res.headers.get('content-length')) > maxBytes) {
      void res.body?.cancel().catch(() => {})
      throw tooLarge()
    }
    if (!res.body) return res.blob()
    let received = 0
    const bounded = res.body.pipeThrough(
      new TransformStream<Uint8Array, Uint8Array>({
        transform(chunk, controller) {
          received += chunk.byteLength
          if (received > maxBytes) throw tooLarge()
          controller.enqueue(chunk)
        },
      })
    )
    const blob = await new Response(bounded).blob()
    return blob.slice(0, blob.size, res.headers.get('Content-Type') ?? '')
  }

  private async file(
    path: string,
    server: string | undefined,
    signal: AbortSignal | undefined,
    under: 'base' | 'root'
  ) {
    try {
      return await this.send('GET', path, undefined, {
        under,
        as: { file: server },
        signal,
        redirect: 'error',
        referrerPolicy: 'no-referrer',
        trust: { media: true },
      })
    } catch {
      throw new ApiError('Could not load the file', 0)
    }
  }

  // The first `max` bytes of a file, for a text preview; the rest is never downloaded. `cut` is
  // true when the file goes on past them; `total` is its full size when the server says.
  async mediaStart(id: string, server: string | undefined, max: number, signal?: AbortSignal) {
    const res = await this.file(`/media/${seg(id)}`, server, signal, 'base')
    if (!res.ok || !res.body) throw new ApiError('Could not load the file', res.status)
    const length = Number(res.headers.get('content-length'))
    const total = Number.isSafeInteger(length) && length > 0 ? length : null
    return { ...(await readStart(res.body, max)), total }
  }
}

export { readStart }

const cropQuery = (crop: AvatarCrop | null) =>
  crop ? { x: crop.x, y: crop.y, size: crop.size } : {}

const inviteHeaders = (password?: string | null): Record<string, string> =>
  password ? { 'X-Invite-Password': seg(password) } : {}

export interface MemberFilter {
  q?: string
  admins?: boolean
}

// One group of the member list: the members of a role shown separately, or `rest` for those in
// no group.
export type MemberGroup = number | 'rest'

export interface SendOpts {
  media_id?: string
  media_spoiler?: boolean
  media_alt?: string
  p2p?: P2pAttachment
  reply_to?: number
  mention_reply?: boolean
  forward_of?: number
  show_source?: boolean
  include_attachments?: boolean
  poll?: PollReq
  embeds?: RichEmbed[]
  no_previews?: boolean
  e2ee?: E2eeSend
}

export interface PageOpts {
  before?: number
  after?: number
  around?: number
  limit?: number
}

export interface SearchParams {
  q?: string
  server?: string
  channel_id?: number
  from?: string
  has?: HasKind[]
  not?: string[]
  not_from?: string[]
  not_has?: HasKind[]
  mentions?: string
  pinned?: boolean
  before?: number
  after?: number
  before_ts?: number
  after_ts?: number
  cursor?: string
  servers?: string[]
}

export const endpoints = (c: ApiClient) => ({
  register: (body: RegisterRequest) => c.call(ops.register, { body }).then(localAuth),
  login: (body: LoginRequest, device?: Sealed) =>
    c
      .call(ops.login, {
        body: device && !body.device ? { ...body, device: device.reveal(TO_REQUEST) } : body,
      })
      .then(localAuth),
  // A move to another device: the code a new device shows, the old device's claim of it, the
  // sign-in grant the old device asks its site for, and the new device's redemption.
  moveSlot: () => c.call(ops.create_move_slot, {}),
  moveClaim: (by: { code: string } | { slot: string }) => c.call(ops.claim_move_slot, { body: by }),
  moveGrant: (redeem_key: string, pairing: string) =>
    c.call(ops.create_move_grant, { body: { redeem_key, pairing } }),
  revokeMoveGrant: (id: string) => c.call(ops.revoke_move_grant, { path: { id } }),
  moveIn: (grant: string, sig: string) =>
    c.call(ops.redeem_move_grant, { body: { grant, sig } }).then(localAuth),
  logout: (token: Sealed) =>
    c.call(ops.logout, {
      headers: { Authorization: `Bearer ${token.reveal(TO_REQUEST)}` },
      keepalive: true,
      timeoutMs: 3000,
    }),
  me: (background = false) =>
    c.call(ops.me, { headers: background ? BACKGROUND : {} }).then(account => {
      if (account.servers === undefined) throw new Refused(unavailable('answer', UNREADABLE))
      return localMe(account)
    }),
  myServers: (cursor: string | null, limit: number) =>
    c
      .call(ops.list_my_servers, { query: { limit, cursor } })
      .then(p => ({ ...p, items: p.items.map(localSummary) })),
  myServersByName: (names: string[]) =>
    c.call(ops.list_my_servers, { query: { names } }).then(p => p.items.map(localSummary)),
  putAvatar: (file: Blob, crop: AvatarCrop | null) =>
    c.call(ops.put_my_avatar, { query: cropQuery(crop), body: file }),
  putServerIcon: (server: string, file: Blob, crop: AvatarCrop | null) =>
    c.call(ops.put_server_icon, { path: { name: server }, query: cropQuery(crop), body: file }),
  putProfileAvatar: (server: string, file: Blob, crop: AvatarCrop | null) =>
    c.call(ops.put_profile_avatar, { path: { name: server }, query: cropQuery(crop), body: file }),
  mediaCookie: () => c.call(ops.media_cookie, {}),
  changePassword: (
    current: Secret | undefined,
    next: Secret,
    reauth?: ReAuthBody,
    removeE2ee = false
  ) =>
    c.call(ops.change_password, {
      body: { current, new: next, reauth, ...(removeE2ee ? { remove_e2ee: true } : {}) },
    }),
  resetMemberProfile: (
    server: string,
    username: string,
    fields: readonly ResetField[],
    secs: LockSecs,
    reason: string
  ) =>
    c.call(ops.reset_member_profile, {
      path: { name: server, username },
      body: resetBody(fields, secs, reason),
    }),
  getInvite: (
    name: string,
    password?: string | null,
    preview?: 'metadata' | { revision: string }
  ) =>
    preview === 'metadata'
      ? c.call(ops.invite_metadata, { path: { name }, headers: inviteHeaders(password) })
      : c.call(ops.get_invite, {
          path: { name },
          query: { preview_revision: preview?.revision },
          headers: inviteHeaders(password),
        }),
  serverReports: (name: string, status?: ReportStatus) =>
    c.call(ops.list_reports, {
      path: { name },
      query: { ...(status ? { status } : {}), limit: 50 },
    }),
  setReportStatus: (id: number, status: ReportStatus, action?: ModAction) =>
    c.call(ops.patch_report, { path: { id }, body: { status, ...(action ? { action } : {}) } }),
  bridgeCard: () => c.call(ops.bridge_card, { headers: BACKGROUND }),
  listMembers: (
    name: string,
    cursor: string | null,
    filter: MemberFilter = {},
    channel: number | null = null
  ) =>
    c.call(ops.list_members, {
      path: { name },
      query: {
        limit: 50,
        q: filter.q || undefined,
        admins: filter.admins ? true : undefined,
        channel_id: channel,
        cursor,
      },
    }),
  searchMembers: (name: string, query: string, cursor: string | null, signal?: AbortSignal) =>
    c.call(ops.search_members, {
      path: { name },
      query: { ...Object.fromEntries(new URLSearchParams(query)), cursor },
      signal,
    }),
  listGroup: (
    name: string,
    group: MemberGroup,
    cursor: string | null,
    limit = 50,
    channel: number | null = null
  ) =>
    c.call(ops.list_members, {
      path: { name },
      query: {
        limit,
        ...(group === 'rest' ? { unhoisted: true } : { role: group, top_hoisted: true }),
        channel_id: channel,
        cursor,
      },
    }),
  suggestMembers: (name: string, q: string, channel: number | null = null) =>
    c
      .call(ops.list_members, { path: { name }, query: { suggest: true, q, channel_id: channel } })
      .then(p => p.items),
  membersByName: (name: string, usernames: string[], channel: number | null = null) =>
    c
      .call(ops.list_members, { path: { name }, query: { usernames, channel_id: channel } })
      .then(p => p.items),
  listInteracted: (name: string, cursor: string | null, channel: number | null = null) =>
    c.call(ops.list_interacted, {
      path: { name },
      query: { limit: 50, channel_id: channel, cursor },
    }),
  createChannel: (
    server: string,
    name: string,
    kind: ChannelKind = 'text',
    category: number | null = null,
    textOnly = false
  ) =>
    c.call(ops.create_channel, {
      path: { name: server },
      body: {
        name,
        kind,
        category_id: category,
        ...(textOnly ? { text_only: true } : {}),
      },
    }),
  renameCategory: (id: number, name: string, style?: CategoryStyle) =>
    c.call(ops.rename_category, { path: { id }, body: { name, ...(style ? { style } : {}) } }),
  kickMember: (server: string, username: string, reason?: string) =>
    c.call(ops.kick_member, {
      path: { name: server },
      body: { username },
      headers: reasonHeader(reason),
    }),
  banMember: (
    server: string,
    username: string,
    options: { duration_secs?: number; reason?: string; purge_hours?: number } = {}
  ) => c.call(ops.ban_member, { path: { name: server }, body: { username, ...options } }),
  muteGuest: (server: string, name: string, muted: boolean) =>
    c.call(muted ? ops.mute_guest : ops.unmute_guest, { path: { name: server, guest: name } }),
  listAudit: (server: string, cursor: string | null, query: Record<string, string>) =>
    c.call(ops.list_audit, { path: { name: server }, query: { ...query, cursor } }),
  setAdminPerms: (server: string, username: string, perms: bigint) =>
    c.call(ops.set_admin_perms, {
      path: { name: server, username },
      body: {
        perms,
        mask: ALL_PERMS,
      },
    }),
  updateRole: (server: string, id: number, patch: RolePatch) =>
    c.call(ops.update_role, { path: { name: server, id }, body: { ...patch, mask: ROLE_BITS } }),
  saveWidget: (server: string, id: string | null, body: WidgetConfig) =>
    id === null
      ? c.call(ops.widget_create, { path: { name: server }, body })
      : c.call(ops.update, { path: { name: server, id }, body }),
  channelPerms: (id: number, cursor: string | null = null) =>
    c.call(ops.list_channel_perms, { path: { id }, query: { cursor } }),
  categoryPerms: (id: number, cursor: string | null = null) =>
    c.call(ops.list_category_perms, { path: { id }, query: { cursor } }),
  channelMessages: (id: number, page: PageOpts = {}) =>
    c.call(ops.channel_messages, { path: { id }, query: page }),
  sendChannelMessage: (id: number, content: string, opts: SendOpts = {}) =>
    c.call(ops.send_channel_message, { path: { id }, body: { content, ...opts } }),
  listDms: (
    cursor: string | null,
    limit: number,
    query: DmQuery = DEFAULT_DM_QUERY,
    signal?: AbortSignal
  ) =>
    c.call(ops.list_dms, {
      signal,
      query: {
        limit,
        sort: query.sort === 'recent' ? undefined : query.sort,
        friends: query.friends || undefined,
        cursor,
      },
    }),
  dmsById: (ids: number[], signal?: AbortSignal) =>
    c.call(ops.list_dms, { query: { ids: ids.join(',') }, signal }).then(p => p.items),
  friends: (cursor: string | null, q: string, online = false) =>
    c.call(ops.list_friends, { query: { limit: 50, q, online: online || undefined, cursor } }),
  inbox: (query: InboxQuery, cursor: string | null) =>
    c.call(ops.list_inbox, {
      query: { ...Object.fromEntries(new URLSearchParams(inboxParams(query))), cursor },
    }),
  lettersList: (folder = 'inbox') => c.call(ops.letters_list, { query: { folder, limit: 50 } }),
  lettersGet: (cid: string) => c.call(ops.letters_get, { path: { cid } }),
  lettersCreate: (body: {
    to: string[]
    cc: string[]
    bcc: string[]
    subject: string
    body: string
    files?: string[]
  }) => c.call(ops.letters_create, { body }),
  lettersReply: (
    cid: string,
    body: {
      parent: string
      to: string[]
      cc: string[]
      bcc: string[]
      subject: string
      body: string
      files?: string[]
    }
  ) => c.call(ops.letters_reply, { path: { cid }, body }),
  dmMessages: (id: number, page: PageOpts = {}) =>
    c.call(ops.dm_messages, { path: { id }, query: page }),
  sendDmMessage: (id: number, content: string, opts: SendOpts = {}) =>
    c.call(ops.send_dm_message, { path: { id }, body: { content, ...opts } }),
  pressComponent: (id: number, cid: string, values: string[] = []) =>
    c.call(ops.press_component, { path: { id, cid }, body: { values } }),
  listScheduled: (q: ScheduledQuery = {}) =>
    c.call(ops.list_scheduled, {
      query: Object.fromEntries(new URLSearchParams(scheduledParams(q))),
    }),
  // `alt`: a new description of the message's image (null removes it); left out keeps it.
  editMessage: (id: number, content: string, alt?: string | null, embeds?: RichEmbed[]) =>
    c.call(ops.edit_message, {
      path: { id },
      body: {
        content,
        ...(alt === undefined ? {} : { media_alt: alt }),
        ...(embeds === undefined ? {} : { embeds }),
      },
    }),
  threadMessages: (id: number, page: PageOpts = {}) =>
    c.call(ops.thread_messages, { path: { id }, query: page }),
  sendThreadMessage: (id: number, content: string, opts: SendOpts = {}) =>
    c.call(ops.send_thread_message, { path: { id }, body: { content, ...opts } }),
  search: (params: SearchParams, signal?: AbortSignal) => {
    return c.call(ops.search_messages, { query: params, signal })
  },
  postRead: (scope: string, last_read: number, keepalive = false, pings_until?: number) =>
    c.call(ops.mark_read, {
      body: pings_until === undefined ? { scope, last_read } : { scope, last_read, pings_until },
      headers: BACKGROUND,
      keepalive,
    }),
  postReadBatch: (scopes: string[]) =>
    c.call(ops.mark_read_batch, { body: { scopes }, headers: BACKGROUND }),
  // The instance takes the photo details out of the file unless `keep` says the account keeps
  // them. `sent` hears how much of the upload is up, and `signal` stops it.
  uploadMedia: (
    file: File,
    place: string | null = null,
    { keep = false, signal, sent }: { keep?: boolean; signal?: AbortSignal; sent?: Sent } = {}
  ) => {
    const form = new FormData()
    form.append('file', file, file.name)
    return c.call(ops.upload_media, {
      query: { place, details: keep ? 'keep' : undefined },
      body: form,
      signal,
      sent,
    })
  },
  // A file sealed end to end for one encrypted message.
  uploadSealed: (
    sealed: Blob,
    place: string | null = null,
    { signal, sent }: { signal?: AbortSignal; sent?: Sent } = {}
  ) => {
    const form = new FormData()
    form.append('file', sealed, 'file')
    return c.call(ops.upload_media, { query: { place, e2ee: 1 }, body: form, signal, sent })
  },
  getSettings: (background = false) =>
    c.call(ops.get_settings, { headers: background ? BACKGROUND : {} }).then(settings => {
      c.trust?.useSettings(settings)
      return settings
    }),
  announcements: () => c.call(ops.active, { headers: BACKGROUND, timeoutMs: 10000 }),
  adminAnnouncements: () =>
    c.call(ops.admin_list_announcements, { headers: BACKGROUND, timeoutMs: 10000 }),
  adminUsers: (
    cursor: string | null,
    q: string,
    filter: AccountFilter = 'all',
    protection?: string
  ) =>
    c.call(ops.admin_list_users, {
      query: {
        limit: 50,
        q,
        filter: filter === 'all' ? undefined : filter,
        protection: protection || undefined,
        cursor,
      },
    }),
  searchGifs: (q: string, next: string | null = null) =>
    c.call(ops.search_gifs, { query: { q, next } }),
  trendingGifs: (next: string | null = null) => c.call(ops.trending_gifs, { query: { next } }),
  adminUserServers: (username: string, cursor: string | null = null) =>
    c.call(ops.admin_user_servers, { path: { username }, query: { cursor } }),
  instance: (cache?: RequestCache) => c.discovery(undefined, cache),
})

export type Api = ApiClient & ReturnType<typeof endpoints>

export const createApi = (base: string, cookieMode?: RequestCredentials, pace?: Pace): Api => {
  const client = new ApiClient(base, cookieMode, pace)
  return Object.assign(client, endpoints(client))
}

// Your own timeouts end on this device's clock, counted from the seconds left the server sent.
export const localSummary = (s: ServerSummary, now = time().now()): ServerSummary =>
  s.timed_out_remaining == null
    ? s
    : { ...s, timed_out_until: localUntil(s.timed_out_remaining, now) }

const localMe = (me: Me): Me => ({ ...me, servers: me.servers.map(s => localSummary(s)) })

const localAuth = (res: AuthResponse): AuthResponse => ({ ...res, user: localMe(res.user) })
