import { lessChannelPings } from '../inbox'
import { expired } from '../disappear'
import * as serve from './serve'
import * as rolesOps from './roles'
import * as views from './views'
import { FORUMS_ENABLED, type Opening } from '../../forum/rules'
import { forumMessage } from './forums'
import { prevField, shownPreviews, type SenderPreview } from '../sender_previews'
import { peerPoll, preparePoll, checkPollAction, effectBody, type PollAction } from '../polls'
import type { PollReq } from '../../api/gen'
import { channelTakes, mayPublish, memberPostsRefusal } from '../../channel_follows'
import { offPart } from '../../features/parts'
import { switchesIn } from './switches'
import { isOff, offText } from '../../features/switches'
import type { RichEmbed } from '../../types'
import { fullTitle, reactionsFullFor, sameEmoji } from '../../reactions'
import {
  contentLack,
  canSend,
  embedsShow,
  holdsIn,
  knownRules,
  mayDelete,
  canView,
  mayMentionEveryone,
  mayPin,
  richMessage,
  RULES_NEXT,
  rulesOf,
  textOnlyChannel,
} from '../acl/rules'
import { groupTargets } from '../group_mentions'
import { getEvents } from '../dag'
import { deadCounts, liveThreadPings } from '../thread_pings'
import { serverWire, type ChanCounts, type EventRecord } from '../db'
import {
  fitContent,
  fitForward,
  previewHidden,
  shownReaction,
  LIMITS as EV,
  type Attachment,
  type Fwd,
  type MsgContent,
} from '../content'
import { TIMED_OUT_TEXT, TOO_BIG_TEXT } from '../flows'
import { removalProblem } from '../embed_removal'
import { viaField } from '../automation_via'
import { chanFactsOf, isOwner, membersOf, outranks, timedOut } from '../state'
import { DmError, mentionsIn } from '../dm'
import { cleanName } from '../keys'
import { shownRoomProfile } from '../../profile_reset'
import type { ServerCtx } from './context'
import { reactionTarget } from './views'
import {
  ServerError,
  SlowModeError,
  THREAD_ROOT_TEXT,
  PIN_TEXT,
  PIN_THREAD_TEXT,
  roleName,
  lessPings,
} from './types'

export const NO_SEND_TEXT = "You can't send messages in this channel"
export const NO_FILES_TEXT = "You can't attach files in this channel"
export const NO_EMBEDS_TEXT = "You can't embed links in this channel"
export const NO_REACT_TEXT = "You can't react in this channel"
export const NO_THREAD_TEXT = "You can't start threads in this channel"
const LACK_TEXT = {
  send: NO_SEND_TEXT,
  react: NO_REACT_TEXT,
  pin: PIN_TEXT,
  attach: NO_FILES_TEXT,
  poll: "You can't create polls in this channel",
}

// From rules 5, content the channel would not admit from us is refused before it is signed. A
// room of rules this version does not know is read-only, which signing says.
function requireHeld(
  cx: ServerCtx,
  room: string,
  ch: string,
  t: string,
  c: Record<string, unknown>
) {
  const F = chanFactsOf(cx.sumOf(room))
  if (!knownRules(F.rules) || rulesOf(F.rules) < RULES_NEXT) return
  const lack = contentLack(F, cx.me, ch, t, c)
  if (lack !== null) throw new ServerError(LACK_TEXT[lack])
  if (Array.isArray(c.emb) && c.emb.length > 0 && !embedsShow(F, cx.me, ch))
    throw new ServerError(NO_EMBEDS_TEXT)
}

// Whether the thread of `root` has a reply held here.
async function threadStarted(cx: ServerCtx, room: string, root: string) {
  const range = IDBKeyRange.bound([room, root, ''], [room, root, '\uffff'])
  let cursor = await cx.db.transaction('events').store.index('room_thread_sort').openCursor(range)
  while (cursor) {
    if (cursor.value.type === 'msg' && !expired(cursor.value, cx.clock.now())) return true
    cursor = await cursor.continue()
  }
  return false
}

