import * as receive from './receive'
import * as views from './views'
import { cleanPic } from '../pictures'
import { isRecord } from '../../bytes'
import { b64u, bytesOf, fromB64u, randomBytes } from '../canonical'
import { blankRoom } from '../dag'
import { validate2, type WireV2 } from '../event_v2'
import { serverWire, type CodeRecord } from '../db'
import { type Wire } from '../event_v1'
import type { Message } from '../frames'
import { peerId, liveCerts } from '../keys'
import type { Session } from '../session'
import {
  can,
  channelsOf,
  LIMITS as STATE_LIMITS,
  memberOf,
  membershipOf,
  nameOf,
  P,
} from '../state'
import type { ServerCtx } from './context'
import {
  SERVER,
  NOBODY_ONLINE,
  BAD_CODE,
  CLOSED_TEXT,
  LINK_SLOT,
  REDEEM_TEXT,
  ServerError,
  encodeCode,
  encodeLink,
  parseCode,
  parseLink,
  codeHash,
} from './types'
import {
  ROOM_KDF,
  joinAdmits,
  joinListable,
  keyMatches,
  parseRoomJoin,
  roomPasswordKey,
} from '../../join_modes'
import { p2pAbout } from '../../server_about'
import { listingBy, listingProblem, type ListingFields, type SignedListing } from '../listing'
import { parseRoomPause, roomPaused } from '../../invite_rules'
import { clip } from '../rate'
import { badSignature, malformed, readRoom, readWith, unentitled, volume } from '../strike'
import { guarded, obj, str } from '../../schema'
import { syncPart } from './rt'

export async function issueCode(
  cx: ServerCtx,
  room: string,
  ttl: number,
  label = '',
  opts: { ch?: string; max?: number } = {}
) {
  const s = cx.sumOf(room)
  if (cx.myMembership(room) !== 'join') throw new ServerError('Join the server first')
  if (!can(s, cx.me, P.Invite)) throw new ServerError("You can't invite people here")
  if (closed(cx, room)) throw new ServerError(CLOSED_TEXT)
  const now = cx.clock.now()
  // At the cap of live codes, our own expired ones are revoked to make room.
  if (!can(s, cx.me, P.ManageServer)) {
    const mine = Object.entries(s.codes).filter(([, c]) => c.a === cx.me)
    const old = mine
      .filter(([, c]) => (c.exp ?? Infinity) <= now)
      .slice(0, Math.max(0, mine.length - STATE_LIMITS.codesPerMember + 1))
    for (const [id] of old) await cx.emit(room, 'code_revoke', () => ({ code: id }))
    if (mine.length - old.length >= STATE_LIMITS.codesPerMember)
      throw new ServerError('Revoke one of your invites first')
  }
  const secret = b64u(randomBytes(16))
  const hash = codeHash(secret)
  const exp = now + ttl
  const clean = label.trim().slice(0, cx.local.display.label)
  const ch = opts.ch !== undefined && views.canViewCh(cx, room, opts.ch) ? opts.ch : undefined
  const max =
    opts.max !== undefined && Number.isInteger(opts.max) && opts.max >= 1 && opts.max <= 100
      ? opts.max
      : undefined
  await cx.emit(room, 'code', () => ({
    h: hash,
    exp,
    ...(clean ? { label: clean } : {}),
    ...(ch ? { ch } : {}),
    ...(max ? { max } : {}),
  }))
  const rec: CodeRecord = { hash, room, secret, exp, label: clean, created: now }
  await cx.db.put('codes', rec)
  return codeText(cx, room, secret)
}

