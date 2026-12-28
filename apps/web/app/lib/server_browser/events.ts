import type { Cancel } from '../clock'
import { currentServer } from '../current_server'
import type { Live } from '../place/live'
import { roomEvents, visibleRoom, type EventPlace } from '../place/room_events'
import { maskOf } from '../profanity'
import { eventProblem, type ScheduledStage } from '../room_events'
import { connected } from './offline'

// Kept in memory for display only. A card never carries descriptions, attendee
// counts, moderator capabilities or the viewer's notification choices.
export interface PreviewEvent {
  title: string
  startsAt: number
  channel: string
}
export type PreviewSchedule = Live<PreviewEvent | null>

export function nextScheduled(
  events: readonly ScheduledStage[],
  now: number,
  allowed: (id: string) => boolean,
  mask: (title: string) => string
): PreviewEvent | null {
  let next: ScheduledStage | undefined
  for (const event of events) {
    if (
      event.status !== 'scheduled' ||
      event.starts_at <= now ||
      event.starts_at > 253402300799 ||
      (next && next.starts_at <= event.starts_at) ||
      eventProblem(event, now, event.starts_at) ||
      !allowed(event.channel)
    )
      continue
    next = event
  }
  return next ? { title: mask(next.title), startsAt: next.starts_at, channel: next.channel } : null
}

// Omit restricted and sensitive rooms even for managers. Each room must
// also pass this viewer's normal event and device visibility checks.
function publicRoom(place: EventPlace, id?: string) {
  const s = place.account.store.getState()
  if (!s.me || s.guest || s.streamer || s.authExpired || s.signedOut) return false
  if (place.kind === 'hostedServer')
    return !!currentServer(s, place.server)?.channels.some(
      ch =>
        (ch.kind === 'voice' || ch.kind === 'text') &&
        !ch.restrict_view &&
        !ch.sensitive &&
        (id === undefined || String(ch.id) === id) &&
        visibleRoom(place, String(ch.id))
    )
  return (
    s.settings.p2p &&
    !!place.app.useP2p
      .getState()
      .servers[place.room]?.channels.some(
        ch =>
          ch.kind === 'voice' &&
          !ch.gone &&
          ch.everyoneSees &&
          !ch.restrict_view &&
          !ch.sensitive &&
          (id === undefined || ch.id === id) &&
          visibleRoom(place, ch.id)
      )
  )
}

// Reuse the same subscription across card renders. Replacing the account or
// resetting a local P2P slot invalidates every handle issued to its old viewer.
const schedules = new WeakMap<EventPlace, { current(): boolean; live: PreviewSchedule }>()

export function scheduleFor(place: EventPlace): () => PreviewSchedule | undefined {
  const { account } = place
  const session = account.lifetime.sessionMark()
  const { me, token } = account.store.getState()
  const owner = me?.username
  const identity = place.kind === 'p2pRoom' ? place.app.useP2p.getState().me : null
  const current = () =>
    !session.aborted &&
    account.store.getState().token === token &&
    account.store.getState().me?.username === owner &&
    (place.kind === 'hostedServer' ||
      (account.identities.get(place.app.localId) === place.app &&
        place.app.useP2p.getState().me === identity))
  return () => {
    if (place.kind === 'hostedServer' && !connected()) return
    if (!current() || !publicRoom(place)) return
    const held = schedules.get(place)
    if (held?.current()) return held.live
    const live = liveSchedule(place, current)
    schedules.set(place, { current, live })
    return live
  }
}

function liveSchedule(place: EventPlace, current: () => boolean): PreviewSchedule {
  const { account } = place
  const page = roomEvents(place).state
  let previous: PreviewEvent | null = null
  const get = () => {
    const next = current()
      ? nextScheduled(
          page.get().events,
          account.time.now() / 1000,
          id => publicRoom(place, id),
          maskOf(account.store.getState())
        )
      : null
    if (
      next?.channel !== previous?.channel ||
      next?.title !== previous?.title ||
      next?.startsAt !== previous?.startsAt
    )
      previous = next
    return previous
  }
  return {
    get,
    initial: () => null,
    subscribe(changed) {
      if (place.kind === 'hostedServer' && !connected()) return () => {}
      if (!current() || !publicRoom(place)) return () => {}
      let cancel: Cancel | undefined
      const update = () => {
        cancel?.()
        const next = get()
        if (next) {
          const remaining = next.startsAt * 1000 - account.time.now()
          cancel = account.time.after(Math.min(remaining, 2_147_483_647), update)
        }
        changed()
      }
      const off = page.subscribe(update)
      update()
      return () => {
        cancel?.()
        off()
      }
    },
  }
}
