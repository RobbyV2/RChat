/* global TransformStream, crypto, setTimeout, indexedDB, File */
// `sw_manifest.ts` writes this before a production build is published. Keeping the fallback
// small lets an already-published worker continue to serve the two routes it has always cached.
if (typeof importScripts === 'function') {
  try {
    importScripts('/sw-manifest.js')
  } catch {
    // A first install can still cache the fallback routes below.
  }
}
const SHELL_MANIFEST = Array.isArray(self.__RCHAT_SHELL_MANIFEST)
  ? self.__RCHAT_SHELL_MANIFEST
  : ['/', '/login/']
const SHELL_FILES = new Set(Array.isArray(self.__RCHAT_SHELL_FILES) ? self.__RCHAT_SHELL_FILES : [])
const INSTALL_WORKERS = 6
const FALLBACK_CACHE = 'rchat-v4'
const buildCache = /^rchat-shell-[a-f0-9]{32}$/
const shell = 'rchat-shell-' + (self.__RCHAT_SHELL_BUILD || '')
const CACHE = buildCache.test(shell) ? shell : FALLBACK_CACHE

// Cache Storage is shared with push workers and other apps on this origin.
const obsoleteShell = name => name !== CACHE && (name === FALLBACK_CACHE || buildCache.test(name))

const asset = url =>
  url.pathname.startsWith('/transcription/') ||
  url.pathname.startsWith('/_next/static') ||
  url.pathname.startsWith('/icons') ||
  url.pathname.startsWith('/fonts/') ||
  (SHELL_FILES.has(url.pathname) && url.pathname !== '/sw.js')
