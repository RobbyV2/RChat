import { ops, type DmLink } from '../api/gen'
import { operation, sendTo } from '../asks'
import type { AccountSession } from '../client/session'
import { parsePlaceLink, placeLinkPath, type PlaceTarget } from '../message_links'
import { rank } from '../palette'
import type { P2pApp } from '../p2p/app/runtime'
import { displayName } from '../p2p/contacts'
import { ownsP2pServer } from '../p2p/server/types'
import { addressOf, revealsChannel, revealsPlace } from '../place_locations'
import { peerPlaceLabel } from '../place_link_pill'
import { plainLine } from '../replies'
import { serverNames } from '../selectors'
import { pageThreads } from '../thread_list'
import type { View } from '../view'
import { channelTarget } from '../viewing'
import { hostedChannelLinks } from './channel_links'
import { hostedSwitches, roomSwitches } from './features'

type Destination = Exclude<PlaceTarget, { kind: 'message' }>
export interface LinkChoice {
  target: Destination
  id: string
  title: string
  subtitle: string
  kind: 'Server' | 'Channel' | 'Voice channel' | 'Direct message' | 'Thread'
  own: boolean
  threads: boolean
}

function choice(
  target: Destination,
  title: string,
  kind: LinkChoice['kind'],
  subtitle = '',
  own = false,
  threads = false
): LinkChoice {
  return { target, id: placeLinkPath(target), title, subtitle, kind, own, threads }
}

const ranked = (items: LinkChoice[], query: string, limit: number) =>
  rank(items, query.trim(), {}, 0)
    .slice(0, limit)
    .map(row => row.item)
const threadTitle = (text: string, forwarded: boolean) =>
  forwarded ? 'Forwarded message' : plainLine(text).slice(0, 120) || 'Thread'

function hostedHasThreads(account: AccountSession, view: View) {
  const s = account.store.getState()
  if (view.kind === 'dm') return !!hostedSwitches(s, null).part('dm_threads')
  const ch = s.servers[view.server]?.channels.find(c => c.id === view.channelId)
  return (
    (!ch ||
      !!account.viewing.canView(
        channelTarget(s.me?.username ?? null, 'instance', view.server, ch, account.conn)
      )) &&
    !!hostedSwitches(s, view.server, view.channelId).part('threads')
  )
}

export type FindLinkChoices = (query: string, signal: AbortSignal) => Promise<LinkChoice[]>

