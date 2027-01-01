import { answer, core } from '../core_load'
import { postTimer } from '../../message_timer'
import { durableEvents, noteDeadline } from './disappear'
import { expired } from '../disappear'
import * as receive from './receive'
import * as serve from './serve'
import * as devices from './devices'
import * as transfer from './transfer'
import * as codesOps from './codes'
import { FORUMS_ENABLED } from '../../forum/rules'
import { noteStored } from './out_hooks'
import { owe, sealsStored } from './seals'
import { restoreOn } from './memory_runs'
import { runNotices } from './triggers'
import { command } from './command'
import { roomPauseContent, type RoomPause } from '../../invite_rules'
import type { VisitorsChange } from '../visitors'
import { reasonField } from '../../audit_format'
import { type Via, viaField } from '../automation_via'
import { isRecord } from '../../bytes'
import { deviceCertOk, genesisBundle, genesisSrv, ownerKey } from '../acl/binding'
import { aclContentOk, checkedUnder, knownRules, quantumRules, RULES_VERSION } from '../acl/rules'
import type { Judged, Plan } from '../acl_room'
import type { Summary } from '../acl/summary'
import { b64u, bytesOf, randomBytes } from '../canonical'
import { blankRoom, chainKey, insertServer, type DevChain } from '../dag'
import { buildEvent2, LIMITS2, validate2, type ChainFields } from '../event_v2'
import { contentMax, sizeOf } from '../content'
import { type Wire } from '../event_v1'
import {
  CANT_TEXT,
  CONFLICT_TEXT,
  CO_OWNERS_MAX_TEXT,
  TOO_BIG_TEXT,
  TRANSFERRED_TEXT,
  refusalText,
} from '../flows'
import type { Message } from '../frames'
import { identityTexts, keyId } from '../keys'
import type { AnnouncementChange } from '../announcements'
import type { IntakeChange } from '../channel_follows'
import type { Session } from '../session'
import type { Remote } from '../handshake'
import { can, channelsOf, P, type HistoryVis, type SystemContent } from '../state'
import { p2pAboutContent, type AboutChange } from '../../server_about'
import { writeCard } from './card'
import type { P2pMemberListChange } from '../../member_list'
import type { RoomColorsChange } from '../../server_colors'
import type { FeatureChoices } from '../../features/state'
import {
  ROOM_PASSWORD_MIN,
  joinListable,
  joinSwitch,
  makeRoomPassword,
  parseRoomJoin,
  roomJoinContent,
  type JoinMode,
} from '../../join_modes'
import { isQuotaError } from '../sync'
import { STORAGE_FULL_TEXT } from '../dm'
import type { ServerCtx } from './context'
import * as ownerPrompts from './owner_prompts'
import { verifying } from './checkpoints'
import {
  SERVER,
  SYNC_TEXT,
  VERIFYING_TEXT,
  ServerError,
  RetryableServerError,
  ServerStorageFull,
  ServerAuthorityDenied,
  newShortId,
  EVERYONE_BITS,
  sizeOfWire,
  type EmitOpts,
  type ChannelPatch,
} from './types'
import { clip } from '../rate'
import { malformed, readWith } from '../strike'
import { jsonObject, obj, str } from '../../schema'

import { author as readAuthor } from './wire_helpers'
export { author } from './wire_helpers'

// Builds, decides, stores and sends an event of ours, within the room's lock and the device's
// signing lock. `make` writes the content from the plan (its parents, identity-chain position,
// watermark). The device's chain is read from the store and checked again in the transaction
// that stores the event.
export function emit(
  cx: ServerCtx,
  room: string,
  t: string,
  make: (plan: Plan, signedMs: number) => Record<string, unknown>,
  opts: EmitOpts = {}
) {
  return cx.locked(room, () => cx.emitNow(room, t, make, opts))
}

export type BuildContent = (
  plan: Plan,
  signedMs: number
) => Record<string, unknown> | Promise<Record<string, unknown>>

