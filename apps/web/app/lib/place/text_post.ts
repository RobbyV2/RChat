import { dmWriteBlock } from '../policy'
import { hostedTimerKey, timerFor, timerLabel } from '../disappearing'
import { dmLockOf, dmSendOf } from '../slices/e2ee'
import type { RChatState } from '../store_types'
import type { View } from '../view'

export const postLabel = (label: string, timer: number) =>
  timer ? label + ' · Disappears in ' + timerLabel(timer) : label

// Text posts outside the composer share the composer's DM lock and disappearing timer.
// A hold, the encryption introduction or an incompatible thread needs the composer.
export function textPost(s: RChatState, view: View, root: number | null) {
  if (view.kind === 'channel') return { encrypted: false, timer: 0, label: 'Hosted channel' }
  const dm = s.dms.find(d => d.id === view.dmId && !d.closed)
  if (!dm || s.blocked[dm.other.username] || (!dm.is_self && dmWriteBlock(s, dm.other.username)))
    return null
  const timer = timerFor(s.dmTimers, hostedTimerKey(dm.id))
  const lock = dmLockOf(s, dm.id)
  const choice = dm.is_self ? { send: 'plain' } : dmSendOf(s, dm, lock.encrypt)
  if ('hold' in choice) return null
  const encrypted = choice.send === 'encrypted'
  if (encrypted && !s.e2ee.modes.told && !lock.ever) return null
  if (root !== null && (encrypted || timer)) return null
  return {
    encrypted,
    timer,
    label: postLabel(encrypted ? 'End-to-end encrypted' : 'Plain text', timer),
  }
}