// Member names a message may mention, by member.
export function mentionables(cx: ServerCtx, room: string) {
  const out: { ik: string; names: string[] }[] = []
  const s = cx.sumOf(room)
  for (const m of membersOf(s)) {
    if (m.m !== 'join' || m.ik === cx.me) continue
    const c = cx.deps.node.contact(m.ik)
    const names = [
      c?.petname,
      c?.name,
      shownRoomProfile(m, s.profiles, cx.clock.now(), cleanName).look?.name,
      cx.idents.get(m.ik)?.profile?.name,
      typeof m.profile?.name === 'string' ? m.profile.name : undefined,
    ]
    out.push({ ik: m.ik, names: [...new Set(names.filter((n): n is string => !!n))] })
  }
  return out
}

// A message inside our slow-mode interval would be hidden: it isn't signed.
export function content(
  cx: ServerCtx,
  room: string,
  t: string,
  c: Record<string, unknown>,
  poll?: PollReq,
  current?: () => boolean
) {
  const ch = c.ch
  const addition = (t === 'react' || t === 'pin') && c.on === true
  if ((t !== 'msg' && t !== 'edit' && !addition) || typeof ch !== 'string')
    return cx.emit(room, t, () => c, { L: 'c' })
  return cx.locked(room, async () => {
    if (current && !current()) throw new ServerError('Channel unavailable')
    const sum = cx.sumOf(room)
    const intake = sum.intake?.[ch]
    if (t === 'msg' && intake && !channelTakes(intake.members !== false, true, true, 'member'))
      throw memberPostsRefusal()
    if (t === 'msg' && textOnlyChannel(sum.rules, sum.channels[ch]) && richMessage(c))
      throw new ServerError('This channel only accepts text.')
    const switches = switchesIn(cx, room, ch)
    const off = offPart(t, c, switches)
    if (off) throw new ServerError(`${offText(off.key, off.at)}.`)
    if (t === 'edit' && previewHidden(c) === undefined) {
      const edit = switches.on('edits')
      if (isOff(edit)) {
        const target = await message(cx, room, String(c.target))
        const [row] = await views.rows(cx, room, [target])
        if (!row || c.body !== row.body) throw new ServerError(`${offText(edit.key, edit.at)}.`)
      }
    }
    let body = c
    if (t === 'msg') {
      if (
        !c.fwd &&
        !c.thread &&
        c.hook === undefined &&
        c.g === undefined &&
        c.via === undefined &&
        typeof c.body === 'string' &&
        c.body.includes('@')
      ) {
        const mass = mayMentionEveryone(chanFactsOf(sum), cx.me, ch)
        const roles = Object.keys(sum.roles)
          .sort()
          .map(id => ({
            id,
            name: roleName(sum.roles[id].name, cx.local.server),
            mentionable: sum.roles[id].ment === true,
          }))
        const groups = groupTargets(
          c.body,
          mass && switches.part('mention_everyone') !== null,
          mass,
          roles
        )
        if (groups.everyone || groups.here || groups.roles.length) {
          body = {
            ...c,
            ...(groups.everyone ? { everyone: true } : {}),
            ...(groups.here ? { here: true } : {}),
            ...(groups.roles.length ? { roles: groups.roles } : {}),
          }
        }
      }
      const forum = FORUMS_ENABLED && sum.channels[ch]?.kind === 'forum'
      if (forum) body = await forumMessage(cx, room, ch, body)
      const fitted = fitContent(body)
      if (!fitted) throw new ServerError(TOO_BIG_TEXT)
      body = fitted
      // A bridge keeps the pace of each guest it posts for on its own.
      const wait =
        c.g === undefined && !(forum && c.thread) ? await rolesOps.slowLeft(cx, room, ch) : 0
      if (wait > 0) throw new SlowModeError(wait)
    }
    return cx.emitNow(
      room,
      t,
      (_plan, signedMs) => {
        if (current && !current()) throw new ServerError('Channel unavailable')
        return poll ? { ...body, poll: preparePoll(poll, signedMs).def } : body
      },
      { L: 'c' }
    )
  })
}

