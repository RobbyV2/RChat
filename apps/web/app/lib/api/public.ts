import { getBasePath } from '../basePath'
import { time } from '../platform/time'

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
  method: 'GET' | 'POST'
  redirect: RequestRedirect
  json?: boolean
  body?: string
  sameOrigin?: boolean
  noStore?: boolean
  timeoutMs?: number
  signal?: AbortSignal
  hideReferrer?: boolean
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

  send(fetcher: Fetcher = (input, init) => fetch(input, init)): Promise<Response> {
    const {
      url,
      method,
      redirect,
      json,
      body,
      sameOrigin,
      noStore,
      timeoutMs,
      signal,
      hideReferrer,
    } = this.#plan
    const headers: Record<string, string> = {}
    if (json) headers.Accept = 'application/json'
    if (body !== undefined) headers['Content-Type'] = 'application/json'
    const init: RequestInit = { method, headers, credentials: 'omit', redirect }
    if (body !== undefined) init.body = body
    if (sameOrigin) init.mode = 'same-origin'
    if (noStore) init.cache = 'no-store'
    if (hideReferrer) init.referrerPolicy = 'no-referrer'
    if (timeoutMs) init.signal = time().deadline(timeoutMs)
    if (signal) init.signal = init.signal ? AbortSignal.any([signal, init.signal]) : signal
    return fetcher(url, init)
  }
}

// An instance's description of itself, from one of the two places it may be served.
export const instanceDocument = (origin: string, path: InstanceDocumentPath, timeoutMs: number) =>
  new PublicRequest(made, {
    url: `${origin}${INSTANCE_PATHS[path]}`,
    method: 'GET',
    redirect: 'manual',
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
    noStore: true,
    timeoutMs,
  })

// The sign-in consent page's question to the site that serves it.
export const clientConsent = ({ receipt, action }: ConsentDecision) =>
  new PublicRequest(made, {
    url: '/api/auth/oidc/client-consent',
    method: 'POST',
    redirect: 'error',
    body: JSON.stringify({ receipt, action }),
    sameOrigin: true,
    noStore: true,
  })

// A file shipped with the app.
export const appAsset = (asset: AppAsset, signal?: AbortSignal) =>
  new PublicRequest(made, {
    url: `${getBasePath()}${ASSETS[asset]}`,
    signal,
    method: 'GET',
    redirect: 'error',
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
    // Explicit fields keep any caller-local room, message or account data out of the request.
    body: JSON.stringify({
      target: request.target,
      site: request.site,
      sender: request.sender,
      ts: request.ts,
      nonce: request.nonce,
      proof: request.proof,
    }),
    noStore: true,
    hideReferrer: true,
    timeoutMs: 8000,
    signal,
  })
}
