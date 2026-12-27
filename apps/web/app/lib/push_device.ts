import { cliWeb } from './platform/web_storage'
import { mobileDisplay, mobileRead, nativePushShell } from './platform/mobile_push'
import { fromBase64Url, toBase64Url } from './bytes'
import { decapsulator } from './crypto/kem'
import { ready, roles } from './crypto/load'
import { SUITE } from './crypto/suite'
import { time } from './platform/time'
import { parsePath, threadKey, viewKey } from './view'
import type { ReadMark } from './lists'
import { deviceHandle, devicePush, type PushDevice } from './push_device_settings'

export { deviceHandle, devicePush, newPushDevice, type PushDevice } from './push_device_settings'

const listeners = new Set<() => void>()
const syncErrors = new Map<string, string>()
let revision = 0
function changed() {
  revision++
  listeners.forEach(fn => fn())
}
const onStorage = (e: StorageEvent) => {
  if (e.key === null || e.key.startsWith('rchat_push:')) changed()
}
export const pushRevision = () => revision
export const pushSyncError = (id: string) => syncErrors.get(id)
export function recordPushSync(id: string, error: string | null) {
  if ((syncErrors.get(id) ?? null) === error) return
  if (error) syncErrors.set(id, error)
  else syncErrors.delete(id)
  changed()
}
export function watchPushLocal(fn: () => void) {
  if (!listeners.size) window.addEventListener('storage', onStorage)
  listeners.add(fn)
  return () => {
    listeners.delete(fn)
    if (!listeners.size) window.removeEventListener('storage', onStorage)
  }
}

export function savePushDevice(origin: string, username: string, value: PushDevice) {
  if (
    !devicePush.write(value, origin, username) ||
    devicePush.read(origin, username)?.id !== value.id
  )
    throw new Error('Allow this browser to save site data to manage background notifications.')
  changed()
}

const scopeFor = (id: string) => {
  if (!deviceHandle.test(id)) throw new Error('Invalid push device.')
  return new URL('/push/' + id + '/', location.origin).href
}

// The worker cannot read Web Storage. Only these local display choices are
// shared with it. In particular the cache contains no account names or keys.
const displayCache = 'rchat-push-device-v1'
export async function writePushDisplay(
  id: string,
  previews: boolean,
  covered: boolean,
  sound: boolean
) {
  if (nativePushShell()) return mobileDisplay(id, true, sound)
  const cache = await caches.open(displayCache)
  await cache.put(scopeFor(id), Response.json({ previews, covered, sound }))
}

// The seed of the key this device's previews are sealed to, kept for its worker, which opens
// them. It is made once for a device and removed when the device stops.
const keyCache = 'rchat-push-key-v1'
const SEED_BYTES = 32
export async function previewKey(id: string) {
  const scope = scopeFor(id)
  const cache = await caches.open(keyCache)
  await ready()
  const held = await cache.match(scope)
  let seed = held && new Uint8Array(await held.arrayBuffer())
  if (seed?.length !== SEED_BYTES) {
    seed = roles().randomBytes(SEED_BYTES)
    await cache.put(scope, new Response(seed))
  }
  const key = decapsulator(SUITE.h1, seed)
  try {
    return toBase64Url(key.publicKey())
  } finally {
    key.free()
  }
}

export async function closeReadPush(id: string, reads: Record<string, ReadMark>) {
  if (nativePushShell()) return mobileRead(id, reads)
  const scope = scopeFor(id)
  const reg = await navigator.serviceWorker.getRegistration(scope)
  if (reg?.scope !== scope) return
  const notices = await reg.getNotifications()
  for (const n of notices) {
    if (!n.tag.startsWith(id + '/message-') || typeof n.data?.path !== 'string') continue
    const view = parsePath(n.data.path)
    if (view?.kind !== 'message') continue
    const key = view.thread === null ? viewKey(view.place) : threadKey(view.thread)
    if (view.id <= (reads[key]?.lastRead ?? 0)) n.close()
  }
}

async function activated(reg: ServiceWorkerRegistration) {
  if (reg.active?.state === 'activated') return
  const sw = reg.installing ?? reg.waiting ?? reg.active
  if (!sw) throw new Error('The background notification worker could not start.')
  await new Promise<void>((resolve, reject) => {
    const finish = (error?: Error) => {
      cancelTimer()
      sw.removeEventListener('statechange', check)
      if (error) reject(error)
      else resolve()
    }
    const check = () => {
      if (sw.state === 'activated') finish()
      if (sw.state === 'redundant') finish(new Error('The background notification worker stopped.'))
    }
    const cancelTimer = time().after(20000, () =>
      finish(new Error('The notification worker took too long to start.'))
    )
    sw.addEventListener('statechange', check)
    check()
  })
}

export async function browserPushSubscription(id: string, publicKey: string) {
  if (cliWeb()) throw new Error('Background notifications are unavailable in rchat-cli web.')
  const scope = scopeFor(id)
  const key = fromBase64Url(publicKey)
  if (key.length !== 65 || key[0] !== 4)
    throw new Error('The site returned an invalid notification key.')
  const reg = await navigator.serviceWorker.register('/push-sw.js', { scope })
  await activated(reg)
  let sub = await reg.pushManager.getSubscription()
  const existing = sub?.options.applicationServerKey
  if (sub && (!existing || toBase64Url(new Uint8Array(existing)) !== toBase64Url(key))) {
    if (!(await sub.unsubscribe()))
      throw new Error('The old notification key could not be replaced.')
    sub = null
  }
  sub ??= await reg.pushManager.subscribe({ userVisibleOnly: true, applicationServerKey: key })
  const p256dh = sub.getKey('p256dh')
  const auth = sub.getKey('auth')
  if (!p256dh || !auth) throw new Error('The browser returned an incomplete push subscription.')
  return {
    endpoint: sub.endpoint,
    p256dh: toBase64Url(new Uint8Array(p256dh)),
    auth: toBase64Url(new Uint8Array(auth)),
    expires_at: sub.expirationTime == null ? undefined : Math.floor(sub.expirationTime / 1000),
  }
}

export async function stopDevicePush(id: string) {
  if (nativePushShell()) return mobileDisplay(id, false, false)
  if (
    typeof navigator !== 'undefined' &&
    'serviceWorker' in navigator &&
    typeof caches !== 'undefined'
  )
    return stopBrowserPush(id)
}

export async function stopBrowserPush(id: string) {
  const scope = scopeFor(id)
  async function stop() {
    const reg = await navigator.serviceWorker.getRegistration(scope)
    // getRegistration also returns the root PWA when the exact scope no longer exists.
    if (reg?.scope !== scope) return
    try {
      await Promise.all([
        reg.pushManager.getSubscription().then(sub => sub?.unsubscribe()),
        reg.getNotifications().then(notices => notices.forEach(n => n.close())),
      ])
    } finally {
      await reg.unregister()
    }
  }
  await Promise.all([
    stop(),
    caches.open(displayCache).then(cache => cache.delete(scope)),
    caches.open(keyCache).then(cache => cache.delete(scope)),
  ])
}
