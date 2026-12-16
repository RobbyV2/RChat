import { lessDmPings, withCount } from './inbox'
import { sharedRules } from '../perms'
import { sha256 } from '../crypto/hash'
import { time } from '../platform/time'
import {
  peerPoll,
  preparePoll,
  checkPollAction,
  effectBody,
  type PollAction,
  type PeerPoll,
} from './polls'
import type { PollEvent } from './content'
import { prevField, shownPreviews, type SenderPreview } from './sender_previews'
import {
  PURGE_PACE_TEXT,
  PURGE_WALK,
  purgeBody,
  purgeNames,
  purgePaced,
  readPurge,
  type Purge,
  type PurgeCount,
  type PurgeReq,
} from './purge'
import type { PollReq } from '../api/gen'
import type { PeerGroupMention } from './group_mentions'
import { Switches, isOff, offText } from '../features/switches'
import type { FeatureChoices } from '../features/state'
import type { PictureGate } from './picture_gate'
import { latestPreview, previewChoice, type PreviewChoice } from './preview_visibility'
import { withAlts } from '../alt_text'
import { removalProblem, visibleCards, type PeerEmbeds } from './embed_removal'
import type { RichEmbed } from '../types'
import { emojiKey, fullTitle, reactionsFullFor, sameEmoji } from '../reactions'
import { b64u, concat, utf8 } from './canonical'
import {
  aimedAt,
  blankRoom,
  capped,
  getEvents,
  insertEvent,
  refitFull,
  stripped,
  storedSize,
  TOTAL_BYTES,
  dmPollCheck,
  dmPollTarget,
  unfinishedDmPolls,
  type DagLimits,
  type FullWhy,
  type Inserted,
  type PingKind,
} from './dag'
import {
  dmRootOf,
  fileKey,
  type EventRecord,
  type OutboxRecord,
  type P2pDatabase,
  type P2pStore,
  type RoomRecord,
} from './db'
import { Blobs, type BulkLimits } from './blobs'
import { buildEvent, isLate, validate, type Invalid, type Wire } from './event_v1'
import {
  isEventId,
  removedCardKey,
  previewHidden,
  LIMITS as EV,
  fitContent,
  fitForward,
  checkContent,
  shownReaction,
  sizeOf,
  CALL_OUTCOMES,
  type Attachment,
  type CallContent,
  type Content,
  type EditContent,
  type EvType,
  type Fwd,
  type MsgContent,
  type PinContent,
  type ReactContent,
  replyPings,
} from './content'
import { fmtSize } from '../bytes'
import { maskCode } from '../mentions'
import { keyBytes } from './keys'
import type { P2pNode } from './node'
import { writable } from './contacts'
import { LOCAL, type Local } from './limits'
import { realClock, type Clock } from './session'
import { expiryOf, isTimer } from '../message_timer'
import { around, type PageOpts } from './jump'
import { isQuotaError, Sync, type Delivery, type SyncLimits } from './sync'
import { clip } from './rate'
import { deadCounts, liveThreadPings, type ThreadPing } from './thread_pings'
import { isRecord } from '../bytes'
import { storeRegister, type StoreRegister } from '../sealing'
import { followEarlier } from './seal_earlier'

// P2P direct messages: one room per pair of identities, its events in IndexedDB on both sides,
// synced whenever both are online. This module builds the conversation view (edits, reactions,
// pins and redactions applied), counts unread messages and pings, and sends new events.

export const DM_TAG = 'rchat-p2p-dm1\0'

// Deterministic, so there is no create event: both sides compute the same id.
export const dmRoomId = (a: string, b: string) => {
  const [lo, hi] = a < b ? [a, b] : [b, a]
  const ka = keyBytes(lo)
  const kb = keyBytes(hi)
  if (!ka || !kb) throw new Error('bad identity key')
  return b64u(sha256(concat(utf8(DM_TAG), ka, kb)))
}

// limits.ts `dm` (pins, the page of messages, missed calls kept, auto-download), with the walks
// of `dag` and the jumps of `misc`.
export type DmLimits = Pick<Local, 'dm' | 'dag' | 'misc'>

export interface P2pReaction {
  key: string
  count: number
  me: boolean
  first: number
  by: string[]
}

export interface P2pMessage extends PeerEmbeds {
  forum?: import('./acl_room').Shown['forum']
  id: string
  sender: string
  // P2P servers of rules 6: whether one of its device's seals vouches for it (server/seals.ts).
  seal?: 'verified' | 'pending' | 'unverified'
  // Display time (effTs) and the sender's own clock.
  ts: number
  sentTs: number
  sortKey: string
  seq: number
  body: string
  embedsHidden?: boolean
  previewChange?: string
  // The link previews its sender put into it, for the links its text shows.
  prev?: SenderPreview[]
  // `quiet`: its sender turned off the ping of the author it answers.
  reply: { id: string; sender: string | null; body: string | null; quiet?: true } | null
  mentions: string[]
  fwd: Fwd | null
  att: Attachment[]
  edited: number | null
  reactions: P2pReaction[]
  pinned: number | null
  publishedAt?: number
  publicationEvent?: string
  follow?: import('./follow_projection').FollowLabel
  // P2P servers: the webhook the message posts as.
  hook?: import('./hooks').RoomHook
  // P2P servers: the guest the message posts for, through a bridge the room is published on.
  guest?: string
  // P2P servers: its files are past the time the room keeps files.
  filesExpired?: boolean
  // Shown more than a minute before it arrived.
  late: boolean
  // Ours: waiting in the outbox, or delivered to the other side.
  pending: boolean
  // Ours, and it can't be delivered as it is: Retry or Delete.
  failed: boolean
  // A call log row (written by the caller, `sender`), or a missed call this side noted itself
  // when the caller never wrote one (`local`).
  call: (CallContent & { local?: true }) | null
  // A line made from an event: a pin (by `ik`, of `target` while it shows), a switch of encrypted
  // storage (`on`), and in P2P servers a join or leave line made from a member event. A mention
  // of everyone by someone allowed to.
  // A P2P server's welcome or leave message of an automation (`automation`, `ik` the doc's
  // author, `auto` its name, the text in `body`), rendered by this reader alone.
  system?: {
    kind: 'join' | 'leave' | 'pin' | 'storage' | 'automation'
    ik: string
    target?: string | null
    on?: boolean
    auto?: string
  } | null
  // P2P servers: the automation a runner posted it for, when this device believes it.
  auto?: string
  everyone?: boolean
  // Authorized top-level groups, including the signed string ids of encrypted-room roles.
  group_mentions?: PeerGroupMention[]
  poll?: PeerPoll
  // P2P servers: it shows, but its body was purged here and is on its way back.
  unavailable?: boolean
  // Stored sealed here and it didn't open (shown as "This message can't be opened").
  unreadable?: boolean
  // A thread reply's root; on a top-level message, its thread's replies that show and when the
  // last one was sent.
  thread?: string | null
  replies?: number
  lastReply?: number
  // Names a thread root that isn't one here: shown in the conversation, and starts no thread.
  noThread?: true
  // P2P servers: hidden, sent around the time its author was removed.
  removed?: boolean
  // P2P servers: ours, hidden by slow mode: a line says so, to us only.
  slowHidden?: boolean
  // P2P servers: from the copy this one was transferred from, shown read-only.
  archived?: boolean
  // When this device deletes it, in seconds.
  expiresAt?: number
}

// When this device deletes its copy of a timed message, in ms: its sender's time or its arrival
// here, whichever is earlier, plus its timer. Null without one.
export const expiryMsOf = (r: Pick<EventRecord, 'type' | 'wire' | 'receivedAt'>) => {
  if (r.type !== 'msg') return null
  const exp = (r.wire.c as MsgContent | null)?.exp
  return typeof exp === 'number' && isTimer(exp)
    ? expiryOf(r.wire.ev.ts, exp * 1000, r.receivedAt)
    : null
}

// A timed message waiting here for its copy to go.
interface Expiring {
  room: string
  id: string
  at: number
}

// Where the timed messages wait (`meta`), and how many are kept there at most.
const EXPIRING = 'dm_expiring'
const EXPIRING_MAX = 5000

// What can be done with a shown message. One whose body isn't here ("Message unavailable") can't
// be edited, answered, forwarded or copied.
export const messageActs = (p: P2pMessage, canAct: boolean, mine: boolean) => {
  const live = !p.unavailable && !p.removed
  const here = canAct && !p.archived
  return {
    edit: here && live && mine && !p.fwd && !p.poll && !p.follow,
    reply: here && live,
    forward: live && p.expiresAt === undefined && !p.noThread,
    copy: live && (p.fwd ? p.fwd.body : p.body).trim() !== '',
  }
}

// Only a line shared by the participants has a reaction target. In particular a locally
// noted missed call and the output of a local template have no signed event to name.
export const sharedReactionTarget = (p: P2pMessage) =>
  !p.archived &&
  !p.unavailable &&
  !p.unreadable &&
  !p.removed &&
  !p.slowHidden &&
  !p.call?.local &&
  p.system?.kind !== 'automation'

const newer = (a: EventRecord, b: EventRecord) =>
  a.effTs !== b.effTs ? a.effTs > b.effTs : a.id > b.id

const pick = (list: EventRecord[], ok: (r: EventRecord) => boolean): EventRecord | null => {
  let best: EventRecord | null = null
  for (const r of list) if (ok(r) && (!best || newer(r, best))) best = r
  return best
}