// The same, for a caller that holds content of its own under that name.
const emitContent = content

export async function send(
  cx: ServerCtx,
  room: string,
  msg: {
    ch: string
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
    current?: () => boolean
    forum?: Opening & { allow_replies?: boolean }
    // A post of one of the room's webhooks that we keep.
    post?: { hook: string; hp: string }
    // On a bridge: the guest the text is posted for. It mentions nobody.
    guest?: string
    // A runner's post for an automation doc: the doc and the post's slot. It mentions nobody.
    auto?: { via: string; slot: string }
  }
) {
  const poll = msg.poll && !msg.fwd ? preparePoll(msg.poll, 0) : null
  const content: MsgContent = {
    body: poll?.question ?? msg.body,
    ch: msg.ch,
    ...(poll ? { poll: poll.def } : {}),
  }
  const F = chanFactsOf(cx.sumOf(room))
  if (msg.forum) {
    if (!FORUMS_ENABLED || msg.thread || cx.sumOf(room).channels[msg.ch]?.kind !== 'forum')
      throw new ServerError('Forum not found')
    const { title, ptype, tags, allow_replies } = msg.forum
    Object.assign(content, { title, ptype, tags: [...tags] })
    if (ptype === 'announcement' && allow_replies === false)
      Object.assign(content, { allow_replies: false })
  }
  const root = msg.thread ? await threadRoot(cx, room, msg.thread, msg.ch) : undefined
  if (msg.thread) {
    // From rules 5 the first reply of a thread needs Start threads.
    if (
      rulesOf(F.rules) >= RULES_NEXT &&
      !holdsIn(F, cx.me, msg.ch, 'StartThreads') &&
      !(await threadStarted(cx, room, msg.thread))
    )
      throw new ServerError(NO_THREAD_TEXT)
    content.thread = msg.thread
  }
  if (msg.reply) {
    content.reply = msg.reply
    if (msg.quiet) content.noping = true
  }
  if (msg.att?.length) content.att = msg.att
  if (msg.fwd) content.fwd = msg.fwd
  else {
    if (msg.emb?.length) content.emb = msg.emb
    // Previews go only where they would show: with Embed links, outside text-only channels.
    if (
      msg.prev?.length &&
      !poll &&
      root?.disappearAt === undefined &&
      embedsShow(F, cx.me, msg.ch)
    )
      Object.assign(content, prevField(shownPreviews(content.body, msg.prev)))
    if (msg.post) Object.assign(content, msg.post)
    if (msg.guest) Object.assign(content, { g: msg.guest })
    if (msg.auto) Object.assign(content, { ...viaField(msg.auto.via), slot: msg.auto.slot })
    const mentions =
      msg.post || msg.guest || msg.auto
        ? []
        : mentionables(cx, room)
            .filter(m => mentionsIn(content.body, m.names))
            .map(m => m.ik)
            .slice(0, EV.mentions)
    if (mentions.length) content.mentions = mentions
  }
  requireHeld(cx, room, msg.ch, 'msg', content as unknown as Record<string, unknown>)
  return emitContent(
    cx,
    room,
    'msg',
    fitForward(content) as unknown as Record<string, unknown>,
    poll ? msg.poll : undefined,
    msg.current
  )
}

// A thread reply's root, when it is one: a top-level message of the same channel held here.
// A reply that names anything else (or a root not here yet) shows in its channel.
export async function rootOf(
  cx: ServerCtx,
  rec: EventRecord,
  get: (id: string) => Promise<EventRecord | undefined> = id => cx.db.get('events', id)
): Promise<string | null> {
  if (!rec.thread) return null
  const r = await get(rec.thread)
  return r && r.room === rec.room && r.type === 'msg' && r.chan === rec.chan && !r.thread
    ? rec.thread
    : null
}

