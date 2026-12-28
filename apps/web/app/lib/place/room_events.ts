import { ask, ops, sendTo, type Ask } from '../asks'
import type { RoomEvent } from '../api/gen'
import { peerEventRoom } from '../p2p/room_events'
import { errorText } from '../slices/ctx'
import {
  eventKind,
  readSchedule,
  statusAt,
  type EventDetails,
  type EventKind,
  type EventList,
  type ScheduledStage,
} from '../room_events'
import { eventMember, hostedEventChannel, openHostedEventRoom } from '../room_event_navigation'
import { eventId } from '../room_event_fragment'
import { built, cell, type Live } from './live'
import type { HostedServer, P2pRoom } from './place'

export type EventPlace = HostedServer | P2pRoom
type Page = EventList & { busy: boolean; ready?: boolean; error?: string }
const empty: Page = { busy: false, events: [], manageable: [] }

// Tie every asynchronous result to the account which opened this place, including
// a later page requested after an earlier one finished.
export function eventRequest<T>(place: EventPlace, request: Ask<T>) {
  const { account } = place
  return account.lifetime.live(sendTo(account, request))
}

export function hostedStage(e: RoomEvent): ScheduledStage {
  return {
    id: String(e.id),
    channel: String(e.channel_id),
    kind: e.kind ?? 'stage',
    location: e.kind === 'external' ? e.location : null,
    title: e.title,
    description: e.description,
    starts_at: e.starts_at,
    ends_at: e.ends_at ?? null,
    status:
      e.status === 'live' || e.status === 'scheduled' || e.status === 'ended'
        ? e.status
        : 'cancelled',
    mine: e.mine,
    interested: e.interested,
    canManage: e.can_manage,
  }
}

export function eventRoomKind(place: EventPlace, ch: string): 'text' | 'voice' | undefined {
  const { account } = place
  if (place.kind === 'p2pRoom') {
    const s = place.app.useP2p.getState()
    if (
      place.app.isCurrent() &&
      s.account === account.store.getState().me?.username &&
      peerEventRoom(s, place.room, ch) &&
      place.app.peerVisible(s, place.room, ch)
    )
      return 'voice'
    return undefined
  }
  if (!eventId(ch)) return undefined
  const kind = hostedEventChannel(account, place.server, Number(ch))?.kind
  return kind === 'voice' || kind === 'text' ? kind : undefined
}

export function visibleRoom(place: EventPlace, ch: string, kind?: EventKind): boolean {
  const room = eventRoomKind(place, ch)
  if (!room || kind === undefined) return !!room
  if (place.kind === 'p2pRoom') return kind === 'stage'
  return room === 'voice'
    ? kind === 'voice' || kind === 'stage'
    : kind === 'channel' || kind === 'external'
}

export function roomName(place: EventPlace, ch: string) {
  return place.kind === 'p2pRoom'
    ? place.app.useP2p.getState().servers[place.room]?.channels.find(c => c.id === ch)?.name
    : eventId(ch)
      ? hostedEventChannel(place.account, place.server, Number(ch))?.name
      : undefined
}

function hostedList(
  place: HostedServer,
  { events, manageable, timed }: Awaited<ReturnType<typeof readSchedule>>
): EventList {
  const rooms = new Set(manageable)
  return {
    timed: timed === true,
    events: events.map(e => ({
      ...hostedStage(e),
      canManage:
        e.can_manage && rooms.has(e.channel_id) && (timed === true || eventKind(e) === 'stage'),
    })),
    manageable: manageable
      .map(String)
      .filter(ch => timed === true || eventRoomKind(place, ch) === 'voice'),
  }
}

async function fetchEvents(place: EventPlace, current: () => boolean): Promise<EventList> {
  if (place.kind === 'p2pRoom') return place.app.scheduledStages.list(place.room)
  const { account, server } = place
  const signal = account.lifetime.sessionMark()
  await account.lifetime.live(account.store.getState().discoverChannels(server))
  const schedule = await readSchedule(server, cursor => {
    if (!current()) return null
    return eventRequest(
      place,
      ask.call(ops.server_events, { path: { name: server }, query: { cursor }, signal })
    )
  })
  return hostedList(place, schedule)
}