export const isRedactedBy = (msg: EventRecord, related: EventRecord[]) =>
  related.some(r => r.type === 'redact' && r.sender === msg.sender)

// Choose one mark per sender and emoji before counting. The earliest remaining
// reaction orders the chips. The order the marks arrived in doesn't matter.
export const reactionsOf = (
  related: EventRecord[],
  me: string,
  type: 'react' | 'line_react' = 'react'
): P2pReaction[] => {
  const latest = new Map<string, EventRecord>()
  for (const r of related) {
    if (r.type !== type || r.redacted || !r.wire.c || !shownReaction(r.wire.c)) continue
    if (type === 'line_react' && !checkContent(type, r.wire.c)) continue
    const c = r.wire.c as ReactContent
    const k = `${r.sender}\n${emojiKey(c.key)}`
    const cur = latest.get(k)
    if (!cur || newer(r, cur)) latest.set(k, r)
  }
  const chips = new Map<string, P2pReaction>()
  const active = [...latest.values()]
    .filter(r => (r.wire.c as ReactContent).on === true)
    .sort((a, b) => a.effTs - b.effTs || (a.id < b.id ? -1 : 1))
  for (const r of active) {
    const { key } = r.wire.c as ReactContent
    const k = emojiKey(key)
    let chip = chips.get(k)
    if (!chip) {
      chip = { key, first: r.effTs, by: [], count: 0, me: false }
      chips.set(k, chip)
    }
    if (key.length > chip.key.length) chip.key = key
    chip.by.push(r.sender)
    chip.count++
    if (r.sender === me) chip.me = true
  }
  return [...chips.values()]
    .sort((a, b) => a.first - b.first || (a.key < b.key ? -1 : 1))
    .slice(0, sharedRules().content_reactions_max())
}

// The latest pin event for a message, either member's.
export const pinOf = (related: EventRecord[]): number | null => {
  const p = pick(related, r => r.type === 'pin' && r.wire.c !== null)
  return p && (p.wire.c as PinContent).on ? p.effTs : null
}

// The latest edit by the message's own sender wins.
export const editOf = (msg: EventRecord, related: EventRecord[]) =>
  pick(
    related,
    r =>
      r.type === 'edit' &&
      r.sender === msg.sender &&
      r.wire.c !== null &&
      previewHidden(r.wire.c) === undefined
  )

// The same visible body supplies conversation rows and quotations of a message.
const dmCards = (
  msg: EventRecord,
  c: MsgContent,
  edit: EventRecord | null,
  related: EventRecord[]
) => {
  const removed = new Set<string>()
  for (const r of related) {
    if (r.type !== 'unembed' || r.sender !== msg.sender || r.redacted) continue
    const key = removedCardKey(r.wire.c)
    if (key) removed.add(key)
  }
  // A text-only edit after a removal need not retransmit the hidden card. Keep the last
  // card edit the author actually made when folding the removal into the message.
  const cards =
    removed.size && (!edit?.wire.c || !Object.hasOwn(edit.wire.c, 'emb'))
      ? pick(
          related,
          r =>
            r.type === 'edit' &&
            r.sender === msg.sender &&
            !!r.wire.c &&
            previewHidden(r.wire.c) === undefined &&
            Object.hasOwn(r.wire.c, 'emb')
        )
      : edit
  return visibleCards(
    edit ? (edit.wire.c as EditContent).body : c.body,
    c.fwd ? null : c,
    c.fwd ? null : cards?.wire.c,
    removed,
    !!c.att?.length
  )
}

export const deriveMessage = (
  msg: EventRecord,
  related: EventRecord[],
  replyTo: EventRecord | null | undefined,
  replyRelated: EventRecord[],
  me: string,
  outbox: Map<string, OutboxRecord>,
  peer: string,
  nowMs?: number
): P2pMessage | null => {
  if (msg.redacted || isRedactedBy(msg, related)) return null
  if (msg.type === 'call' || msg.type === 'pin' || msg.type === STORE_TYPE) {
    const row =
      msg.type === 'call'
        ? callRow(msg, me, outbox, peer)
        : msg.type === 'pin'
          ? pinRow(msg, replyTo, replyRelated)
          : storeRow(msg)
    if (row) row.reactions = reactionsOf(related, me, 'line_react')
    return row
  }
  // A type from a newer version is stored but not shown.
  if (msg.type !== 'msg') return null
  if (msg.unreadable) return unreadableRow(msg)
  const c = msg.wire.c as MsgContent | null
  if (!c) return null
  const poll = c.poll && !c.fwd ? peerPoll(msg, related, me, nowMs ?? time().now()) : undefined
  const edit = c.fwd || poll ? null : editOf(msg, related)
  const choices: PreviewChoice[] = []
  for (const r of related) {
    if (r.type !== 'edit' || r.sender !== msg.sender || r.redacted) continue
    const choice = previewChoice(r.id, r.wire.ev.ts, r.wire.c)
    if (choice) choices.push(choice)
  }
  const visibility = latestPreview(choices)
  const ec = edit?.wire.c as Record<string, unknown> | null | undefined
  const prev =
    c.fwd || visibility?.hidden
      ? []
      : shownPreviews(
          edit ? String(ec?.body ?? '') : c.body,
          ec && Object.hasOwn(ec, 'prev') ? ec.prev : c.prev
        )
  const expiresMs = expiryMsOf(msg)
  if (expiresMs !== null && expiresMs <= (nowMs ?? time().now())) return null
  const o = outbox.get(msg.id)
  let reply: P2pMessage['reply'] = null
  if (c.reply) {
    const rc = replyTo?.wire.c as MsgContent | null | undefined
    const gone = !replyTo || !rc || replyTo.redacted || isRedactedBy(replyTo, replyRelated)
    const redit = !gone && !rc.fwd ? editOf(replyTo, replyRelated) : null
    reply = {
      id: c.reply,
      sender: replyTo?.sender ?? null,
      body: gone ? null : dmCards(replyTo, rc, redit, replyRelated).body,
      ...(replyPings(c) ? {} : { quiet: true as const }),
    }
  }
  return {
    id: msg.id,
    sender: msg.sender,
    ts: msg.effTs,
    sentTs: msg.wire.ev.ts,
    sortKey: msg.sortKey,
    seq: msg.seq,
    ...dmCards(msg, c, edit, related),
    ...(prev.length ? { prev } : {}),
    ...(visibility ? { embedsHidden: visibility.hidden, previewChange: visibility.id } : {}),
    ...(expiresMs !== null ? { expiresAt: Math.floor(expiresMs / 1000) } : {}),
    reply,
    ...(poll ? { poll } : {}),
    mentions: c.fwd ? [] : (c.mentions ?? []),
    fwd: c.fwd ?? null,
    att: withAlts(c.att ?? [], edit?.wire.c),
    edited: edit ? edit.effTs : null,
    reactions: reactionsOf(related, me),
    pinned: pinOf(related),
    late: msg.sender !== me && isLate(msg.effTs, msg.receivedAt),
    pending: msg.sender === me && o !== undefined && !o.deliveredTo.includes(peer),
    failed: msg.sender === me && o !== undefined && !o.deliveredTo.includes(peer) && !!o.failed,
    call: null,
  }
}

// "{name} pinned a message to this conversation.": a pin on, linking its message while that
// shows (`target`, `targetRelated`).
const pinRow = (
  msg: EventRecord,
  target: EventRecord | null | undefined,
  targetRelated: EventRecord[]
): P2pMessage | null => {
  const c = msg.wire.c as PinContent | null
  if (!c?.on) return null
  const live =
    !!target &&
    target.type === 'msg' &&
    !target.redacted &&
    target.wire.c !== null &&
    !isRedactedBy(target, targetRelated)
  return {
    ...blankRow(msg.id, msg.sender, msg.effTs, msg.sortKey, msg.seq),
    sentTs: msg.wire.ev.ts,
    system: { kind: 'pin', ik: msg.sender, target: live ? c.target : null },
  }
}

// "{name} turned on encrypted storage for new messages.": a well-formed `store` event.
const storeRow = (msg: EventRecord): P2pMessage | null => {
  const c: unknown = msg.wire.c
  if (!isRecord(c) || typeof c.on !== 'boolean') return null
  return {
    ...blankRow(msg.id, msg.sender, msg.effTs, msg.sortKey, msg.seq),
    sentTs: msg.wire.ev.ts,
    system: { kind: 'storage', ik: msg.sender, on: c.on },
  }
}

// A message stored sealed that didn't open here: it keeps its place, without its text.
const unreadableRow = (msg: EventRecord): P2pMessage => ({
  ...blankRow(msg.id, msg.sender, msg.effTs, msg.sortKey, msg.seq),
  unavailable: true,
  unreadable: true,
})

const callRow = (
  msg: EventRecord,
  me: string,
  outbox: Map<string, OutboxRecord>,
  peer: string
): P2pMessage | null => {
  const c = msg.wire.c as CallContent | null
  if (!c) return null
  // An outcome from a newer version isn't shown.
  if (!CALL_OUTCOMES.includes(c.outcome)) return null
  const o = outbox.get(msg.id)
  return {
    ...blankRow(msg.id, msg.sender, msg.effTs, msg.sortKey, msg.seq),
    sentTs: msg.wire.ev.ts,
    late: msg.sender !== me && isLate(msg.effTs, msg.receivedAt),
    pending: msg.sender === me && o !== undefined && !o.deliveredTo.includes(peer),
    call: {
      id: c.id,
      video: c.video,
      outcome: c.outcome,
      ...(c.outcome === 'ended' ? { dur: c.dur } : {}),
    },
  }
}