export async function emitNow(
  cx: ServerCtx,
  room: string,
  t: string,
  make: BuildContent,
  opts: EmitOpts = {}
): Promise<string> {
  const author = await readAuthor(cx)
  const readOnly = cx.readOnly(room)
  if (readOnly) throw new RetryableServerError(readOnly)
  const rt = cx.ensureRt(room)
  await rt.loading
  const L = opts.L ?? 'a'
  switch (
    core().serverRefusal(t, L === 'a', rt.conflict, !!cx.sumOf(room).upgraded, verifying(cx, room))
  ) {
    case 'conflict':
      throw new RetryableServerError(CONFLICT_TEXT)
    case 'transferred':
      throw new ServerError(TRANSFERRED_TEXT)
    case 'verifying':
      throw new RetryableServerError(VERIFYING_TEXT)
  }
  const dev = keyId(author.dk.pk)
  const chainNow = async () =>
    ((await cx.db.get('meta', chainKey(room, dev))) as DevChain | undefined) ?? null
  const id = await cx.withDevice(dev, async () => {
    let chain = await chainNow()
    if (opts.sealOf !== undefined && chain?.cprev !== opts.sealOf)
      throw new RetryableServerError(SYNC_TEXT)
    const req = { t, L, a: cx.me, dev, to: opts.to, ...(opts.ap ? { ap: opts.ap } : {}) }
    let plan = await cx.host.plan(room, req)
    // A missing last ACL event requires backfill or a stop on a conflicting copy.
    const action = core().serverAction(JSON.stringify(plan), JSON.stringify(chain), L === 'c')
    if (action === 'unknown') throw new RetryableServerError('Unknown server')
    if (action === 'conflict') {
      devices.conflicted(cx, room)
      throw new RetryableServerError(CONFLICT_TEXT)
    }
    if (action === 'sync') {
      if (chain?.aprev) rt.need.add(chain.aprev)
      throw new RetryableServerError(SYNC_TEXT)
    }
    if (action === 'mark') {
      const mp = await cx.host.plan(room, { t: 'mark', L: 'a', a: cx.me, dev })
      await emitOne(cx, room, 'mark', {}, 'a', chain, mp)
      chain = await chainNow()
      plan = await cx.host.plan(room, req)
    }
    const signedMs = core().serverSignedMs(cx.clock.now(), plan.ts, opts.afterMs)
    const content = make(plan, signedMs)
    return emitOne(
      cx,
      room,
      t,
      content instanceof Promise ? await content : content,
      L,
      chain,
      plan,
      signedMs
    )
  })
  if (L === 'c') await owe(cx, room, t)
  return id
}