// The thread an event of ours belongs to (null: none, or not a server event).
export async function threadOf(cx: ServerCtx, id: string) {
  const r = await cx.db.get('events', id)
  return r && cx.rooms.has(r.room) ? cx.rootOf(r) : null
}

// A thread's root: a top-level message of the channel that shows here.
export async function threadRoot(cx: ServerCtx, room: string, id: string, ch?: string) {
  const r = await cx.db.get('events', id)
  // A root whose body was evicted here for space still takes replies.
  const gone = (r?.purged || r?.redacted) && !r?.evicted
  if (
    !r ||
    r.room !== room ||
    r.type !== 'msg' ||
    !r.chan ||
    r.thread ||
    gone ||
    expired(r, cx.clock.now())
  )
    throw new ServerError(THREAD_ROOT_TEXT)
  if (ch !== undefined && r.chan !== ch) throw new ServerError(THREAD_ROOT_TEXT)
  const sh = (await cx.host.display(room, [id]))[0]
  if (!sh || sh.hidden) throw new ServerError(THREAD_ROOT_TEXT)
  return r
}

export async function message(cx: ServerCtx, room: string, target: string) {
  const r = await cx.db.get('events', target)
  if (!r || r.room !== room || r.type !== 'msg' || !r.chan || expired(r, cx.clock.now()))
    throw new ServerError('Message not found')
  return r
}

export async function edit(
  cx: ServerCtx,
  room: string,
  target: string,
  body: string,
  alts?: Record<string, string>,
  emb?: RichEmbed[]
) {
  const r = await message(cx, room, target)
  const source = serverWire(r).c as MsgContent | null
  if (r.sender !== cx.me || source?.fwd || (source?.poll && peerPoll(r, [], cx.me, cx.clock.now())))
    throw new ServerError("You can't edit this message")
  return content(cx, room, 'edit', {
    target,
    body,
    ch: r.chan,
    ...(alts ? { alts } : {}),
    ...(emb ? { emb } : {}),
  })
}

async function removable(cx: ServerCtx, room: string, target: string) {
  const r = await cx.db.get('events', target)
  if (!r || r.room !== room || r.layer !== 'c' || !r.chan)
    throw new ServerError("You can't delete this message")
  const s = cx.sumOf(room)
  if (
    r.sender !== cx.me &&
    !isOwner(s, cx.me) &&
    !(
      mayDelete(chanFactsOf(s), cx.me, r.chan, timedOut(s, cx.me, cx.clock.now())) &&
      outranks(s, cx.me, r.sender)
    )
  )
    throw new ServerError("You can't delete this message")
  return r
}

async function removablePreview(cx: ServerCtx, room: string, target: string) {
  const r = await removable(cx, room, target)
  if (r.type !== 'msg' || !r.chan || !views.canViewCh(cx, room, r.chan))
    throw new ServerError('Message not found')
  if (
    r.sender !== cx.me &&
    (cx.sumOf(room).members[cx.me]?.timeoutUntil ?? -Infinity) > cx.clock.now()
  )
    throw new ServerError("You can't remove this embed")
  const [row] = await views.rows(cx, room, [r])
  if (!row || row.unavailable || row.archived) throw new ServerError('Message not found')
  return { row, ch: r.chan }
}

export async function setPreviewsHidden(
  cx: ServerCtx,
  room: string,
  target: string,
  hidden: boolean
) {
  const { row, ch } = await removablePreview(cx, room, target)
  if (!hidden && row.expiresAt !== undefined)
    throw new ServerError('Disappearing messages have no link previews.')
  if (!hidden && row.sender !== cx.me)
    throw new ServerError('Only the author can show these previews')
  if (!!row.embedsHidden === hidden) return target
  const change = {
    target,
    ch,
    noemb: hidden,
    ...(row.previewChange ? { noemb_after: row.previewChange } : {}),
  }
  if (row.sender !== cx.me) return content(cx, room, 'unembed', change)
  if (!row.body.trim()) throw new ServerError('Message not found')
  return content(cx, room, 'edit', { ...change, body: row.body })
}