const blankRow = (
  id: string,
  sender: string,
  ts: number,
  sortKey: string,
  seq: number
): P2pMessage => ({
  id,
  sender,
  ts,
  sentTs: ts,
  sortKey,
  seq,
  body: '',
  reply: null,
  mentions: [],
  fwd: null,
  att: [],
  edited: null,
  reactions: [],
  pinned: null,
  late: false,
  pending: false,
  failed: false,
  call: null,
})

// A missed call the caller never logged, as this side noted it.
export interface MissedCall {
  id: string
  from: string
  video: boolean
  at: number
}

export const missedRow = (m: MissedCall): P2pMessage => ({
  ...blankRow(`call:${m.id}`, m.from, m.at, `${String(m.at).padStart(16, '0')}.local`, 0),
  call: { id: m.id, video: m.video, outcome: 'missed', local: true },
})

// Local missed calls placed among loaded rows: only those the caller didn't log, and only in the
// time the page covers (everything newer than its oldest row, or all when nothing older is left).
export const withMissed = (rows: P2pMessage[], missed: MissedCall[], more: boolean) => {
  const logged = new Set(rows.flatMap(r => (r.call && !r.call.local ? [r.call.id] : [])))
  const from = more && rows.length ? rows[0].ts : -Infinity
  const extra = missed.filter(m => !logged.has(m.id) && m.at >= from).map(missedRow)
  if (!extra.length) return rows
  return [...rows, ...extra].sort((a, b) => a.ts - b.ts || (a.sortKey < b.sortKey ? -1 : 1))
}

const related = async (db: P2pDatabase, room: string, id: string) =>
  db.getAllFromIndex('events', 'room_target', [room, id])

const outboxMap = async (db: P2pDatabase, room: string) =>
  new Map((await db.getAllFromIndex('outbox', 'room', room)).map(o => [o.id, o]))

const threadRange = (room: string, root: string, after?: string, before?: string) =>
  IDBKeyRange.bound([room, root, after ?? ''], [room, root, before ?? '\uffff'], !!after, !!before)

// The replies of a thread that show: messages, not deleted.
const repliesIn = async (db: P2pDatabase, room: string, root: string) =>
  (await db.getAllFromIndex('events', 'room_thread_sort', threadRange(room, root))).filter(
    r => r.type === 'msg' && !r.redacted
  )

// The same projection gates an interactive target and a row read for the timeline.
async function visibleRow(
  db: P2pDatabase,
  rec: EventRecord,
  marks: EventRecord[],
  me: string,
  peer: string,
  box: Map<string, OutboxRecord>,
  walk: number
) {
  const reply = rec.type === 'pin' ? rec.target : (rec.wire.c as MsgContent | null)?.reply
  const raw = reply ? await db.get('events', reply) : undefined
  const target = raw?.room === rec.room ? raw : null
  const replyRel = target ? await related(db, rec.room, target.id) : []
  const row = deriveMessage(rec, marks, target, replyRel, me, box, peer)
  // A repeated storage write that only asks for earlier messages leaves no line.
  if (
    row?.system?.kind === 'storage' &&
    (await storeBefore(db, rec.room, rec.sortKey, walk)) === row.system.on
  )
    return null
  return row
}

export const viewOf = async (
  db: P2pDatabase,
  room: string,
  recs: EventRecord[],
  me: string,
  peer: string,
  walk: number
) => {
  const box = await outboxMap(db, room)
  const out: P2pMessage[] = []
  const get = (id: string) => db.get('events', id)
  for (const r of recs) {
    const rel = await related(db, room, r.id)
    const m = await visibleRow(db, r, rel, me, peer, box, walk)
    if (!m) continue
    if (r.type !== 'msg') out.push(m)
    else if (r.thread) {
      const root = await dmRootOf(r, get)
      out.push(root ? { ...m, thread: root } : { ...m, noThread: true })
    } else {
      const list = await repliesIn(db, room, r.id)
      const last = list.at(-1)
      out.push(last ? { ...m, replies: list.length, lastReply: last.effTs } : m)
    }
  }
  return out
}

// The switch as the last well-formed `store` event before `sortKey` left it (looking at `walk`
// events at most): off before any.
const storeBefore = async (db: P2pDatabase, room: string, sortKey: string, walk: number) => {
  let cursor = await db
    .transaction('events')
    .store.index('room_type_sort')
    .openCursor(
      IDBKeyRange.bound([room, STORE_TYPE, ''], [room, STORE_TYPE, sortKey], false, true),
      'prev'
    )
  let steps = 0
  while (cursor && steps < walk) {
    const c: unknown = cursor.value.wire.c
    steps += 1
    if (!cursor.value.redacted && isRecord(c) && typeof c.on === 'boolean') return c.on
    cursor = await cursor.continue()
  }
  return false
}

const sortRange = (room: string, type: EvType, below?: string, above?: string, from?: string) =>
  IDBKeyRange.bound([room, type, above ?? from ?? ''], [room, type, below ?? '￿'], !!above, !!below)

// The newest `limit` messages before `before` (a sort key), oldest first, `more` when older ones
// are stored; with `newer`, the oldest `limit` after `after` (or from `from`), `more` when newer
// ones follow.
export const loadMessages = async (
  db: P2pDatabase,
  room: string,
  me: string,
  peer: string,
  opts: PageOpts = {},
  lim: Pick<Local, 'dm' | 'dag'> = LOCAL
) => {
  const limit = opts.limit ?? lim.dm.page
  const up = opts.newer === true
  const recs: EventRecord[] = []
  // Messages (thread replies show in their thread only), call rows, pin lines and storage lines,
  // from the starting end.
  for (const type of ['msg', 'call', 'pin', STORE_TYPE as EvType] as const) {
    const store = db.transaction('events').store
    const get = (id: string) => store.get(id)
    let cursor = await store
      .index('room_type_sort')
      .openCursor(sortRange(room, type, opts.before, opts.after, opts.from), up ? 'next' : 'prev')
    let n = 0
    while (cursor && n < limit + 1) {
      const r = cursor.value
      if (!(await dmRootOf(r, get))) {
        recs.push(r)
        n += 1
      }
      cursor = await cursor.continue()
    }
  }
  const sign = up ? -1 : 1
  recs.sort((a, b) => (a.sortKey < b.sortKey ? sign : a.sortKey > b.sortKey ? -sign : 0))
  recs.length = Math.min(recs.length, limit + 1)
  const more = recs.length > limit
  const page = up ? recs.slice(0, limit) : recs.slice(0, limit).reverse()
  return { messages: await viewOf(db, room, page, me, peer, lim.dag.walk), more }
}

// Live pins, newest first, at most `pinsMax`. Walks pin events newest first, so the first one
// seen for a message is its latest, and stops after `pinsMax` live pins or `walk` events.
export const loadPins = async (
  db: P2pDatabase,
  room: string,
  me: string,
  peer: string,
  lim: DmLimits = LOCAL
) => {
  const seen = new Set<string>()
  const on: EventRecord[] = []
  let steps = 0
  let cursor = await db
    .transaction('events')
    .store.index('room_type_sort')
    .openCursor(sortRange(room, 'pin'), 'prev')
  while (cursor && on.length < lim.dm.pinsMax && steps < lim.dag.walk) {
    const p = cursor.value
    steps += 1
    if (p.target && p.wire.c && !seen.has(p.target)) {
      seen.add(p.target)
      if ((p.wire.c as PinContent).on) on.push(p)
    }
    cursor = await cursor.continue()
  }
  const recs: EventRecord[] = []
  for (const p of on) {
    const r = await db.get('events', p.target as string)
    if (r && r.room === room && r.type === 'msg') recs.push(r)
  }
  return viewOf(db, room, recs, me, peer, lim.dag.walk)
}

// The type of the events that switch "Encrypt stored messages" of a conversation. Versions that
// don't know it store them like any unknown type and show nothing.
export const STORE_TYPE = 'store'

// The conversation's `store` register: the latest well-formed `store` event by the room's order
// (causal, then by id); either participant writes it. Off without one.
export const loadStore = async (
  db: P2pDatabase,
  room: string,
  lim: DmLimits = LOCAL
): Promise<StoreRegister> => {
  let steps = 0
  let cursor = await db
    .transaction('events')
    .store.index('room_type_sort')
    .openCursor(sortRange(room, STORE_TYPE as EvType), 'prev')
  while (cursor && steps < lim.dag.walk) {
    const c: unknown = cursor.value.wire.c
    steps += 1
    if (isRecord(c) && typeof c.on === 'boolean') return storeRegister(c)
    cursor = await cursor.continue()
  }
  return storeRegister(null)
}

// A message by id with its surroundings, for jumping to it (jump.ts).
export const loadAround = async (
  db: P2pDatabase,
  room: string,
  me: string,
  peer: string,
  id: string,
  lim: DmLimits = LOCAL
) => {
  const r = await db.get('events', id)
  if (!r || r.room !== room) return null
  return around(
    r.sortKey,
    () => viewOf(db, room, [r], me, peer, lim.dag.walk),
    o => loadMessages(db, room, me, peer, o, lim),
    lim.misc
  )
}

