import { inboxHookBody } from '../inbox/hook'
import { parse } from 'tldts'
import { Secret, TO_REQUEST } from '../secret'
import { getBasePath } from '../basePath'
import { engineUrl } from '../engines/address'
import { time } from '../platform/time'
import { accountUsername } from '../qualified'
import { ACCEPT } from './protobuf'
import { ApiFormat, requestBody } from './representation'

type Fetcher = (input: string, init?: RequestInit) => Promise<Response>

const made: unique symbol = Symbol('public request')

const INSTANCE_PATHS = {
  document: '/api/instance',
  wellKnown: '/.well-known/rchat',
} as const

const ASSETS = {
  fieldNotes: '/app-examples/field-notes.json',
  // The noise suppression models: one module each, and one for devices with SIMD.
  rnnoise: '/noise/rnnoise.wasm',
  rnnoiseSimd: '/noise/rnnoise_simd.wasm',
  speex: '/noise/speex.wasm',
  gtcrn: '/noise/gtcrn.wasm',
} as const

export type InstanceDocumentPath = keyof typeof INSTANCE_PATHS
export type AppAsset = keyof typeof ASSETS

export interface ConsentDecision {
  receipt: string
  action: 'describe' | 'allow' | 'cancel'
}

interface Plan {
  url: string
  method: 'GET' | 'POST' | 'HEAD'
  redirect: RequestRedirect
  apiRoot?: string
  json?: boolean
  body?: string | Record<string, unknown>
  form?: boolean
  sameOrigin?: boolean
  noStore?: boolean
  timeoutMs?: number
  signal?: AbortSignal
  hideReferrer?: boolean
}

// Anonymous requests have no account connection. Remember just the format
// for each exact API root, so a one-way wake can use an earlier public read
// without first probing the recipient's site or sending a second request.
const formats = new Map<string, ApiFormat>()
function publicFormat(root: string) {
  if (root.startsWith('/') && typeof window !== 'undefined') root = window.location.origin + root
  let format = formats.get(root)
  if (!format) {
    format = new ApiFormat()
    if (formats.size >= 20) formats.delete(formats.keys().next().value!)
    formats.set(root, format)
  }
  return format
}

// A request that belongs to no account: it goes to another instance, to this site before anyone
// signed in, or to a file of the app. It carries no token, grant or cookie, and its address and
// headers come only from the builders below.
export class PublicRequest {
  readonly #plan: Plan

  constructor(key: typeof made, plan: Plan) {
    if (key !== made) throw new TypeError('public requests come from their builders')
    this.#plan = plan
  }

  get url() {
    return this.#plan.url
  }

  async send(fetcher: Fetcher = (input, init) => fetch(input, init)): Promise<Response> {
    const {
      url,
      method,
      redirect,
      apiRoot,
      json,
      body,
      form,
      sameOrigin,
      noStore,
      timeoutMs,
      signal,
      hideReferrer,
    } = this.#plan
    const headers: Record<string, string> = {}
    const format = apiRoot ? publicFormat(apiRoot) : null
    if (json) headers.Accept = format ? ACCEPT : 'application/json'
    const init: RequestInit = { method, headers, credentials: 'omit', redirect }
    if (typeof body === 'string') {
      headers['Content-Type'] = form ? 'application/x-www-form-urlencoded' : 'application/json'
      init.body = body
    } else if (body !== undefined) {
      init.body = requestBody(headers, body, !!format?.protobuf)
    }
    if (sameOrigin) init.mode = 'same-origin'
    if (noStore) init.cache = 'no-store'
    if (hideReferrer) init.referrerPolicy = 'no-referrer'
    if (timeoutMs) init.signal = time().deadline(timeoutMs)
    if (signal) init.signal = init.signal ? AbortSignal.any([signal, init.signal]) : signal
    const response = await fetcher(url, init)
    format?.observe(response, !!json)
    return response
  }
}

// A join challenge from a PeerJS signaling server at `at` (the instance's own hands one out).
export const peerChallenge = (
  at: { host: string; port: number; path: string; secure: boolean },
  timeoutMs: number
) =>
  new PublicRequest(made, {
    url: `${at.secure ? 'https' : 'http'}://${at.host}:${at.port}${at.path.replace(/\/?$/, '/')}peerjs/challenge`,
    method: 'GET',
    redirect: 'error',
    noStore: true,
    timeoutMs,
  })

