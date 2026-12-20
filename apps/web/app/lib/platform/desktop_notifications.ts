import type { Invoke } from './desktop'
import { permissionOf, type Notifier, type Permission } from './notifications'

// System notifications from the desktop shell. The permission comes from the notification
// plugin (macOS asks the user; other systems report granted). Clicking a notice focuses the app on
// most systems but does not call `onClick`.
export const desktopNotifier = (call: Invoke, mobile = false): Notifier => {
  let state: Permission = 'default'
  const listeners = new Set<(p: Permission) => void>()
  const settle = (raw: unknown) => {
    const next = permissionOf(raw)
    if (next !== state) {
      state = next
      for (const cb of listeners) cb(next)
    }
    return state
  }
  const refresh = () => call<string>('notify_permission').then(settle, () => state)
  // The mobile plugin uses a signed 32-bit id. Keep it stable across launches
  // and distinct from the default immediate notification id.
  const reminder = async (scope: string, key: string, at: number | null) => {
    const bytes = new TextEncoder().encode(JSON.stringify([scope, key]))
    const digest = await crypto.subtle.digest('SHA-256', bytes)
    const id = new DataView(digest).getUint32(0) & 0x7fffffff || 1
    await call('notify_reminder', { id, at })
  }
  void refresh()
  return {
    ...(mobile ? { reminder } : {}),
    supported: () => true,
    permission: () => state,
    requestPermission: () => call<string>('notify_request').then(settle, () => state),
    show: ({ title, body }) => {
      if (state === 'denied') return null
      void call('notify', { title, body }).catch(() => {})
      return { close: () => {} }
    },
    onPermissionChange: cb => {
      listeners.add(cb)
      void refresh()
      return () => void listeners.delete(cb)
    },
    setBadge: count => {
      const n = Math.max(0, Math.floor(count))
      void call('set_badge', { count: n }).catch(() => {})
    },
    // The window's title bar shows the page title.
    setTitle: title => {
      if (typeof document !== 'undefined' && document.title !== title) document.title = title
    },
    setMark: () => {},
  }
}