// A thread: its root and replies, oldest first, `limit` at most before `before` (or after
// `after`).
export const loadDmThread = async (
  db: P2pDatabase,
  room: string,
  root: string,
  me: string,
  peer: string,
  opts: { before?: string; after?: string; limit?: number } = {},
  lim: Pick<Local, 'dag'> = LOCAL
) => {
  const limit = opts.limit ?? 100
  const r = await db.get('events', root)
  if (!r || r.room !== room || r.type !== 'msg' || r.thread) return null
  const recs: EventRecord[] = []
  let cursor = await db
    .transaction('events')
    .store.index('room_thread_sort')
    .openCursor(threadRange(room, root, opts.after, opts.before), opts.after ? 'next' : 'prev')
  while (cursor && recs.length < limit + 1) {
    if (cursor.value.type === 'msg') recs.push(cursor.value)
    cursor = await cursor.continue()
  }
  const more = recs.length > limit
  const page = opts.after ? recs.slice(0, limit) : recs.slice(0, limit).reverse()
  const [head] = await viewOf(db, room, [r], me, peer, lim.dag.walk)
  return {
    root: head ?? null,
    messages: await viewOf(db, room, page, me, peer, lim.dag.walk),
    more,
  }
}

// A thread around one of its replies, for jumping to it.
export const loadDmThreadAround = async (
  db: P2pDatabase,
  room: string,
  root: string,
  me: string,
  peer: string,
  id: string,
  lim: Pick<Local, 'server' | 'dag'> = LOCAL
) => {
  const r = await db.get('events', id)
  if (!r || r.room !== room || (await dmRootOf(r, x => db.get('events', x))) !== root) return null
  const older = await loadDmThread(
    db,
    room,
    root,
    me,
    peer,
    { before: r.sortKey, limit: lim.server.threadBefore },
    lim
  )
  const newer = await loadDmThread(
    db,
    room,
    root,
    me,
    peer,
    { after: r.sortKey, limit: lim.server.threadAfter },
    lim
  )
  if (!older || !newer) return null
  const self = await viewOf(db, room, [r], me, peer, lim.dag.walk)
  return { ...older, messages: [...older.messages, ...self, ...newer.messages] }
}

// Every thread of a conversation that shows: its root (with its replies) and the sort key of
// its newest reply.
export const loadDmThreads = async (
  db: P2pDatabase,
  room: string,
  me: string,
  peer: string,
  lim: Pick<Local, 'dag'> = LOCAL
) => {
  const recs = await db.getAllFromIndex(
    'events',
    'room_thread_sort',
    IDBKeyRange.bound([room, ''], [room, '\uffff'])
  )
  const last = new Map<string, string>()
  for (const r of recs)
    if (r.type === 'msg' && !r.redacted && r.thread && (last.get(r.thread) ?? '') < r.sortKey)
      last.set(r.thread, r.sortKey)
  const roots: EventRecord[] = []
  for (const id of last.keys()) {
    const r = await db.get('events', id)
    if (r && r.room === room && r.type === 'msg' && !r.thread) roots.push(r)
  }
  const rows = await viewOf(db, room, roots, me, peer, lim.dag.walk)
  return rows.flatMap(m => (m.replies ? [{ root: m, last: last.get(m.id) ?? '' }] : []))
}

// Replies a conversation stored before this device knew its threads get their root, once: they
// move into their thread.
export const THREADS_BACKFILL = 'dm_threads_v1'

export const backfillThreads = (db: P2pDatabase) =>
  backfillDmIndex(db, THREADS_BACKFILL, 'msg', 'thread')
const REMOVALS_BACKFILL = 'dm_unembed_targets_v1'

const backfillDmIndex = async (
  db: P2pDatabase,
  mark: string,
  kind: 'msg' | 'unembed' | 'line_react' | PollEvent,
  field: 'thread' | 'target'
) => {
  if (await db.get('meta', mark)) return []
  let complete = true
  const rooms = (await db.getAll('rooms')).filter(r => r.kind === 'dm').map(r => r.id)
  const changed: string[] = []
  for (const room of rooms) {
    const tx = db.transaction('events', 'readwrite')
    let n = 0
    let cursor = await tx.store.index('room_type_sort').openCursor(sortRange(room, kind))
    while (cursor) {
      const r = cursor.value
      const value = (r.wire.c as Record<string, unknown> | null)?.[field]
      if (r[field] === undefined && r.unreadable) complete = false
      if (r[field] === undefined && isEventId(value)) {
        await cursor.update({ ...r, [field]: value })
        n += 1
      }
      cursor = await cursor.continue()
    }
    await tx.done
    if (n) changed.push(room)
  }
  if (complete) await db.put('meta', true, mark)
  return changed
}

// The backfill never keeps P2P from starting (storage full, for one): it runs again next start.
export const backfillThreadsSafely = (db: P2pDatabase) => backfillThreads(db).catch(() => [])

// ----- Sending -----

export class DmError extends Error {}

export const NOT_WRITABLE_TEXT = "You can't write in this conversation"

const WRITE: unique symbol = Symbol('dm write')

// A conversation the account may write in: made only by `Dms.writable`, which checks the
// contact, and checked again by every write that takes it.
export class DmRoom {
  readonly id: string
  constructor(key: typeof WRITE, id: string) {
    if (key !== WRITE) throw new DmError(NOT_WRITABLE_TEXT)
    this.id = id
  }
}

export const FULL_TEXT = (n: number) =>
  `This conversation reached the limit of ${n.toLocaleString()} stored events on this device.`
export const FULL_BYTES_TEXT = (bytes: number) =>
  `This conversation reached the storage limit of ${fmtSize(bytes)} on this device.`
export const DMS_FULL_TEXT = (n: number) =>
  `Direct messages reached the limit of ${n.toLocaleString()} stored events on this device.`
export const DMS_FULL_BYTES_TEXT = (bytes: number) =>
  `Direct messages reached the storage limit of ${fmtSize(bytes)} on this device.`

// Which limit a full conversation reached: its own, or, while it has room for the largest event,
// that of every conversation together.
export const fullNote = (
  room: { count: number; bytes?: number; fullWhy?: FullWhy },
  caps: Pick<DagLimits, 'roomCap' | 'totalCap' | 'roomBytes' | 'totalBytes'>
) =>
  room.fullWhy === 'bytes'
    ? (room.bytes ?? 0) + EV.core + EV.attContent > caps.roomBytes
      ? FULL_BYTES_TEXT(caps.roomBytes)
      : DMS_FULL_BYTES_TEXT(caps.totalBytes)
    : room.count >= caps.roomCap
      ? FULL_TEXT(caps.roomCap)
      : DMS_FULL_TEXT(caps.totalCap)
export const STORAGE_FULL_TEXT = "Storage on this device is full. New messages can't be saved."
export const PEER_FULL_TEXT = 'Their storage is full. Messages wait until there is space.'
export const TOO_LONG_TEXT = 'This message is too long to send.'
export const THREAD_ROOT_TEXT = 'Threads only start on top-level messages'
export const CANT_SEND_TEXT = "This message can't be sent. Delete it instead."

const INVALID_TEXT: Partial<Record<Invalid, string>> = {
  size: TOO_LONG_TEXT,
  content: TOO_LONG_TEXT,
}

// Whether a message body can't be sent: too many characters, or too many bytes once encoded.
export const bodyTooLong = (body: string) =>
  Array.from(body).length > EV.body || sizeOf({ body }) > EV.content

// Forwarded author names longer than events allow are cut, not refused.
export const clipName = (name: string) => clip(name, EV.name)
export const MOVED_TEXT =
  'Your P2P identity moved to another device. This browser can no longer send.'
export const MOVING_TEXT =
  'You exported your P2P data to move it. Sending is paused here so nothing is lost.'
export const RESUME_TEXT = 'Messages you send here will not be on the new device.'
export const movedText = (at: number | null) =>
  at === null
    ? MOVED_TEXT
    : `Your P2P identity moved to another device on ${new Date(at).toLocaleDateString()}. This browser can no longer send.`

// `thread`: the root of the conversation thread the event replies in.
export interface Arrival {
  room: string
  peer: string
  rec: EventRecord
  ping: PingKind | null
  unread: boolean
  thread: string | null
  via: Delivery
}

export interface DmDeps {
  onOwnMessage?: (peer: string) => void
  node: P2pNode
  store: P2pStore
  clock?: Clock
  // The account's limits (limits.ts); `limits` (sync), `bulk` and the budgets below override parts.
  local?: Readonly<Local>
  limits?: Partial<SyncLimits>
  roomCap?: number
  totalCap?: number
  roomBytes?: number
  totalBytes?: number
  pace?: () => Promise<void>
  bulk?: Partial<BulkLimits>
  // The gate of profile picture files (picture_gate.ts).
  pictures?: PictureGate
  // Attachments are off (the instance is text only).
  attachments?: () => boolean
  ownFeatureChoices?: () => FeatureChoices
  // What the copy calls the instance.
  label?: () => string
  // Free storage for downloads, or null when unknown.
  room?: () => Promise<number | null>
  // Files up to this size are fetched as soon as they arrive (0: never).
  autoMax?: () => number
  // Bytes fetched by themselves per contact per day; past it files wait for a click.
  autoDaily?: () => number
  // Free and total storage for this site, or null when the platform can't tell. Files are only
  // fetched by themselves while at least max(10% of the quota, 512 MiB) stays free.
  space?: () => Promise<{ free: number; quota: number } | null>
}

