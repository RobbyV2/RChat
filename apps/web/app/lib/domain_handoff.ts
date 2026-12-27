// The two origins never share a session. Only a one-use code goes back to
// the tab which owns the verifier. No API location comes from a fragment.
import { handoffRequests, localDiscovery, localKeys } from './api/domain_handoff'
import { fromBase64Url, toBase64Url } from './bytes'
import { client } from './client/client'
import {
  accountUpdate,
  confirmCredential,
  forgetCredential,
  readToken,
  storedCredential,
} from './client/credentials'
import { accountStorage } from './client/keys'
import type { AccountSession } from './client/session'
import { sha256 } from './crypto/hash'
import { ready } from './crypto/load'
import { verifyUnder } from './crypto/sig'
import { SUITE } from './crypto/suite'
import {
  ownInstance,
  sameSite,
  savedConnection,
  validInfo,
  type InstanceConnection,
} from './instances'
import { rulesBase } from './perms_load'
import { shellInfo } from './platform/desktop'
import { time } from './platform/time'
import { cliWeb } from './platform/web_storage'
import { accountUsername, isHost, privateHost } from './qualified'
import { arr, exactObject, int, jsonOr, lit, obj, opt, str, type Infer } from './schema'
import { canReadSharedStorage, readLocal, sessionStore, type StorageLike } from './settings'
import { challengeOf, INTENT_TTL_MS, newVerifier } from './sso'
import type { InstanceInfo } from './types'

const unavailable = () => new Error('This sign-in link is unavailable.')
const utf8 = new TextEncoder()

function canonical(origin: string) {
  try {
    const url = new URL(origin)
    return (
      url.protocol === 'https:' &&
      url.origin === origin &&
      url.port !== '0' &&
      isHost(url.host) &&
      !url.hostname.endsWith('.') &&
      !privateHost(url.hostname) &&
      !/^[0-9.]+$/.test(url.hostname) &&
      !url.hostname.startsWith('[')
    )
  } catch {
    return false
  }
}

const address = str({ min: 1, max: 267 }).refine(canonical, 'an exact HTTPS origin')
const random32 = str({ min: 43, max: 43 }).refine(
  text => /^[A-Za-z0-9_-]{42}[AEIMQUYcgkosw048]$/.test(text),
  '32 bytes in base64url'
)
const encoded = str({ min: 1, max: 8192 }).refine(s => /^[A-Za-z0-9_-]+$/.test(s), 'base64url')
const discovery = obj({
  site: obj({
    primary: address,
    domain: address,
    domains: arr(address, { max: 64 }),
    handoff: opt(arr(obj({ origin: address, mode: lit('ask') }), { max: 63 })),
    handoff_proof: obj({ at: int({ min: 1 }), kid: random32, sig: encoded }),
  }),
})
const keySet = obj({
  keys: arr(
    obj({ kid: random32, kty: lit('RC-H1'), alg: lit('RC-H1'), use: lit('sig'), pub: encoded }),
    { max: 64 }
  ),
})

const hash = (value: unknown) => toBase64Url(sha256(utf8.encode(JSON.stringify(value))))

function freshProof(at: number, now: number) {
  const seconds = Math.floor(now / 1000)
  return Number.isSafeInteger(seconds) && seconds - at <= 120 && at <= seconds + 30
}