// A sidebar may have dozens of rooms. All its rows, the stage and the dialog
// share one request and one subscription for this account and server.
const sources = new WeakMap<EventPlace, ReturnType<typeof source>>()
export function roomEvents(place: EventPlace) {
  let held = sources.get(place)
  if (!held) {
    held = source(place)
    sources.set(place, held)
  }
  return held
}

function source(place: EventPlace): {
  state: Live<Page>
  refresh: (clear?: boolean) => Promise<void>
} {
  const { account } = place
  let subscribers = 0
  let revision = 0
  let queued = false
  const page = cell<Page>(empty)
  let stop: (() => void)[] = []
  const refresh = async (clear = false) => {
    const mark = ++revision
    queued = false
    const session = account.lifetime.sessionMark()
    const current = () => mark === revision && !session.aborted
    const s = account.store.getState()
    if (
      !subscribers ||
      (place.kind === 'hostedServer'
        ? !eventMember(s, place.server)
        : !place.app.isCurrent() || !peerEventRoom(place.app.useP2p.getState(), place.room))
    ) {
      page.set(subscribers ? { ...empty, ready: true } : empty)
      return
    }
    page.set({ ...(clear ? empty : page.get()), busy: true, error: undefined })
    try {
      const result = await fetchEvents(place, current)
      if (!current()) return
      page.set({
        events: result.events.filter(e => visibleRoom(place, e.channel, eventKind(e))),
        manageable: result.manageable.filter(ch => visibleRoom(place, ch)),
        timed: result.timed,
        ready: true,
        busy: false,
      })
    } catch (error) {
      if (mark === revision)
        page.set(session.aborted ? empty : { ...empty, error: errorText(error) })
    } finally {
      if (queued && current()) void refresh()
    }
  }
  const state: Live<Page> = {
    get: page.get,
    initial: () => empty,
    subscribe: fn => {
      const off = page.subscribe(fn)
      if (++subscribers === 1) {
        const session = account.lifetime.sessionMark()
        const ended = () => {
          ++revision
          page.set(empty)
        }
        session.addEventListener('abort', ended, { once: true })
        stop = [
          () => session.removeEventListener('abort', ended),
          account.viewing.useViewing.subscribe((s, p) => {
            if (s.revision !== p.revision) void refresh(true)
          }),
        ]
        if (place.kind === 'hostedServer') {
          const name = place.server
          stop.push(
            account.store.subscribe((s, p) => {
              if (
                s.me?.username !== p.me?.username ||
                s.token !== p.token ||
                s.me?.servers !== p.me?.servers ||
                s.me?.is_site_admin !== p.me?.is_site_admin ||
                s.me?.password_temporary !== p.me?.password_temporary ||
                s.me?.protections !== p.me?.protections ||
                s.guest !== p.guest ||
                s.signedOut !== p.signedOut ||
                s.authExpired !== p.authExpired ||
                s.policyPending !== p.policyPending ||
                s.streamer !== p.streamer ||
                s.staffOpen !== p.staffOpen ||
                s.staffAsk !== p.staffAsk ||
                s.staffShut !== p.staffShut ||
                s.servers[name]?.gate !== p.servers[name]?.gate ||
                s.settings.room_events !== p.settings.room_events ||
                s.channelLabelEpoch !== p.channelLabelEpoch ||
                s.channelLabelEpochs[name] !== p.channelLabelEpochs[name] ||
                s.servers[name]?.channels !== p.servers[name]?.channels ||
                s.servers[name]?.my_role_ids !== p.servers[name]?.my_role_ids ||
                s.servers[name]?.my_perms !== p.servers[name]?.my_perms
              )
                void refresh(true)
              else if (
                s.roomEventsRev[name] !== p.roomEventsRev[name] ||
                (s.wsStatus !== p.wsStatus && s.wsStatus === 'green')
              )
                void refresh()
            })
          )
        } else {
          stop.push(
            place.app.useP2p.subscribe((s, p) => {
              const a = s.servers[place.room],
                b = p.servers[place.room]
              const changed =
                a?.me !== b?.me ||
                a?.awaitingAcl !== b?.awaitingAcl ||
                s.account !== p.account ||
                s.me !== p.me ||
                s.reader !== p.reader ||
                s.enabled !== p.enabled ||
                s.elsewhere !== p.elsewhere ||
                (a?.channels !== b?.channels &&
                  (page.get().events.some(e => !visibleRoom(place, e.channel)) ||
                    page.get().manageable.some(ch => !visibleRoom(place, ch))))
              if (changed) void refresh(true)
              else if (a?.seq !== b?.seq) {
                // Every message advances seq. A busy room still needs to
                // finish its current read and publish a usable schedule.
                if (page.get().busy) queued = true
                else void refresh()
              }
            })
          )
        }
        void refresh()
      }
      return () => {
        off()
        if (--subscribers === 0) {
          stop.forEach(cancel => cancel())
          stop = []
          ++revision
          page.set(empty)
        }
      }
    },
  }
  return { state, refresh }
}