// An instance's description of itself, from one of the two places it may be served.
export const instanceDocument = (origin: string, path: InstanceDocumentPath, timeoutMs: number) =>
  new PublicRequest(made, {
    url: `${origin}${INSTANCE_PATHS[path]}`,
    method: 'GET',
    redirect: 'manual',
    apiRoot: path === 'document' ? origin + '/api' : undefined,
    json: true,
    timeoutMs,
  })

// The signing keys an instance publishes, at the address its accepted issuer gives.
export const issuerKeySet = (issuer: { readonly keys: string }, timeoutMs: number) =>
  new PublicRequest(made, {
    url: issuer.keys,
    method: 'GET',
    redirect: 'error',
    json: true,
    hideReferrer: true,
    timeoutMs,
  })

// The public settings of the instance whose API root is `apiRoot`.
export const publicSettings = (apiRoot: string, timeoutMs: number) =>
  new PublicRequest(made, {
    url: `${apiRoot.replace(/\/+$/, '')}/v1/settings`,
    method: 'GET',
    redirect: 'follow',
    apiRoot: apiRoot.replace(/\/+$/, ''),
    json: true,
    noStore: true,
    timeoutMs,
  })

export const DOCS_PATH = '/docs/'

export const publicDocsCheck = (signal: AbortSignal) =>
  new PublicRequest(made, {
    url: DOCS_PATH,
    method: 'HEAD',
    redirect: 'error',
    sameOrigin: true,
    hideReferrer: true,
    noStore: true,
    timeoutMs: 5000,
    signal,
  })

// Check the same public address that a subscriber receives. No bearer, guest
// grant, widget ticket, cookie or referrer can widen a visitor's access.
export function publicFeedCheck(
  origin: string,
  target: number | { publication: string; channel: string } | { author: string },
  signal: AbortSignal
) {
  const base = new URL(origin)
  if (origin !== base.origin || !['https:', 'http:'].includes(base.protocol))
    throw new TypeError('Invalid feed origin')
  const part = (value: string) => {
    if (
      !value ||
      value === '.' ||
      value === '..' ||
      value.length > 128 ||
      !value.isWellFormed() ||
      /\p{Cc}/u.test(value)
    )
      throw new TypeError('Invalid feed channel')
    return encodeURIComponent(value)
  }
  let path: string
  if (typeof target === 'number') {
    if (!Number.isSafeInteger(target) || target <= 0) throw new TypeError('Invalid feed channel')
    path = '/channels/' + target + '/messages.rss'
  } else if ('author' in target) {
    const name = accountUsername(target.author)
    if (!name || name === '.' || name === '..' || /[\\/]/.test(name))
      throw new TypeError('Invalid feed author')
    path = '/users/' + encodeURIComponent(name) + '/posts.rss'
  } else {
    path =
      '/rooms/' + part(target.publication) + '/channels/' + part(target.channel) + '/messages.rss'
  }
  return new PublicRequest(made, {
    url: origin + '/api/v1' + path,
    method: 'HEAD',
    redirect: 'error',
    hideReferrer: true,
    noStore: true,
    timeoutMs: 10000,
    signal,
  })
}

// The sign-in consent page's question to the site that serves it.
export const clientConsent = ({ receipt, action }: ConsentDecision) =>
  new PublicRequest(made, {
    url: '/api/auth/oidc/client-consent',
    method: 'POST',
    redirect: 'error',
    apiRoot: '/api',
    json: true,
    body: { receipt, action },
    sameOrigin: true,
    noStore: true,
  })

// The developer's sign-in test uses the same public endpoints as the application.
// Following the authorization redirect is restricted to the current site. The browser
// never visits the loopback return address or sends account credentials.
export const testAuthorization = (query: URLSearchParams) =>
  new PublicRequest(made, {
    url: '/oauth/authorize?' + query,
    method: 'GET',
    redirect: 'follow',
    sameOrigin: true,
    hideReferrer: true,
    noStore: true,
    timeoutMs: 15000,
  })

export const testApplicationForm = (
  endpoint: 'token' | 'revoke' | 'par',
  fields: Record<string, string | Secret<string>>
) =>
  new PublicRequest(made, {
    url: '/oauth/' + endpoint,
    method: 'POST',
    redirect: 'error',
    sameOrigin: true,
    hideReferrer: true,
    noStore: true,
    json: true,
    form: true,
    body: new URLSearchParams(
      Object.entries(fields).map(([key, value]) => [
        key,
        typeof value === 'string' ? value : value.reveal(TO_REQUEST),
      ])
    ).toString(),
    timeoutMs: 15000,
  })