// The code string: the room, its name, the secret, and the peer ids of up to 4 members who
// can let people in (us first). No identities, addresses or anything else.
export function codeText(cx: ServerCtx, room: string, secret: string) {
  const s = cx.sumOf(room)
  const peers = [cx.deps.node.peerId]
  for (const ik of cx.joinedOthers(room)) {
    if (peers.length >= SERVER.codePeers) break
    if (!can(s, ik, P.Invite)) continue
    const d = cx.deps.node.anyDevicesOf(ik)
    const cert = d ? liveCerts(d.certs, d.revocations)[0] : undefined
    if (cert) peers.push(peerId(cert.dk))
  }
  const c = codeByHash(cx, room, codeHash(secret))
  const chn = c?.ch ? channelsOf(s, cx.local.display).find(x => x.id === c.ch)?.name : undefined
  return encodeCode({
    v: 1,
    room,
    name: nameOf(s, cx.local.display)?.name ?? 'P2P server',
    ...(c ? { code: c.id } : {}),
    secret,
    peers,
    ...(c?.ch && chn ? { ch: c.ch, chn } : {}),
  })
}

// Whether the room's invites are paused now, by this device's clock (its `joins` register).
const paused = (cx: ServerCtx, room: string) =>
  roomPaused(parseRoomPause(cx.sumOf(room).joins), cx.clock.now())

// Whether the room lets nobody new in (its `join_mode` register).
const closed = (cx: ServerCtx, room: string) =>
  parseRoomJoin(cx.sumOf(room).joinMode).mode === 'closed'

// Whether this device lets in people who come with the room's link: as the account's setting
// says, by default for owners and Manage server holders.
const letsIn = (cx: ServerCtx, room: string) => {
  const choice = cx.deps.letIn?.() ?? 'auto'
  if (choice !== 'auto') return choice === 'on'
  const s = cx.sumOf(room)
  return s.owners.includes(cx.me) || can(s, cx.me, P.ManageServer)
}

// The room's link: its name and the peer ids of up to 4 members who may let people in (us
// first). No identities, addresses or anything else.
export function linkText(cx: ServerCtx, room: string) {
  return encodeLink({ v: 1, room, name: roomName(cx, room), peers: linkPeers(cx, room) })
}

const roomName = (cx: ServerCtx, room: string) =>
  nameOf(cx.sumOf(room), cx.local.display)?.name ?? 'P2P server'

const linkPeers = (cx: ServerCtx, room: string) => {
  const s = cx.sumOf(room)
  const peers = [cx.deps.node.peerId]
  for (const ik of cx.joinedOthers(room)) {
    if (peers.length >= SERVER.codePeers) break
    if (!can(s, ik, P.Invite)) continue
    const d = cx.deps.node.anyDevicesOf(ik)
    const cert = d ? liveCerts(d.certs, d.revocations)[0] : undefined
    if (cert) peers.push(peerId(cert.dk))
  }
  return peers
}

// What this device lists of the room in server search, signed: while the room is listed in a
// mode that can be, we may change how people join, and this device lets people in. Null
// otherwise, or without the identity key here.
export function signedListing(cx: ServerCtx, room: string, ts: number): SignedListing | null {
  if (cx.myMembership(room) !== 'join') return null
  const s = cx.sumOf(room)
  const join = parseRoomJoin(s.joinMode)
  if (!join.listed || !joinListable(join.mode) || !can(s, cx.me, P.ManageServer)) return null
  if (!letsIn(cx, room)) return null
  const fields: ListingFields = {
    name: roomName(cx, room),
    about: p2pAbout(s.about).text ?? '',
    by: listingBy(cx.deps.node.name),
    mode: join.mode,
    peers: linkPeers(cx, room),
  }
  if (listingProblem(room, fields) !== null) return null
  return cx.deps.node.signListing(room, fields, ts)
}

// The live code with this hash (codes are named by their event id).
export function codeByHash(cx: ServerCtx, room: string, hash: string) {
  for (const [id, c] of Object.entries(cx.sumOf(room).codes)) if (c.h === hash) return { id, ...c }
  return null
}

// Revokes a code once synced (moderate), refusing it here meanwhile; null if cancelled.
export async function revokeCodeSynced(cx: ServerCtx, room: string, hash: string) {
  const key = `${room}\n${hash}`
  cx.holding.add(key)
  try {
    return await cx.moderate(room, { act: 'Revoke an invite code' }, () =>
      revokeCode(cx, room, hash)
    )
  } finally {
    cx.holding.delete(key)
  }
}

