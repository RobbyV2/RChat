import { readLocal, writeLocal } from '../settings'
import type { RChatState } from '../store_types'

// The device remembers only that the optional introduction is no longer needed.
// Names, places visited and the step for an explicit replay stay with each account.
export const INTRO_SEEN = 'rchat_intro_seen'

export function createIntroduction() {
  const listeners = new Set<() => void>()
  let tabOnly = false
  const seen = () => tabOnly || readLocal(INTRO_SEEN) === '1'
  const changed = () => listeners.forEach(listener => listener())
  const storage = (event: StorageEvent) => {
    if (event.key === INTRO_SEEN || event.key === null) changed()
  }
  return {
    seen,
    dismiss() {
      if (seen()) return
      // Denied or full storage still permits one dismissal across the live sessions.
      tabOnly = !writeLocal(INTRO_SEEN, '1') || !seen()
      changed()
    },
    subscribe(listener: () => void) {
      if (!listeners.size) globalThis.window?.addEventListener?.('storage', storage)
      listeners.add(listener)
      return () => {
        listeners.delete(listener)
        if (!listeners.size) globalThis.window?.removeEventListener?.('storage', storage)
      }
    },
  }
}

// An empty self-DM is provisioned for new users. A saved note, a real chat or a
// membership is evidence of use even on a device where no local preferences exist.
export function hasAccountActivity({ me, dms }: Pick<RChatState, 'me' | 'dms'>) {
  return (
    !!me &&
    (me.servers.length > 0 ||
      me.servers_more ||
      me.dms_more ||
      dms.some(dm => !dm.is_self || dm.last_message_id != null || dm.last_message_at != null))
  )
}

export function newToChat(s: RChatState) {
  return !!s.me && !s.guest && !s.authExpired && !s.signedOut && !s.tour && !hasAccountActivity(s)
}