const html = res => (res.headers.get('content-type') || '').includes('text/html')
// A sign-in must reach the serving domain with its current response headers.
// Neither an offline shell nor a cached consent page can complete it.
const domainSignIn = path => /^\/handoff(?:\/|[?#]|$)/.test(path)
// The site's browser check: shown for one visit, never kept as a page.
const gated = res => res.headers.has('x-trust-gate')

async function installShell() {
  const cache = await caches.open(CACHE)
  const paths = new Set([...SHELL_MANIFEST, ...SHELL_FILES])
  const remaining = paths.values()
  async function save() {
    try {
      for (const path of remaining) {
        if (domainSignIn(path)) continue
        // The current page may already have fetched these content-addressed chunks.
        const immutable = path.startsWith('/_next/static/chunks/')
        const response = await fetch(path, {
          cache: immutable ? 'default' : 'no-store',
          credentials: 'same-origin',
        })
        if (!response.ok || gated(response)) throw new Error('Could not cache shell file ' + path)
        await cache.put(path, response)
      }
    } catch (error) {
      paths.clear()
      throw error
    }
  }
  await Promise.all(Array.from({ length: Math.min(INSTALL_WORKERS, paths.size) }, save))
  await self.skipWaiting()
}

self.addEventListener('install', event => event.waitUntil(installShell()))

self.addEventListener('activate', event => {
  event.waitUntil(
    caches
      .keys()
      .then(keys => Promise.all(keys.filter(obsoleteShell).map(k => caches.delete(k))))
      .then(() => expireShares())
      .then(() => self.clients.claim())
  )
})

// Capacity checks, expiry and consumption share one read-write transaction, even
// while two versions of the worker overlap.
const SHARE_DB = 'rchat-share-v1'
const SHARE_STORE = 'shares'
const fileBytes = 8 * 1024 * 1024
const textBytes = 64 * 1024
const bodyLimit = fileBytes + textBytes + 64 * 1024
const lifetime = 120000
let parsing = 0

const busy = () =>
  new ShareError(429, 'RChat has pending shares. Open them or wait two minutes, then try again.')
const unavailable = e =>
  e?.name === 'QuotaExceededError'
    ? new ShareError(507, 'Not enough storage for this share. Free some space and try again.')
    : new ShareError(503, 'Share storage is unavailable. Try sharing again.')

function openShareDb() {
  return new Promise((resolve, reject) => {
    const request = indexedDB.open(SHARE_DB, 1)
    let blocked = false
    request.onupgradeneeded = () => {
      request.result.createObjectStore(SHARE_STORE, { keyPath: 'ticket' })
    }
    request.onblocked = () => {
      blocked = true
      reject(unavailable())
    }
    request.onsuccess = () => {
      if (blocked) request.result.close()
      else resolve(request.result)
    }
    request.onerror = () => reject(request.error)
  })
}

const ticketOk = value =>
  typeof value === 'string' &&
  /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/.test(value)

function liveShare({ ticket, payload, bytes, expires }, now) {
  if (
    !ticketOk(ticket) ||
    !Number.isSafeInteger(expires) ||
    expires <= now ||
    expires > now + lifetime ||
    !Number.isSafeInteger(bytes) ||
    bytes <= 0 ||
    bytes > bodyLimit ||
    typeof payload?.text !== 'string' ||
    payload.text.length > textBytes ||
    !Array.isArray(payload.files) ||
    payload.files.length > 8 ||
    !payload.files.every(file => file instanceof File)
  )
    return false
  const size = payload.files.reduce((n, f) => n + f.size, 0)
  const text = new TextEncoder().encode(payload.text).length
  return (
    size <= fileBytes &&
    text <= textBytes &&
    text + size <= bytes &&
    (text !== 0 || payload.files.length > 0)
  )
}

async function handoff(insert, take) {
  let db
  try {
    db = await openShareDb()
    return await new Promise((resolve, reject) => {
      const tx = db.transaction(SHARE_STORE, 'readwrite', { durability: 'strict' })
      const store = tx.objectStore(SHARE_STORE)
      const now = Date.now()
      let count = 0,
        total = 0,
        result = null,
        error = null
      tx.onabort = () => reject(error || tx.error)
      tx.oncomplete = () => (error ? reject(error) : resolve(result))
      const cursor = store.openCursor()
      cursor.onsuccess = () => {
        try {
          const row = cursor.result
          if (row) {
            const share = row.value
            if (!liveShare(share, now)) row.delete()
            else if (take === share.ticket) {
              result = share.payload
              row.delete()
            } else {
              total += share.bytes
              count++
            }
            row.continue()
          } else if (insert) {
            if (count >= 8 || total + insert.bytes > 2 * bodyLimit) error = busy()
            else {
              result = crypto.randomUUID()
              store.add({ ...insert, ticket: result, expires: now + lifetime })
            }
          }
        } catch (e) {
          error = e
          tx.abort()
        }
      }
    })
  } catch (e) {
    throw e instanceof ShareError ? e : unavailable(e)
  } finally {
    db?.close()
  }
}

const expireShares = () => handoff().catch(() => {})

class ShareError extends Error {
  constructor(status, message) {
    super(message)
    this.status = status
  }
}

async function readShare(request) {
  const tooLarge = () =>
    new ShareError(
      413,
      'Share is too large. Choose up to 8 files totaling 8 MiB and up to 64 KiB of text.'
    )
  if (Number(request.headers.get('Content-Length')) > bodyLimit) throw tooLarge()
  const type = request.headers.get('Content-Type') || ''
  if (!request.body || !/^multipart\/form-data\s*;/i.test(type))
    throw new ShareError(400, 'Choose text or files and share them to RChat again.')

  let bytes = 0
  const bounded = request.body.pipeThrough(
    new TransformStream({
      transform(chunk, controller) {
        bytes += chunk.byteLength
        if (bytes > bodyLimit) throw tooLarge()
        controller.enqueue(chunk)
      },
    })
  )
  let form
  try {
    form = await new Response(bounded, { headers: { 'Content-Type': type } }).formData()
  } catch (e) {
    if (bytes > bodyLimit) throw tooLarge()
    throw e
  }

  const fields = new Map()
  const files = []
  let size = 0
  for (const [key, value] of form) {
    if (key === 'files' && typeof value !== 'string') {
      if (!value.name && !value.size) continue // empty browser file input
      size += value.size
      if (files.length >= 8 || size > fileBytes) throw tooLarge()
      files.push(value)
    } else if (
      ['title', 'text', 'url'].includes(key) &&
      typeof value === 'string' &&
      !fields.has(key)
    ) {
      if (new TextEncoder().encode(value).length > textBytes) throw tooLarge()
      fields.set(key, value)
    } else throw new ShareError(400, 'Unexpected share field. Choose text or files and try again.')
  }
  const text = [
    ...new Set(['title', 'text', 'url'].map(key => fields.get(key)).filter(v => v?.trim())),
  ].join('\n')
  if (new TextEncoder().encode(text).length > textBytes) throw tooLarge()
  if (!text && !files.length)
    throw new ShareError(400, 'The share is empty. Choose text or files and try again.')
  return { payload: { text, files }, bytes }
}

self.addEventListener('message', event => {
  if (event.data?.kind !== 'receive-share' || !event.ports[0]) return
  const reply = (async () => {
    let payload = null
    try {
      if (ticketOk(event.data.ticket) && new URL(event.source?.url).origin === self.location.origin)
        payload = await handoff(null, event.data.ticket)
    } finally {
      event.ports[0].postMessage(payload)
    }
  })()
  event.waitUntil(reply.catch(() => {}))
})

async function acceptShare(request) {
  try {
    if (parsing >= 2) throw busy()
    parsing++
    let result
    try {
      result = await readShare(request)
    } finally {
      parsing--
    }
    const ticket = await handoff(result)
    setTimeout(expireShares, lifetime)
    return Response.redirect(self.location.origin + '/?receive-share=' + ticket, 303)
  } catch (e) {
    return new Response(
      e instanceof ShareError
        ? e.message
        : 'Could not read the share. Choose text or files and try again.',
      {
        status: e instanceof ShareError ? e.status : 400,
        headers: { 'Content-Type': 'text/plain; charset=utf-8', 'Cache-Control': 'no-store' },
      }
    )
  }
}

async function cached(key) {
  try {
    return await caches.match(key, { cacheName: CACHE })
  } catch {
    return undefined
  }
}

// Only installation needs a successful write. Keep the worker alive for runtime
// writes without delaying a live response or replacing it when storage is full.
async function keep(key, response) {
  try {
    const cache = await caches.open(CACHE)
    await cache.put(key, response)
  } catch {
    // Cache storage is optional while online.
  }
}

async function loadAsset(event, url) {
  const { request } = event
  let hit = await cached(request)
  // Module imports send Origin even for same-origin scripts. With Vary: Origin,
  // the request misses the bare URL used to precache the static WASM modules.
  if (
    !hit &&
    !url.search &&
    /^\/wasm\/[^/]+\.(?:js|wasm)$/.test(url.pathname) &&
    request.headers.get('Origin') === self.location.origin
  )
    hit = await cached(url.href)
  if (hit && !html(hit)) return hit
  const res = await fetch(request)
  if (res.ok && res.status !== 206 && !html(res) && !gated(res))
    event.waitUntil(keep(request, res.clone()))
  return res
}

async function navigate(event, url) {
  const root = url.origin + '/'
  const peer = /^\/(?:@[^/]+\/)?p(?:\/|$)/.test(url.pathname)
  const page = peer ? root : url.origin + url.pathname
  // Peer addresses must stay out of both the shell request and subsequent referrers.
  const live = await (
    peer ? fetch(root, { referrerPolicy: 'no-referrer' }) : fetch(event.request)
  ).catch(() => null)
  const fresh = live?.ok && html(live)
  if (fresh && !gated(live)) event.waitUntil(keep(page, live.clone()))
  if (peer) {
    const shell = live && (fresh || gated(live)) ? live : await cached(root)
    if (!shell?.ok || !html(shell)) return Response.error()
    const headers = new self.Headers(shell.headers)
    headers.set('Referrer-Policy', 'no-referrer')
    return new Response(shell.body, { status: shell.status, statusText: shell.statusText, headers })
  }
  if (live) return live
  let hit = await cached(page)
  if (!hit && !page.endsWith('/')) hit = await cached(page + '/')
  if (!hit && page !== root) hit = await cached(root)
  return hit ?? Response.error()
}

self.addEventListener('fetch', event => {
  const { request } = event
  const url = new URL(request.url)
  if (url.origin !== self.location.origin || url.pathname.startsWith('/api')) return
  if (domainSignIn(url.pathname)) return

  if (request.method === 'POST' && url.pathname === '/share-target/') {
    const pending = acceptShare(request)
    event.waitUntil(pending.then(() => {}))
    event.respondWith(pending)
    return
  }
  if (request.method !== 'GET') return
  if (url.pathname === '/widget/' || url.pathname === '/widget') return

  if (asset(url)) event.respondWith(loadAsset(event, url))
  else if (request.mode === 'navigate') event.respondWith(navigate(event, url))
})