export async function revokeCode(cx: ServerCtx, room: string, hash: string) {
  const cur = codeByHash(cx, room, hash)
  if (!cur) throw new ServerError('Unknown invite')
  await cx.emit(room, 'code_revoke', () => ({ code: cur.id }))
}

// Live codes of a room, with the code string for those we issued here.
export async function codes(cx: ServerCtx, room: string) {
  const s = cx.sumOf(room)
  const mine = new Map((await cx.db.getAllFromIndex('codes', 'room', room)).map(c => [c.hash, c]))
  const paused = cx.pausedCodes(room)
  const out: {
    hash: string
    exp: number
    revoked: boolean
    label: string
    by: string
    text: string | null
    paused?: true
    uses?: number
    max?: number
    ch?: string
  }[] = []
  const used = new Map<string, number>()
  for (const m of Object.values(s.members))
    if (m.codeId) used.set(m.codeId, (used.get(m.codeId) ?? 0) + 1)
  for (const [id, c] of Object.entries(s.codes)) {
    const rec = mine.get(c.h)
    mine.delete(c.h)
    out.push({
      hash: c.h,
      exp: c.exp ?? rec?.exp ?? 0,
      revoked: false,
      label: c.label ?? rec?.label ?? '',
      by: c.a,
      text: rec ? codeText(cx, room, rec.secret) : null,
      ...(paused.has(c.h) ? { paused: true as const } : {}),
      uses: used.get(id) ?? 0,
      ...(c.max !== undefined ? { max: c.max } : {}),
      ...(c.ch !== undefined ? { ch: c.ch } : {}),
    })
  }
  // Ours that are no longer live: revoked, or dead with our right to invite.
  for (const rec of mine.values())
    out.push({
      hash: rec.hash,
      exp: rec.exp,
      revoked: true,
      label: rec.label,
      by: cx.me,
      text: null,
    })
  return out.sort((a, b) => b.exp - a.exp)
}

// Joins with a code: dials the members it names until one lets us in.
export async function redeem(cx: ServerCtx, text: string): Promise<string> {
  const code = parseCode(text)
  if (!code) throw new ServerError(BAD_CODE)
  if (cx.myMembership(code.room) === 'join') return code.room
  if (!cx.rooms.has(code.room) && (await cx.isDmId(code.room))) throw new ServerError(BAD_CODE)
  const now = cx.clock.now()
  const had = cx.rooms.get(code.room)
  if (!had)
    await cx.putRoom({
      ...blankRoom(code.room, '', now),
      kind: 'server',
      name: code.name,
      chans: {},
      server: null,
      joining: { at: now, via: 'code' },
      since: now,
    })
  else await cx.updateRoom(code.room, cur => ({ ...cur, joining: { at: now, via: 'code' } }))
  syncPart(cx.ensureRt(code.room)).joinPosted = false
  let why: string | null = null
  for (const peer of code.peers) {
    const s = await cx.deps.node.dialPeer(peer, { rci: code.room })
    if (!s || !s.remote) continue
    const reply = await cx.request(s, {
      t: 'gredeem',
      room: code.room,
      ...(code.code ? { code: code.code } : {}),
      secret: code.secret,
      profile: cx.deps.node.profile,
    })
    if (reply?.ok === true) {
      cx.prefer(code.room, s.remote.ik)
      // The invite they posted for us: it enters the room once we hold what it sits on.
      if (isRecord(reply.ev)) {
        const ev = reply.ev as unknown as WireV2
        await cx.updateRoom(code.room, cur => ({
          ...cur,
          joining: { at: cur.joining?.at ?? now, via: 'code', ev },
        }))
        void cx.locked(code.room, () => takeInvite(cx, code.room)).catch(() => {})
      }
      cx.changed(code.room)
      return code.room
    }
    const w = typeof reply?.why === 'string' ? reply.why : null
    if (w && w in REDEEM_TEXT) {
      // Busy or unknown at one member: another may let us in.
      if (w !== 'unknown' || !why) why = w
      if (w !== 'unknown' && w !== 'busy') break
    }
  }
  if (!had) await forgetEmpty(cx, code.room)
  else await cx.updateRoom(code.room, cur => ({ ...cur, joining: null }))
  throw new ServerError(why ? REDEEM_TEXT[why] : NOBODY_ONLINE)
}

