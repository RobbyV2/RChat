// Each registration belongs to one signed-in account in this browser. The scope
// contains only the random device ID assigned locally when the person opts in.
const device = new URL(self.registration.scope).pathname.match(/^\/push\/([a-f0-9]{32})\/$/)?.[1]
const localPath = path =>
  typeof path === 'string' &&
  path.length <= 2048 &&
  /^\/(?:s\/[^/?#\\]+\/\d+\/|dm\/\d+\/)(?:(?:t\/\d+\/)?\d+\/)?$/.test(path)
    ? path
    : '/'

function messageScope(path) {
  const valid = localPath(path)
  const match = valid.match(/^(\/(?:s\/[^/]+\/\d+|dm\/\d+)\/(?:t\/\d+\/)?)(\d+)\/$/)
  return match && { prefix: match[1], id: Number(match[2]) }
}

// The crypto module, which opens a preview sealed to this device's key, where it loads.
const sealing = (() => {
  try {
    importScripts('wasm/rchat_crypto_sw.js')
    return self.rchatCrypto
  } catch {
    return undefined
  }
})()
const H1 = 2
const PREVIEW_INFO = new TextEncoder().encode('rchat-push-preview1')

async function previewSeed() {
  const cache = await caches.open('rchat-push-key-v1')
  const response = await cache.match(self.registration.scope)
  const seed = response && new Uint8Array(await response.arrayBuffer())
  return seed?.length === 32 ? seed : undefined
}

// The preview sealed to this device for this notification, or nothing.
async function openPreview(notice) {
  if (!sealing || typeof notice?.sealed !== 'string' || typeof notice.tag !== 'string') return
  let key
  try {
    const seed = await previewSeed()
    if (!seed) return
    const { Decapsulator } = await sealing.load()
    key = new Decapsulator(H1, seed)
    const sealed = Uint8Array.from(atob(notice.sealed.replace(/-/g, '+').replace(/_/g, '/')), c =>
      c.charCodeAt(0)
    )
    const aad = new TextEncoder().encode(device + '/' + notice.tag)
    const inner = JSON.parse(new TextDecoder().decode(key.hpkeOpen(PREVIEW_INFO, aad, sealed)))
    return typeof inner?.body === 'string' ? inner.body : undefined
  } catch {
    return
  } finally {
    key?.free()
  }
}

async function displayPreferences() {
  try {
    const cache = await caches.open('rchat-push-device-v1')
    const response = await cache.match(self.registration.scope)
    return response && (await response.json())
  } catch {
    return null
  }
}

async function showPush(event) {
  let notice
  try {
    const payload = event.data?.json()
    if (payload?.v === 1) notice = payload
  } catch {
    // A browser can deliver a wake without a readable payload.
  }
  const prefs = await displayPreferences()
  // Earlier sites put the generic description in fallback when body contained a preview.
  const generic = notice?.fallback ?? notice?.body
  const content =
    prefs?.covered === false
      ? ((prefs.previews === true ? await openPreview(notice) : undefined) ?? generic)
      : undefined
  const body = typeof content === 'string' ? content.slice(0, 512) : 'New activity'
  const tag = typeof notice?.tag === 'string' ? notice.tag.slice(0, 128) : 'activity'
  const path = localPath(notice?.path)
  if (Number.isSafeInteger(notice?.read_through) && notice.read_through > 0) {
    const scope = messageScope(path)
    if (scope) {
      // Notification history can be unavailable even when the browser can show this delivery.
      const previous = await self.registration.getNotifications().catch(() => [])
      for (const n of previous) {
        if (!n.tag.startsWith(device + '/message-')) continue
        const other = messageScope(n.data?.path)
        if (other?.prefix === scope.prefix && other.id <= notice.read_through) n.close()
      }
    }
  }
  await self.registration.showNotification('RChat', {
    body,
    tag: device + '/' + tag,
    icon: '/icons/icon_192.png',
    silent: prefs?.sound === false || notice?.silent === true,
    data: { path },
  })
}

self.addEventListener('push', event => {
  if (device) event.waitUntil(showPush(event))
})

self.addEventListener('notificationclick', event => {
  event.notification.close()
  if (!device) return
  const destination = new URL('/', self.location.origin)
  destination.hash = new URLSearchParams({
    'push-device': device,
    to: localPath(event.notification.data?.path),
  }).toString()
  event.waitUntil(self.clients.openWindow(destination.href))
})

self.addEventListener('pushsubscriptionchange', event => {
  if (!device) return
  event.waitUntil(
    self.clients.matchAll({ type: 'window', includeUncontrolled: true }).then(windows => {
      for (const win of windows) win.postMessage({ kind: 'push-subscription-changed', device })
    })
  )
})