export async function emitOne(
  cx: ServerCtx,
  room: string,
  t: string,
  content: Record<string, unknown>,
  L: 'a' | 'c',
  chain: DevChain | null,
  plan: Plan,
  signedMs?: number
): Promise<string> {
  const author = await readAuthor(cx)
  const now = cx.clock.now()
  const heads = L === 'c' ? ((await cx.deps.store.room(room))?.heads ?? []).map(h => h.id) : null
  const fields = answer<ChainFields>(
    core().serverPosition(JSON.stringify(plan), JSON.stringify(chain), JSON.stringify(heads))
  )
  const ts = signedMs ?? Math.max(now, plan.ts)
  const rules = cx.sumOf(room).rules ?? RULES_VERSION
  if (L === 'c' && t === 'msg' && typeof content.ch === 'string') {
    const s = cx.sumOf(room)
    const timer = postTimer(
      s.channels[content.ch]?.disappear_seconds,
      s.members[cx.me]?.roles ?? [],
      id => s.roles[id]?.disappear_seconds
    )
    // A hint for readers. Admission always calculates the rule independently.
    if (timer) {
      content = { ...content, exp: timer }
      delete content.prev
      if (sizeOf(content) > contentMax(content)) delete content.exp
    }
  }
  const { id, wire } = buildEvent2(author, room, t, L, content, fields, ts, rules)
  // The wire checks peers apply (a strike there): one of ours that fails them is never kept.
  const v = validate2(wire, room, rules)
  if (!v.ok) throw new ServerError(v.why === 'size' ? TOO_BIG_TEXT : CANT_TEXT)
  const sound = v.wire
  // Our own content needs room too: evicted for in the stated order.
  for (let full = L === 'c' ? await receive.contentFull(cx, room, sound) : null; full;) {
    if (!(await cx.evictForSpace(room, sizeOfWire(sound), full === 'total'))) break
    full = await receive.contentFull(cx, room, sound)
  }
  let out: Judged
  let delta = null
  if (L === 'a') ({ out, delta } = await cx.host.acl(room, id, sound, ts))
  else out = await cx.host.content(room, id, sound, ts)
  if (out.s === 'R') {
    if (out.why === 'forked') {
      devices.conflicted(cx, room)
      throw new RetryableServerError(CONFLICT_TEXT)
    }
    if (out.why === 'auth') throw new ServerAuthorityDenied(CANT_TEXT)
    throw new ServerError(refusalText(out.why))
  }
  if (out.s === 'M') throw new ServerError(CANT_TEXT)
  if (out.s !== 'A' && out.s !== 'C') throw new RetryableServerError(CANT_TEXT)
  let res
  try {
    res = await insertServer(cx.db, room, id, sound, now, {
      me: cx.me,
      ...checkedUnder(out.s, cx.sumOf(room).rules),
      local: { chain },
      verdict: out,
      lim: cx.storeLimits(),
    })
  } catch (e) {
    await reload(cx, room)
    if (!isQuotaError(e)) throw e
    cx.storageFull = true
    throw new ServerStorageFull(STORAGE_FULL_TEXT)
  }
  if (res.status !== 'new') {
    // The evaluator took it but it isn't stored: start again from what is.
    await reload(cx, room)
    if (res.status === 'full') throw new ServerStorageFull(cx.deps.dms.fullText(res.why))
    throw new RetryableServerError("Couldn't save that")
  }
  cx.storageFull = false
  noteDeadline(cx, res)
  if (t === 'migrate') transfer.migrateArrived(cx, cx.ensureRt(room))
  const cached = cx.rooms.get(room)
  if (cached && cached.lastSeq < res.rec.seq)
    cx.rooms.set(room, { ...cached, lastSeq: res.rec.seq })
  if (delta) await receive.applyDelta(cx, room, delta)
  if (L === 'c') {
    await receive.purgeRedacted(cx, room, res.rec)
    await serve.fillViews(cx, room, typeof sound.c?.ch === 'string' ? sound.c.ch : '')
  }
  if (!expired(res.rec, cx.clock.now()))
    cx.sync.push(room, id, sound as unknown as Wire, res.rec.disappearAt)
  cx.sync.announce(room)
  cx.changed(room)
  const ready = L === 'c' ? await sealsStored(cx, room, [res.rec]) : [res.rec]
  cx.aimed(ready)
  const keep = await durableEvents(cx, ready, [res.rec])
  const durable = ready.filter(r => keep.has(r))
  noteStored(cx, room, durable)
  void runNotices(cx, room, durable, true).catch(() => {})
  if (keep.has(res.rec)) void restoreOn(cx, room, [res.rec]).catch(() => {})
  if (t === 'msg' && typeof sound.c?.ch === 'string') cx.deps.onOwnMessage?.(room, sound.c.ch)
  return id
}

// Reloads a room's evaluator from what is stored (after a failed store).
export async function reload(cx: ServerCtx, room: string) {
  const r = await cx.deps.store.room(room)
  if (r) await cx.load(r)
}