export async function forgetEmpty(cx: ServerCtx, room: string) {
  if (await cx.dropEmpty(room)) cx.changed(room)
}

export function request(
  cx: ServerCtx,
  s: Session,
  msg: Message,
  ms = cx.local.server.redeemMs
): Promise<Message | null> {
  return new Promise(resolve => {
    const key = `${s.peer}\n${msg.room as string}`
    const timer = cx.clock.set(() => {
      cx.waiters.delete(key)
      resolve(null)
    }, ms)
    cx.waiters.set(key, m => {
      cx.clock.clear(timer)
      cx.waiters.delete(key)
      resolve(m)
    })
    s.onClose(() => cx.waiters.get(key)?.({ t: 'gredeemed', ok: false }))
    void s.send(msg).catch(() => resolve(null))
  })
}

export function onRedeemed(cx: ServerCtx, m: Message, s: Session) {
  const read = readRoom(m)
  if ('unknown' in read) return
  if ('strike' in read) return s.strike(read.strike)
  cx.waiters.get(`${s.peer}\n${read.v.room}`)?.(m)
}

// The invite an admitting member posted for us: through the pending store, so it is decided
// once we hold its ACL parents; our join follows (afterState).
export async function takeInvite(cx: ServerCtx, room: string) {
  const r = cx.rooms.get(room)
  const wire = r?.joining?.ev
  if (!wire) return
  const m = cx.myMembership(room)
  if (m !== 'invite' && m !== 'join') {
    const v = await receive.checkWire(cx, room, wire)
    // Before the genesis is here it can't be judged: kept until a stored event retries it.
    if (!v.ok && v.later) return
    if (v.ok) await cx.take(room, v.id, v.wire, cx.clock.now())
  }
  await cx.updateRoom(room, cur =>
    cur.joining?.ev ? { ...cur, joining: { at: cur.joining.at, via: cur.joining.via } } : null
  )
}

// When a code expires here: when it says, but at most `display.codeTtl` past its own time.
const expiresAt = async (cx: ServerCtx, id: string, exp: number | undefined) => {
  if (exp === undefined) return Infinity
  const rec = await cx.db.get('events', id)
  return rec ? Math.min(exp, serverWire(rec).ev.ts + cx.local.display.codeTtl) : exp
}

const sized =
  (bytes: number) =>
  (x: unknown): x is string =>
    bytesOf(x, bytes) !== null

const redeemFrame = obj({ room: str(), secret: guarded(sized(16), 'a code secret') })
const joinFrame = obj({ room: str(), pw: guarded(sized(32), 'a password key').optional() })
const inviteFrame = obj({ room: str(), name: str() })

