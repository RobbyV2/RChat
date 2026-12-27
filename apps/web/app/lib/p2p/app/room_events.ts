import { isRecord } from '../../bytes'
import { resumeAfter } from '../../platform/background'
import { time } from '../../platform/time'
import { allowsAlert, pingToast, resolve } from '../../notify'
import { EVENT_GRACE, stageNotice, type EventList } from '../../room_events'
import { jsonObject, jsonOr } from '../../schema'
import { canReadSharedStorage, readLocal, writeLocal } from '../../settings'
import {
  eventKey,
  peerEventRoom,
  reminderFor,
  type EventWrite,
  type LocalInterest,
  type PeerEventChange,
} from '../room_events'
import type { IdentityScope, P2pParts } from './scope'

// Only this identity's writer runs the reminders. Nothing about who opted in
// is written to signed content or sent to another member.
export function peerRoomEvents(
  scope: IdentityScope,
  parts: Pick<P2pParts, 'store' | 'viewing'>,
  open: (room: string, ch: string) => void,
  channelScope: (room: string, ch: string) => import('../../notify').NotifyScope
) {
  const { useP2p, p2pHost } = parts.store
  const current = (room: string, ch: string) => {
    const s = useP2p.getState()
    return (
      peerEventRoom(s, room, ch) &&
      scope.current(s.account ?? undefined) &&
      parts.viewing.peerVisible(s, room, ch)
    )
  }
  const storageKey = () => {
    const { account, me } = useP2p.getState()
    return (
      'rchat_room_events:' + JSON.stringify([scope.owner.conn.origin, account, scope.localId, me])
    )
  }
  // A full device can still show an already requested reminder. Keep its
  // delivery stamp until it can be saved, so a retry won't ring twice.
  let unsaved: Map<string, LocalInterest> | null = null
  const load = () => {
    if (unsaved) return new Map(unsaved)
    const result = new Map<string, LocalInterest>()
    for (const [key, value] of Object.entries(jsonOr(readLocal(storageKey()), jsonObject, {}))) {
      if (isRecord(value) && key.split('/').length === 3)
        result.set(key, {
          due: typeof value.due === 'number' ? value.due : undefined,
          live: typeof value.live === 'string' ? value.live : undefined,
        })
    }
    return result
  }
  const save = (all: Map<string, LocalInterest>) => {
    if (
      !canReadSharedStorage() ||
      !writeLocal(storageKey(), all.size ? JSON.stringify(Object.fromEntries(all)) : null)
    )
      return false
    unsaved = null
    return true
  }

  const list = async (room: string): Promise<EventList> => {
    const sv = parts.store.servers
    if (!sv) throw new Error('Open the tab where P2P is running.')
    const identity = storageKey()
    const page = await sv.roomEvents.list(room)
    if (sv !== parts.store.servers || identity !== storageKey() || !scope.current())
      throw new Error('Identity changed.')
    const all = load()
    const manageable = page.manageable.filter(ch => current(room, ch))
    return {
      manageable,
      events: page.events
        .filter(e => current(room, e.ch) && (e.status === 'scheduled' || e.status === 'live'))
        .map(e => ({
          id: e.id,
          channel: e.ch,
          title: e.title,
          description: e.desc,
          starts_at: e.starts,
          ends_at: e.ends ?? null,
          status: e.status,
          canManage: manageable.includes(e.ch),
          mine: all.has(room + '/' + eventKey(e)),
          interested: null,
        })),
    }
  }

  const write = async (room: string, change: PeerEventChange) => {
    const sv = parts.store.servers
    if (!sv) throw new Error('Open the tab where P2P is running.')
    const identity = storageKey()
    await sv.roomEvents.write(room, change, () => {
      const seat = useP2p.getState().voice
      return (
        identity === storageKey() &&
        parts.store.servers === sv &&
        current(room, change.ch) &&
        (change.action !== 'start' || (seat?.room === room && seat.ch === change.ch))
      )
    })
  }

  const ring = (room: string, e: EventWrite, what: 'due' | 'started') => {
    const prefs = p2pHost.prefs()
    const now = time().now()
    if (!allowsAlert(prefs, null, now) || !pingToast(resolve(prefs, channelScope(room, e.ch), now)))
      return
    const server = useP2p.getState().servers[room]
    const identity = storageKey()
    p2pHost.alert({
      key: 'event:' + room + '/' + eventKey(e),
      actor: null,
      name: stageNotice(what),
      server: server.name,
      channel: server.channels.find(c => c.id === e.ch)?.name ?? null,
      body: e.title,
      message: false,
      action: '',
      dm: false,
      generic: 'Room event',
      go: () => {
        if (identity === storageKey() && current(room, e.ch)) open(room, e.ch)
      },
    })
  }

  // A busy server must not continually cancel another server's timer or
  // leave several log scans running in parallel for the same server.
  type Job = { timer?: () => void; running: boolean; again: boolean }
  const jobs = new Map<string, Job>()
  let retry: (() => void) | undefined
  const stop = (room: string) => {
    jobs.get(room)?.timer?.()
    jobs.delete(room)
  }
  const reset = () => {
    for (const room of jobs.keys()) stop(room)
    retry?.()
    retry = undefined
    unsaved = null
  }
  const retryStorage = () => {
    retry ??= time().after(30000, () => {
      retry = undefined
      if (!scope.current()) return
      if (unsaved && !save(unsaved)) retryStorage()
      refresh()
    })
  }
  async function check(room: string, rereading = false) {
    const sv = parts.store.servers
    const state = useP2p.getState()
    if (
      !sv ||
      !state.me ||
      !state.enabled ||
      state.reader ||
      state.elsewhere ||
      !scope.current() ||
      state.servers[room]?.me !== 'join'
    )
      return stop(room)
    const job: Job = jobs.get(room) ?? { running: false, again: false }
    if (job.running) {
      job.again = true
      return
    }
    job.timer?.()
    job.running = true
    jobs.set(room, job)
    const identity = storageKey()
    const page = await sv.roomEvents.list(room).catch(() => null)
    if (jobs.get(room) !== job) return
    if (identity !== storageKey() || sv !== parts.store.servers || !scope.current())
      return stop(room)
    job.running = false
    // A move or cancellation may have arrived while we were reading. Read
    // again once before delivery, without starving a continually active room.
    if (job.again && !rereading) {
      job.again = false
      return void check(room, true)
    }
    let next = Infinity
    if (!page || (!unsaved && !canReadSharedStorage())) next = time().now() + 30000
    else {
      // Other rooms and the Notify me button can write during the await.
      const all = load()
      const alerts: [EventWrite, 'started' | 'due'][] = []
      let changed = false
      for (const e of page.events) {
        const key = room + '/' + eventKey(e)
        const previous = all.get(key)
        if (!previous || !current(room, e.ch)) continue
        const now = time().now()
        const fire = reminderFor(e, previous, Math.floor(now / 1000))
        if (fire?.kind === 'remove') {
          changed = all.delete(key) || changed
          continue
        } else if (fire) {
          all.set(key, fire.next)
          changed = true
          alerts.push([e, fire.kind])
        }
        if (e.status === 'scheduled') {
          const start = e.starts * 1000
          next = Math.min(next, start > now ? start : start + EVENT_GRACE * 1000)
        }
      }
      if (changed && !save(all)) {
        unsaved = all
        retryStorage()
      }
      if (changed && ![...all.keys()].some(k => k.startsWith(room + '/'))) return stop(room)
      for (const [e, what] of alerts) {
        if (jobs.get(room) === job && current(room, e.ch)) ring(room, e, what)
      }
    }
    if (jobs.get(room) !== job) return
    if (job.again) {
      job.again = false
      return void check(room, true)
    }
    if (Number.isFinite(next))
      job.timer = time().after(
        Math.max(1, Math.min(2147483647, next - time().now())),
        () => void check(room)
      )
  }

  function refresh() {
    const s = useP2p.getState()
    if (!s.me || !s.enabled || s.reader || s.elsewhere || !scope.current()) return
    if (!unsaved && !canReadSharedStorage()) return retryStorage()
    const rooms = new Set([...load().keys()].map(key => key.split('/')[0]))
    for (const room of jobs.keys()) if (!rooms.has(room)) stop(room)
    for (const room of rooms) void check(room)
  }

  const interest = (room: string, ch: string, id: string, on: boolean) => {
    if (!current(room, ch)) throw new Error('This room is unavailable.')
    const all = load()
    const key = room + '/' + ch + '/' + id
    if (on) all.set(key, all.get(key) ?? {})
    else all.delete(key)
    if (!save(all)) throw new Error('Could not save the reminder on this device.')
    stop(room)
    if ([...all.keys()].some(k => k.startsWith(room + '/'))) void check(room)
  }
  scope.onDispose(
    useP2p.subscribe((s, prev) => {
      if (
        s.me !== prev.me ||
        s.account !== prev.account ||
        s.reader !== prev.reader ||
        s.enabled !== prev.enabled ||
        s.elsewhere !== prev.elsewhere
      ) {
        reset()
        refresh()
      } else if (s.servers !== prev.servers) {
        for (const room of jobs.keys()) {
          const v = s.servers[room]
          if (v?.me !== 'join') stop(room)
          else if (v.seq !== prev.servers[room]?.seq) void check(room)
        }
        if (
          Object.values(s.servers).some(v => v.me === 'join' && prev.servers[v.id]?.me !== 'join')
        )
          refresh()
      }
    })
  )
  scope.onDispose(
    scope.owner.viewing.useViewing.subscribe((s, p) => {
      if (s.revision !== p.revision) refresh()
    })
  )
  if (typeof document !== 'undefined' && typeof document.addEventListener === 'function')
    scope.onDispose(resumeAfter(0, refresh, time().now))
  scope.onReset(reset)
  scope.onDispose(reset)
  return { list, write, interest }
}