// A file shipped with the app.
export const appAsset = (asset: AppAsset, signal?: AbortSignal) =>
  new PublicRequest(made, {
    url: `${getBasePath()}${ASSETS[asset]}`,
    signal,
    method: 'GET',
    redirect: 'error',
  })

// An editor package is public, including when another account needs the same bytes.
export const editorAsset = (
  apiRoot: string,
  id: string,
  hash: string,
  path: string,
  signal: AbortSignal
) =>
  new PublicRequest(made, {
    url: engineUrl(apiRoot, id, hash, path),
    method: 'GET',
    redirect: 'error',
    hideReferrer: true,
    timeoutMs: 60_000,
    signal,
  })

// A content-free nudge to the recipient's signed site. Cross-origin redirects cannot see the request.
export function peerWakeEndpoint(origin: string, apiPath = '/api'): string | null {
  if (
    typeof apiPath !== 'string' ||
    apiPath.length > 1024 ||
    (apiPath && (!apiPath.startsWith('/') || apiPath.endsWith('/') || apiPath.includes('//')))
  )
    return null
  try {
    const base = new URL(origin)
    if (base.origin !== origin || !['http:', 'https:'].includes(base.protocol)) return null
    const path = apiPath + '/v1/push/peer_wake'
    const url = new URL(path, base)
    return url.origin === origin && url.pathname === path && !url.search && !url.hash
      ? url.href
      : null
  } catch {
    return null
  }
}
export const publicPeerWake = (
  origin: string,
  request: {
    target: string
    site: string
    sender: string
    ts: number
    nonce: string
    proof: string
  },
  signal: AbortSignal,
  apiPath?: string
) => {
  const url = peerWakeEndpoint(origin, apiPath)
  if (!url) throw new TypeError('Invalid peer notification API address')
  return new PublicRequest(made, {
    url,
    method: 'POST',
    redirect: 'error',
    apiRoot: origin + (apiPath ?? '/api'),
    // Explicit fields keep any caller-local room, message or account data out of the request.
    body: {
      target: request.target,
      site: request.site,
      sender: request.sender,
      ts: request.ts,
      nonce: request.nonce,
      proof: request.proof,
    },
    noStore: true,
    hideReferrer: true,
    timeoutMs: 8000,
    signal,
  })
}

// Treat the entire address as a credential, including its path. Only show the canonical origin.
// Name checks cannot authenticate DNS. Use a CORS JSON request, so the receiver must opt in
// before the browser can post even this fixed signal.
function hookAddress(secret: Secret, local: readonly string[]) {
  const raw = secret.reveal(TO_REQUEST)
  if (raw.length > 2048 || !/^https:\/\/[a-z0-9.-]+\//i.test(raw) || /[\s\\?#\p{Cc}]/u.test(raw))
    return null
  try {
    const url = new URL(raw)
    const host = url.hostname
    if (
      url.protocol !== 'https:' ||
      url.port ||
      url.username ||
      url.password ||
      url.search ||
      url.hash ||
      url.pathname === '/' ||
      host.length > 253 ||
      host.endsWith('.') ||
      local.includes(url.origin) ||
      (typeof window !== 'undefined' && url.origin === window.location.origin)
    )
      return null
    const labels = host.split('.')
    if (labels.some(s => !/^[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?$/.test(s))) return null
    const parsed = parse(host)
    return parsed.domain && parsed.isIcann && !parsed.isIp ? url : null
  } catch {
    return null
  }
}

export const inboxHookOrigin = (secret: Secret, local: readonly string[]) =>
  hookAddress(secret, local)?.origin ?? null

export async function deliverInboxHook(
  secret: Secret,
  local: readonly string[],
  signal: AbortSignal,
  fetcher?: Fetcher
): Promise<boolean> {
  const url = hookAddress(secret, local)
  if (!url || signal.aborted) return false
  try {
    const request = new PublicRequest(made, {
      url: url.href,
      method: 'POST',
      redirect: 'error',
      noStore: true,
      hideReferrer: true,
      body: inboxHookBody,
      timeoutMs: 8000,
      signal,
    })
    const response = await request.send(fetcher)
    void response.body?.cancel().catch(() => {})
    return response.ok && !signal.aborted
  } catch {
    // Even an error description may carry the secret path.
    return false
  }
}