// Only the local signed view can make an offer. The list of public names
// alone is not a list of allowed sources. A configured pair can be unlisted.
export async function verifyHandoffSite(info: unknown, keys: unknown, here: string, now: number) {
  const view = discovery.parse(info)
  const set = keySet.parse(keys)
  if (
    !view.ok ||
    !set.ok ||
    !validInfo(info, here) ||
    !sameSite(here, info) ||
    info.public_url !== here ||
    info.api_url !== here + '/api' ||
    info.jwks_uri !== here + '/.well-known/jwks.json'
  )
    return null
  const { domain, primary, domains, handoff, handoff_proof: proof } = view.value.site
  const { kid, at, sig } = proof
  const sources = (handoff ?? []).map(source => source.origin).sort()
  if (
    domain !== here ||
    !domains.includes(here) ||
    sources.includes(here) ||
    new Set(domains).size !== domains.length ||
    new Set(sources).size !== sources.length ||
    !freshProof(at, now)
  )
    return null
  // The first key signs. Reject duplicate ids and suite downgrades.
  const key = set.value.keys[0]
  if (!key || key.kid !== kid || set.value.keys.filter(k => k.kid === kid).length !== 1) return null
  try {
    await ready()
    if (hash({ kty: key.kty, pub: key.pub }) !== kid) return null
    const pub = fromBase64Url(key.pub)
    const signature = fromBase64Url(sig)
    const message = utf8.encode(
      JSON.stringify(['rchat-handoff-v1', info.id, primary, domain, domains.sort(), sources, at])
    )
    if (
      toBase64Url(signature) !== sig ||
      toBase64Url(pub) !== key.pub ||
      !verifyUnder(SUITE.h1, pub, message, signature).ok
    )
      return null
    return { info, here, sources, site: hash([info.id, primary, kid]), at }
  } catch {
    return null
  }
}

type Verified = NonNullable<Awaited<ReturnType<typeof verifyHandoffSite>>>

export function handoffBrowser() {
  if (
    typeof window === 'undefined' ||
    window.self !== window.top ||
    window.opener ||
    !window.isSecureContext ||
    shellInfo() ||
    cliWeb() ||
    navigator.onLine === false ||
    !canReadSharedStorage() ||
    !canonical(location.origin) ||
    ownInstance()?.origin !== location.origin ||
    rulesBase() !== '/wasm'
  )
    return null
  return window.matchMedia('(display-mode: standalone)').matches ||
    (navigator as { standalone?: boolean }).standalone
    ? 'standalone'
    : 'web'
}

async function currentSite(signal: AbortSignal) {
  const here = window.location.origin
  if (handoffBrowser() !== 'web') throw unavailable()
  const info = await localDiscovery(signal)
  if (!discovery.parse(info).ok) throw unavailable()
  const verified = await verifyHandoffSite(info, await localKeys(signal), here, time().now())
  signal.throwIfAborted()
  if (!verified || !freshProof(verified.at, time().now()) || handoffBrowser() !== 'web')
    throw unavailable()
  const conn = savedConnection(here)
  conn.info = verified.info
  return { ...verified, conn }
}

function targetFree(conn: InstanceConnection) {
  const book = client.readStoredBook()
  return (
    !storedCredential(conn, book) &&
    readLocal(accountStorage(conn).key('rchat_guest')) !== '1' &&
    !book.instances.some(i => i.id === conn.info?.id && i.origin !== conn.origin)
  )
}

function onLogin(account: AccountSession) {
  const { token, guest } = account.store.getState()
  return (
    !token &&
    !guest &&
    !account.credentialTarget &&
    account.conn.isDefault &&
    account.conn.origin === location.origin &&
    client.canWritePage(account) &&
    targetFree(account.conn)
  )
}

export async function handoffOffer(
  account: AccountSession,
  info: InstanceInfo | null,
  signal: AbortSignal
) {
  const browser = handoffBrowser()
  // The general discovery decoder may omit newer fields. Use its site
  // block only as a hint to request a fresh, uncached signed document.
  const hint = obj({ site: obj({ domain: address }) }).parse(info)
  if (
    !browser ||
    !info ||
    !hint.ok ||
    hint.value.site.domain !== location.origin ||
    !onLogin(account)
  )
    return null
  const raw = await localDiscovery(signal)
  const read = discovery.parse(raw)
  if (!read.ok || !read.value.site.handoff?.length) return null
  const view = await verifyHandoffSite(raw, await localKeys(signal), location.origin, time().now())
  return !signal.aborted && view && info.id === view.info.id && onLogin(account)
    ? { browser, ...view, loginInfo: info }
    : null
}