export function hostedLinkChoices(account: AccountSession): FindLinkChoices {
  const s = account.store.getState()
  if (!s.me && !s.guest) return async () => []
  const current = s.view?.kind === 'channel' ? s.view.server : null
  const memberServers = new Map(s.me?.servers.map(v => [v.name, v]))
  const local = serverNames(s).map(server => {
    const row = memberServers.get(server)
    return choice(
      { kind: 'server', server },
      row?.display_name ?? s.guestNames[server] ?? server,
      'Server',
      '',
      row?.creator === s.me?.username && !!s.me
    )
  })
  const openDms = s.dms.filter(d => !d.closed && !Object.hasOwn(s.blocked, d.other.username))
  const dmChoice = (dm: DmLink) => {
    const view = { kind: 'dm' as const, dmId: dm.dm_id }
    return choice(
      view,
      dm.display_name,
      'Direct message',
      '@' + dm.username,
      dm.username === s.me?.username,
      hostedHasThreads(account, view)
    )
  }
  local.push(
    ...openDms.map(dm =>
      dmChoice({ dm_id: dm.id, username: dm.other.username, display_name: dm.other.display_name })
    )
  )
  const homes = new Map<string, { view: View; title: string }>()
  for (const [server, details] of Object.entries(s.servers)) {
    for (const ch of details.channels)
      homes.set('c' + ch.id, {
        view: { kind: 'channel', channelId: ch.id, server },
        title: ch.name,
      })
  }
  for (const dm of openDms)
    homes.set('d' + dm.id, { view: { kind: 'dm', dmId: dm.id }, title: dm.other.display_name })
  for (const [key, rows] of Object.entries(s.messages)) {
    const home = homes.get(key)
    if (!home || !hostedHasThreads(account, home.view)) continue
    for (const m of rows) {
      if (
        m.thread_root_id === null &&
        m.reply_count > 0 &&
        !Object.hasOwn(s.blocked, m.author.username)
      ) {
        local.push(
          choice(
            { kind: 'thread', place: home.view, root: m.id },
            threadTitle(m.content, !!m.forward),
            'Thread',
            home.title
          )
        )
      }
    }
  }
  const findChannels = hostedChannelLinks(account, current).get()
  return async (query, signal) => {
    const candidates = ranked(local, query, 10)
    const [channels, direct, verified] = await Promise.all([
      findChannels(query, signal),
      s.me && s.dmsMore && query.trim()
        ? sendTo(account, operation(ops.suggest_dm_links, { body: { query }, signal }))
        : [],
      candidates.length
        ? sendTo(
            account,
            operation(ops.place_locations, {
              body: candidates.flatMap(c =>
                c.target.kind === 'peer'
                  ? []
                  : [addressOf(c.target, revealsPlace(account, c.target))]
              ),
              signal,
            })
          )
        : [],
    ])
    const allowed = candidates.flatMap((c, i) => {
      const found = verified[i]
      if (!found) return []
      if (c.target.kind === 'thread') {
        if (!found.message) return []
        return [{ ...c, title: threadTitle(found.message.content, found.message.forwarded) }]
      }
      return [c]
    })
    for (const row of channels) {
      const target = parsePlaceLink(row.href, [account.shareOrigin])
      if (target?.kind !== 'channel') continue
      const readable = !row.sensitive || revealsChannel(account, target)
      allowed.push(
        choice(
          target,
          row.name,
          row.voice ? 'Voice channel' : 'Channel',
          row.server ?? s.servers[target.server]?.display_name ?? target.server,
          row.own,
          !row.voice && readable && hostedHasThreads(account, target)
        )
      )
    }
    const byPlace = new Map(allowed.map(item => [item.id, item]))
    for (const dm of direct) {
      if (Object.hasOwn(account.store.getState().blocked, dm.username)) continue
      const row = dmChoice(dm)
      byPlace.set(row.id, row)
    }
    return ranked([...byPlace.values()], query, 20)
  }
}

export function peerLinkChoices(app: P2pApp): FindLinkChoices {
  const s = app.useP2p.getState()
  if (!s.enabled || !s.me || !app.isCurrent()) return async () => []
  const rows: LinkChoice[] = []
  const local = (room: string, ch: string | null, event: string | null = null) => ({
    kind: 'peer' as const,
    room,
    ch,
    event,
    ...(event ? { thread: true as const } : {}),
  })
  for (const room of Object.values(s.servers)) {
    if (room.me !== 'join' || room.awaitingAcl) continue
    const own = ownsP2pServer(room, s.me)
    rows.push(choice(local(room.id, null), room.name, 'Server', '', own))
    for (const ch of room.channels) {
      if (ch.gone) continue
      rows.push(
        choice(
          local(room.id, ch.id),
          ch.name,
          ch.kind === 'voice' ? 'Voice channel' : 'Channel',
          room.name,
          own,
          ch.kind !== 'voice' &&
            app.peerVisible(s, room.id, ch.id) &&
            !!roomSwitches(room, app.owner.store.getState().settings, ch.id).part('threads')
        )
      )
    }
  }
  for (const room of Object.values(s.rooms)) {
    const person = s.contacts.find(c => c.ik === room.peer)
    if (person?.state === 'blocked') continue
    rows.push(
      choice(
        local(room.id, null),
        person ? displayName(person) : 'Contact',
        'Direct message',
        '',
        false,
        !!hostedSwitches(app.owner.store.getState(), null).part('dm_threads')
      )
    )
  }
  const chat = s.chat
  const parent =
    chat && rows.find(r => r.id === placeLinkPath(local(chat.room, chat.ch ?? null)) && r.threads)
  if (chat && parent)
    for (const m of chat.messages) {
      if ((m.replies ?? 0) > 0)
        rows.push(
          choice(
            local(chat.room, chat.ch ?? null, m.id),
            threadTitle(m.body, !!m.fwd),
            'Thread',
            parent.title
          )
        )
    }
  return async query => (app.isCurrent() ? ranked(rows, query, 24) : [])
}