// A new server: its owners are fixed in its genesis. With co-owners it takes two
// rounds over a session with each (each agrees when asked, answerCoOwner): the creator assembles the
// whole genesis content without the owners' device certificates, naming each co-owner's
// device of that session, and sends it; each co-owner checks it and returns its certificate
// over the digest of that content (binding.ts genesisDigest); the creator adds them and signs.
// Then a #general channel and the settings.
export async function create(
  cx: ServerCtx,
  name: string,
  coOwners: string[] = []
): Promise<string> {
  const author = await readAuthor(cx)
  const clean = clip(name.trim(), cx.local.server.nameMax) || 'P2P server'
  const dk = keyId(author.dk.pk)
  if (coOwners.length > SERVER.coOwners) throw new ServerError(CO_OWNERS_MAX_TEXT)
  const sessions = coOwners.map(ik => {
    const s = cx.deps.node.readySessions(ik).find(x => x.remote?.ik === ik)
    if (!s?.remote) throw new ServerError('Every co-owner must be online')
    return s
  })
  // From rules 6 each owner's entry names the digest of its identity's hybrid key: a co-owner's is
  // the one its hybrid handshake with us pinned.
  const quantum = quantumRules(RULES_VERSION)
  const coOwner = (r: Remote) => {
    if (quantum && r.hk === null) throw new ServerError(`${cx.nameOf(r.ik)} must update first`)
    return { ik: r.ik, dk: r.dk, ...(quantum ? { ikd: r.hk as string } : {}) }
  }
  const owners = [
    { ik: cx.me, dk, ...ownerKey(author.ik, RULES_VERSION) },
    ...sessions.map(s => coOwner(s.remote!)),
  ]
  const bare: Record<string, unknown> = {
    rules: RULES_VERSION,
    nonce: b64u(randomBytes(16)),
    owners,
    everyone_bits: EVERYONE_BITS,
    name: clean,
    cert: cx.deps.node.cert,
    profile: cx.deps.node.profile,
  }
  const binding = cx.deps.node.binding
  if (binding) bare.binding = binding
  const dcerts = [genesisBundle(author.ik, dk, bare).dcert]
  // Every owner's certificate is about as long as ours: don't ask anyone for a genesis that
  // can't be sent.
  const est = { ...bare, owners: owners.map(o => ({ ...o, dcert: dcerts[0] })) }
  if (sizeOf(est) > LIMITS2.aclContent) throw new ServerError(TOO_BIG_TEXT)
  for (const s of sessions) dcerts.push(await askBundle(cx, s, bare))
  const content = { ...bare, owners: owners.map((o, i) => ({ ...o, dcert: dcerts[i] })) }
  const now = cx.clock.now()
  const { id: room, wire } = buildEvent2(
    author,
    null,
    'genesis',
    'a',
    content,
    { seq: 0 },
    now,
    RULES_VERSION
  )
  const genesis = validate2(wire, null)
  if (!genesis.ok) throw new ServerError(TOO_BIG_TEXT)
  await cx.putRoom({
    ...blankRoom(room, '', now),
    kind: 'server',
    name: clean,
    chans: {},
    server: null,
    since: now,
  })
  await cx.locked(room, async () => {
    const res = await cx.withDevice(dk, () => cx.take(room, room, genesis.wire, now))
    if (res.status !== 'new') throw new ServerError("Couldn't create the server")
    await cx.db.put('outbox', { id: room, room, created: now, deliveredTo: [] })
  })
  const general = newShortId()
  await cx.emit(room, 'channel', () => ({ id: general, name: 'general', kind: 'text', pos: 0 }))
  await cx.emit(room, 'settings', () => ({
    name: clean,
    history: 'shared',
    system: { ch: general, join: true, leave: true },
  }))
  return room
}

// Round two with one co-owner: the genesis content without certificates goes out, its device
// certificate over that content's digest comes back.
export async function askBundle(cx: ServerCtx, s: Session, g: Record<string, unknown>) {
  const r = s.remote!
  const reply = await cx.request(
    s,
    { t: 'gbundle', room: g.nonce as string, g },
    cx.local.server.coOwnerMs
  )
  const dcert = (reply?.b as { dcert?: unknown } | undefined)?.dcert
  if (typeof dcert !== 'string' || !deviceCertOk(r.ik, genesisSrv(g), r.ik, r.dk, '', dcert))
    throw new ServerError(`${cx.nameOf(r.ik)} didn't agree to be a co-owner`)
  return dcert
}