// Home shows each peer schedule as it becomes available. Share the room's
// live source with its dialog so changing a local reminder updates both.
export function peerSchedules(
  places: P2pRoom[]
): Live<{ place: P2pRoom; event: ScheduledStage }[]> {
  const pages = places.map(place => roomEvents(place).state)
  const initial: { place: P2pRoom; event: ScheduledStage }[] = []
  return {
    initial: () => initial,
    get: built(
      () => pages.map(page => page.get().events),
      groups => groups.flatMap((events, i) => events.map(event => ({ place: places[i], event })))
    ),
    subscribe: changed => {
      const stops = pages.map(page => page.subscribe(changed))
      return () => stops.forEach(stop => stop())
    },
  }
}

export function upcoming(list: EventList, now: number, channel?: string) {
  return list.events.flatMap(event => {
    if (channel && event.channel !== channel) return []
    const status = statusAt(event, now)
    if (status !== 'live' && status !== 'scheduled') return []
    return [event.status === status ? event : { ...event, status }]
  })
}

export function openEvents(place: EventPlace, channel?: string) {
  place.account.store.getState().openDialog({ kind: 'room_events', place, channel })
}
export function openRoom(place: EventPlace, ch: string) {
  if (!visibleRoom(place, ch)) return
  if (place.kind === 'hostedServer')
    return openHostedEventRoom(place.account, place.server, Number(ch))
  else {
    place.account.identities.show(place.app)
    return place.app.p2pServer.open(place.room, ch, () => visibleRoom(place, ch))
  }
}

export function joinedRoom(place: EventPlace, ch: string) {
  if (place.kind === 'hostedServer') {
    const seat = place.account.store.getState().voice
    return seat?.server === place.server && seat.channelId === Number(ch)
  }
  const seat = place.app.useP2p.getState().voice
  return seat?.room === place.room && seat.ch === ch
}

// Opening a schedule or following an alert never claims the microphone.
// Only the explicit Join room action goes through the existing call guard.
export async function joinEventRoom(place: EventPlace, ch: string) {
  if (eventRoomKind(place, ch) !== 'voice') throw new Error('This room is unavailable.')
  const { account } = place
  if (place.kind === 'hostedServer')
    await account.lifetime.live(account.store.getState().joinVoice(place.server, Number(ch)))
  else {
    account.identities.show(place.app)
    await account.lifetime.live(place.app.p2pVoice.join(place.room, ch))
  }
  return joinedRoom(place, ch)
}

// The server checks every write. If a subscribed schedule has already lost
// access or changed since the dialog rendered, do not send the stale action.
async function sendManaged<T>(
  place: HostedServer,
  ch: string,
  kind: EventKind,
  id: string | undefined,
  request: Ask<T>,
  repeating = false
) {
  const needsTimed = kind !== 'stage' || repeating
  const cached = sources.get(place)?.state.get()
  let page: EventList
  if (cached && cached !== empty) {
    if (!cached.ready || (needsTimed && cached.busy))
      throw new Error('Wait for the schedule to finish loading.')
    page = cached
  } else {
    if (!needsTimed) return eventRequest(place, request)
    // Older servers can accept the same POST and ignore unknown fields.
    // A direct caller with no open schedule must first check this channel.
    const signal = place.account.lifetime.sessionMark()
    const channel = Number(ch)
    const schedule = await readSchedule(
      place.server,
      cursor => {
        if (signal.aborted || !visibleRoom(place, ch, kind)) return null
        return eventRequest(
          place,
          ask.call(ops.channel_events, { path: { id: channel }, query: { cursor }, signal })
        )
      },
      channel
    )
    if (
      signal.aborted ||
      !visibleRoom(place, ch, kind) ||
      sources.get(place)?.state.get() !== cached
    )
      throw new Error('This room is unavailable.')
    page = hostedList(place, schedule)
  }
  if (needsTimed && page.timed !== true)
    throw new Error('This server only supports individual stage events.')
  if (
    !page.manageable.includes(ch) ||
    (id !== undefined &&
      !page.events.some(
        row => row.id === id && row.channel === ch && eventKind(row) === kind && row.canManage
      ))
  )
    throw new Error('This event has changed. Open the schedule again.')
  return eventRequest(place, request)
}