export async function removeEmbed(cx: ServerCtx, room: string, target: string, key: string) {
  const { row, ch } = await removablePreview(cx, room, target)
  const problem = removalProblem(row, key)
  if (problem) throw new ServerError(problem)
  return content(cx, room, 'unembed', { target, key, ch })
}

// `via`: the automation doc a runner deletes it for.
export async function redact(cx: ServerCtx, room: string, target: string, via?: string) {
  const r = await removable(cx, room, target)
  const id = await content(cx, room, 'redact', { target, ch: r.chan, ...viaField(via) })
  cx.sync.redactWaiting(room, target)
  const o = await cx.db.get('outbox', target)
  if (o?.failed) await cx.db.delete('outbox', target)
  return id
}

export async function react(
  cx: ServerCtx,
  room: string,
  target: string,
  key: string,
  on: boolean,
  via?: string,
  expectedChannel?: string
) {
  return cx.locked(room, async () => {
    const resolved = await reactionTarget(cx, room, target, expectedChannel)
    if (!resolved || (resolved.row.system && via)) throw new ServerError('Message not found')
    const { ch, row } = resolved
    if ((cx.sumOf(room).members[cx.me]?.timeoutUntil ?? -Infinity) > cx.clock.now())
      throw new ServerError(TIMED_OUT_TEXT)
    const c = { target, key, on, ch, ...viaField(via) }
    requireHeld(cx, room, ch, 'react', c)
    if (row.system && !shownReaction(c)) throw new ServerError('Choose an emoji')
    if (on) {
      const off = offPart('react', c, switchesIn(cx, room, ch))
      if (off) throw new ServerError(`${offText(off.key, off.at)}.`)
      if (reactionsFullFor(row.reactions, key)) throw new ServerError(fullTitle())
    }
    // Reversing a choice in the same clock tick must win over the previous signature.
    const marks = await cx.db.getAllFromIndex('events', 'room_target', [room, target])
    let afterMs: number | undefined
    for (const m of marks) {
      if (m.type !== 'react' || m.sender !== cx.me || m.chan !== ch) continue
      const wire = serverWire(m)
      if (typeof wire.c?.key === 'string' && sameEmoji(wire.c.key, key))
        afterMs = Math.max(afterMs ?? 0, wire.ev.ts)
    }
    return cx.emitNow(room, 'react', () => c, { L: 'c', afterMs })
  })
}

// Sets the publication of a visible top-level message at the current signed room position.
export async function publish(cx: ServerCtx, room: string, target: string, on: boolean) {
  return cx.locked(room, async () => {
    const raw = await message(cx, room, target)
    if (raw.disappearAt !== undefined)
      throw new ServerError('Disappearing messages cannot be published.')
    const ch = raw.chan
    if (!ch || !views.canViewCh(cx, room, ch) || raw.thread)
      throw new ServerError('Choose a top-level channel message.')
    const [row] = await views.rows(cx, room, [raw])
    if (!row || row.unavailable || row.archived || row.removed || row.slowHidden)
      throw new ServerError('Message not found')
    const sum = cx.sumOf(room)
    if ((sum.members[cx.me]?.timeoutUntil ?? -Infinity) > cx.clock.now())
      throw new ServerError(TIMED_OUT_TEXT)
    if (sum.annc?.[ch]?.on !== true)
      throw new ServerError("This channel isn't an announcement channel")
    const features = switchesIn(cx, room, ch)
    for (const key of ['following', 'follow_out'] as const) {
      const state = features.on(key)
      if (isOff(state)) throw new ServerError(offText(key, state.at))
    }
    const facts = chanFactsOf(sum)
    if (
      !mayPublish(
        cx.me === raw.sender,
        canSend(facts, cx.me, ch) && sum.intake?.[ch]?.members !== false,
        mayDelete(facts, cx.me, ch, timedOut(sum, cx.me, cx.clock.now()))
      )
    )
      throw new ServerError("You can't publish this message")
    if (on && row.publishedAt !== undefined) return
    if (!on && row.publishedAt === undefined) throw new ServerError("This message isn't published")
    const seat = on ? cx.followDelivery.reservePublish() : null
    if (seat?.wait) throw new ServerError(`Try publishing again in ${seat.wait} seconds`)
    try {
      return await cx.emitNow(
        room,
        'publish',
        () => ({
          ch,
          target,
          on,
          ...(row.publicationEvent ? { after: row.publicationEvent } : {}),
        }),
        { L: 'c' }
      )
    } catch (error) {
      seat?.cancel?.()
      throw error
    }
  })
}

