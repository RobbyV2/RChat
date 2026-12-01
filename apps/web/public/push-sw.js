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
  const content =
    prefs?.covered === false
      ? prefs.previews === true
        ? notice?.body
        : (notice?.fallback ?? notice?.body)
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