const DAY = 24 * 60 * 60_000

// Why a file that arrived was not fetched by itself.
export type AutoPause = 'daily' | 'space'
export const AUTO_PAUSED_TEXT: Record<AutoPause, string> = {
  daily: 'Auto-download paused for this contact today.',
  space: 'Auto-download paused: storage on this device is getting full.',
}

export class Dms {
  readonly sync: Sync
  readonly blobs: Blobs
  private clock: Clock
  private changeFns = new Set<(room: string) => void>()
  private arriveFns = new Set<(a: Arrival) => void>()
  private aimedFns = new Set<(targets: string[]) => void>()
  private typers = new Map<string, { until: number; timer: unknown }>()
  // Files that arrived and wait for a click instead of fetching by themselves, and why.
  readonly paused = new Map<string, AutoPause>()
  // P2P servers add their own serving gate and holders (server.ts).
  moreEntitled: ((ik: string, h: string) => Promise<boolean>) | null = null
  moreHolders: ((h: string) => Promise<string[]>) | null = null
  moreExpired: ((ik: string, h: string) => Promise<boolean>) | null = null
  private autoChain: Promise<unknown> = Promise.resolve()
  // The browser refused to store more (quota exceeded). Pulls pause for a minute after that.
  storageFull = false
  private quotaAt = 0
  readonly local: Readonly<Local>

  constructor(private deps: DmDeps) {
    this.clock = deps.clock ?? realClock
    this.local = deps.local ?? LOCAL
    const { node } = deps
    this.sync = new Sync({
      store: deps.store,
      clock: this.clock,
      me: () => node.ik,
      devices: ik => node.devicesOf(ik),
      contact: ik => node.contact(ik),
      roomOf: ik => dmRoomId(node.ik, ik),
      onStored: (room, from, added, via) => this.stored(room, from, added, via),
      onDelivered: room => this.changed(room),
      onTyping: (room, ik, on, thread) => this.typed(room, ik, on, thread ?? null),
      onState: room => this.changed(room),
      limits: { ...this.local.sync, ...deps.limits },
      dag: () => this.dag,
      inbox: this.local.inbox,
      onQuota: full => this.quota(full),
      quotaFull: () => this.storageFull && this.clock.now() - this.quotaAt < 60_000,
      pace: deps.pace,
    })
    node.use({ attach: s => this.sync.attach(s), ready: s => this.sync.ready(s) })
    this.blobs = new Blobs({
      node,
      store: deps.store,
      clock: this.clock,
      limits: { ...this.local.bulk, ...deps.bulk },
      pictures: deps.pictures,
      entitled: async (ik, h) =>
        (await this.entitled(ik, h)) ||
        ((await this.moreEntitled?.(ik, h)) ?? false) ||
        ((await deps.pictures?.entitled(ik, h)) ?? false),
      members: async h => [
        ...new Set([
          ...(await this.holdersOf(h)),
          ...((await this.moreHolders?.(h)) ?? []),
          ...(deps.pictures?.holders(h) ?? []),
        ]),
      ],
      expired: async (ik, h) => (await this.moreExpired?.(ik, h)) ?? false,
      enabled: deps.attachments,
      label: deps.label,
      room: deps.room,
    })
  }

  // Conversations that filled under lower limits than these take events again.
  async start() {
    for (const id of await refitFull(this.db, 'dm', this.dag)) this.changed(id)
    for (const id of await backfillThreadsSafely(this.db)) this.changed(id)
    // An older peer retained this signed event as opaque, without indexing its target.
    for (const kind of ['unembed', 'ballot', 'poll_state', 'poll_opt', 'line_react'] as const) {
      const mark = kind === 'unembed' ? REMOVALS_BACKFILL : `dm_${kind}_targets_v1`
      const changed = await backfillDmIndex(this.db, mark, kind, 'target').catch(() => [])
      for (const id of changed) this.changed(id)
    }
    for (const [room, ids] of await unfinishedDmPolls(this.db)) await this.settlePolls(room, ids)
  }

  // The serving gate for files: a mutual contact, in a conversation where a live message carries
  // the file and was not written by them (we sent it there, or someone else did). Their own
  // message never counts, so posting a hash they learned elsewhere gets them nothing, not even
  // whether we have it.
  // One index lookup in our conversation with them (only we and they write there), the same work
  // for any hash, whatever else we hold.
  async entitled(ik: string, h: string) {
    if (this.deps.node.contact(ik)?.state !== 'mutual') return false
    const key = await this.db.getKeyFromIndex(
      'events',
      'file',
      fileKey(this.roomFor(ik), this.me, h)
    )
    return key !== undefined
  }

  // Who may have a file: the other members of the conversations where they sent it to us (they
  // would refuse a message we wrote as their only reason to give it back).
  async holdersOf(h: string) {
    const out = new Set<string>()
    for (const r of await this.db.getAllFromIndex('events', 'att', h)) {
      if (r.redacted || r.sender === this.me) continue
      const room = await this.deps.store.room(r.room)
      if (room && this.deps.node.contact(room.peer)?.state === 'mutual') out.add(room.peer)
    }
    return [...out]
  }

  private async peerOf(room: string) {
    return (await this.deps.store.room(room))?.peer
  }

  // Files of messages that were just deleted go away here too; new files from others are
  // fetched at once when they are small enough.
  private files(added: Inserted[]) {
    // After our own redaction in a conversation, a message its other member wrote doesn't keep
    // the file (they could have planted it just to pin our copy); every other live message does,
    // such as the one we first got it in.
    for (const a of added)
      if (a.status === 'new' && a.freed.length) {
        const run = async () => {
          const peer = a.rec.sender === this.me ? await this.peerOf(a.rec.room) : undefined
          await this.blobs.release(a.freed, peer ? r => r.sender !== peer : undefined)
        }
        void run().catch(() => {})
      }
    const max = this.deps.autoMax?.() ?? 0
    if (max <= 0 || this.deps.attachments?.() === false) return
    for (const a of added) {
      if (a.status !== 'new' || a.rec.sender === this.me || a.rec.type !== 'msg') continue
      const c = a.rec.wire.c as MsgContent | null
      const seen = new Set<string>()
      for (const f of [...(c?.att ?? []), ...(c?.fwd?.att ?? [])]) {
        if (f.size > max || seen.has(f.h)) continue
        seen.add(f.h)
        this.autoFetch(a.rec.sender, f)
      }
    }
  }

  // Queues a file to fetch by itself (one decision at a time, with the daily and storage limits).
  autoFetch(from: string, f: Attachment) {
    this.autoChain = this.autoChain.then(() => this.auto(from, f)).catch(() => {})
  }

  // Fetches a file by itself, one decision at a time: only while enough storage stays free and
  // while this contact's files today stay under the daily limit. Otherwise it waits for a click.
  private async auto(from: string, f: Attachment) {
    const rec = await this.blobs.record(f.h)
    if (rec?.done || rec?.wanted) return
    const space = (await this.deps.space?.()) ?? null
    if (space) {
      const floor = Math.max(space.quota / 10, this.local.dm.autoFloor)
      if (space.free - this.blobs.reservedBytes() - f.size < floor) return this.pause(f.h, 'space')
    }
    const key = `auto:${from}`
    const day = Math.floor(this.clock.now() / DAY)
    const cur = (await this.db.get('meta', key)) as { day?: unknown; bytes?: unknown } | undefined
    const used = cur?.day === day && Number.isSafeInteger(cur.bytes) ? (cur.bytes as number) : 0
    if (used + f.size > (this.deps.autoDaily?.() ?? this.local.dm.autoDaily))
      return this.pause(f.h, 'daily')
    await this.db.put('meta', { day, bytes: used + f.size }, key)
    this.paused.delete(f.h)
    await this.blobs.download(f).catch(() => {})
  }

  private pause(h: string, why: AutoPause) {
    this.paused.set(h, why)
    while (this.paused.size > this.local.dm.pausedMax)
      this.paused.delete(this.paused.keys().next().value as string)
    this.blobs.touchView(h)
  }

  get me() {
    return this.deps.node.ik
  }

  get db() {
    return this.deps.store.db
  }

  onChange(fn: (room: string) => void) {
    this.changeFns.add(fn)
    return () => void this.changeFns.delete(fn)
  }

  onArrive(fn: (a: Arrival) => void) {
    this.arriveFns.add(fn)
    return () => void this.arriveFns.delete(fn)
  }

  // Edits and redactions stored here, by the events they are aimed at.
  onAimed(fn: (targets: string[]) => void) {
    this.aimedFns.add(fn)
    return () => void this.aimedFns.delete(fn)
  }

  private changed(room: string) {
    for (const fn of this.changeFns) fn(room)
  }

  private aimed(recs: EventRecord[]) {
    const targets = aimedAt(recs)
    if (targets.length) for (const fn of this.aimedFns) fn(targets)
  }

  private quota(full: boolean) {
    if (full) this.quotaAt = this.clock.now()
    if (this.storageFull === full) return
    this.storageFull = full
    void this.rooms().then(
      list => list.forEach(r => this.changed(r.id)),
      () => {}
    )
  }

  fullText(why: FullWhy | undefined) {
    const d = this.dag
    return why === 'bytes' ? FULL_BYTES_TEXT(d.roomBytes) : FULL_TEXT(d.roomCap)
  }

