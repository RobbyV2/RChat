import { shellInfo } from './platform/desktop'
import type { Announcement } from './announcements'
import type { WidgetConfig } from './widgets'
import { reasonOf } from './reasons'
import {
  decode,
  ops,
  type ApiErrorBody,
  type CreateReport,
  type ModAction,
  type OnboardingConfig,
  type PutListing,
  type Status as ReportStatus,
} from './api/gen'
import type { ArgsOf, CallOptions, Op, ResultOf } from './api/ops'
import { sendWatched, watchable, type Sent } from './api/watched'
import type { E2eeSend } from './api/gen'
import { Refused, unavailable } from './refusal'
import type { Parsed } from './schema'
import { apiRoot, versionedBase, type ApiPrefix } from './api_version'
import { localUntil } from './timeouts'
import { DEFAULT_DM_QUERY, type DmQuery } from './dm_list'
import { ALL_PERMS, ROLE_BITS } from './types'
import type { ReplyPreference } from './reply_preference'
import { resetBody, type LockSecs, type ResetField } from './profile_reset'
import type {
  AccountFilter,
  AccountServer,
  BrandAsset,
  AuthResponse,
  BulkJob,
  InboxFilter,
  InboxSource,
  InboxUntil,
  AvatarKind,
  CategoryStyle,
  ChannelKind,
  ChannelPermInput,
  InstanceInfo,
  ReAuthBody,
  SealJob,
  SeparatorStyle,
  ExchangeRequest,
  ExchangeResponse,
  Me,
  PollKind,
  ShowResults,
  PasswordMembers,
  JoinMode,
  NewPassword,
  SystemMessages,
  ProfilesMode,
  ServerProfilePatch,
  ServerSummary,
  SiteSettingsPatch,
  RichEmbed,
  UserRef,
} from './types'
import type { UploadExpiry } from './upload_expiry'
import type { ServerIconKind } from './server_about'
import type { LayoutOrder } from './categories'
import type { AvatarCrop } from './avatar_images'
import { retrySeconds } from './rate_limit'
import { TO_REQUEST, type Secret as Sealed } from './secret'
import type { Privacy } from './friends'
import type { StatusChoice } from './place_presence'
import type { Secret } from './password'
import { time } from './platform/time'
import { readJson, writeJson } from './api/masks'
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
}

export const isJson = (res: Response) =>
  /^application\/(?:[\w.+-]*\+)?json\b/i.test(res.headers.get('content-type') ?? '')

const bodyOf = async <T>(response: Response) => readJson(await response.text()) as T

async function handleResponse<T>(response: Response): Promise<T> {
  if (!response.ok) return failed(response)
  return bodyOf<T>(response)
}

// The answer of `response` read against `schema`, the generated decoder of its type.
async function parsedAnswer<T>(
  response: Response,
  schema: { parse(x: unknown): Parsed<T> }
): Promise<T> {
  if (!response.ok) return failed(response)
  const read = schema.parse(await bodyOf<unknown>(response))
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

// Where a scheduled message goes: one of `channel_id`, `dm_id` and `thread_root_id`. `at` in
// seconds.
export interface ScheduleReq {
  channel_id?: number
  dm_id?: number
  thread_root_id?: number
  reply_to?: number
  mention_reply?: boolean
  content: string
  media_id?: string
  media_spoiler?: boolean
  media_alt?: string
  poll?: PollReq
  embeds?: RichEmbed[]
  at: number
}

export interface ScheduledPatch {
  resume?: boolean
  content?: string
  at?: number
  remove_reply?: boolean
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
  ops.register.path,
  ops.recover.path,
  '/auth/oidc/exchange',
])