// A contact we agreed to co-own a server with sends its genesis content: we sign our device's
// certificate over its digest if it is a genesis of rules we know, by that contact, with no
// certificates yet, listing us once with this device.
// The genesis content goes on as it came: its other fields are checked where they are read.
const bundleFrame = obj({
  room: str(),
  g: jsonObject.refine(g => bytesOf(g.nonce, 16) !== null, 'a genesis with a nonce'),
})

export function onBundle(cx: ServerCtx, m: Message, s: Session) {
  const from = s.remote?.ik
  const read = readWith(bundleFrame, m, 'bundle')
  if ('unknown' in read) return
  if (!from || 'strike' in read) return s.strike(malformed('bundle'))
  const { room, g } = read.v
  const author = cx.deps.node.author()
  const dk = author ? keyId(author.dk.pk) : ''
  const owners = Array.isArray(g.owners) ? g.owners : []
  const ok =
    !!author &&
    cx.deps.node.contact(from)?.state === 'mutual' &&
    room === g.nonce &&
    knownRules(g.rules) &&
    aclContentOk('genesis', g) &&
    sizeOf(g) <= LIMITS2.aclContent &&
    owners.every(o => isRecord(o) && o.dcert === undefined) &&
    owners.some(o => isRecord(o) && o.ik === from) &&
    owners.filter(o => isRecord(o) && o.ik === cx.me).length === 1 &&
    owners.some(o => isRecord(o) && o.ik === cx.me && o.dk === dk)
  if (!ok || !author) return answerBundle(cx, s, room, g, ok)
  // Asked here (coOwnerAsks): agreed or declined from the UI, or no answer in time.
  const key = `${from}\n${room}`
  if (cx.coAsks.size >= cx.local.server.coOwnerAsks && !cx.coAsks.has(key))
    return answerBundle(cx, s, room, g, false)
  ownerPrompts.offer(cx, cx.coAsks, key, {
    from,
    name: typeof g.name === 'string' ? clip(g.name, cx.local.server.nameMax) : '',
    room,
    g,
    s,
  })
}

export function answerBundle(
  cx: ServerCtx,
  s: Session,
  room: string,
  g: Record<string, unknown>,
  ok: boolean
) {
  const author = cx.deps.node.author()
  const dk = author ? keyId(author.dk.pk) : ''
  // From rules 6 our entry must name our own key: our certificate covers it.
  const entry = Array.isArray(g.owners)
    ? (g.owners as { ik?: unknown; dk?: unknown; ikd?: unknown }[]).find(
        o => o.ik === cx.me && o.dk === dk
      )
    : undefined
  const keyed = !quantumRules(g.rules) || (!!author && entry?.ikd === identityTexts(author.ik).d)
  const b = ok && author && keyed ? { dcert: genesisBundle(author.ik, dk, g).dcert } : null
  void s.send({ t: 'gbundled', room, ok: !!b, ...(b ? { b } : {}) }).catch(() => {})
}

// Contacts asking to list us as co-owner of a server they are creating.
export function coOwnerAsks(cx: ServerCtx) {
  return [...cx.coAsks].map(([key, a]) => ({ key, from: a.from, name: a.name }))
}

export function answerCoOwner(cx: ServerCtx, key: string, yes: boolean) {
  const a = ownerPrompts.take(cx.coAsks, key)
  if (!a) return
  answerBundle(cx, a.s, a.room, a.g, yes)
  cx.changed('')
}

// The server's description and icon (`about`): the admitted content with only our fields
// changed, so fields a newer app wrote stay.
// A change of the card writes the sections an invite shows into the register, which invitees
// receive, and the whole card as content, which only members are served, when it has more.
export async function setAbout(cx: ServerCtx, room: string, change: AboutChange) {
  if (!can(cx.sumOf(room), cx.me, P.ManageServer)) throw new ServerError(CANT_TEXT)
  const { preview: edit, ...rest } = change
  const current = () => cx.sumOf(room).about as Record<string, unknown> | null
  if (!edit) return cx.emit(room, 'about', () => p2pAboutContent(current(), rest))
  return cx.locked(room, () => writeCard(cx, room, edit, rest))
}

