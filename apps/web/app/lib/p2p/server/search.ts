import * as views from './views'
import { validVoiceLimit } from '../../voice_capacity'
import { registeredSwitches } from '../../features/parts'
import { bit, hasBit } from '../../perms'
import { RULES_NEXT, rulesOf, visitorVoice } from '../acl/rules'
import { guestModOf } from '../guest_mod'
import { parseVisitors } from '../visitors'
import type { PackedRec } from '../acl_room'
import type { EventRecord } from '../db'
import {
  can,
  canBypassVoiceLimit,
  chanFactsOf,
  channelMaskOf,
  channelOf,
  isOwner,
  isShortId,
  membershipOf,
  P,
} from '../state'
import type { VoiceRights } from '../voice'
import { answer, core, type SearchScan } from '../core_load'
import { candidates, matches, words } from '../search'
import { narrows, type Facts } from '../../search_query'
import type { P2pMessage } from '../dm'
import { switchesIn } from './switches'
import type { ServerCtx } from './context'
import type { SearchQuery, SearchHit } from './types'

const NOBODY: ReadonlySet<string> = new Set()

// What a stored message shows to the search operators; names mean the keys `people` gives.
const peerFacts = (
  m: P2pMessage,
  text: string,
  people: (name: string) => ReadonlySet<string> = () => NOBODY
): Facts => ({
  text,
  by: name => people(name).has(m.sender),
  mentions: name => m.mentions.some(ik => people(name).has(ik)),
  mimes: (m.fwd?.att ?? m.att).map(a => a.mime),
  pinned: m.pinned !== null,
  poll: !!m.poll,
})

// Messages stored here (thread replies too) that show and match, newest first: one page of at
// most `page` (`search.page`) below `cursor` (a sort key). `next` when more may follow.
// A query without letters or digits ("!!!") looks for that text in what shows.
export async function search(
  cx: ServerCtx,
  q: SearchQuery,
  cursor: string | null = null,
  page: number = cx.local.search.page
) {
  const lim = cx.local.search
  const query = words(q.q, lim)
  const max = query.length ? lim.pool : lim.scan
  const { from, ch, hasFile, beforeTs, afterTs } = q
  const filter = new (core().SearchScan)(
    max,
    JSON.stringify({ from, ch, hasFile, beforeTs, afterTs })
  )
  try {
    return await searchPage(cx, q, query, filter, max, cursor, page)
  } finally {
    filter.free()
  }
}

async function searchPage(
  cx: ServerCtx,
  q: SearchQuery,
  query: readonly string[],
  filter: SearchScan,
  max: number,
  cursor: string | null,
  page: number
) {
  const lim = cx.local.search
  const literal = !query.length && q.q.trim() ? q.q.trim().toLowerCase() : null
  const rooms = [...cx.rooms.values()]
    .filter(r => !r.invite && !cx.readOnly(r.id) && (q.room === null || r.id === q.room))
    .map(r => r.id)
    .filter(room => switchesIn(cx, room, q.ch).part('message_search') !== null)
  // A fresh snapshot for each batch and the final answer: signed changes can arrive between reads.
  const searchableChannels = () => {
    const known = new Map<string, boolean>()
    return (room: string, ch: string) => {
      const key = room + '/' + ch
      let on = known.get(key)
      if (on === undefined) {
        on =
          !cx.readOnly(room) &&
          isChannel(cx, room, ch) &&
          views.canViewCh(cx, room, ch) &&
          switchesIn(cx, room, ch).part('message_search') !== null
        known.set(key, on)
      }
      return on && q.visible?.(room, ch) !== false
    }
  }
  // A transferred copy: its archive only.
  const keeps = new Map<string, (r: EventRecord) => boolean>()
  for (const room of rooms)
    if (cx.sumOf(room).upgraded) {
      const keep = await views.archiveKeep(cx, room, cx.rooms.get(room)?.next)
      if (keep) keeps.set(room, keep)
    }
  const { pool, capped: more0 } = await searchPool(cx, q, query, rooms, cursor, filter, max)
  const scan = pool.slice(0, lim.scan)
  let capped = more0 || pool.length > scan.length
  const hits: SearchHit[] = []
  let last: string | null = null
  let i = 0
  while (i < scan.length && hits.length < page) {
    const chunk = scan.slice(i, i + cx.local.server.searchChunk)
    const recs = new Map<string, EventRecord>()
    const allowed = searchableChannels()
    for (const x of chunk) {
      const r = await cx.db.get('events', x.id)
      if (!r || r.room !== x.room || r.type !== 'msg' || !r.chan || r.purged || r.redacted) continue
      if (!filter.allows(r.chan, r.sender, !!r.atts?.length, r.effTs)) continue
      if (!allowed(r.room, r.chan)) continue
      const keep = keeps.get(r.room)
      if (keep && !keep(r)) continue
      recs.set(r.id, r)
    }
    const shown = new Map<string, P2pMessage>()
    for (const room of new Set([...recs.values()].map(r => r.room)))
      for (const m of await views.rows(
        cx,
        room,
        [...recs.values()].filter(r => r.room === room)
      ))
        shown.set(m.id, m)
    for (const x of chunk) {
      i++
      last = x.sk
      const m = shown.get(x.id)
      const r = recs.get(x.id)
      const text = m ? (m.fwd ? m.fwd.body : m.body) : ''
      if (!m || !r || m.unavailable) continue
      if (literal ? !text.toLowerCase().includes(literal) : !matches(text, query, lim)) continue
      if (q.narrow && !narrows(q.narrow, peerFacts(m, text, q.people))) continue
      hits.push({ room: r.room, ch: r.chan as string, thread: m.thread ?? null, m })
      if (hits.length >= page) break
    }
  }
  capped ||= i < scan.length
  const visible = searchableChannels()
  return {
    hits: hits.filter(
      h =>
        (h.m.expiresAt === undefined || h.m.expiresAt * 1000 > cx.clock.now()) &&
        visible(h.room, h.ch)
    ),
    next: capped ? last : null,
  }
}