const intent = exactObject(
  obj({
    v: lit(1),
    source: address,
    target: address,
    site: random32,
    verifier: random32,
    state: random32,
    at: int({ min: 1 }),
  })
)
const key = (origin: string) => 'rchat_handoff@' + origin

export async function prepareHandoff(
  view: Verified,
  source: string,
  storage: StorageLike,
  now: number
) {
  if (
    !view.sources.includes(source) ||
    source === view.here ||
    !canonical(source) ||
    !freshProof(view.at, now)
  )
    throw unavailable()
  const verifier = newVerifier()
  const state = newVerifier()
  const challenge = await challengeOf(verifier)
  const raw = JSON.stringify({
    v: 1,
    source,
    target: view.here,
    site: view.site,
    verifier,
    state,
    at: now,
  })
  const slot = key(view.here)
  storage.setItem(slot, raw)
  if (storage.getItem(slot) !== raw) throw unavailable()
  const params = new URLSearchParams({ to: view.here, challenge, state, site: view.site })
  return source + '/handoff/#' + params
}

export async function startHandoff(
  account: AccountSession,
  offered: Verified,
  source: string,
  signal: AbortSignal
) {
  if (!onLogin(account) || !offered.sources.includes(source)) throw unavailable()
  const fresh = await currentSite(signal)
  if (fresh.site !== offered.site || fresh.here !== offered.here) throw unavailable()
  const url = await prepareHandoff(fresh, source, sessionStore, time().now())
  if (signal.aborted || !onLogin(account) || handoffBrowser() !== 'web') throw unavailable()
  window.location.replace(url)
}

// URLSearchParams.get alone would silently ignore duplicate keys. Reject
// extra fields too, including any caller-supplied prompt or return URL.
function fields(fragment: string) {
  if (!fragment.startsWith('#') || fragment.length > 1024) return null
  const params = new URLSearchParams(fragment.slice(1))
  const record = Object.fromEntries(params)
  return Object.keys(record).length === params.size ? record : null
}

const start = exactObject(
  obj({ to: address, challenge: random32, state: random32, site: random32 })
)
const response = exactObject(obj({ code: random32, state: random32 }))
const cancel = exactObject(obj({ error: lit('access_denied'), state: random32 }))

export function handoffStart(fragment: string, here: string) {
  const request = start.parse(fields(fragment))
  return request.ok && request.value.to !== here ? request.value : null
}

export function consumeHandoff(fragment: string, here: string, storage: StorageLike, now: number) {
  const slot = key(here)
  const saved = jsonOr(storage.getItem(slot), intent, null)
  storage.removeItem(slot)
  if (
    storage.getItem(slot) !== null ||
    !Number.isSafeInteger(now) ||
    !saved ||
    saved.target !== here ||
    saved.source === here ||
    saved.at > now ||
    now - saved.at >= INTENT_TTL_MS
  )
    return null
  const params = fields(fragment)
  const result = response.parse(params)
  if (result.ok && result.value.state === saved.state) return { ...saved, code: result.value.code }
  const cancelled = cancel.parse(params)
  return cancelled.ok && cancelled.value.state === saved.state ? 'cancelled' : null
}

function accounts(conn: InstanceConnection) {
  const book = client.readStoredBook()
  const instance = book.instances.find(i => i.origin === conn.origin && i.id === conn.info?.id)
  return (instance?.accounts ?? []).flatMap(({ username, display }) => {
    const credential = storedCredential(conn, book, username)
    return credential ? [{ username, display, token: credential.token }] : []
  })
}

function returnUrl(request: Infer<typeof start>, code?: string) {
  if (code !== undefined && !random32.parse(code).ok) throw unavailable()
  const params = new URLSearchParams(code === undefined ? { error: 'access_denied' } : { code })
  params.set('state', request.state)
  return request.to + '/handoff/return/#' + params
}

