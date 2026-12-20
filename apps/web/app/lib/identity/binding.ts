import { issuerKeySet } from '../api/public'
import { fromBase64Url, isRecord } from '../bytes'
import { ready } from '../crypto/load'
import { classical, pinned } from '../crypto/sig'
import { SUITE, type SuiteId } from '../crypto/suite'
import { normalizeHost, privateHost } from '../qualified'
import { time } from '../platform/time'
import { jsonObject, parseJson } from '../schema'

export const ASSERTION_MAX_TTL = 300
// P2P identity bindings (the account badge): who `sub` is, vouched for by the instance, for the
// identity key `ik`, at most 7 days.
export const BINDING_AUD = 'rchat-p2p-bind'
export const BINDING_MAX_TTL = 7 * 24 * 60 * 60
const JWKS_PATH = '/.well-known/jwks.json'
const KEYS_TTL_MS = 10 * 60 * 1000
const BINDING_KEYS_TTL_MS = 5 * 60 * 1000
const REFETCH_MS = 30 * 1000
const LEEWAY = 30
const SETS_MAX = 100
const JTI_MAX = 128

export interface AssertionClaims {
  iss: string
  sub: string
  aud: string
  iat: number
  exp: number
  jti: string
  nonce?: string
}

export interface BindingClaims {
  iss: string
  sub: string
  aud: string
  ik: string
  iat: number
  exp: number
}

export type AssertionFailure =
  | 'ik'
  | 'malformed'
  | 'algorithm'
  | 'issuer'
  | 'unknown_key'
  | 'signature'
  | 'expired'
  | 'audience'
  | 'nonce'
  | 'subject'
  | 'lifetime'
  | 'fetch'

export class AssertionError extends Error {
  constructor(public code: AssertionFailure) {
    super(`Identity assertion rejected: ${code}`)
    this.name = 'AssertionError'
  }
}

// An issuer the rules accepted: https on a public host and any port but 0 (local hosts, and
// http on them, only with `allowLocal`). Only `Issuer.accept` makes one, and fetching and
// trusting keys take one. Its origin is the instance: another port is another issuer.
export class Issuer {
  readonly #iss: string
  readonly #origin: string
  readonly #host: string
  readonly #keys: string

  private constructor(iss: string, url: URL) {
    this.#iss = iss
    this.#origin = url.origin
    this.#host = url.host
    this.#keys = new URL(JWKS_PATH, url.origin).href
  }

  // As it was named.
  get iss() {
    return this.#iss
  }

  // One spelling (`https://chat.example.com:8443`, no default port): the verified claims' `iss`.
  get origin() {
    return this.#origin
  }

  // What its qualified names carry: `host`, or `host:port` off the default port.
  get host() {
    return this.#host
  }

  get keys() {
    return this.#keys
  }