export class ApiClient {
  labelsSessions = false
  private token: Sealed | null = null
  private grants: Record<string, Sealed> = {}
  private root = ''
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
  }

  async ssoExchange(body: ExchangeRequest): Promise<ExchangeResponse> {
    const confirmation = body.confirm_as !== undefined
    const path = confirmation ? '/auth/oidc/exchange/confirmation' : '/auth/oidc/exchange'
    const response = await this.send('POST', path, body, {
      under: 'root',
      as: 'nobody',
      cookies: 'omit',
      redirect: 'error',
      cache: 'no-store',
    })
    if (
      confirmation &&
      (response.status === 404 || response.status === 405 || (response.ok && !isJson(response)))
    )
      throw new ApiError(
        'Confirmation sign-in is unavailable. Go back to sign in with a normal login method.',
        response.status
      )
    const read = await parsedAnswer(response, decode.ExchangeResp)
    switch (read.kind) {
      case 'session':
        return { ...read, confirmation: read.confirmation ?? undefined }
      case 'pick_username':
        return { ...read, reason: read.reason === 'taken' ? 'taken' : 'invalid' }
      case 'linked':
        return read
    }
  }

  // The instance's discovery document, on the unversioned path every version serves. Only a JSON
  // answer counts; a redirect (into the web app on older instances) is not followed. The boot
  // waits for it, so it gives up after 3 s.
  async discovery(timeoutMs = 3000, cache?: RequestCache): Promise<InstanceInfo> {
    const res = await this.send('GET', '/instance', undefined, {
      under: 'root',
      as: 'nobody',
      headers: { Accept: 'application/json' },
      redirect: 'manual',
      timeoutMs,
      cache,
      retry: false,
    })
    if (!isJson(res)) throw new ApiError('No instance document', res.status)
    return handleResponse<InstanceInfo>(res)
  }

  // The one place a socket to this instance is opened. Credentials go in its first message,
  // never in the address.
  socket(url: string): WebSocket {
    return new WebSocket(url)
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

  // Every request to this instance leaves here. A GET is sent again after a network failure, and
  // once after a 429 or 503 that asks for a short wait.
  async send(
    method: string,
    path: string,
    body?: unknown,
    opts: SendOptions = {}
  ): Promise<Response> {
    const { as = 'session', under = 'base', keepalive = false, timeoutMs = 0 } = opts
    const headers: Record<string, string> = { ...opts.headers }
    if (this.labelsSessions && method === 'POST' && sessionPaths.has(path)) {
      const shell = shellInfo()
      if (shell)
        headers['X-RChat-Client'] =
          shell.os === 'android' || shell.os === 'ios' ? shell.os : `desktop-${shell.os}`
    }
    if (headers.Authorization === undefined) Object.assign(headers, this.credentials(as))
    const init: RequestInit = keepalive ? { method, headers, keepalive } : { method, headers }
    const file = typeof as === 'object'
    init.credentials = opts.cookies ?? (file && this.token ? 'omit' : this.cookieMode)
    if (opts.redirect) init.redirect = opts.redirect
    if (opts.cache) init.cache = opts.cache
    if (opts.referrerPolicy) init.referrerPolicy = opts.referrerPolicy
    const stops = [opts.signal, timeoutMs ? time().deadline(timeoutMs) : undefined].filter(
      s => s !== undefined
    )
    const stop = stops.length > 1 ? AbortSignal.any(stops) : stops[0]
    if (stop) init.signal = stop
    if (body instanceof FormData) {
      init.body = body
    } else if (body instanceof Blob) {
      headers['Content-Type'] = body.type || 'application/octet-stream'
      init.body = body
    } else if (body !== undefined) {
      headers['Content-Type'] = 'application/json'
      init.body = writeJson(body)
    }
    const url = `${under === 'root' ? this.root : this.base}${path}`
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

  // One try of a request. A body someone watches leaves through the watched transport, which
  // says how much of it is sent; where that cannot keep the request's cookie rule, and for every
  // other request, it leaves through fetch.
  private carry(
    url: string,
    init: RequestInit,
    headers: Record<string, string>,
    sent: Sent | undefined
  ): Promise<Response> {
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
    const response = await this.send(o.method, url, a.body, {
      signal: a.signal,
      headers: a.headers,
      keepalive: a.keepalive,
      timeoutMs: a.timeoutMs,
      sent: a.sent,
    })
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
  // copied or kept in history. See `media_src.ts`.
  guestMedia(server?: string) {
    return !this.token && server !== undefined && this.grants[server] !== undefined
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

export const readStart = async (body: ReadableStream<Uint8Array>, max: number) => {
  const reader = body.getReader()
  const out = new Uint8Array(max)
  let got = 0
  let cut = false
  try {
    for (;;) {
      const { done, value } = await reader.read()
      if (done) break
      const room = max - got
      out.set(value.subarray(0, room), got)
      got += Math.min(room, value.length)
      if (value.length > room) {
        cut = true
        break
      }
    }
  } finally {
    if (cut) await reader.cancel().catch(() => {})
    reader.releaseLock()
  }
  return { bytes: out.subarray(0, got), cut }
}

export interface RegisterRequest {
  username: string
  password?: string
  words?: string[]
  avatar_kind: AvatarKind
  avatar_color?: string
}

export interface LoginRequest {
  username: string
  password?: string
  words?: string[]
}

const cropQuery = (crop: AvatarCrop | null) =>
  crop ? { x: crop.x, y: crop.y, size: crop.size } : {}

const inviteHeaders = (password?: string | null): Record<string, string> =>
  password ? { 'X-Invite-Password': seg(password) } : {}

export interface MeUpdated extends UserRef {
  banner_color: string | null
  bio: string | null
  appear_offline: boolean
}

export interface ConfigShare {
  id: string
  created_at: number
  expires_at: number
}

export interface SharedConfig {
  blob: string
  expires_at: number
}

export interface RolePatch {
  name?: string
  color?: string
  perms?: bigint
  mentionable?: boolean
  disappear_seconds?: import('./message_timer').TimerSetting
  // null removes it
  icon?: string | null
  hoist?: boolean
  color_names?: boolean
}

export interface MemberFilter {
  q?: string
  admins?: boolean
}

// One group of the member list: the members of a role shown separately, or `rest` for those in
// no group.
export type MemberGroup = number | 'rest'

export interface P2pAttachment {
  filename: string
  size: number
  mime: string
  sha256?: string
  p2p_id: string
  expires_in_seconds?: number
}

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

export interface PollOptionReq {
  text: string
  emoji?: string | null
}

export interface BulkDeleteReq {
  // `c{channel}`, `t{thread root}` or `d{dm}`.
  scope: string
  ids?: number[]
  all?: boolean
  except?: number[]
  before?: number
  after?: number
  // With `all`: only this author's messages.
  author?: string
  dry_run?: boolean
}

export interface BulkDeleteResp {
  total: number
  deletable: number
  others: number
  missing: number
  deleted: number
  ids: number[]
  job: BulkJob | null
  // For `all`: the newest message id counted; send `before: upto + 1` to delete just those.
  upto?: number | null
}

export interface PollReq {
  question: string
  kind: PollKind
  options?: PollOptionReq[]
  anonymous?: boolean
  show_results?: ShowResults
  allow_change?: boolean
  allow_add?: boolean
  min_choices?: number
  max_choices?: number
  scale?: number
  duration_seconds?: number | null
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
  login: (body: LoginRequest) => c.call(ops.login, { body }).then(localAuth),
  // A move to another device: the code a new device shows, the old device's claim of it, the
  // sign-in grant the old device asks its site for, and the new device's redemption.
  moveSlot: () => c.call(ops.create_move_slot, {}),
  moveClaim: (by: { code: string } | { slot: string }) =>
    c.call(ops.claim_move_slot, { body: by }),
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
  words: (username: string) => c.call(ops.words, { path: { username } }),
  me: (background = false) =>
    c.call(ops.me, { headers: background ? BACKGROUND : {} }).then(localMe),
  myServers: (cursor: string | null, limit: number) =>
    c
      .call(ops.list_my_servers, { query: { limit, cursor } })
      .then(p => ({ ...p, items: p.items.map(localSummary) })),
  myServersByName: (names: string[]) =>
    c.call(ops.list_my_servers, { query: { names } }).then(p => p.items.map(localSummary)),
  patchMe: (avatar_kind: AvatarKind, avatar_color?: string, banner_color?: string | null) =>
    c.call(ops.patch_me, { body: { avatar_kind, avatar_color, banner_color } }),
  putAvatar: (file: Blob, crop: AvatarCrop | null) =>
    c.call(ops.put_my_avatar, { query: cropQuery(crop), body: file }),
  deleteAvatar: () => c.call(ops.delete_my_avatar, {}),
  putServerIcon: (server: string, file: Blob, crop: AvatarCrop | null) =>
    c.call(ops.put_server_icon, { path: { name: server }, query: cropQuery(crop), body: file }),
  deleteServerIcon: (server: string) => c.call(ops.delete_server_icon, { path: { name: server } }),
  putProfileAvatar: (server: string, file: Blob, crop: AvatarCrop | null) =>
    c.call(ops.put_profile_avatar, { path: { name: server }, query: cropQuery(crop), body: file }),
  deleteProfileAvatar: (server: string) =>
    c.call(ops.delete_profile_avatar, { path: { name: server } }),
  setBio: (bio: string | null) => c.call(ops.patch_me, { body: { bio } }),
  setDisplayName: (display_name: string) => c.call(ops.patch_me, { body: { display_name } }),
  setAppearOffline: (appear_offline: boolean) => c.call(ops.patch_me, { body: { appear_offline } }),
  setReplyPreference: (reply_preference: ReplyPreference | null) =>
    c.call(ops.patch_me, { body: { reply_preference } }),
  presenceChoices: () => c.call(ops.my_presence, {}),
  setPresenceChoice: (server: string, choice: StatusChoice) =>
    c.call(ops.put_presence, { path: { name: server }, body: { choice } }),
  createConfigShare: (blob: string, expires_in: number) =>
    c.call(ops.create_share, { body: { blob, expires_in } }),
  configShares: () => c.call(ops.list_shares, {}),
  configShare: (id: string) => c.call(ops.get_share, { path: { id } }),
  deleteConfigShare: (id: string) => c.call(ops.delete_share, { path: { id } }),
  ssoLinks: () => c.call(ops.sso_list, {}),
  mediaCookie: () => c.call(ops.media_cookie, {}),
  ssoUnlink: (provider: string, reauth: ReAuthBody) =>
    c.call(ops.unlink, { path: { provider }, body: { reauth } }),
  ssoTicket: (body: { provider: string; purpose: 'reauth' | 'link'; reauth?: ReAuthBody }) =>
    c.call(ops.ticket, { body }),
  recoveryStatus: () => c.call(ops.recovery_status, {}),
  recoveryChallenge: (username: string) => c.call(ops.challenge, { body: { username } }),
  setRecovery: (key: string, reauth: ReAuthBody) =>
    c.call(ops.set_phrase, { body: { key, reauth } }),
  deleteAccount: (reauth: ReAuthBody) => c.call(ops.request, { body: { reauth } }),
  keepAccount: () => c.call(ops.cancel, {}),
  changePassword: (
    current: Secret | undefined,
    next: Secret,
    reauth?: ReAuthBody,
    removeE2ee = false
  ) =>
    c.call(ops.change_password, {
      body: { current, new: next, reauth, ...(removeE2ee ? { remove_e2ee: true } : {}) },
    }),
  userProfile: (username: string, server?: string | null) =>
    c.call(ops.profile, { path: { username }, query: { server } }),
  serverProfile: (server: string) => c.call(ops.get_profile, { path: { name: server } }),
  setServerProfile: (server: string, patch: ServerProfilePatch) =>
    c.call(ops.patch_profile, { path: { name: server }, body: patch }),
  resetServerProfile: (server: string) => c.call(ops.delete_profile, { path: { name: server } }),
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
  unlockMemberProfile: (server: string, username: string) =>
    c.call(ops.unlock_member_profile, { path: { name: server, username } }),
  createServer: (name: string, password?: string) =>
    c.call(ops.create_server, { body: { name, password } }),
  getServer: (name: string) => c.call(ops.get_server, { path: { name } }),
  serverAvailable: (name: string, signal?: AbortSignal) =>
    c.call(ops.server_available, { path: { name }, signal }),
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
  inviteByCode: (code: string) => c.call(ops.get_invite_code, { path: { code } }),
  setInviteCode: (name: string, code: string) =>
    c.call(ops.set_invite_code, { path: { name }, body: { code } }),
  removeInviteCode: (name: string) => c.call(ops.remove_invite_code, { path: { name } }),
  adminSetInviteCode: (name: string, code: string) =>
    c.call(ops.admin_set_invite_code, { path: { name }, body: { code } }),
  standingInvite: (name: string) => c.call(ops.get_standing_invite, { path: { name } }),
  renewInvite: (name: string) => c.call(ops.make_standing_invite, { path: { name } }),
  revokeInvite: (name: string) => c.call(ops.delete_standing_invite, { path: { name } }),
  searchServers: (q: string, signal?: AbortSignal) =>
    c.call(ops.search_servers, { query: { q }, signal }),
  reportForms: () => c.call(ops.get_forms, {}),
  sendReport: (body: CreateReport) => c.call(ops.create_report, { body }),
  serverReports: (name: string, status?: ReportStatus) =>
    c.call(ops.list_reports, {
      path: { name },
      query: { ...(status ? { status } : {}), limit: 50 },
    }),
  serverOpenReports: (name: string) => c.call(ops.server_open, { path: { name } }),
  setReportStatus: (id: number, status: ReportStatus, action?: ModAction) =>
    c.call(ops.patch_report, { path: { id }, body: { status, ...(action ? { action } : {}) } }),
  reportDetail: (id: number) => c.call(ops.get_report, { path: { id } }),
  addReportNote: (id: number, text: string) =>
    c.call(ops.add_note, { path: { id }, body: { text } }),
  escalateReport: (id: number, note?: string) =>
    c.call(ops.escalate, { path: { id }, body: note ? { note } : {} }),
  muteReporter: (name: string, username: string) =>
    c.call(ops.mute_reporter, { path: { name, username } }),
  searchP2pListings: (q: string, signal?: AbortSignal) =>
    c.call(ops.search_listings, { query: { q }, signal }),
  putP2pListing: (room: string, body: PutListing) =>
    c.call(ops.put_listing, { path: { room }, body }),
  deleteP2pListing: (room: string) => c.call(ops.delete_listing, { path: { room } }),
  listP2pHooks: () => c.call(ops.list_hooks, {}),
  createP2pHook: (body: { ik: string; room: string; hook: string }) =>
    c.call(ops.create_hook, { body }),
  resetP2pHookToken: (id: number) => c.call(ops.reset_hook_token, { path: { id } }),
  deleteP2pHook: (id: number) => c.call(ops.delete_hook, { path: { id } }),
  p2pHookPosts: (id: number) => c.call(ops.list_posts, { path: { id } }),
  ackP2pHookPosts: (id: number, ids: number[]) =>
    c.call(ops.ack_posts, { path: { id }, body: { ids } }),
  bridgeCard: () => c.call(ops.bridge_card, { headers: BACKGROUND }),
  bridgeJoin: (code: string) => c.call(ops.bridge_join, { body: { code }, timeoutMs: 90_000 }),
  bridgePublication: (room: string) => c.call(ops.bridge_publication, { path: { room } }),
  adminPublications: (cursor: string | null) =>
    c.call(ops.admin_list_publications, { query: { cursor } }),
  removePublication: (id: string) => c.call(ops.admin_remove_publication, { path: { id } }),
  listP2pOutHooks: () => c.call(ops.list_out_hooks, {}),
  createP2pOutHook: (body: {
    ik: string
    room: string
    hook: string
    url: string
    events: string[]
  }) => c.call(ops.create_out_hook, { body }),
  updateP2pOutHook: (id: number, body: { url?: string; events?: string[]; enabled?: boolean }) =>
    c.call(ops.update_out_hook, { path: { id }, body }),
  resetP2pOutSecret: (id: number) => c.call(ops.reset_out_secret, { path: { id } }),
  deleteP2pOutHook: (id: number) => c.call(ops.delete_out_hook, { path: { id } }),
  p2pOutDeliveries: (id: number) => c.call(ops.list_out_deliveries, { path: { id } }),
  testP2pOutHook: (id: number) => c.call(ops.test_out_hook, { path: { id } }),
  pushP2pOutEvents: (id: number, events: import('./p2p/out_hooks').OutEvent[]) =>
    c.call(ops.push_out_events, { path: { id }, body: { events } }),
  roomView: (publication: string) => c.call(ops.room_view, { path: { publication } }),
  roomMessages: (publication: string, channel: string, before: string | null) =>
    c.call(ops.room_messages, { path: { publication, channel }, query: { before } }),
  guestAccess: (name: string, password?: string) =>
    c.call(ops.server_guest_access, { path: { name }, body: { password } }),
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
  joinServer: (name: string, password?: string) =>
    c.call(ops.join_server, { path: { name }, body: { password } }),
  leaveServer: (name: string) => c.call(ops.leave_server, { path: { name } }),
  updateServer: (
    name: string,
    patch: {
      name?: string
      password?: string
      protected?: boolean
      join?: JoinMode
      listed?: boolean
      members?: PasswordMembers
      keep_guests?: boolean
      banner_color?: string | null
      name_color?: string | null
      public_read?: boolean | null
      guest_voice_opt_in?: boolean
      guest_chat_opt_in?: boolean
      members_visible?: boolean
      hide_members?: boolean
      profiles_mode?: ProfilesMode
      description?: string | null
      icon_kind?: ServerIconKind
      seal?: boolean
    }
  ) => c.call(ops.update_server, { path: { name }, body: patch }),
  deleteServer: (name: string) => c.call(ops.delete_server, { path: { name } }),
  listPasswords: (name: string) => c.call(ops.list_passwords, { path: { name } }),
  createPassword: (name: string, body: NewPassword) =>
    c.call(ops.create_password, { path: { name }, body }),
  revokePassword: (name: string, id: number) => c.call(ops.revoke_password, { path: { name, id } }),
  pauseInvites: (name: string, hours: number | null) =>
    c.call(ops.pause_invites, { path: { name }, body: { hours } }),
  resumeInvites: (name: string) => c.call(ops.resume_invites, { path: { name } }),
  serverOnboarding: (name: string) => c.call(ops.get_onboarding, { path: { name } }),
  saveServerOnboarding: (name: string, config: OnboardingConfig) =>
    c.call(ops.put_onboarding, { path: { name }, body: config }),
  askToAgreeAgain: (name: string, hold: boolean) =>
    c.call(ops.reprompt, { path: { name }, body: { hold } }),
  agreeServerRules: (name: string, version: number) =>
    c.call(ops.agree_rules, { path: { name }, body: { version } }),
  answerServerOnboarding: (name: string, answers: Record<string, string[]>) =>
    c.call(ops.put_answers, { path: { name }, body: { answers } }),
  checkServerOnboarding: (name: string) => c.call(ops.check_onboarding, { path: { name } }),
  automations: (name: string) => c.call(ops.list_automations, { path: { name } }),
  automation: (name: string, id: number) => c.call(ops.get_automation, { path: { name, id } }),
  createAutomation: (name: string, body: Record<string, unknown>) =>
    c.call(ops.create_automation, { path: { name }, body: { body } }),
  updateAutomation: (
    name: string,
    id: number,
    change: { enabled?: boolean; body?: Record<string, unknown> }
  ) => c.call(ops.update_automation, { path: { name, id }, body: change }),
  deleteAutomation: (name: string, id: number) =>
    c.call(ops.delete_automation, { path: { name, id } }),
  takeOverAutomation: (name: string, id: number) =>
    c.call(ops.take_over_automation, { path: { name, id } }),
  pauseAutomations: (name: string, paused: boolean) =>
    c.call(ops.pause_automations, { path: { name }, body: { paused } }),
  automationRuns: (name: string, id: number, before?: number) =>
    c.call(ops.list_runs, { path: { name, id }, query: before === undefined ? {} : { before } }),
  setRoleMemory: (name: string, on: boolean) =>
    c.call(ops.set_role_memory, { path: { name }, body: { on } }),
  tryAutomation: (name: string, body: Record<string, unknown>, event: Record<string, unknown>) =>
    c.call(ops.try_automation, { path: { name }, body: { body, event } }),
  waitingMembers: (name: string, cursor?: string) =>
    c.call(ops.list_waiting, { path: { name }, query: { cursor } }),
  letIn: (name: string, username: string, anyway: boolean) =>
    c.call(ops.admit, { path: { name, username }, body: { anyway } }),
  sendToWaitingRoom: (name: string, username: string, reason?: string) =>
    c.call(ops.hold, { path: { name, username }, body: reason ? { reason } : {} }),
  revokeLinksOf: (name: string, createdBy: string) =>
    c.call(ops.revoke_links_of, { path: { name }, body: { created_by: createdBy } }),
  systemMessages: (name: string) => c.call(ops.get_system_messages, { path: { name } }),
  updateSystemMessages: (name: string, patch: Partial<SystemMessages>) =>
    c.call(ops.update_system_messages, { path: { name }, body: patch }),
  uploadExpiry: (name: string) => c.call(ops.get_upload_expiry, { path: { name } }),
  setUploadExpiry: (name: string, choice: UploadExpiry) =>
    c.call(ops.set_upload_expiry, { path: { name }, body: choice }),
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
  createCategory: (server: string, name: string) =>
    c.call(ops.create_category, { path: { name: server }, body: { name } }),
  renameCategory: (id: number, name: string, style?: CategoryStyle) =>
    c.call(ops.rename_category, { path: { id }, body: { name, ...(style ? { style } : {}) } }),
  deleteCategory: (id: number) => c.call(ops.delete_category, { path: { id } }),
  createSeparator: (
    server: string,
    label: string,
    style: SeparatorStyle,
    category: number | null
  ) =>
    c.call(ops.create_separator, {
      path: { name: server },
      body: {
        label,
        style,
        category_id: category,
      },
    }),
  editSeparator: (id: number, patch: { label?: string; style?: SeparatorStyle }) =>
    c.call(ops.update_separator, { path: { id }, body: patch }),
  deleteSeparator: (id: number) => c.call(ops.delete_separator, { path: { id } }),
  reorderLayout: (server: string, order: LayoutOrder & { version: number }) =>
    c.call(ops.reorder_layout, { path: { name: server }, body: order }),
  updateChannel: (
    id: number,
    patch: {
      name?: string
      sensitive?: boolean
      text_only?: boolean
      slowmode_seconds?: number
      disappear_seconds?: import('./message_timer').TimerSetting
      user_limit?: number
      member_posts?: boolean
      follows_max?: number | null
      restrict_view?: boolean
      restrict_send?: boolean
      topic?: string | null
    }
  ) => c.call(ops.update_channel, { path: { id }, body: patch }),
  deleteChannel: (id: number) => c.call(ops.delete_channel, { path: { id } }),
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
  timeoutMember: (server: string, username: string, seconds: number, reason: string | null) =>
    c.call(ops.set_timeout, {
      path: { name: server, username },
      body: {
        seconds,
        reason,
      },
    }),
  removeTimeout: (server: string, username: string) =>
    c.call(ops.remove_timeout, { path: { name: server, username } }),
  disconnectGuest: (server: string, name: string) =>
    c.call(ops.disconnect_guest, { path: { name: server, guest: name } }),
  muteGuest: (server: string, name: string, muted: boolean) =>
    c.call(muted ? ops.mute_guest : ops.unmute_guest, { path: { name: server, guest: name } }),
  unbanMember: (server: string, username: string) =>
    c.call(ops.unban_member, { path: { name: server, username } }),
  listBans: (server: string, cursor: string | null) =>
    c.call(ops.list_bans, { path: { name: server }, query: { limit: 50, cursor } }),
  listWebhooks: (server: string) => c.call(ops.list_webhooks, { path: { name: server } }),
  createWebhook: (
    server: string,
    body: { channel_id: number; name: string; avatar_kind: AvatarKind; avatar_color: string | null }
  ) => c.call(ops.create_webhook, { path: { name: server }, body }),
  updateWebhook: (
    server: string,
    id: number,
    patch: {
      channel_id?: number
      name?: string
      avatar_kind?: AvatarKind
      avatar_color?: string | null
    }
  ) => c.call(ops.update_webhook, { path: { name: server, id }, body: patch }),
  resetWebhookToken: (server: string, id: number) =>
    c.call(ops.reset_token, { path: { name: server, id } }),
  deleteWebhook: (server: string, id: number) =>
    c.call(ops.delete_webhook, { path: { name: server, id } }),
  listOutgoing: (server: string) => c.call(ops.list_outgoing, { path: { name: server } }),
  createOutgoing: (server: string, body: { name: string; url: string; events: string[] }) =>
    c.call(ops.create_outgoing, { path: { name: server }, body }),
  updateOutgoing: (
    server: string,
    id: number,
    patch: { name?: string; url?: string; events?: string[]; enabled?: boolean }
  ) => c.call(ops.update_outgoing, { path: { name: server, id }, body: patch }),
  resetOutgoingSecret: (server: string, id: number, url?: string) =>
    c.call(ops.reset_secret, {
      path: { name: server, id },
      body: url === undefined ? undefined : { url },
    }),
  deleteOutgoing: (server: string, id: number) =>
    c.call(ops.delete_outgoing, { path: { name: server, id } }),
  testOutgoing: (server: string, id: number) =>
    c.call(ops.test_outgoing, { path: { name: server, id } }),
  listDeliveries: (server: string, id: number) =>
    c.call(ops.list_deliveries, { path: { name: server, id } }),
  listAudit: (server: string, cursor: string | null, query: Record<string, string>) =>
    c.call(ops.list_audit, { path: { name: server }, query: { ...query, cursor } }),
  grantAdmin: (server: string, username: string) =>
    c.call(ops.grant_admin, { path: { name: server }, body: { username } }),
  revokeAdmin: (server: string, username: string) =>
    c.call(ops.revoke_admin, { path: { name: server, username } }),
  transferAdmin: (server: string, username: string) =>
    c.call(ops.transfer_admin, { path: { name: server }, body: { username } }),
  setAdminPerms: (server: string, username: string, perms: bigint) =>
    c.call(ops.set_admin_perms, {
      path: { name: server, username },
      body: {
        perms,
        mask: ALL_PERMS,
      },
    }),
  createRole: (server: string, body: { name: string; color: string; perms: bigint }) =>
    c.call(ops.create_role, { path: { name: server }, body }),
  updateRole: (server: string, id: number, patch: RolePatch) =>
    c.call(ops.update_role, { path: { name: server, id }, body: { ...patch, mask: ROLE_BITS } }),
  deleteRole: (server: string, id: number) =>
    c.call(ops.delete_role, { path: { name: server, id } }),
  assignRole: (server: string, id: number, username: string) =>
    c.call(ops.assign_role, { path: { name: server, id }, body: { username } }),
  unassignRole: (server: string, id: number, username: string) =>
    c.call(ops.unassign_role, { path: { name: server, id, username } }),
  widgets: (server: string, cursor: string | null, signal?: AbortSignal) =>
    c.call(ops.widget_list, { path: { name: server }, query: { cursor }, signal }),
  saveWidget: (server: string, id: string | null, body: WidgetConfig) =>
    id === null
      ? c.call(ops.widget_create, { path: { name: server }, body })
      : c.call(ops.update, { path: { name: server, id }, body }),
  channelPerms: (id: number, cursor: string | null = null) =>
    c.call(ops.list_channel_perms, { path: { id }, query: { cursor } }),
  setChannelPerm: (id: number, perm: ChannelPermInput) =>
    c.call(ops.set_channel_perm, { path: { id }, body: perm }),
  setEveryonePerms: (server: string, perms: bigint, mask?: bigint) =>
    c.call(ops.set_everyone_perms, {
      path: { name: server },
      body: {
        perms,
        mask,
      },
    }),
  // `order` lists every role id, the highest first; `version` is the detail's `roles_version`.
  setRoleOrder: (server: string, order: number[], version: number) =>
    c.call(ops.reorder_roles, {
      path: { name: server },
      body: {
        order,
        version,
      },
    }),
  // `order` lists every role id, the one shown highest first.
  setRoleDisplay: (server: string, order: number[], version: number) =>
    c.call(ops.set_role_display, { path: { name: server }, body: { order, version } }),
  followRoleOrder: (server: string, version: number) =>
    c.call(ops.follow_role_order, { path: { name: server }, body: { version } }),
  confirmRoleOrder: (server: string, version: number) =>
    c.call(ops.confirm_role_order, {
      path: { name: server },
      body: {
        version,
      },
    }),
  clearChannelPerm: (id: number, subject: string) =>
    c.call(ops.clear_channel_perm, { path: { id, subject } }),
  categoryPerms: (id: number, cursor: string | null = null) =>
    c.call(ops.list_category_perms, { path: { id }, query: { cursor } }),
  setCategoryPerm: (id: number, rule: { subject: string; allow: bigint; deny: bigint }) =>
    c.call(ops.set_category_perm, { path: { id }, body: rule }),
  clearCategoryPerm: (id: number, subject: string) =>
    c.call(ops.clear_category_perm, { path: { id, subject } }),
  // `confirm`: even when the category's rules let someone in who could not see or send there.
  syncChannelPerms: (id: number, confirm: boolean) =>
    c.call(ops.sync_channel_perms, { path: { id }, body: { confirm } }),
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
  openDm: (username: string) => c.call(ops.open_dm, { body: { username } }),
  closeDm: (id: number) => c.call(ops.close_dm, { path: { id } }),
  setDmSeal: (id: number, on: boolean) => c.call(ops.put_dm_seal, { path: { id }, body: { on } }),
  startSealJob: (place: string, direction: SealJob['direction'], reauth: ReAuthBody) =>
    c.call(ops.start_job, { body: { place, direction, reauth } }),
  sealJob: (id: number) => c.call(ops.get_job, { path: { id } }),
  sealJobs: (place: string) => c.call(ops.list_seal_jobs, { query: { place } }),
  blocks: (cursor: string | null, q: string) =>
    c.call(ops.list_blocks, { query: { limit: 50, q, cursor } }),
  blockedUsernames: () => c.call(ops.blocked_usernames, {}),
  block: (username: string) => c.call(ops.block_user, { body: { username } }),
  unblock: (username: string) => c.call(ops.unblock_user, { path: { username } }),
  friends: (cursor: string | null, q: string, online = false) =>
    c.call(ops.list_friends, { query: { limit: 50, q, online: online || undefined, cursor } }),
  friendRequests: (incoming: boolean, cursor: string | null) =>
    c.call(ops.list_requests, { query: { limit: 50, incoming, cursor } }),
  friendSummary: () => c.call(ops.summary, {}),
  friendsSeen: (until: number) => c.call(ops.mark_seen, { body: { pings_until: until } }),
  inbox: (query: InboxQuery, cursor: string | null) =>
    c.call(ops.list_inbox, {
      query: { ...Object.fromEntries(new URLSearchParams(inboxParams(query))), cursor },
    }),
  inboxRead: (source: InboxSource, id: number) => c.call(ops.read_item, { body: { source, id } }),
  inboxReadAll: (until: InboxUntil, query: InboxQuery) =>
    c.call(ops.read_all, {
      body: {
        until,
        kind: query.kind,
        server: query.server,
        dms: query.dms || undefined,
      },
    }),
  sendFriendRequest: (username: string) => c.call(ops.send_request, { body: { username } }),
  cancelFriendRequest: (username: string) => c.call(ops.cancel_request, { path: { username } }),
  acceptFriend: (username: string) => c.call(ops.accept_request, { path: { username } }),
  denyFriend: (username: string) => c.call(ops.deny_request, { path: { username } }),
  friendship: (username: string) => c.call(ops.friendship, { path: { username } }),
  removeFriend: (username: string) => c.call(ops.remove_friend, { path: { username } }),
  privacy: () => c.call(ops.get_privacy, {}),
  setPrivacy: (patch: Partial<Privacy>) => c.call(ops.patch_privacy, { body: patch }),
  dmMessages: (id: number, page: PageOpts = {}) =>
    c.call(ops.dm_messages, { path: { id }, query: page }),
  sendDmMessage: (id: number, content: string, opts: SendOpts = {}) =>
    c.call(ops.send_dm_message, { path: { id }, body: { content, ...opts } }),
  deleteMessage: (id: number) => c.call(ops.delete_message, { path: { id } }),
  setPreviewsHidden: (id: number, hidden: boolean) =>
    c.call(ops.edit_message, { path: { id }, body: { embeds_hidden: hidden } }),
  deleteRichEmbed: (id: number, index: number, expected: RichEmbed[]) =>
    c.call(ops.delete_rich_embed, { path: { id, index }, body: expected }),
  bulkDelete: (req: BulkDeleteReq) => c.call(ops.bulk_delete, { body: req }),
  bulkJobs: () => c.call(ops.list_jobs, {}),
  cancelBulkJob: (id: number) => c.call(ops.cancel_job, { path: { id } }),
  listNotices: (before?: number) =>
    c.call(ops.list_notices, { query: before === undefined ? {} : { before } }),
  markNoticesSeen: (ids: number[]) => c.call(ops.mark_notices_seen, { body: { ids } }),
  pressComponent: (id: number, cid: string, values: string[] = []) =>
    c.call(ops.press_component, { path: { id, cid }, body: { values } }),
  listScheduled: (q: ScheduledQuery = {}) =>
    c.call(ops.list_scheduled, {
      query: Object.fromEntries(new URLSearchParams(scheduledParams(q))),
    }),
  createScheduled: (req: ScheduleReq) => c.call(ops.create_scheduled, { body: req }),
  patchScheduled: (id: number, patch: ScheduledPatch) =>
    c.call(ops.update_scheduled, { path: { id }, body: patch }),
  sendScheduled: (id: number) => c.call(ops.send_scheduled_now, { path: { id } }),
  deleteScheduled: (id: number) => c.call(ops.delete_scheduled, { path: { id } }),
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
  deleteMedia: (id: number) => c.call(ops.delete_media, { path: { id } }),
  messageLocation: (id: number) => c.call(ops.message_lookup, { path: { id } }),
  messagePlace: (id: number) =>
    c.call(ops.message_lookup, { path: { id }, query: { preview: false } }),
  messageLocations: (ids: number[], expected?: Record<number, string>) =>
    c.call(ops.message_locations, { body: { ids, expected } }),
  pinMessage: (id: number) => c.call(ops.pin_message, { path: { id } }),
  unpinMessage: (id: number) => c.call(ops.unpin_message, { path: { id } }),
  channelPins: (id: number) => c.call(ops.channel_pins, { path: { id } }),
  dmPins: (id: number) => c.call(ops.dm_pins, { path: { id } }),
  deleteEmbed: (id: number, ord: number, banner: boolean) =>
    c.call(ops.delete_embed, { path: { id, ord }, query: { banner: banner ? 1 : undefined } }),
  addReaction: (id: number, emoji: string) => c.call(ops.add_reaction, { path: { id, emoji } }),
  removeReaction: (id: number, emoji: string) =>
    c.call(ops.remove_reaction, { path: { id, emoji } }),
  reactors: (id: number, emoji: string) =>
    c.call(ops.list_reactors, { path: { id, emoji }, query: { limit: 100 } }),
  poll: (id: number) => c.call(ops.get_poll, { path: { id } }),
  vote: (id: number, body: { options?: number[]; value?: number }) =>
    c.call(ops.vote, { path: { id }, body }),
  retractVote: (id: number) => c.call(ops.retract_vote, { path: { id } }),
  addPollOption: (id: number, text: string, emoji: string | null) =>
    c.call(ops.add_option, { path: { id }, body: { text, emoji } }),
  closePoll: (id: number) => c.call(ops.close_poll, { path: { id } }),
  reopenPoll: (id: number) => c.call(ops.reopen_poll, { path: { id } }),
  pollVoters: (id: number, option: number | null, cursor: string | null) =>
    c.call(ops.list_voters, { path: { id }, query: { limit: 50, option, cursor } }),
  channelThreads: (id: number, q: string, cursor: string | null) =>
    c.call(ops.channel_threads, { path: { id }, query: { q: q.trim() || undefined, cursor } }),
  dmThreads: (id: number, q: string, cursor: string | null) =>
    c.call(ops.dm_threads, { path: { id }, query: { q: q.trim() || undefined, cursor } }),
  threadMessages: (id: number, page: PageOpts = {}) =>
    c.call(ops.thread_messages, { path: { id }, query: page }),
  sendThreadMessage: (id: number, content: string, opts: SendOpts = {}) =>
    c.call(ops.send_thread_message, { path: { id }, body: { content, ...opts } }),
  search: (params: SearchParams, signal?: AbortSignal) => {
    return c.call(ops.search_messages, { query: params, signal })
  },
  getUnreads: (signal?: AbortSignal) => c.call(ops.unreads, { signal }),
  getUnreadCount: (scope: string, after: number) =>
    c.call(ops.unread_count, { path: { scope }, query: { after } }),
  postRead: (scope: string, last_read: number, keepalive = false, pings_until?: number) =>
    c.call(ops.mark_read, {
      body: pings_until === undefined ? { scope, last_read } : { scope, last_read, pings_until },
      headers: BACKGROUND,
      keepalive,
    }),
  markUnread: (from: number) => c.call(ops.mark_unread, { body: { from } }),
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
    c.call(ops.get_settings, { headers: background ? BACKGROUND : {} }),
  patchSettings: (body: SiteSettingsPatch) => c.call(ops.admin_patch_settings, { body }),
  brand: () => c.call(ops.get_brand, {}),
  adminPutBrandAsset: (kind: BrandAsset, image: Blob) =>
    c.call(ops.admin_put_brand_asset, { path: { kind }, body: image }),
  adminDeleteBrandAsset: (kind: BrandAsset) =>
    c.call(ops.admin_delete_brand_asset, { path: { kind } }),
  announcements: () => c.call(ops.active, { headers: BACKGROUND, timeoutMs: 10000 }),
  dismissAnnouncement: (id: string) => c.call(ops.dismiss, { path: { id } }),
  adminAnnouncements: () =>
    c.call(ops.admin_list_announcements, { headers: BACKGROUND, timeoutMs: 10000 }),
  scheduleAnnouncement: (body: Omit<Announcement, 'id'>) =>
    c.call(ops.admin_schedule_announcement, { body }),
  removeAnnouncement: (id: string) => c.call(ops.admin_remove_announcement, { path: { id } }),
  adminOverview: () => c.call(ops.admin_overview, {}),
  adminConfig: () => c.call(ops.admin_config, {}),
  pauseGuestPosting: (messageId: number) => c.call(ops.pause, { path: { id: messageId } }),
  adminEncryption: () => c.call(ops.admin_encryption, {}),
  adminRequireEncryption: (on: boolean, reauth: ReAuthBody) =>
    c.call(ops.admin_require_encryption, { body: { on, reauth } }),
  adminConfirmCopies: (confirmed: boolean, reauth: ReAuthBody) =>
    c.call(ops.admin_confirm_copies, { body: { confirmed, reauth } }),
  adminKeysSaved: (reauth: ReAuthBody) => c.call(ops.admin_keys_backed_up, { body: { reauth } }),
  adminRotateKeys: (reauth: ReAuthBody, purposes?: string[]) =>
    c.call(ops.admin_rotate_keys, { body: { reauth, purposes } }),
  adminRequireServerEncryption: (name: string, on: boolean, reauth: ReAuthBody) =>
    c.call(ops.admin_require_server_encryption, { path: { name }, body: { on, reauth } }),
  adminUsers: (cursor: string | null, q: string, filter: AccountFilter = 'all') =>
    c.call(ops.admin_list_users, {
      query: { limit: 50, q, filter: filter === 'all' ? undefined : filter, cursor },
    }),
  adminAccount: (username: string) => c.call(ops.admin_get_account, { path: { username } }),
  adminCreateUser: (body: { username: string; display_name?: string; servers: AccountServer[] }) =>
    c.call(ops.admin_create_account, { body }),
  adminResetPassword: (username: string) => c.call(ops.admin_temp_password, { path: { username } }),
  adminSignOut: (username: string) => c.call(ops.admin_sign_out, { path: { username } }),
  adminAddToServer: (username: string, body: AccountServer) =>
    c.call(ops.admin_add_to_server, { path: { username }, body }),
  searchGifs: (q: string, next: string | null = null) =>
    c.call(ops.search_gifs, { query: { q, next } }),
  trendingGifs: (next: string | null = null) => c.call(ops.trending_gifs, { query: { next } }),
  adminServers: (cursor: string | null, q: string) =>
    c.call(ops.admin_list_servers, { query: { limit: 50, q, cursor } }),
  adminDeleteServer: (name: string) => c.call(ops.admin_delete_server, { path: { name } }),
  adminCreateServer: (body: { name: string; owner: string; password?: string }) =>
    c.call(ops.admin_create_server, { body }),
  adminDeleteUser: (username: string) => c.call(ops.admin_delete_user, { path: { username } }),
  adminRemovePhrase: (username: string) => c.call(ops.admin_remove_phrase, { path: { username } }),
  adminAudit: (cursor: string | null) => c.call(ops.admin_audit, { query: { cursor } }),
  adminReports: (cursor: string | null) =>
    c.call(ops.admin_list_reports, { query: { cursor, limit: 50 } }),
  adminUserServers: (username: string, cursor: string | null = null) =>
    c.call(ops.admin_user_servers, { path: { username }, query: { cursor } }),
  adminDeleteMessage: (id: number) => c.call(ops.admin_delete_message, { path: { id } }),
  staffView: (channel: number, reauth: ReAuthBody, reason: Record<string, string> | null) =>
    c.call(ops.admin_staff_view, {
      path: { id: channel },
      body: { reauth },
      headers: reason ?? {},
    }),
  banUser: (username: string) => c.call(ops.admin_ban_user, { body: { username } }),
  instance: (cache?: RequestCache) => c.discovery(undefined, cache),
  identityAssertion: (aud: string, nonce?: string) =>
    c.call(ops.assertion, { body: { aud, nonce } }),
  p2pIce: () => c.call(ops.ice, {}),
  p2pBinding: (ik: string, ts: number, proof: string) =>
    c.call(ops.p2p_binding, { body: { ik, ts, proof } }),
})

export type Api = ApiClient & ReturnType<typeof endpoints>

export const createApi = (base: string, cookieMode?: RequestCredentials, pace?: Pace): Api => {
  const client = new ApiClient(base, cookieMode, pace)
  return Object.assign(client, endpoints(client))
}

export interface Assertion {
  token: string
  iss: string
  sub: string
  expires_at: number
}

// Your own timeouts end on this device's clock, counted from the seconds left the server sent.
export const localSummary = (s: ServerSummary, now = time().now()): ServerSummary =>
  s.timed_out_remaining == null
    ? s
    : { ...s, timed_out_until: localUntil(s.timed_out_remaining, now) }

const localMe = (me: Me): Me => ({ ...me, servers: me.servers.map(s => localSummary(s)) })

const localAuth = (res: AuthResponse): AuthResponse => ({ ...res, user: localMe(res.user) })

export interface P2pBinding {
  token: string
  iss: string
  sub: string
  ik: string
  expires_at: number
}