// Someone redeems a code with us: we check it by our own clock and, if it holds, post an
// invite for them that names the code, send it to them and let them sync the ACL for
// a while. The invite is withdrawn if they don't join by then (lapseRedeems).
export async function onRedeem(cx: ServerCtx, m: Message, s: Session) {
  const r = s.remote
  const read = readWith(redeemFrame, m, 'redeem')
  if ('unknown' in read) return
  if (!r || 'strike' in read) return s.strike(malformed('redeem'))
  const { room, secret } = read.v
  const n = (cx.redeems.get(s) ?? 0) + 1
  cx.redeems.set(s, n)
  if (n > cx.local.server.redeems) return s.strike(volume('redeem'))
  const answer = (ok: boolean, why?: string, ev?: Wire) =>
    void s
      .send({ t: 'gredeemed', room, ok, ...(why ? { why } : {}), ...(ev ? { ev } : {}) })
      .catch(() => {})
  const st = cx.sumOf(room)
  if (cx.myMembership(room) !== 'join' || !can(st, cx.me, P.Invite) || cx.frozen(room))
    return answer(false, 'unknown')
  if (closed(cx, room)) return answer(false, 'closed')
  const hash = codeHash(secret)
  if (cx.holding.has(`${room}\n${hash}`)) return answer(false, 'revoked')
  // The code the link names (its id), else the live code with this secret's hash.
  const named = typeof m.code === 'string' ? st.codes[m.code] : undefined
  const code =
    typeof m.code === 'string'
      ? named?.h === hash
        ? { id: m.code, ...named }
        : null
      : codeByHash(cx, room, hash)
  if (named && named.h !== hash) return answer(false, 'unknown')
  if (!code) {
    const rec = await cx.db.get('codes', hash)
    return answer(false, rec && rec.room === room ? 'revoked' : 'unknown')
  }
  const now = cx.clock.now()
  if ((await expiresAt(cx, code.id, code.exp)) <= now) return answer(false, 'expired')
  const cur = membershipOf(st, r.ik)
  if (
    cur !== 'join' &&
    code.max !== undefined &&
    Object.values(st.members).filter(m => m.codeId === code.id).length >= code.max
  )
    return answer(false, 'used')
  if (cur === 'ban') return answer(false, 'banned')
  if (cur === 'join') {
    cx.prefer(room, r.ik)
    return answer(true)
  }
  if (paused(cx, room)) return answer(false, 'paused')
  const map = cx.redeemersOf(room)
  if (!map.has(r.ik)) {
    const perCode = [...map.values()].filter(x => x.code === code.id).length
    const lim = cx.local.server
    if (perCode >= lim.redeemsPerCode || map.size >= lim.redeemsPerRoom)
      return answer(false, 'busy')
  }
  let add = memberOf(st, r.ik)?.adds?.[0]
  let at: number | undefined
  if (cur !== 'invite') {
    if (!cx.codeOpen(room, code.id, now)) return answer(false, 'busy')
    // The slot is taken before signing, so redeems at the same moment can't pass it.
    const use = cx.codeUseOf(room, code.id)
    use.adds.push(now)
    try {
      add = await cx.emit(room, 'add', () => ({ to: r.ik, code: code.id }))
    } catch {
      const i = use.adds.lastIndexOf(now)
      if (i >= 0) use.adds.splice(i, 1)
      return answer(false, 'unknown')
    }
    at = now
  }
  const ev = add ? (await cx.db.get('events', add))?.wire : undefined
  if (!map.has(r.ik) && add)
    map.set(r.ik, {
      code: code.id,
      until: now + cx.local.server.redeemTtl,
      add,
      ...(at !== undefined ? { at } : {}),
    })
  cx.redeemers.set(room, map)
  cx.prefer(room, r.ik)
  answer(true, undefined, ev)
}