async function searchPool(
  cx: ServerCtx,
  q: SearchQuery,
  query: readonly string[],
  rooms: readonly string[],
  cursor: string | null,
  filter: SearchScan,
  max: number
) {
  const now = cx.clock.now()
  const key = JSON.stringify([query, q.from, rooms])
  const c = cx.searchCache
  const lim = cx.local.search
  if (query.length && cursor !== null && c?.key === key && now - c.at < lim.poolMs) {
    const pool = c.pool.filter(x => x.sk < cursor)
    if (pool.length || !c.capped) return { pool, capped: c.capped }
  }
  for (const room of rooms) {
    if (query.length) {
      const got = await candidates(cx.db, room, query, cursor, max, lim.exact)
      filter.merge(JSON.stringify(got.list), got.more)
    } else await recent(cx, room, q, cursor, max, filter)
  }
  const [kept, capped] = answer<[{ room: string; id: string; sk: string }[], boolean]>(
    filter.take()
  )
  if (query.length) cx.searchCache = { key, at: now, pool: kept, capped }
  return { pool: kept, capped }
}

// Newest messages of a room below `before` without words to look for: by author when the query
// names authors, else every message.
async function recent(
  cx: ServerCtx,
  room: string,
  q: SearchQuery,
  before: string | null,
  max: number,
  filter: SearchScan
) {
  const scan = async (index: 'room_type_sort' | 'room_sender_sort', key: string) => {
    let cursor = await cx.db
      .transaction('events')
      .store.index(index)
      .openCursor(
        IDBKeyRange.bound([room, key, ''], [room, key, before ?? '￿'], false, !!before),
        'prev'
      )
    let n = 0
    while (cursor && n < max + 1) {
      const r = cursor.value
      if (r.type === 'msg') {
        filter.recent(room, r.id, r.sortKey)
        n += 1
      }
      cursor = await cursor.continue()
    }
  }
  if (q.from) for (const ik of new Set(q.from)) await scan('room_sender_sort', ik)
  else await scan('room_type_sort', 'msg')
}

// Whether a channel id is one of the room's live text channels.
export function isChannel(cx: ServerCtx, room: string, ch: string) {
  if (!isShortId(ch)) return false
  const c = channelOf(cx.sumOf(room), ch)
  return !!c && (c.kind === undefined || c.kind === 'text')
}

export function isVoiceChannel(cx: ServerCtx, room: string, ch: string) {
  if (!isShortId(ch) || cx.frozen(room)) return false
  return channelOf(cx.sumOf(room), ch)?.kind === 'voice'
}

export function voiceUserLimit(cx: ServerCtx, room: string, ch: string) {
  const channel = channelOf(cx.sumOf(room), ch)
  return channel?.kind === 'voice' && validVoiceLimit(channel.userLimit) ? channel.userLimit : 0
}