export async function linkThreads(
  account: AccountSession,
  app: P2pApp | null,
  parent: LinkChoice,
  query: string,
  cursor: string | null,
  signal: AbortSignal
): Promise<{ rows: LinkChoice[]; next: string | null }> {
  const target = parent.target
  const empty = { rows: [], next: null }
  if (!parent.threads) return empty
  if (target.kind === 'peer') {
    if (!app || !app.isCurrent()) return empty
    const all = await app.p2pThread.list({ room: target.room, ch: target.ch })
    if (signal.aborted || !app.isCurrent()) return empty
    const page = pageThreads(
      all.map(t => ({
        ...t,
        id: t.root.id,
        text: threadTitle(t.root.body, !!t.root.fwd),
        names: [],
      })),
      query,
      cursor
    )
    return {
      rows: page.items.map(t =>
        choice({ ...target, event: t.id, thread: true }, t.text, 'Thread', parent.title)
      ),
      next: page.next,
    }
  }
  if ((target.kind !== 'channel' && target.kind !== 'dm') || !hostedHasThreads(account, target))
    return empty
  const [access] = await sendTo(
    account,
    operation(ops.place_locations, { body: [addressOf(target, false)], signal })
  )
  if (
    !access ||
    (target.kind === 'channel' &&
      access.room.kind === 'channel' &&
      access.room.sensitive &&
      !revealsChannel(account, target))
  )
    return empty
  const q = { q: query, cursor }
  const page =
    target.kind === 'dm'
      ? await sendTo(
          account,
          operation(ops.dm_threads, { path: { id: target.dmId }, query: q, signal })
        )
      : await sendTo(
          account,
          operation(ops.channel_threads, { path: { id: target.channelId }, query: q, signal })
        )
  return {
    rows: page.items
      .filter(t => !Object.hasOwn(account.store.getState().blocked, t.root.author.username))
      .map(t =>
        choice(
          { kind: 'thread', place: target, root: t.root.id },
          threadTitle(t.root.content, !!t.root.forward),
          'Thread',
          parent.title
        )
      ),
    next: page.next,
  }
}

export async function mayInsertChoice(
  account: AccountSession,
  app: P2pApp | null,
  { target }: LinkChoice,
  signal: AbortSignal
) {
  if (target.kind === 'peer') {
    if (!app?.isCurrent()) return false
    const held = target.event ? await app.locateEvent(target.event) : null
    const s = app.useP2p.getState()
    const room = s.servers[target.room]
    const dm = s.rooms[target.room]
    if (dm && s.contacts.some(c => c.ik === dm.peer && c.state === 'blocked')) return false
    if (target.thread && target.ch && !app.peerVisible(s, target.room, target.ch)) return false
    if (
      room &&
      (room.me !== 'join' ||
        room.awaitingAcl ||
        (target.ch && !room.channels.some(ch => ch.id === target.ch && !ch.gone)))
    )
      return false
    return !signal.aborted && app.isCurrent() && !!peerPlaceLabel(s, target, held)
  }
  const [answer] = await sendTo(
    account,
    operation(ops.place_locations, {
      body: [addressOf(target, revealsPlace(account, target))],
      signal,
    })
  )
  if (!answer || signal.aborted) return false
  if (target.kind === 'thread' && answer.room.kind === 'channel' && answer.room.sensitive)
    return revealsPlace(account, target)
  return true
}