// Joins with a room's link (and its password, for a password room): dials the members it names
// until one lets us in. A room that needs a password says which settings make its key.
export async function joinByLink(cx: ServerCtx, text: string, password?: string): Promise<string> {
  const link = parseLink(text)
  if (!link) throw new ServerError(BAD_CODE)
  if (cx.myMembership(link.room) === 'join') return link.room
  if (!cx.rooms.has(link.room) && (await cx.isDmId(link.room))) throw new ServerError(BAD_CODE)
  const now = cx.clock.now()
  const had = cx.rooms.get(link.room)
  if (!had)
    await cx.putRoom({
      ...blankRoom(link.room, '', now),
      kind: 'server',
      name: link.name,
      chans: {},
      server: null,
      joining: { at: now, via: 'code' },
      since: now,
    })
  else await cx.updateRoom(link.room, cur => ({ ...cur, joining: { at: now, via: 'code' } }))
  syncPart(cx.ensureRt(link.room)).joinPosted = false
  let why: string | null = null
  for (const peer of link.peers) {
    const s = await cx.deps.node.dialPeer(peer, { rci: link.room })
    if (!s || !s.remote) continue
    // The key goes only to the member whose settings made it.
    let key: string | undefined
    const ask = () =>
      cx.request(s, {
        t: 'gjoin',
        room: link.room,
        profile: cx.deps.node.profile,
        ...(key ? { pw: key } : {}),
      })
    let reply = await ask()
    const pw = isRecord(reply?.pw) ? reply.pw : null
    const kdf = reply?.why === 'password' ? kdfOf(pw) : null
    if (kdf && password) {
      key = b64u(await roomPasswordKey(password, kdf))
      reply = await ask()
    }
    if (reply?.ok === true) {
      cx.prefer(link.room, s.remote.ik)
      if (isRecord(reply.ev)) {
        const ev = reply.ev as unknown as WireV2
        await cx.updateRoom(link.room, cur => ({
          ...cur,
          joining: { at: cur.joining?.at ?? now, via: 'code', ev },
        }))
        void cx.locked(link.room, () => takeInvite(cx, link.room)).catch(() => {})
      }
      cx.changed(link.room)
      return link.room
    }
    const w = typeof reply?.why === 'string' ? reply.why : null
    if (w && w in REDEEM_TEXT) {
      if (w !== 'unknown' || !why) why = w
      if (w !== 'unknown' && w !== 'busy') break
    }
  }
  if (!had) await forgetEmpty(cx, link.room)
  else await cx.updateRoom(link.room, cur => ({ ...cur, joining: null }))
  throw new ServerError(why ? REDEEM_TEXT[why] : NOBODY_ONLINE)
}

// The KDF settings a member sent for the room's password, when they are at least as strong as a
// new room password's and within what a device computes.
const kdfOf = (pw: Record<string, unknown> | null) => {
  if (!pw || bytesOf(pw.salt, 16) === null) return null
  const within = (x: unknown, lo: number, hi: number) =>
    typeof x === 'number' && Number.isSafeInteger(x) && x >= lo && x <= hi
  if (!within(pw.m, ROOM_KDF.m, 65_536) || !within(pw.t, ROOM_KDF.t, 4) || !within(pw.p, 1, 4))
    return null
  return { salt: pw.salt as string, m: pw.m as number, t: pw.t as number, p: pw.p as number }
}

// Wrong passwords: every wrong key counts for its identity and for the room. After `WRONG_MAX`
// from one identity for one room within `WRONG_MS`, that identity's tries are refused until the
// window passes, whatever the session; past `ROOM_WRONG_MAX` from anyone, wrong keys are told
// only `busy`. At most `WRONG_KEYS` counters are kept; the one touched longest ago goes first.
const WRONG_MAX = 5
const ROOM_WRONG_MAX = 30
const WRONG_MS = 15 * 60_000
const WRONG_KEYS = 20_000
const wrongTries = new Map<string, number[]>()

const recentTries = (key: string, now: number) => {
  const recent = (wrongTries.get(key) ?? []).filter(t => t > now - WRONG_MS)
  if (recent.length) wrongTries.set(key, recent)
  else wrongTries.delete(key)
  return recent.length
}

const noteWrong = (room: string, ik: string, now: number) => {
  for (const key of [`${room}\n${ik}`, `${room}\n`]) {
    const kept = [...(wrongTries.get(key) ?? []), now].slice(-ROOM_WRONG_MAX)
    wrongTries.delete(key)
    wrongTries.set(key, kept)
  }
  for (const key of wrongTries.keys()) {
    if (wrongTries.size <= WRONG_KEYS) break
    wrongTries.delete(key)
  }
}

