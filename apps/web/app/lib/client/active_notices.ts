import type { AlertReceipt } from '../notices'
import { allowsAlert, resolve } from '../notify'
import { notifications, type NoticeHandle, type NoticeOptions } from '../platform'
import type { RChatState } from '../store_types'
import type { AccountSession } from './session'

function expired(s: RChatState, receipt: AlertReceipt | undefined, now: number) {
  if (!s.notifyPrefs.desktop || s.authExpired || s.signedOut) return true
  if (!receipt) return false
  const { scope, kind, read } = receipt
  if (!allowsAlert(s.notifyPrefs, kind, now)) return true
  if (scope) {
    const rule = resolve(s.notifyPrefs, scope, now)
    if (rule.muted || rule.level === 'nothing') return true
  }
  if ('message' in read) return (s.reads[read.key]?.lastRead ?? 0) >= read.message
  const bucket = s.pings[read.key]
  return !bucket || (!bucket.ids.includes(read.ping) && read.ping > bucket.bulkUntil)
}

// A read from another window or device should remove the same local alert as a read here.
// The OS may never report a dismissal, so retain at most one handle per tag and 64 per account.
export function activeNotices(account: AccountSession) {
  const held = new Map<string, { handle: NoticeHandle; receipt?: AlertReceipt }>()
  let stop: (() => void) | undefined
  const close = (tag: string) => {
    const current = held.get(tag)
    if (!current) return
    held.delete(tag)
    current.handle.close()
    if (!held.size) {
      stop?.()
      stop = undefined
    }
  }
  const clear = () => {
    for (const tag of held.keys()) close(tag)
  }
  const watch = () => {
    const offPermission = notifications().onPermissionChange(permission => {
      if (permission !== 'granted') clear()
    })
    const offStore = account.store.subscribe((s, before) => {
      if (s.streamer && !before.streamer) return clear()
      if (
        s.reads === before.reads &&
        s.pings === before.pings &&
        s.notifyPrefs === before.notifyPrefs &&
        s.authExpired === before.authExpired &&
        s.signedOut === before.signedOut
      )
        return
      const now = account.time.now()
      for (const [tag, item] of held) if (expired(s, item.receipt, now)) close(tag)
    })
    return () => {
      offPermission()
      offStore()
    }
  }
  const show = (receipt: AlertReceipt | undefined, options: NoticeOptions) => {
    if (expired(account.store.getState(), receipt, account.time.now())) return
    const { tag, onClick } = options
    const previous = held.get(tag)
    const handle = notifications().show({
      ...options,
      onClick: () => {
        if (held.get(tag)?.handle !== handle) return
        close(tag)
        onClick()
      },
    })
    if (!handle) return
    if (previous) {
      held.delete(tag)
      previous.handle.close()
    }
    if (held.size >= 64) close(held.keys().next().value!)
    held.set(tag, { handle, receipt })
    stop ??= watch()
  }
  return { show, clear }
}