// Manage messages up to rules 4 and Pin messages in the channel from rules 5 (owners have
// both), top-level messages only, at most `dm.pinsMax` per channel.
export async function pin(cx: ServerCtx, room: string, target: string, on: boolean, via?: string) {
  const r = await message(cx, room, target)
  if (!mayPin(chanFactsOf(cx.sumOf(room)), cx.me, r.chan ?? '')) throw new ServerError(PIN_TEXT)
  if (r.chan) requireHeld(cx, room, r.chan, 'pin', { target, on, ch: r.chan })
  if (await cx.rootOf(r)) throw new ServerError(PIN_THREAD_TEXT)
  if (on && r.chan) {
    const pins = await views.loadPins(cx, room, r.chan)
    const max = cx.local.dm.pinsMax
    if (pins.length >= max) throw new ServerError(`You can pin up to ${max} messages`)
  }
  return content(cx, room, 'pin', { target, on, ch: r.chan, ...viaField(via) })
}

export async function retry(cx: ServerCtx, room: string, id: string) {
  const r = await cx.db.get('events', id)
  const o = await cx.db.get('outbox', id)
  if (!r || !o || r.room !== room || r.sender !== cx.me || expired(r, cx.clock.now())) return
  const v = await cx.check(room, r.wire)
  if (!v.ok) throw new DmError("This message can't be sent. Delete it instead.")
  await cx.db.put('outbox', { ...o, failed: false })
  const w = serverWire(r)
  if (w.ev.L === 'c') await serve.fillViews(cx, room, typeof w.c?.ch === 'string' ? w.c.ch : '')
  cx.sync.resend(room, id, r.wire, r.disappearAt)
  cx.changed(room)
}

// Reads the channel up to now; pings on thread replies stay until their thread is read.
// `drop`: thread pings to take off as well, per root.
export async function markRead(
  cx: ServerCtx,
  room: string,
  ch: string,
  drop: Readonly<Record<string, number>> = {}
) {
  await cx.updateRoom(room, cur => {
    const old = cur.chans?.[ch]
    const threads: Record<string, number> = {}
    for (const [t, n] of Object.entries(old?.threads ?? {}))
      if (n - (drop[t] ?? 0) > 0) threads[t] = n - (drop[t] ?? 0)
    const left = Object.values(threads).reduce((a, b) => a + b, 0)
    if (old && !old.unread && old.pings === left && old.readSeq === cur.lastSeq) return null
    const next: ChanCounts = { unread: 0, pings: left, readSeq: cur.lastSeq }
    if (left) next.threads = threads
    return { ...cur, chans: { ...cur.chans, [ch]: next } }
  })
  cx.changed(room)
}

// Mark Unread: the channel is read up to `readSeq` again, with `unread` messages after it. A
// position already before it stays.
export async function markUnread(
  cx: ServerCtx,
  room: string,
  ch: string,
  readSeq: number,
  unread: number
) {
  await cx.updateRoom(room, cur => {
    const old = cur.chans?.[ch]
    if (old && old.readSeq <= readSeq) return null
    const next: ChanCounts = { ...old, unread, pings: old?.pings ?? 0, readSeq }
    return { ...cur, chans: { ...cur.chans, [ch]: next } }
  })
  cx.changed(room)
}