// Someone comes with the room's link (`gjoin {room, pw?}`): we let them in by our own reading
// of the room's join mode, as for a code, and post an invite for them without a code. A known
// field that is malformed strikes; unknown fields are ignored.
export async function onJoin(cx: ServerCtx, m: Message, s: Session) {
  const r = s.remote
  const read = readWith(joinFrame, m, 'join')
  if ('unknown' in read) return
  if (!r || 'strike' in read) return s.strike(malformed('join'))
  const { room, pw } = read.v
  const answer = (ok: boolean, why?: string, extra: Record<string, unknown> = {}) =>
    void s.send({ t: 'gjoined', room, ok, ...(why ? { why } : {}), ...extra }).catch(() => {})
  const st = cx.sumOf(room)
  if (cx.myMembership(room) !== 'join' || !can(st, cx.me, P.Invite) || cx.frozen(room))
    return answer(false, 'unknown')
  if (!letsIn(cx, room)) return answer(false, 'unknown')
  const join = parseRoomJoin(st.joinMode)
  const key = pw !== undefined ? fromB64u(pw) : null
  // The settings that make a password room's key are told without counting as a try.
  if (join.mode === 'password' && join.pw && !key) {
    const { salt, m: mem, t, p } = join.pw
    return answer(false, 'password', { pw: { salt, m: mem, t, p } })
  }
  const n = (cx.redeems.get(s) ?? 0) + 1
  cx.redeems.set(s, n)
  if (n > cx.local.server.redeems) return s.strike(volume('join'))
  if (!joinAdmits(join.mode, key ? 'password' : 'none'))
    return answer(false, join.mode === 'closed' ? 'closed' : 'unknown')
  const now = cx.clock.now()
  if (key && recentTries(`${room}\n${r.ik}`, now) >= WRONG_MAX) return answer(false, 'busy')
  if (key && (!join.pw || !keyMatches(key, join.pw))) {
    noteWrong(room, r.ik, now)
    return answer(false, recentTries(`${room}\n`, now) > ROOM_WRONG_MAX ? 'busy' : 'wrong')
  }
  const cur = membershipOf(st, r.ik)
  if (cur === 'ban') return answer(false, 'banned')
  if (cur === 'join') {
    cx.prefer(room, r.ik)
    return answer(true)
  }
  if (paused(cx, room)) return answer(false, 'paused')
  const map = cx.redeemersOf(room)
  if (!map.has(r.ik) && map.size >= cx.local.server.redeemsPerRoom) return answer(false, 'busy')
  let add = memberOf(st, r.ik)?.adds?.[0]
  let at: number | undefined
  if (cur !== 'invite') {
    if (!cx.codeOpen(room, LINK_SLOT, now)) return answer(false, 'busy')
    const use = cx.codeUseOf(room, LINK_SLOT)
    use.adds.push(now)
    try {
      add = await cx.emit(room, 'add', () => ({ to: r.ik }))
    } catch {
      const i = use.adds.lastIndexOf(now)
      if (i >= 0) use.adds.splice(i, 1)
      return answer(false, 'unknown')
    }
    at = now
  }
  const ev = add ? (await cx.db.get('events', add))?.wire : undefined
  if (!map.has(r.ik) && add)
    map.set(r.ik, {
      code: LINK_SLOT,
      until: now + cx.local.server.redeemTtl,
      add,
      ...(at !== undefined ? { at } : {}),
    })
  cx.redeemers.set(room, map)
  cx.prefer(room, r.ik)
  answer(true, undefined, ev ? { ev } : {})
}

// Invites a mutual contact; they see it under "P2P server invites" when they are online.
export async function invite(cx: ServerCtx, room: string, ik: string) {
  const c = cx.deps.node.contact(ik)
  if (!c || c.state !== 'mutual') throw new ServerError('Only mutual contacts can be invited')
  if (closed(cx, room)) throw new ServerError(CLOSED_TEXT)
  if (paused(cx, room)) throw new ServerError(REDEEM_TEXT.paused)
  const cur = membershipOf(cx.sumOf(room), ik)
  if (cur === 'join') throw new ServerError('Already a member')
  if (cur === 'ban') throw new ServerError('This contact is banned from the server')
  if (cur !== 'invite') await cx.emit(room, 'add', () => ({ to: ik }))
  for (const s of cx.deps.node.readySessions(ik)) sendInvite(cx, s, room)
}

