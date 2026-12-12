// The site's scheduler stores a message for delivery without the sending device.
// Never give it a draft that Send would hold or encrypt, including a DM thread.
import type { ScheduleReq } from './api'
import { draftSwitches } from './place/features'
import { BLOCKED } from './scheduled'
import { dmDelivery } from './slices/e2ee'
import type { RChatState } from './store_types'

type Place = Pick<ScheduleReq, 'channel_id' | 'dm_id' | 'thread_root_id'>
type Decision = { place: Place; stop: null } | { place: null; stop: string }

export function hostedTarget(key: string): Place | null {
  const m = /^([cdt])([1-9]\d*)$/.exec(key)
  if (!m) return null
  const id = Number(m[2])
  if (!Number.isSafeInteger(id)) return null
  return m[1] === 'c' ? { channel_id: id } : m[1] === 'd' ? { dm_id: id } : { thread_root_id: id }
}

const refuse = (stop: string): Decision => ({ place: null, stop })

export function hostedSchedule(s: RChatState, key: string | null): Decision {
  if (!key || !s.me || s.guest) return refuse(BLOCKED.closed)
  const place = hostedTarget(key)
  if (!place) return refuse(BLOCKED.changed)
  let id = place.dm_id
  if (place.thread_root_id !== undefined) {
    const root = s.panel?.kind === 'thread' ? s.panel.root : null
    if (!root || root.id !== place.thread_root_id || (!root.channel_id && !root.dm_id))
      return refuse(BLOCKED.changed)
    id = root.dm_id ?? undefined
  }
  if (id !== undefined) {
    const dm = s.dms.find(d => d.id === id)
    if (!dm || s.blocked[dm.other.username]) return refuse(BLOCKED.closed)
    const out = dmDelivery(s, dm)
    if ('hold' in out || out.send === 'encrypted') return refuse(BLOCKED.encrypted)
  }
  if (!draftSwitches(s, key).part('scheduled_messages')) return refuse(BLOCKED.off)
  return { place, stop: null }
}