// Who sees the member list (`member_list`): the admitted content with only our change, so fields
// a newer app wrote stay.
export async function setMemberList(cx: ServerCtx, room: string, change: P2pMemberListChange) {
  return command(cx, room, { op: 'setMemberList', change }, s => s.memberList)
}

// The header's colors (`colors`): the admitted content with only our change, so fields a newer
// app wrote stay.
export async function setColors(cx: ServerCtx, room: string, change: RoomColorsChange) {
  return command(cx, room, { op: 'setColors', change }, s => s.colors)
}

// How people join (`join_mode`), with a new password for a password room: the admitted content
// with only our change, so fields a newer app wrote stay. A switch that ends the invites made so
// far revokes the codes we may revoke.
export async function setJoinMode(
  cx: ServerCtx,
  room: string,
  mode: JoinMode,
  password?: string,
  listed?: boolean
) {
  const s = cx.sumOf(room)
  if (!can(s, cx.me, P.ManageServer)) throw new ServerError(CANT_TEXT)
  const cur = parseRoomJoin(s.joinMode)
  if (password !== undefined && password.length < ROOM_PASSWORD_MIN)
    throw new ServerError(`Use at least ${ROOM_PASSWORD_MIN} characters`)
  if (mode === 'password' && password === undefined && !cur.pw)
    throw new ServerError('Pick a password')
  const pw = password === undefined ? undefined : await makeRoomPassword(password)
  const list = joinListable(mode) ? listed : false
  await cx.emit(room, 'join_mode', () =>
    roomJoinContent(cx.sumOf(room).joinMode as Record<string, unknown> | null, {
      mode,
      ...(pw ? { pw } : {}),
      ...(list !== undefined ? { listed: list } : {}),
    })
  )
  if (!joinSwitch(cur.mode, mode).revokeCodes) return
  for (const c of Object.values(cx.sumOf(room).codes))
    await codesOps.revokeCode(cx, room, c.h).catch(() => {})
  // A closed room also withdraws the invites nobody used yet, where we may.
  if (mode !== 'closed') return
  for (const [ik, m] of Object.entries(cx.sumOf(room).members))
    if (m.m === 'invite') await cx.emit(room, 'uninvite', () => ({ to: ik })).catch(() => {})
}

// Pauses invites until `until` (ms; null until resumed), or resumes them with `pause` null.
// `via`: the automation doc a runner pauses them for.
export async function setJoinsPause(
  cx: ServerCtx,
  room: string,
  pause: RoomPause | null,
  via?: string
) {
  const s = cx.sumOf(room)
  if (!can(s, cx.me, P.ManageServer)) throw new ServerError(CANT_TEXT)
  await cx.emit(room, 'joins', () => {
    const kept: Record<string, unknown> = { ...(cx.sumOf(room).joins ?? {}) }
    delete kept.via
    return { ...roomPauseContent(kept, pause), ...viaField(via) }
  })
}

// Pauses or resumes every automation of the room; locked ones keep running.
export async function setAutomationsPaused(cx: ServerCtx, room: string, paused: boolean) {
  await command(cx, room, { op: 'setAutomationsPaused', paused }, s => s.autoState)
}

// Turns role memory on or off: the roles of members who rejoin come back (`memory_runs.ts`).
export async function setRoleMemory(cx: ServerCtx, room: string, memory: boolean) {
  await command(cx, room, { op: 'setRoleMemory', memory }, s => s.autoState)
}

// How long the room keeps its files: `keep` seconds after a message is posted, 0 until removed.
export async function setFileKeep(cx: ServerCtx, room: string, keep: number) {
  await command(cx, room, { op: 'setFileKeep', keep }, s => s.files)
}