export function sendInvite(cx: ServerCtx, s: Session, room: string) {
  if (closed(cx, room)) return
  const m = memberOf(cx.sumOf(room), s.remote?.ik ?? '')
  const add = m?.m === 'invite' ? m.adds?.[0] : undefined
  if (!add) return
  void cx.db.get('events', add).then(rec => {
    if (!rec || rec.unreadable) return
    void s
      .send({
        t: 'ginvite',
        room,
        name: nameOf(cx.sumOf(room), cx.local.display)?.name ?? 'P2P server',
        pic: cleanPic(cx.sumOf(room).about?.pic),
        ev: rec.wire,
      })
      .catch(() => {})
  })
}

// A contact comes online: they hear about invites they haven't answered.
export function offerInvites(cx: ServerCtx, s: Session) {
  const ik = s.remote?.ik
  if (!ik || cx.deps.node.contact(ik)?.state !== 'mutual') return
  for (const room of cx.rooms.keys())
    if (cx.myMembership(room) === 'join' && membershipOf(cx.sumOf(room), ik) === 'invite')
      sendInvite(cx, s, room)
}

export async function onInvite(cx: ServerCtx, m: Message, s: Session) {
  const from = s.remote?.ik
  const read = readWith(inviteFrame, m, 'invite')
  if ('unknown' in read) return
  if (!from || 'strike' in read) return s.strike(malformed('invite'))
  const { room, name } = read.v
  // Only from mutual contacts: nobody else can put rows in our list.
  if (cx.deps.node.contact(from)?.state !== 'mutual') return
  const v = validate2(m.ev, room)
  if (!v.ok) return s.strike(v.why === 'signature' ? badSignature('invite') : malformed('invite'))
  const ev = v.wire.ev
  // An invite of a kind this version does not know: dropped, at no cost.
  if (ev.t !== 'add') return
  if (v.wire.c?.to !== cx.me || ev.a !== from) return s.strike(unentitled('invite'))
  const cur = cx.rooms.get(room)
  if (cur && (cur.joining || cx.myMembership(room) === 'join')) return
  if (!cur && (await cx.isDmId(room))) return
  const pending = [...cx.rooms.values()].filter(r => r.invite).length
  if (!cur && pending >= cx.local.server.invites) return
  const now = cx.clock.now()
  await cx.putRoom({
    ...(cur ?? { ...blankRoom(room, '', now), kind: 'server', chans: {}, server: null }),
    name: clip(name, cx.local.server.nameMax),
    invite: { from, at: now, wire: v.wire, pic: cleanPic(m.pic) },
  })
  cx.ensureRt(room)
  cx.changed(room)
}

export function invites(cx: ServerCtx) {
  return [...cx.rooms.values()].filter(r => r.invite && !r.joining)
}

export async function acceptInvite(cx: ServerCtx, room: string) {
  const r = cx.rooms.get(room)
  if (!r?.invite) return
  const from = r.invite.from
  const now = cx.clock.now()
  await cx.updateRoom(room, cur => ({
    ...cur,
    invite: null,
    joining: { at: now, via: 'invite', ev: cur.invite?.wire },
    since: now,
  }))
  syncPart(cx.ensureRt(room)).joinPosted = false
  cx.prefer(room, from)
  void cx.locked(room, () => takeInvite(cx, room)).catch(() => {})
  cx.deps.node.schedule(true)
  cx.changed(room)
}

export async function declineInvite(cx: ServerCtx, room: string) {
  const r = cx.rooms.get(room)
  if (!r?.invite) return
  if (!(await cx.dropEmpty(room))) await cx.updateRoom(room, cur => ({ ...cur, invite: null }))
  cx.changed(room)
}
