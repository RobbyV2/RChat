import { listen, type Invoke } from './desktop'
import { permissionOf, type Notifier, type Permission } from './notifications'

// Windows and macOS do not report every dismissal. Bound the number of retained
// callbacks even on a long-running tray session. Tags never leave this document.
const MAX_ACTIVE = 64

export const desktopNotifier = (call: Invoke, mobile = false, register = listen): Notifier => {
  type Active = { tag: string; finish: (why: 'click' | 'close' | 'gone') => void }
  const active = new Map<number, Active>()
  // Each document starts at a different id so a click left over from a reload
  // won't be routed to the first message in the new session.
  let nextId = crypto.getRandomValues(new Int32Array(1))[0] & 0x7fffffff
  let listening: Promise<void> | undefined
  const actions = () =>
    (listening ??= register('notification-action', payload => {
      if (!Array.isArray(payload) || payload.length !== 2) return
      const [id, clicked] = payload
      if (Number.isInteger(id) && typeof clicked === 'boolean')
        active.get(id)?.finish(clicked ? 'click' : 'gone')
    }).then(
      () => {},
      () => {
        // Still send the alert. A native click raises the window independently.
        listening = undefined
      }
    ))

  let state: Permission = 'default'
  const listeners = new Set<(p: Permission) => void>()
  let revision = 0
  let asking: Promise<Permission> | undefined
  const check = async (command: 'notify_permission' | 'notify_request') => {
    const at = ++revision
    const next = await call(command).then(permissionOf, () => state)
    if (at === revision && next !== state) {
      state = next
      if (state !== 'granted') for (const notice of active.values()) notice.finish('close')
      for (const cb of listeners) cb(state)
    }
    return state
  }
  const refresh = () => {
    if (!asking) void check('notify_permission')
  }
  // The mobile plugin uses a signed 32-bit id. Keep it stable across launches
  // and distinct from the default immediate notification id.
  const reminder = async (scope: string, key: string, at: number | null) => {
    const bytes = new TextEncoder().encode(JSON.stringify([scope, key]))
    const digest = await crypto.subtle.digest('SHA-256', bytes)
    const id = new DataView(digest).getUint32(0) & 0x7fffffff || 1
    await call('notify_reminder', { id, at })
  }
  refresh()
  return {
    ...(mobile ? { reminder } : {}),
    supported: () => true,
    permission: () => state,
    requestPermission: () =>
      (asking ??= check('notify_request').finally(() => {
        asking = undefined
      })),
    show: ({ title, body, tag, onClick, signal }) => {
      if (state !== 'granted' || signal?.aborted) return null
      for (const notice of active.values()) {
        if (notice.tag === tag) notice.finish('close')
      }
      if (active.size >= MAX_ACTIVE) active.values().next().value?.finish('close')
      nextId = (nextId % 0x7fffffff) + 1
      // Scheduled mobile reminders own the positive ids, including after a restart.
      const id = mobile ? -nextId : nextId
      let sent = false
      const remove = () => void call('notify_close', { id }).catch(() => {})
      const finish: Active['finish'] = why => {
        if (!active.delete(id)) return
        signal?.removeEventListener('abort', close)
        if (sent && why !== 'gone') remove()
        if (why === 'click') onClick()
      }
      const close = () => finish('close')
      active.set(id, { tag, finish })
      signal?.addEventListener('abort', close, { once: true })
      void actions().then(async () => {
        if (!active.has(id)) return
        try {
          sent = await call<boolean>('notify', { title, body, id })
          if (!sent) finish('gone')
          // A read, replacement or sign-out can land while the OS is posting it.
          else if (!active.has(id)) remove()
        } catch {
          finish('gone')
          refresh()
        }
      })
      return { close }
    },
    onPermissionChange: cb => {
      listeners.add(cb)
      if (listeners.size === 1) {
        globalThis.window?.addEventListener?.('focus', refresh)
        globalThis.document?.addEventListener?.('visibilitychange', refresh)
        refresh()
      }
      return () => {
        listeners.delete(cb)
        if (!listeners.size) {
          globalThis.window?.removeEventListener?.('focus', refresh)
          globalThis.document?.removeEventListener?.('visibilitychange', refresh)
        }
      }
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