export async function askHandoff(fragment: string, signal: AbortSignal) {
  const request = handoffStart(fragment, location.origin)
  if (!request) throw unavailable()
  const checkPair = (source: Awaited<ReturnType<typeof currentSite>>) => {
    const current = () =>
      !signal.aborted && handoffBrowser() === 'web' && freshProof(source.at, time().now())
    return handoffRequests(source.conn, signal, undefined, current).pair(request.to)
  }
  const view = await currentSite(signal)
  if (request.site !== view.site) throw unavailable()
  const target = await checkPair(view)
  const choices = accounts(view.conn)
  let decided = false
  return {
    host: target.host,
    name: target.name,
    choices: choices.map(({ username, display }) => ({ username, display })),
    async decide(username: string | null) {
      if (decided || signal.aborted || handoffBrowser() !== 'web') throw unavailable()
      decided = true
      const fresh = await currentSite(signal)
      if (fresh.site !== view.site || fresh.here !== view.here) throw unavailable()
      const pair = await checkPair(fresh)
      if (pair.name !== target.name || signal.aborted) throw unavailable()
      if (username === null) return window.location.replace(returnUrl(request))
      const selected = choices.find(c => c.username === username)
      if (!selected) throw unavailable()
      const current = () =>
        !signal.aborted &&
        handoffBrowser() === 'web' &&
        freshProof(fresh.at, time().now()) &&
        accounts(fresh.conn).some(c => c.username === username && selected.token.same(c.token))
      const code = await handoffRequests(fresh.conn, signal, selected, current).mint(
        request.to,
        request.challenge
      )
      if (!current()) throw unavailable()
      window.location.replace(returnUrl(request, code))
    },
  }
}

export async function finishHandoff(fragment: string, signal: AbortSignal) {
  if (handoffBrowser() !== 'web') throw unavailable()
  const saved = consumeHandoff(fragment, location.origin, sessionStore, time().now())
  if (saved === 'cancelled') return 'cancelled'
  if (!saved) throw unavailable()
  const { conn, site, sources, at } = await currentSite(signal)
  if (saved.site !== site || !sources.includes(saved.source) || !targetFree(conn))
    throw unavailable()
  const current = () => {
    const now = time().now()
    return (
      !signal.aborted &&
      handoffBrowser() === 'web' &&
      freshProof(at, now) &&
      now >= saved.at &&
      now - saved.at < INTENT_TTL_MS &&
      targetFree(conn)
    )
  }
  const auth = await handoffRequests(conn, signal, undefined, current).exchange(
    saved.code,
    saved.verifier
  )
  const { token, user } = auth
  const { username } = user
  const keys = accountStorage(conn)
  try {
    const save = accountUpdate(conn, user)
    let admitted = false
    // Check again inside the account book's cross-tab lock. Never displace
    // a credential that arrived while the code was being exchanged.
    await client.updateStoredBook(book => {
      if (!current() || accountUsername(username) !== username || readToken(keys.token(username)))
        return book
      const next = save(book)
      if (
        !next.instances.some(
          i =>
            i.origin === conn.origin &&
            i.id === conn.info?.id &&
            i.accounts.some(a => a.username === username)
        )
      )
        return book
      confirmCredential(conn, user, token, false)
      admitted = token.same(readToken(keys.token(username)))
      return admitted ? next : book
    })
    if (
      !admitted ||
      !token.same(readToken(keys.token(username))) ||
      !client
        .readStoredBook()
        .instances.some(
          i => i.origin === conn.origin && i.accounts.some(a => a.username === username)
        )
    )
      throw unavailable()
  } catch {
    forgetCredential(conn, username, token)
    await handoffRequests(conn, signal, { username, token })
      .discard()
      .catch(() => {})
    throw unavailable()
  }
  conn.trust.grant(auth, username)
  if (!signal.aborted) window.location.replace('/')
}