  // What the conversations are stored within now (the budgets set apart win).
  get dag(): DagLimits {
    return capped(this.local.dag, this.deps)
  }

  private auth(room: string, peer: string) {
    return {
      room,
      members: [this.me, peer],
      devices: (ik: string) => this.deps.node.devicesOf(ik),
    }
  }

  // Whether this device stores the conversation's events sealed follows its `store` register,
  // for everything stored after the change. A device that can't keep a device key stores plain.
  private async followStore(room: string) {
    const store = await loadStore(this.db, room, this.local)
    await this.deps.store.sealing.setRoom(room, store.on).catch(() => {})
    followEarlier(this.deps.store, room, store, this.local.search)
  }

  // Keep one received ballot body per voter. Signed headers and the sender's originals
  // allow a late close to make a previous ballot count again without retaining all bodies here.
  private settleAddedPolls(room: string, added: Inserted[]) {
    const targets = added.flatMap(a =>
      a.status === 'new' ? (dmPollTarget(a.rec.id, a.rec.wire) ?? []) : []
    )
    return this.settlePolls(room, targets)
  }

  private async settlePolls(room: string, targets: string[]) {
    if (!targets.length) return
    const tx = this.db.transaction(['rooms', 'events', 'meta'], 'readwrite')
    tx.done.catch(() => {})
    const events = tx.objectStore('events')
    const rooms = tx.objectStore('rooms')
    const meta = tx.objectStore('meta')
    const pending = new Set(targets)
    const current = await rooms.get(room)
    if (!current || current.kind !== 'dm') {
      for (const target of pending) await meta.delete(dmPollCheck(room, target))
      await tx.done
      return
    }
    let wanted = current.pollWanted ?? []
    const headers: EventRecord[] = []
    let saved = 0
    let updated = false
    for (const target of pending) {
      const source = await events.get(target)
      if (!source || source.room !== room) continue
      const related = await events.index('room_target').getAll([room, target])
      const poll = peerPoll(source, related, this.me, this.clock.now())
      if (!poll) continue
      const replaced = new Set(poll.superseded)
      for (const r of related) {
        if (!replaced.has(r.id) || r.redacted) continue
        const header: EventRecord = { ...stripped(r), purged: true, evicted: true }
        saved += storedSize(r.wire) - storedSize(header.wire)
        headers.push(header)
      }
      if (wanted.length || poll.missing.length) {
        const known = new Set(related.map(r => r.id))
        wanted = [...wanted.filter(id => !known.has(id)), ...poll.missing].slice(-this.dag.missing)
        updated = true
      }
    }
    // All decisions are computed before any writes so an interrupted fold keeps its check.
    for (const header of headers) await events.put(header)
    if (saved || updated) {
      await rooms.put({
        ...current,
        bytes: Math.max(0, (current.bytes ?? 0) - saved),
        pollWanted: wanted,
        full: current.full && !(saved > 0 && current.fullWhy === 'bytes'),
      })
      if (saved) {
        const total = (await meta.get(TOTAL_BYTES)) as number | undefined
        await meta.put(Math.max(0, (total ?? 0) - saved), TOTAL_BYTES)
      }
    }
    // Commit clearing the outstanding checks together with the recovered work.
    for (const target of pending) await meta.delete(dmPollCheck(room, target))
    await tx.done
    if (wanted.length) this.sync.fetch(room, wanted)
  }

  private stored(room: string, from: string, added: Inserted[], via: Delivery) {
    this.files(added)
    this.noteExpiring(added)
    void this.settleAddedPolls(room, added).catch(() => {})
    this.aimed(added.flatMap(a => (a.status === 'new' ? [a.rec] : [])))
    if (added.some(a => a.status === 'new' && a.rec.type === STORE_TYPE))
      void this.followStore(room).catch(() => {})
    for (const a of added) {
      if (a.status !== 'new') continue
      if (a.rec.sender === this.me || a.rec.type === 'line_react') continue
      for (const fn of this.arriveFns)
        fn({ room, peer: from, rec: a.rec, ping: a.ping, unread: a.unread, thread: a.thread, via })
      if (a.rec.type === 'msg') this.typed(room, a.rec.sender, false, a.thread)
    }
    this.changed(room)
  }

  roomFor(ik: string) {
    return dmRoomId(this.me, ik)
  }

  // The room with a contact, created on first use.
  async open(ik: string): Promise<RoomRecord> {
    const id = this.roomFor(ik)
    const now = this.clock.now()
    return (await this.deps.store.updateRoom(id, cur =>
      cur ? null : blankRoom(id, ik, now)
    )) as RoomRecord
  }

  rooms() {
    return this.deps.store.rooms()
  }

  online(room: string) {
    return this.sync.online(room)
  }

  // Turns "Encrypt stored messages" of a conversation on or off; either participant may. Both
  // devices store what they get from then on sealed, or plain again.
  async setStore(room: string, on: boolean, earlier = false) {
    const content = { on, ...(on && earlier ? { earlier: true } : {}) }
    const id = await this.create(room, STORE_TYPE as EvType, content as unknown as Content)
    await this.followStore(room)
    return id
  }

  storeOf(room: string) {
    return loadStore(this.db, room, this.local)
  }

  // Builds, checks and stores a new event of ours, then sends it. It goes through the same
  // validation as events from others, so nothing we send can be refused for its shape or size.
  private async create(
    room: string,
    type: EvType,
    content: Content | ((signedMs: number) => Content),
    afterMs?: number
  ) {
    const author = this.deps.node.author()
    if (!author) throw new DmError(MOVED_TEXT)
    if (await this.deps.node.sendingPaused()) throw new DmError(MOVING_TEXT)
    const rec = await this.deps.store.room(room)
    if (!rec) throw new DmError('Unknown conversation')
    const heads = rec.heads.slice(0, EV.prev)
    const depth = heads.length ? Math.max(...heads.map(h => h.depth)) + 1 : 0
    const now = this.clock.now()
    const signedMs =
      afterMs === undefined ? now : Math.max(now, Math.min(now + EV.futureMs, afterMs + 1))
    const { id, wire } = buildEvent(
      author,
      room,
      type,
      typeof content === 'function' ? content(signedMs) : content,
      heads.map(h => h.id),
      depth,
      signedMs
    )
    const v = validate(wire, this.auth(room, rec.peer))
    if (!v.ok) throw new DmError(INVALID_TEXT[v.why] ?? "Couldn't send the message")
    let res: Inserted
    try {
      res = await insertEvent(
        this.db,
        id,
        v.wire,
        now,
        {
          me: this.me,
          peer: rec.peer,
          lim: this.dag,
          own: true,
        },
        this.local.inbox
      )
      if (res.status === 'new')
        await this.db.put('outbox', { id, room, created: now, deliveredTo: [] })
    } catch (e) {
      if (!isQuotaError(e)) throw e
      this.quota(true)
      throw new DmError(STORAGE_FULL_TEXT)
    }
    if (res.status === 'full') throw new DmError(fullNote({ ...rec, fullWhy: res.why }, this.dag))
    if (res.status === 'invalid') throw new DmError("Couldn't save the message")
    this.quota(false)
    this.files([res])
    this.noteExpiring([res])
    if (res.status === 'new') {
      this.aimed([res.rec])
      if (type === 'msg') this.deps.onOwnMessage?.(rec.peer)
    }
    this.sync.push(room, id, wire)
    this.sync.announce(room)
    await this.settleAddedPolls(room, [res]).catch(() => {})
    this.changed(room)
    return id
  }

  // Timed messages among `added` wait for their copy to go.
  private noteExpiring(added: Inserted[]) {
    const fresh = added.flatMap(a => {
      if (a.status !== 'new') return []
      const at = expiryMsOf(a.rec)
      return at === null ? [] : [{ room: a.rec.room, id: a.rec.id, at }]
    })
    if (fresh.length) void this.expireDue(fresh).catch(() => {})
  }

  private expiryTimer: unknown = null
  private expiryWake = Infinity

  // Deletes the copies of timed messages whose time is up (their text, edits and files; the
  // header stays so the conversation's history still links up), and wakes for the next one.
  async expireDue(fresh: readonly Expiring[] = []) {
    const now = this.clock.now()
    const tx = this.db.transaction(['meta', 'events', 'rooms'], 'readwrite')
    tx.done.catch(() => {})
    const meta = tx.objectStore('meta')
    const events = tx.objectStore('events')
    const rooms = tx.objectStore('rooms')
    const kept = ((await meta.get(EXPIRING)) as Expiring[] | undefined) ?? []
    const list = [...(Array.isArray(kept) ? kept : []), ...fresh].sort((a, b) => a.at - b.at)
    const left = list.filter(e => e.at > now).slice(0, EXPIRING_MAX)
    const saved = new Map<string, number>()
    const freed = new Map<string, string[]>()
    for (const e of list) {
      if (e.at > now) break
      const r = await events.get(e.id)
      if (!r || r.room !== e.room || r.redacted) continue
      const gone = [r, ...(await events.index('room_target').getAll([e.room, e.id]))].filter(
        x => (x === r || (x.type === 'edit' && x.sender === r.sender)) && !x.redacted
      )
      for (const x of gone) {
        const header = stripped(x)
        saved.set(e.room, (saved.get(e.room) ?? 0) + storedSize(x.wire) - storedSize(header.wire))
        await events.put(header)
      }
      freed.set(e.room, [...(freed.get(e.room) ?? []), ...(r.atts ?? [])])
    }
    let total = 0
    for (const [room, bytes] of saved) {
      const current = await rooms.get(room)
      if (current) await rooms.put({ ...current, bytes: Math.max(0, (current.bytes ?? 0) - bytes) })
      total += bytes
    }
    if (total) {
      const before = (await meta.get(TOTAL_BYTES)) as number | undefined
      await meta.put(Math.max(0, (before ?? 0) - total), TOTAL_BYTES)
    }
    await meta.put(left, EXPIRING)
    await tx.done
    for (const [room, atts] of freed) {
      if (atts.length) void this.blobs.release(atts).catch(() => {})
      this.changed(room)
    }
    const next = left[0]?.at ?? Infinity
    if (next === Infinity || next >= this.expiryWake) return
    if (this.expiryTimer !== null) this.clock.clear(this.expiryTimer)
    this.expiryWake = next
    this.expiryTimer = this.clock.set(
      () => {
        this.expiryTimer = null
        this.expiryWake = Infinity
        void this.expireDue().catch(() => {})
      },
      Math.max(0, next - now) + 250
    )
  }