  static accept(iss: string, allowLocal = false): Issuer {
    let url: URL
    try {
      url = new URL(iss)
    } catch {
      throw new AssertionError('issuer')
    }
    const local = privateHost(url.hostname)
    const scheme = url.protocol === 'https:' || (url.protocol === 'http:' && allowLocal && local)
    const port = url.port !== '0'
    const bare =
      (url.pathname === '/' || url.pathname === '') &&
      !url.search &&
      !url.hash &&
      !url.username &&
      !url.password &&
      !/[?#]/.test(iss)
    if (!scheme || !port || !bare || (local && !allowLocal)) throw new AssertionError('issuer')
    return new Issuer(iss, url)
  }
}

export const jwksUrl = (iss: string, allowLocal = false): URL =>
  new URL(Issuer.accept(iss, allowLocal).keys)

// A key set as an issuer serves it. Only its signing keys of a kind this build reads count.
export interface KeySet {
  readonly keys: readonly object[]
}

// What a token's `alg` says it is signed with.
const ALGS: Record<string, SuiteId> = { 'RC-H1': SUITE.h1, EdDSA: SUITE.c1 }
const HYBRID_KEY = 1985
const FETCH_TIMEOUT_MS = 5000
const KEYS_MAX_BYTES = 64 * 1024

const utf8 = new TextEncoder()

const bytesOf = (text: unknown): Uint8Array | null => {
  if (typeof text !== 'string' || !/^[A-Za-z0-9_-]*$/.test(text)) return null
  try {
    return fromBase64Url(text)
  } catch {
    return null
  }
}

// The JSON object a token part holds.
const jsonOf = (part: string): Record<string, unknown> => {
  const bytes = bytesOf(part)
  if (!bytes) throw new AssertionError('malformed')
  let text: string
  try {
    text = new TextDecoder('utf-8', { fatal: true }).decode(bytes)
  } catch {
    throw new AssertionError('malformed')
  }
  const read = parseJson(text, jsonObject)
  if (!read.ok) throw new AssertionError('malformed')
  return read.value
}

// The keys an issuer signs with, each as the pinned identity the crypto module checks against, at
// the strongest suite the issuer publishes. A set with a hybrid key holds no classical key, so a
// classical token of that issuer finds none.
interface IssuerKeys {
  suite: SuiteId
  keys: Map<string, Uint8Array | null>
}

const pinnedKey = (jwk: unknown): [SuiteId, Uint8Array] | null => {
  if (!isRecord(jwk)) return null
  const { kty, crv, x, pub, alg, use } = jwk
  if (use !== undefined && use !== 'sig') return null
  if (kty === 'RC-H1' && (alg === undefined || alg === 'RC-H1')) {
    const key = bytesOf(pub)
    return key && key.length === HYBRID_KEY && key[0] === SUITE.h1 ? [SUITE.h1, key] : null
  }
  if (kty === 'OKP' && crv === 'Ed25519' && (alg === undefined || alg === 'EdDSA')) {
    const key = bytesOf(x)
    return key && key.length === 32 ? [SUITE.c1, classical(key)] : null
  }
  return null
}

const issuerKeysOf = (set: unknown): IssuerKeys => {
  const listed = isRecord(set) && Array.isArray(set.keys) ? (set.keys as unknown[]) : null
  if (!listed) throw new AssertionError('fetch')
  const read = listed.flatMap(jwk => {
    const key = pinnedKey(jwk)
    const kid = isRecord(jwk) ? jwk.kid : undefined
    return key && typeof kid === 'string' ? [{ kid, suite: key[0], key: key[1] }] : []
  })
  const suite = read.some(k => k.suite === SUITE.h1) ? SUITE.h1 : SUITE.c1
  const keys = new Map<string, Uint8Array | null>()
  // Two keys under one id name no key.
  for (const k of read.filter(k => k.suite === suite))
    keys.set(k.kid, keys.has(k.kid) ? null : k.key)
  return { suite, keys }
}

interface Held {
  at: number
  keys: IssuerKeys
}

const sets = new Map<string, Held>()

const download = async (issuer: Issuer): Promise<IssuerKeys> => {
  try {
    const response = await issuerKeySet(issuer, FETCH_TIMEOUT_MS).send()
    if (!response.ok) throw new AssertionError('fetch')
    const body = await response.text()
    if (body.length > KEYS_MAX_BYTES) throw new AssertionError('fetch')
    const read = parseJson(body, jsonObject)
    if (!read.ok) throw new AssertionError('fetch')
    return issuerKeysOf(read.value)
  } catch {
    throw new AssertionError('fetch')
  }
}

// The issuer's keys, cached for `cacheMaxAge` (one cache per lifetime, so assertions and
// bindings keep their own). A key id the cached set lacks asks the issuer again, at most once
// in `REFETCH_MS`. An issuer that could not be asked (unreachable, an error status, a broken
// key set) is `fetch`, never a verdict on the token.
const issuerKeys = async (issuer: Issuer, cacheMaxAge: number, kid: string) => {
  const id = `${cacheMaxAge} ${issuer.keys}`
  const now = time().now()
  const hit = sets.get(id)
  const fresh = hit !== undefined && now - hit.at < cacheMaxAge
  if (hit && fresh && (hit.keys.keys.has(kid) || now - hit.at < REFETCH_MS)) return hit.keys
  const keys = await download(issuer)
  if (sets.size >= SETS_MAX && !sets.has(id)) {
    const oldest = sets.keys().next().value
    if (oldest !== undefined) sets.delete(oldest)
  }
  sets.set(id, { at: now, keys })
  return keys
}

export const forgetIssuerKeys = () => sets.clear()

export interface VerifyOptions {
  aud: string
  nonce?: string
  keys?: KeySet
  now?: Date
  allowLocal?: boolean
}

interface Parsed {
  iss: string
  kid: string
  suite: SuiteId
  input: Uint8Array
  signature: Uint8Array
  claims: Record<string, unknown>
}

// The parts of a compact token with a strict header: `alg` one this build reads, a `kid`, `typ`
// `JWT` and nothing else. Nothing is verified yet.
const parsed = (token: string): Parsed => {
  const parts = token.split('.')
  if (parts.length !== 3 || parts.some(p => !p)) throw new AssertionError('malformed')
  const [head, body, sig] = parts
  const header = jsonOf(head)
  const claims = jsonOf(body)
  const suite = typeof header.alg === 'string' ? ALGS[header.alg] : undefined
  if (suite === undefined || !Object.hasOwn(ALGS, header.alg as string))
    throw new AssertionError('algorithm')
  if (typeof header.kid !== 'string' || !header.kid) throw new AssertionError('unknown_key')
  if (header.typ !== 'JWT' || Object.keys(header).some(k => !['alg', 'kid', 'typ'].includes(k)))
    throw new AssertionError('malformed')
  if (typeof claims.iss !== 'string') throw new AssertionError('malformed')
  const signature = bytesOf(sig)
  if (!signature) throw new AssertionError('malformed')
  return {
    iss: claims.iss,
    kid: header.kid,
    suite,
    input: utf8.encode(`${head}.${body}`),
    // A classical signature is the 64 bytes alone; a hybrid one carries its suite id.
    signature: suite === SUITE.c1 ? classical(signature) : signature,
    claims,
  }
}

interface Checks {
  issuer: Issuer
  aud: string
  required: readonly string[]
  keys: KeySet | undefined
  cacheMaxAge: number
  now: Date | undefined
}

// The claims of a token one of the issuer's keys signed, with `iss`, `aud` and its times checked.
const signedClaims = async (
  token: Parsed,
  { issuer, aud, required, keys, cacheMaxAge, now }: Checks
) => {
  await ready().catch(() => {
    throw new AssertionError('fetch')
  })
  const held =
    keys === undefined ? await issuerKeys(issuer, cacheMaxAge, token.kid) : issuerKeysOf(keys)
  if (token.suite < held.suite) throw new AssertionError('algorithm')
  const key = held.keys.get(token.kid)
  if (!key) throw new AssertionError('unknown_key')
  if (!pinned.verify(key, token.input, token.signature).ok) throw new AssertionError('signature')
  const { claims } = token
  for (const name of required) if (claims[name] === undefined) throw new AssertionError('malformed')
  if (claims.iss !== issuer.iss) throw new AssertionError('issuer')
  if (claims.aud !== aud) throw new AssertionError('audience')
  const { iat, exp, nbf } = claims
  if (typeof iat !== 'number' || typeof exp !== 'number') throw new AssertionError('malformed')
  if (nbf !== undefined && typeof nbf !== 'number') throw new AssertionError('malformed')
  const at = Math.floor((now ?? new Date(time().now())).getTime() / 1000)
  if (typeof nbf === 'number' && nbf > at + LEEWAY) throw new AssertionError('malformed')
  if (exp <= at - LEEWAY) throw new AssertionError('expired')
  return { claims, iat, exp, at }
}

const asciiLower = (text: string) => text.replace(/[A-Z]/g, c => c.toLowerCase())

// `name@host` with exactly one `@`, on the issuer's host (ASCII case aside, as the server checks).
const onIssuerHost = (sub: unknown, issuer: Issuer) => {
  if (typeof sub !== 'string') return false
  const [name, host, ...more] = sub.split('@')
  return !!name && host !== undefined && more.length === 0 && asciiLower(host) === issuer.host
}

export async function verifyAssertion(
  token: string,
  { aud, nonce, keys, now, allowLocal = false }: VerifyOptions
): Promise<AssertionClaims> {
  const read = parsed(token)
  const issuer = Issuer.accept(read.iss, allowLocal || keys !== undefined)
  const { claims, iat, exp, at } = await signedClaims(read, {
    issuer,
    aud,
    required: ['exp', 'iat', 'sub', 'jti'],
    keys,
    cacheMaxAge: KEYS_TTL_MS,
    now,
  })
  if (
    typeof claims.jti !== 'string' ||
    !claims.jti ||
    new TextEncoder().encode(claims.jti).length > JTI_MAX
  )
    throw new AssertionError('malformed')
  if (iat > at + LEEWAY || exp - iat > ASSERTION_MAX_TTL) throw new AssertionError('lifetime')
  if (nonce !== undefined && claims.nonce !== nonce) throw new AssertionError('nonce')
  if (!onIssuerHost(claims.sub, issuer)) throw new AssertionError('subject')
  return { ...(claims as unknown as AssertionClaims), iss: issuer.origin }
}

export interface BindingOptions {
  // The identity key the binding must be for (the contact's or member's).
  ik: string
  // The only issuer host accepted (this client's instance); none: any that passes the rules.
  host?: string
  keys?: KeySet
  now?: Date
  allowLocal?: boolean
}

// A P2P identity binding (POST /api/identity/p2p_binding): the same issuer rules and key
// handling as assertions, its own audience, a lifetime of at most 7 days, keys cached 5 minutes.
// `expired` means a binding that verified but is past its `exp`.
export async function verifyBinding(
  token: string,
  { ik, host, keys, now, allowLocal = false }: BindingOptions
): Promise<BindingClaims> {
  const read = parsed(token)
  const issuer = Issuer.accept(read.iss, allowLocal || keys !== undefined)
  if (host !== undefined && normalizeHost(issuer.host) !== normalizeHost(host))
    throw new AssertionError('issuer')
  const { claims, iat, exp, at } = await signedClaims(read, {
    issuer,
    aud: BINDING_AUD,
    required: ['exp', 'iat', 'sub', 'ik'],
    keys,
    cacheMaxAge: BINDING_KEYS_TTL_MS,
    now,
  })
  if (iat > at + LEEWAY || exp - iat > BINDING_MAX_TTL) throw new AssertionError('lifetime')
  if (claims.ik !== ik) throw new AssertionError('ik')
  if (!onIssuerHost(claims.sub, issuer)) throw new AssertionError('subject')
  return { ...(claims as unknown as BindingClaims), iss: issuer.origin }
}

// The instance's statement about its widget bridge (GET /api/v1/bridge): `ik` and `peer` are the
// P2P identity and peer id of the bridge it runs. The same issuer rules and key handling as
// bindings, its own audience, a lifetime of at most 7 days.
export const BRIDGE_AUD = 'rchat-p2p-bridge'

export interface BridgeClaims {
  iss: string
  sub: string
  aud: string
  ik: string
  peer: string
  iat: number
  exp: number
}

export interface BridgeProofOptions {
  // The only issuer host accepted: this client's instance.
  host: string
  keys?: KeySet
  now?: Date
  allowLocal?: boolean
}

export async function verifyBridgeProof(
  token: string,
  { host, keys, now, allowLocal = false }: BridgeProofOptions
): Promise<BridgeClaims> {
  const read = parsed(token)
  const issuer = Issuer.accept(read.iss, allowLocal || keys !== undefined)
  if (normalizeHost(issuer.host) !== normalizeHost(host)) throw new AssertionError('issuer')
  const { claims, iat, exp, at } = await signedClaims(read, {
    issuer,
    aud: BRIDGE_AUD,
    required: ['exp', 'iat', 'sub', 'ik', 'peer'],
    keys,
    cacheMaxAge: BINDING_KEYS_TTL_MS,
    now,
  })
  if (iat > at + LEEWAY || exp - iat > BINDING_MAX_TTL) throw new AssertionError('lifetime')
  if (typeof claims.ik !== 'string' || typeof claims.peer !== 'string')
    throw new AssertionError('malformed')
  if (!onIssuerHost(claims.sub, issuer)) throw new AssertionError('subject')
  return { ...(claims as unknown as BridgeClaims), iss: issuer.origin }
}

// The expiry a token claims, unverified: for deciding when to ask for a new one.
export const claimedExpiry = (token: string): number | null => {
  try {
    const { exp } = parsed(token).claims
    return typeof exp === 'number' ? exp : null
  } catch {
    return null
  }
}