// Reads a channel and takes off the thread pings that no longer count: their reply (or the
// reaction) doesn't show or left its thread, or the thread's root doesn't show; counted pings
// not among `pings` (the log's unread thread pings of the channel) go too. Returns the ids of
// `pings` that no longer count.
// `counts`: the thread counters as they were before `pings` was read (default: now).
export async function readChannel(
  cx: ServerCtx,
  room: string,
  ch: string,
  pings: readonly { id: string; thread: string }[],
  counts: Readonly<Record<string, number>> = threadCounts(cx, room, ch)
) {
  const live = await livePings(cx, room, pings)
  await cx.markRead(room, ch, deadCounts(counts, pings, live))
  return pings.filter(p => !live.has(p.id)).map(p => p.id)
}

export function threadCounts(cx: ServerCtx, room: string, ch: string): Record<string, number> {
  return { ...cx.rooms.get(room)?.chans?.[ch]?.threads }
}

export function livePings(
  cx: ServerCtx,
  room: string,
  pings: readonly { id: string; thread: string }[]
) {
  return liveThreadPings(pings, {
    events: ids => getEvents(cx.db, room, ids),
    rootOf: m => cx.rootOf(m),
    shows: async ids => {
      const shown = await cx.host.display(room, ids)
      return new Set(ids.filter((_x, i) => shown[i] && !shown[i]?.hidden))
    },
  })
}

// Reads a thread: its pings come off the channel's counter.
export async function markThread(cx: ServerCtx, room: string, ch: string, root: string) {
  await cx.updateRoom(room, cur => {
    const old = cur.chans?.[ch]
    const n = old?.threads?.[root]
    if (!old || !n) return null
    return { ...cur, chans: { ...cur.chans, [ch]: lessPings(old, n, root) } }
  })
  cx.changed(room)
}

// Pings marked read one by one (the inbox): off the channel's counter (and the thread's), the
// read position stays.
export async function unping(
  cx: ServerCtx,
  room: string,
  ch: string,
  n: number,
  thread: string | null = null
) {
  await cx.updateRoom(room, cur => lessChannelPings(cur, ch, n, thread))
  cx.changed(room)
}

// In a channel, or in one of its threads (`root`).
export function typing(cx: ServerCtx, room: string, ch: string, on: boolean, root?: string) {
  cx.gossip.typing(room, ch, on, root)
}

export function typingIn(cx: ServerCtx, room: string, ch: string, root: string | null = null) {
  return cx.gossip.typingIn(room, ch, root)
}

export function loadOlder(cx: ServerCtx, room: string) {
  cx.sync.loadOlder(room)
}

// Bind changes to the signed message under the same room lock as sends and role updates.
export function pollAction(cx: ServerCtx, room: string, target: string, action: PollAction) {
  return cx.locked(room, async () => {
    const r = await message(cx, room, target)
    const ch = r.chan
    const sum = cx.sumOf(room)
    const F = chanFactsOf(sum)
    if (!ch || !canView(F, cx.me, ch) || !views.canViewCh(cx, room, ch))
      throw new ServerError('Poll not found')
    const now = cx.clock.now()
    if ((sum.members[cx.me]?.timeoutUntil ?? 0) > now)
      throw new ServerError("You can't vote while timed out")
    const canWrite = canSend(F, cx.me, ch)
    const manage =
      (r.sender === cx.me && canWrite) || mayDelete(F, cx.me, ch, timedOut(sum, cx.me, now))
    if (action.type !== 'poll_state' && !canWrite) throw new ServerError(NO_SEND_TEXT)
    const c = { ...effectBody(action), target, ch }
    const feature = offPart(action.type, c, switchesIn(cx, room, ch))
    if (feature) throw new ServerError(offText(feature.key, feature.at))
    const [row] = await views.rows(cx, room, [r])
    return cx.emitNow(
      room,
      action.type,
      (_plan, signedMs) => {
        checkPollAction(row?.poll, action, manage, signedMs)
        return c
      },
      { L: 'c', afterMs: row?.poll?.latestMs }
    )
  })
}