  // Our events still waiting that could never be accepted (made by an older version, for
  // example) are marked failed, so they show Retry and Delete instead of waiting forever.
  async recheckOutbox() {
    const tx = this.db.transaction(['outbox', 'events', 'rooms'], 'readwrite')
    const changed = new Set<string>()
    for (const o of await tx.objectStore('outbox').getAll()) {
      if (o.failed || o.deliveredTo.length) continue
      const r = await tx.objectStore('events').get(o.id)
      const room = await tx.objectStore('rooms').get(o.room)
      if (!r || !room || this.valid(r.wire, room)) continue
      await tx.objectStore('outbox').put({ ...o, failed: true })
      changed.add(o.room)
    }
    await tx.done
    for (const room of changed) this.changed(room)
  }

  private valid(wire: Wire, room: RoomRecord) {
    return validate(wire, this.auth(room.id, room.peer)).ok
  }

  // Sends a failed message again, if it can be accepted at all.
  async retry(w: DmRoom, id: string) {
    const room = await this.live(w)
    const r = await this.db.get('events', id)
    const rec = await this.deps.store.room(room)
    const o = await this.db.get('outbox', id)
    if (!r || !rec || !o || r.room !== room || r.sender !== this.me) return
    if (!this.valid(r.wire, rec)) throw new DmError(CANT_SEND_TEXT)
    await this.db.put('outbox', { ...o, failed: false })
    this.sync.resend(room, id, r.wire)
    this.changed(room)
  }

  // The handle to write in `room`, or null while its contact is blocked, ignored or an
  // unanswered request.
  async writable(room: string): Promise<DmRoom | null> {
    const rec = await this.deps.store.room(room)
    if (!rec || !writable(this.deps.node.contact(rec.peer))) return null
    return new DmRoom(WRITE, room)
  }

  // `writable`, throwing when the conversation can't be written in.
  async room(room: string): Promise<DmRoom> {
    const w = await this.writable(room)
    if (!w) throw new DmError(NOT_WRITABLE_TEXT)
    return w
  }

  // The room id of a handle, once the contact still allows writing.
  private async live(room: DmRoom) {
    return (await this.room(room.id)).id
  }

  private switches() {
    const site = this.deps.ownFeatureChoices?.() ?? {}
    return Switches.of({ site, server: null, channel: null, textOnly: false })
  }

  private allowFeature(
    key: 'custom_embeds' | 'dm_threads' | 'replies' | 'forwarding' | 'reactions' | 'pins' | 'polls'
  ) {
    const decision = this.switches().on(key)
    if (isOff(decision)) throw new DmError(offText(decision.key, decision.at))
  }

  async send(
    w: DmRoom,
    msg: {
      body: string
      reply?: string
      // The reply does not ping the author it answers.
      quiet?: boolean
      fwd?: Fwd
      att?: Attachment[]
      emb?: RichEmbed[]
      prev?: readonly SenderPreview[]
      poll?: PollReq
      thread?: string
      exp?: number
    }
  ) {
    const room = await this.live(w)
    const rec = await this.deps.store.room(room)
    const content: MsgContent = { body: msg.body }
    if (msg.exp !== undefined && isTimer(msg.exp) && !msg.fwd) content.exp = msg.exp
    if (msg.thread) {
      const root = await this.db.get('events', msg.thread)
      const gone = root?.redacted || root?.purged
      if (!root || root.room !== room || root.type !== 'msg' || root.thread || gone)
        throw new DmError(THREAD_ROOT_TEXT)
      this.allowFeature('dm_threads')
      content.thread = msg.thread
    }
    if (msg.reply) {
      this.allowFeature('replies')
      content.reply = msg.reply
      if (msg.quiet) content.noping = true
    }
    if (msg.att?.length) content.att = msg.att
    if (msg.fwd) {
      this.allowFeature('forwarding')
      if (msg.fwd.poll) this.allowFeature('polls')
      content.fwd = msg.fwd
    } else {
      if (msg.emb?.length) {
        this.allowFeature('custom_embeds')
        content.emb = msg.emb
      }
      if (msg.prev?.length && !msg.poll)
        Object.assign(content, prevField(shownPreviews(content.body, msg.prev)))
      if (rec && mentionsIn(msg.body, this.mentionNames(rec.peer))) content.mentions = [rec.peer]
    }
    if (msg.poll && !msg.fwd) {
      this.allowFeature('polls')
      const request = msg.poll
      return this.create(room, 'msg', signedMs => {
        const poll = preparePoll(request, signedMs)
        return fitForward({ ...content, body: poll.question, poll: poll.def })
      })
    }
    const fitted = fitForward(content)
    return this.create(room, 'msg', fitContent(fitted) ?? fitted)
  }

  // The log row of a call we made.
  async logCall(w: DmRoom, call: CallContent) {
    const room = await this.live(w)
    return this.create(room, 'call', { ...call })
  }

  // Names the composer may write for the other member: what they call themselves, and our name
  // for them.
  mentionNames(ik: string) {
    const c = this.deps.node.contact(ik)
    return [c?.name, c?.petname].filter((n): n is string => !!n)
  }

  private async ownMessage(room: string, target: string) {
    const r = await this.db.get('events', target)
    if (!r || r.room !== room || r.type !== 'msg') throw new DmError('Message not found')
    return r
  }

  async edit(
    w: DmRoom,
    target: string,
    body: string,
    alts?: Record<string, string>,
    emb?: RichEmbed[]
  ) {
    const room = await this.live(w)
    const r = await this.ownMessage(room, target)
    const content = r.wire.c as MsgContent | null
    if (
      r.sender !== this.me ||
      content?.fwd ||
      (content?.poll && peerPoll(r, [], this.me, this.clock.now()))
    )
      throw new DmError("You can't edit this message")
    const decision = this.switches().on('edits')
    if (isOff(decision)) {
      const rel = await related(this.db, room, target)
      const row = deriveMessage(r, rel, null, [], this.me, new Map(), '')
      if (!row || body !== row.body) throw new DmError(offText(decision.key, decision.at))
    }
    if (emb?.length) this.allowFeature('custom_embeds')
    return this.create(room, 'edit', {
      target,
      body,
      ...(alts ? { alts } : {}),
      ...(emb ? { emb } : {}),
    })
  }

  async setPreviewsHidden(w: DmRoom, target: string, hidden: boolean) {
    const room = await this.live(w)
    const r = await this.ownMessage(room, target)
    if (r.sender !== this.me) throw new DmError("You can't change these previews")
    const row = deriveMessage(
      r,
      await related(this.db, room, target),
      null,
      [],
      this.me,
      new Map(),
      ''
    )
    if (!row || row.unreadable || !row.body.trim()) throw new DmError('Message not found')
    if (!!row.embedsHidden === hidden) return target
    return this.create(room, 'edit', {
      target,
      body: row.body,
      noemb: hidden,
      ...(row.previewChange ? { noemb_after: row.previewChange } : {}),
    })
  }

  async removeEmbed(w: DmRoom, target: string, key: string) {
    const room = await this.live(w)
    const r = await this.ownMessage(room, target)
    if (r.sender !== this.me) throw new DmError("You can't remove this embed")
    const rel = await related(this.db, room, target)
    const row = deriveMessage(r, rel, null, [], this.me, new Map(), '')
    const problem = row ? removalProblem(row, key) : 'Message not found'
    if (problem) throw new DmError(problem)
    return this.create(room, 'unembed', { target, key })
  }

  async redact(w: DmRoom, target: string) {
    const room = await this.live(w)
    const r = await this.db.get('events', target)
    if (!r || r.room !== room || r.sender !== this.me)
      throw new DmError("You can't delete this message")
    const id = await this.create(room, 'redact', { target })
    this.sync.redactWaiting(room, target)
    // A message that never went out needs no delivery any more: the redacted copy is enough.
    const o = await this.db.get('outbox', target)
    if (o?.failed) await this.db.delete('outbox', target)
    return id
  }

  // Our own messages of a conversation that a purge names, among those held here.
  private async purgeTargets(room: string, purge: Purge, at: number) {
    const range = IDBKeyRange.bound([room, this.me, ''], [room, this.me, '￿'])
    const mine = purge.ids
      ? await getEvents(this.db, room, [...purge.ids])
      : await this.db.getAllFromIndex('events', 'room_sender_sort', range, PURGE_WALK)
    return mine.filter(
      r =>
        r.type === 'msg' &&
        r.sender === this.me &&
        !r.redacted &&
        purgeNames(purge, at, {
          id: r.id,
          ts: r.wire.ev.ts,
          author: r.sender,
          thread: r.thread ?? null,
        })
    )
  }