export async function saveEvent(place: EventPlace, ch: string, details: EventDetails, id?: string) {
  const kind = eventKind(details)
  if (!visibleRoom(place, ch, kind)) throw new Error('This room is unavailable.')
  if (place.kind === 'p2pRoom') {
    if (details.repeat_starts?.length) throw new Error('Peer stages do not repeat.')
    await place.app.scheduledStages.write(
      place.room,
      id ? { action: 'edit', ch, id, details } : { action: 'create', ch, details }
    )
  } else {
    const { title, description, starts_at, ends_at } = details
    const fields = {
      title,
      description,
      starts_at,
      ends_at,
      ...(kind === 'external' ? { location: details.location } : {}),
    }
    if (id !== undefined) {
      if (!eventId(id)) throw new Error('This event is unavailable.')
      await sendManaged(
        place,
        ch,
        kind,
        id,
        ask.call(ops.edit_event, { path: { id: Number(id) }, body: fields })
      )
    } else {
      const body = {
        ...fields,
        ...(kind !== 'stage' ? { kind } : {}),
        ...(details.repeat_starts?.length ? { repeat_starts: details.repeat_starts } : {}),
      }
      await sendManaged(
        place,
        ch,
        kind,
        undefined,
        ask.call(ops.create_event, { path: { id: Number(ch) }, body }),
        !!body.repeat_starts
      )
    }
  }
  await roomEvents(place).refresh()
}

export async function changeEvent(
  place: EventPlace,
  e: ScheduledStage,
  action: 'cancel' | 'start' | 'end' | 'interest',
  notify: 'interested' | 'none' | 'everyone' = 'interested'
) {
  const ch = e.channel
  const kind = eventKind(e)
  if (!visibleRoom(place, ch, kind)) throw new Error('This room is unavailable.')
  if (place.kind === 'p2pRoom') {
    const book = place.app.scheduledStages
    if (action === 'interest') book.interest(place.room, ch, e.id, !e.mine)
    else await book.write(place.room, { action, ch, id: e.id })
  } else {
    if (!eventId(e.id)) throw new Error('This event is unavailable.')
    if (action !== 'interest' && !e.canManage)
      throw new Error('Only moderators can change this event.')
    const manage = <T>(request: Ask<T>) => sendManaged(place, ch, kind, e.id, request)
    const id = Number(e.id)
    const path = { id: Number(ch) }
    if (kind !== 'stage' && (action === 'start' || action === 'end')) {
      const body = { status: action === 'start' ? 'live' : 'ended' }
      await manage(ask.call(ops.edit_event, { path: { id }, body }))
    } else if (action === 'start')
      await manage(ask.call(ops.start_event, { path, body: { event_id: id, notify } }))
    else if (action === 'end') {
      const stage = place.account.store.getState().voiceStage[path.id]
      if (stage?.live && stage.event_id !== id)
        throw new Error('A different stage is live here. Open it again.')
      await manage(ask.call(ops.end_event, { path }))
    } else if (action === 'cancel') await manage(ask.call(ops.cancel_event, { path: { id } }))
    else {
      await eventRequest(
        place,
        ask.call(e.mine ? ops.stop_notifying : ops.notify_me, { path: { id } })
      )
      place.account.store.setState(s => ({
        roomEventsRev: {
          ...s.roomEventsRev,
          [place.server]: (s.roomEventsRev[place.server] ?? 0) + 1,
        },
      }))
      return
    }
  }
  await roomEvents(place).refresh()
}