export function voiceBypassLimit(cx: ServerCtx, room: string, ch: string, ik: string) {
  const s = cx.sumOf(room)
  if ((s.members[ik]?.timeoutUntil ?? -Infinity) > cx.clock.now()) return false
  return canBypassVoiceLimit(
    s.rules,
    channelMaskOf(s, ik, ch),
    isOwner(s, ik) || can(s, ik, P.ManageChannels)
  )
}

// A joined member of a room we are joined in (voice frames come and go only between them).
export function voiceMember(cx: ServerCtx, room: string, ik: string | undefined) {
  return !!ik && cx.myMembership(room) === 'join' && cx.may(room, ik) === 'full'
}

// What a member's audio and video count for in a voice channel: everything up to rules 4, from
// rules 5 audio with Speak and a camera or a screen with Video.
export function voiceRights(cx: ServerCtx, room: string, ch: string, ik: string): VoiceRights {
  const s = cx.sumOf(room)
  if (rulesOf(s.rules) < RULES_NEXT) return { speak: true, video: true }
  const mask = channelMaskOf(s, ik, ch)
  return { speak: hasBit(mask, bit('Speak')), video: hasBit(mask, bit('Video')) }
}

// Who may be in a voice channel, and hear who is: a joined member who may view it, and from
// rules 5 holds Connect there. At once when the answer is cached.
export function voiceAllowed(
  cx: ServerCtx,
  room: string,
  ch: string,
  ik: string
): boolean | Promise<boolean> {
  if (!isVoiceChannel(cx, room, ch) || cx.myMembership(room) !== 'join') return false
  if (ik !== cx.me && cx.may(room, ik) !== 'full') return false
  const s = cx.sumOf(room)
  if (!registeredSwitches(s.features).part('calls')) return false
  if (rulesOf(s.rules) >= RULES_NEXT && !hasBit(channelMaskOf(s, ik, ch), bit('Connect')))
    return false
  const rt = cx.ensureRt(room)
  const key = `${ik}\n${ch}`
  const hit = rt.views.get(key)
  if (hit !== undefined) return hit
  // An answer for a state that changed meanwhile is stale: asked again.
  const sum = rt.sum
  return cx.host.viewable(room, ik, [ch]).then(([ok]) => {
    if (rt.sum !== sum) return voiceAllowed(cx, room, ch, ik)
    rt.views.set(key, ok === true)
    return ok === true
  })
}

// Whether guest `g` that bridge `via` seats in a voice channel is in it here: the room lists the
// bridge, which is a member, and lets visitors read and guests into voice, the channel takes
// calls and a member without roles may join it, and no moderator keeps the guest out. Its audio
// counts while a member without roles may speak there and no moderator muted it.
export function voiceGuest(cx: ServerCtx, room: string, ch: string, via: string, g: string) {
  if (!isVoiceChannel(cx, room, ch) || cx.myMembership(room) !== 'join') return null
  const s = cx.sumOf(room)
  if (!registeredSwitches(s.features).part('calls')) return null
  const v = parseVisitors(s.visitors)
  if (!v.read || !v.voice || !v.bridges.includes(via) || membershipOf(s, via) !== 'join')
    return null
  const may = visitorVoice(chanFactsOf(s), ch)
  const mod = guestModOf(s.guestMods[g])
  const now = cx.clock.now()
  if (!may.connect || (mod?.voice_until ?? 0) > now) return null
  const muted = (mod?.muted_until ?? 0) > now
  return { speak: may.speak && !muted, muted }
}

// The voice channel we are in went away, or we may no longer view it; others who may not are
// gone from the lists.
export function checkVoice(cx: ServerCtx, room: string) {
  void cx.voice.recheck(room).catch(() => {})
  const cur = cx.voice.current()
  if (cur?.room !== room) return
  void Promise.resolve(voiceAllowed(cx, room, cur.ch, cx.me)).then(ok => {
    const now = cx.voice.current()
    if (!ok && now?.room === room && now.ch === cur.ch) cx.voice.leave()
  })
}

// The admission record of a stored ACL event (tests).
export async function recordOf(cx: ServerCtx, id: string): Promise<PackedRec | null> {
  return (await cx.db.get('events', id))?.acl ?? null
}

// Server events held for later (tests): pending (waiting for ACL parents) and held (dated ahead).
export function waiting(cx: ServerCtx, room: string) {
  const rt = cx.rt(room)
  const dag = cx.local.dag
  return {
    pending: rt?.queue.pending() ?? 0,
    held: rt?.queue.held() ?? 0,
    unknown: { events: dag.unknownEvents, bytes: dag.unknownBytes },
  }
}