  // How many of our messages held here a purge would delete.
  async purgeCount(w: DmRoom, req: PurgeReq): Promise<PurgeCount> {
    const room = await this.live(w)
    const purge = readPurge(purgeBody(req))
    if (!purge) return { held: 0, more: false }
    const held = (await this.purgeTargets(room, purge, this.clock.now())).length
    return { held, more: !!purge.range }
  }

  // Deletes many of our own messages at once: the listed ones, or a range.
  async purge(w: DmRoom, req: PurgeReq) {
    const room = await this.live(w)
    const body = purgeBody(req)
    const purge = readPurge(body)!
    const now = this.clock.now()
    const targets = await this.purgeTargets(room, purge, now)
    if (purge.ids && !targets.length) throw new DmError("You can't delete these messages")
    if (!purgePaced(this.db, now)) throw new DmError(PURGE_PACE_TEXT)
    const sent = purge.ids ? { ...body, ids: targets.map(r => r.id) } : body
    const id = await this.create(room, 'purge', sent as unknown as Content)
    for (const r of targets) {
      this.sync.redactWaiting(room, r.id)
      const o = await this.db.get('outbox', r.id)
      if (o?.failed) await this.db.delete('outbox', r.id)
    }
    return id
  }

  async pollAction(w: DmRoom, target: string, action: PollAction) {
    const room = await this.live(w)
    const source = await this.ownMessage(room, target)
    if (action.type !== 'poll_state' || action.open) this.allowFeature('polls')
    const rel = await related(this.db, room, target)
    const row = deriveMessage(source, rel, null, [], this.me, new Map(), '', this.clock.now())
    return this.create(
      room,
      action.type,
      signedMs => {
        checkPollAction(row?.poll, action, source.sender === this.me, signedMs)
        return { target, ...effectBody(action) }
      },
      row?.poll?.latestMs
    )
  }

  async react(w: DmRoom, target: string, key: string, on: boolean) {
    const room = await this.live(w)
    const r = await this.db.get('events', target)
    if (!r || r.room !== room || r.redacted || r.unreadable) throw new DmError('Message not found')
    if (on) this.allowFeature('reactions')
    const marks = await related(this.db, room, target)
    const row = await visibleRow(this.db, r, marks, this.me, '', new Map(), this.dag.walk)
    if (!row || !sharedReactionTarget(row)) throw new DmError('Message not found')
    const type = row.call || row.system ? 'line_react' : 'react'
    if (type === 'line_react' && !shownReaction({ key })) throw new DmError('Choose an emoji')
    if (on && reactionsFullFor(row.reactions, key)) throw new DmError(fullTitle())
    const last = pick(marks, m => {
      const previous = (m.wire.c as ReactContent | null)?.key
      return (
        m.sender === this.me &&
        m.type === type &&
        typeof previous === 'string' &&
        sameEmoji(previous, key)
      )
    })
    return this.create(room, type, { target, key, on }, last?.effTs)
  }

  async pin(w: DmRoom, target: string, on: boolean) {
    const room = await this.live(w)
    await this.ownMessage(room, target)
    if (on) {
      this.allowFeature('pins')
      const pins = await loadPins(this.db, room, this.me, '', this.local)
      const max = this.local.dm.pinsMax
      if (pins.length >= max) throw new DmError(`You can pin up to ${max} messages`)
    }
    return this.create(room, 'pin', { target, on })
  }

  // Reads the conversation; `drop` comes off its thread counters (thread pings that no longer
  // count).
  async markRead(room: string, drop: Readonly<Record<string, number>> = {}) {
    await this.deps.store.updateRoom(room, cur => {
      if (!cur) return null
      const threads = lessThreads(cur.threads, drop)
      if (cur.readSeq === cur.lastSeq && !cur.unread && !cur.pings && threads === cur.threads)
        return null
      return { ...cur, readSeq: cur.lastSeq, unread: 0, pings: 0, threads }
    })
    this.changed(room)
  }

  // Mark Unread: the conversation is read up to `readSeq` again, with `unread` messages after it.
  // A position already before it stays.
  async markUnread(room: string, readSeq: number, unread: number) {
    await this.deps.store.updateRoom(room, cur =>
      !cur || cur.readSeq <= readSeq ? null : { ...cur, readSeq, unread }
    )
    this.changed(room)
  }

  // The thread counters of a conversation (pings per root).
  async threadCounts(room: string): Promise<Record<string, number>> {
    return { ...(await this.deps.store.room(room))?.threads }
  }

  // Reads the conversation, and takes off the thread pings that no longer count: their reply (or
  // the reaction's target) was deleted or left its thread, or the thread's root is gone. `pings`:
  // the log's unread thread pings of the conversation; `counts`: the thread counters before they
  // were read. Returns the ids of `pings` that no longer count.
  async readConversation(
    room: string,
    pings: readonly ThreadPing[],
    counts: Readonly<Record<string, number>>
  ) {
    const db = this.db
    const live = await liveThreadPings(pings, {
      events: ids => getEvents(db, room, ids),
      rootOf: m => dmRootOf(m, id => db.get('events', id)),
      shows: async ids =>
        new Set(
          (await getEvents(db, room, ids)).filter(r => !r.redacted && !r.purged).map(r => r.id)
        ),
    })
    await this.markRead(room, deadCounts(counts, pings, live))
    return pings.filter(p => !live.has(p.id)).map(p => p.id)
  }

  // Pings marked read one by one (the inbox): off the counter (a thread's, for pings on its
  // replies), the read position stays.
  async unping(room: string, n: number, thread: string | null = null) {
    await this.deps.store.updateRoom(room, cur => (cur ? lessDmPings(cur, n, thread) : null))
    this.changed(room)
  }

  pingCountsChanged(room: RoomRecord) {
    this.changed(room.id)
  }

  // A thread read at the bottom: its pings come off.
  async markThread(room: string, root: string) {
    let wrote = false
    await this.deps.store.updateRoom(room, cur => {
      if (!cur?.threads?.[root]) return null
      wrote = true
      return { ...cur, threads: withCount(cur.threads, root, 0) }
    })
    if (wrote) this.changed(room)
  }

  // `thread`: typing in the thread of that root.
  typing(room: string, on: boolean, thread: string | null = null) {
    if (this.switches().part('typing') !== null) this.sync.typing(room, on, thread)
  }

  private typed(room: string, ik: string, on: boolean, thread: string | null = null) {
    if (on && this.switches().part('typing') === null) return
    const key = `${typingScope(room, thread)}\n${ik}`
    const cur = this.typers.get(key)
    if (cur) this.clock.clear(cur.timer)
    if (!on) {
      if (cur) {
        this.typers.delete(key)
        this.changed(room)
      }
      return
    }
    const ttl = this.sync.limits.typingMs
    this.typers.set(key, {
      until: this.clock.now() + ttl,
      timer: this.clock.set(() => this.typed(room, ik, false, thread), ttl),
    })
    if (!cur) this.changed(room)
  }

  clearTyping() {
    const rooms = new Set<string>()
    for (const [key, entry] of this.typers) {
      this.clock.clear(entry.timer)
      rooms.add(key.split('\n')[0].split('#')[0])
    }
    this.typers.clear()
    for (const room of rooms) this.changed(room)
  }

  // Who types in the conversation, or in the thread of `thread`.
  typingIn(room: string, thread: string | null = null) {
    const at = `${typingScope(room, thread)}\n`
    return [...this.typers.keys()].filter(k => k.startsWith(at)).map(k => k.split('\n')[1])
  }

  loadOlder(room: string) {
    this.sync.loadOlder(room)
  }

  stop() {
    for (const t of this.typers.values()) this.clock.clear(t.timer)
    this.typers.clear()
    this.sync.stop()
    this.blobs.stop()
  }
}

const typingScope = (room: string, thread: string | null) => (thread ? `${room}#${thread}` : room)

// Thread counters less `drop` (the same object when nothing changes).
const lessThreads = (
  threads: Record<string, number> | undefined,
  drop: Readonly<Record<string, number>>
) => {
  let out = threads
  for (const [root, n] of Object.entries(drop))
    if (out?.[root]) out = withCount(out, root, out[root] - n)
  return out
}

// The unseen pings on a conversation's thread replies.
export const threadPingTotal = (threads: Record<string, number> | undefined) =>
  Object.values(threads ?? {}).reduce((a, b) => a + b, 0)

// Whether `body` mentions someone by one of `names` (an `@` not inside a word, the name, then no
// word character), case-insensitively.
export const mentionsIn = (body: string, names: string[]) => {
  const lower = maskCode(body).toLowerCase()
  return names.some(n => {
    const name = n.toLowerCase()
    if (!name) return false
    let at = lower.indexOf(`@${name}`)
    while (at !== -1) {
      const before = at === 0 ? '' : lower[at - 1]
      const after = lower[at + 1 + name.length] ?? ''
      if (!/[\p{L}\p{N}\p{M}_]/u.test(before) && !/[\p{L}\p{N}\p{M}_]/u.test(after)) return true
      at = lower.indexOf(`@${name}`, at + 1)
    }
    return false
  })
}