// The bridges the room is published through and what visitors may do there (`visitors`): the
// admitted content with only our change, so fields a newer version wrote stay.
export async function setVisitors(cx: ServerCtx, room: string, change: VisitorsChange) {
  await command(cx, room, { op: 'setVisitors', change }, s => s.visitors)
}

export async function setChannelIntake(
  cx: ServerCtx,
  room: string,
  ch: string,
  change: IntakeChange
) {
  return command(
    cx,
    room,
    { op: 'setChannelIntake', ch, change: { ...change } },
    s => s.intake?.[ch]
  )
}

export async function setAnnouncement(
  cx: ServerCtx,
  room: string,
  ch: string,
  change: AnnouncementChange
) {
  return command(cx, room, { op: 'setAnnouncement', ch, change: { ...change } }, s => s.annc?.[ch])
}

// Only a manager of channels can change a live channel's own choices.
export async function setChannelFeatures(
  cx: ServerCtx,
  room: string,
  ch: string,
  change: FeatureChoices
) {
  return command(cx, room, { op: 'setChannelFeatures', ch, change }, s => s.channelFeatures?.[ch])
}

// The room's feature choices (`features`): the admitted value with only our change, so keys a
// newer app wrote stay.
export async function setFeatures(cx: ServerCtx, room: string, change: FeatureChoices) {
  return command(cx, room, { op: 'setFeatures', change }, s => s.features)
}

export function setName(cx: ServerCtx, room: string, name: string, color?: number | null) {
  return command(cx, room, { op: 'setName', name, color }, s => s.settings)
}

export function setHistory(cx: ServerCtx, room: string, vis: HistoryVis) {
  return command(cx, room, { op: 'setHistory', history: vis }, s => s.settings)
}

export function setSystem(cx: ServerCtx, room: string, sys: SystemContent) {
  return command(cx, room, { op: 'setSystem', system: { ...sys } }, s => s.settings)
}

// The place after every channel and separator of the room's channel list.
export const lastPlace = (s: Summary, lim: Parameters<typeof channelsOf>[1]) =>
  Math.max(
    -1,
    ...channelsOf(s, lim).map(c => c.pos),
    ...Object.values(s.separators ?? {}).map(p => p.pos)
  ) + 1

// Ordinary creation and creation with category rules use the same locked channel draft.
export function channelRequest(
  cx: ServerCtx,
  s: Summary,
  id: string,
  name: string,
  opts: import('./types').NewChannel
) {
  return {
    id,
    name,
    kind: opts.kind ?? 'text',
    pos: Math.ceil(lastPlace(s, cx.local.display)),
    restrict: !!opts.restrictView,
    forums: FORUMS_ENABLED,
  }
}

export function addChannel(
  cx: ServerCtx,
  room: string,
  name: string,
  opts: import('./types').NewChannel = {}
) {
  const id = newShortId()
  return command(cx, room, s => ({
    op: 'addChannel',
    ...channelRequest(cx, s, id, name, opts),
  })).then(() => id)
}

// Restrictions and slow mode (seconds) too; a restriction off or slow mode 0 is left out.
// `via`: the automation doc a runner changes it for.
export function editChannel(
  cx: ServerCtx,
  room: string,
  id: string,
  patch: ChannelPatch,
  via?: Via
) {
  return command(cx, room, { op: 'editChannel', ch: id, patch, ...viaField(via) })
}

// A channel overwrite (`chperm`): `subj` is `r:<role>` or `u:<ik>`; allow and deny 0
// clear it. `via`: the automation doc a runner changes it for, and when it is undone.
export function setOverwrite(
  cx: ServerCtx,
  room: string,
  ch: string,
  subj: string,
  allow: number,
  deny: number,
  reason?: string,
  via?: Via
) {
  return cx.emit(room, 'chperm', () => ({
    ch,
    subj,
    allow,
    deny,
    ...reasonField(reason),
    ...viaField(via),
  }))
}
