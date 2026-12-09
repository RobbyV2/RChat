import { newerEvent } from './refused'
import { sha256 } from '../crypto/hash'
import { POLL_EVENTS } from './content'
import type { Proven } from './proven'
import { isRecord } from '../bytes'
import { b64u, bytesOf, canonicalBytes, concat, fromB64u, hasKeys, utf8, isInt } from './canonical'
import type { ProofHeader } from './acl/admit'
import {
  aclContentOk,
  knownRules,
  quantumRules,
  RULES_QUANTUM,
  RULES_VERSION,
  type AclContent,
  type AclEv,
} from './acl/rules'
import type { ContentEv } from './acl/visibility'
import { AGREED } from './limits'
import {
  hybridKeyOf,
  hybridSign,
  identityTexts,
  isHybridSig,
  pinDigest,
  isKeyId,
  keyBytes,
  keyId,
  runSigJob,
  sign,
  verify,
  verifyHybridSig,
  type KeyPair,
  type SigJob,
} from './keys'
import {
  contentHash,
  isEventId,
  isTypeName,
  checkContent,
  contentMax,
  sizeOf,
  type Author,
  type Content,
} from './content'

// ----- Format v2 (P2P servers) -----

// The known content kinds, all posted in a channel; other kinds are opaque.
export const CHANNEL_CONTENT: readonly string[] = [
  'msg',
  'edit',
  'redact',
  'react',
  'pin',
  'call',
  'move',
]

// The kinds a timed-out member can't post: everything in a channel but deleting.
export const TIMEOUT_CONTENT: readonly string[] = ['msg', 'edit', 'react', 'pin', 'call']

// What this browser signs again from a new key when a rotation drops its old one.
export const RESIGN_CONTENT = [
  'msg',
  'edit',
  'redact',
  'react',
  'pin',
  'unembed',
  'purge',
  ...POLL_EVENTS,
]

// A v2 core: every server event, ACL (`L` "a") or content (`L` "c"), signed by a device. Nothing
// the sender asserts about authority is in it; admission computes everything from the position.
export interface CoreV2 {
  v: 2
  // the server id (the genesis event's id); absent only on the genesis
  srv?: string
  t: string
  L: 'a' | 'c'
  a: string
  dev: string
  // per (srv, dev), strictly increasing over all the device's events in the server
  seq: number
  // ACL parents: the ACL heads the author knew (absent only on the genesis)
  ap?: string[]
  // ACL events: the device's previous ACL event; identity ops: the identity's previous one
  aprev?: string
  iprev?: string
  // content events: content parents (display order) and the device's previous content event
  prev?: string[]
  cprev?: string
  // Rules 6 control events: the SHA-256 of the identity's hybrid key `ikh` (WireV2), so the id
  // covers the key its identity signature is under.
  ikd?: string
  ts: number
  ch: string
}

export interface WireV2 {
  ev: CoreV2
  c: Record<string, unknown> | null
  sig: string
  // Rules 6 control events: the poster's identity signs too, a hybrid signature over the same
  // input, under its hybrid key `ikh`.
  isig?: string
  ikh?: string
}

// Whether an event of type `t` and kind `L` in a room of `rules` carries its identity's hybrid
// signature: every ACL event but the genesis, whose owner entries pin their keys (`ikd`), and the
// seals that vouch for a device's chat (`SEAL`).
export const identitySigned = (rules: number, L: 'a' | 'c', t: string) =>
  quantumRules(rules) && (L === 'a' ? t !== 'genesis' : t === SEAL)

// A content event that vouches for its device's earlier content: every event its `cprev` chain
// reaches.
export const SEAL = 'seal'

export const TAG_EVENT2 = 'rchat-p2p-ev2\0'

export const TAG_SIG2 = 'rchat-p2p-sig2\0'

export const LIMITS2 = {
  core: 2048,
  aclContent: 4096,
  migrateContent: 16 * 1024,
  ap: AGREED.ap,
  prev: 10,
}

// From rules 6, the ACL types whose content carries hybrid signatures, and how big it may be: a
// relayed revocation's record and key, a proof's two signed sides, an upgrade's countersignature
// and key from each other genesis owner.
const HYBRID_CONTENT: Readonly<Record<string, number>> = {
  device_revoke: 16 * 1024,
  proof: 32 * 1024,
  upgrade: 128 * 1024,
}

// How many characters a field members write into an ACL event may take as it is typed: what this
// device shows of it (limits.ts `display`), and never more than fits the event.
export const fieldMax = (shown: number) => Math.min(shown, LIMITS2.aclContent / 4)

export const eventIdBytes2 = (core: CoreV2) =>
  sha256(concat(utf8(TAG_EVENT2), canonicalBytes(core)))

export const eventId2 = (core: CoreV2) => b64u(eventIdBytes2(core))

const sigInput2 = (idBytes: Uint8Array) => concat(utf8(TAG_SIG2), idBytes)

export interface ChainFields {
  seq: number
  ap?: string[]
  aprev?: string
  iprev?: string
  prev?: string[]
  cprev?: string
}

// Signs a new v2 event in a room of `rules`. `srv` is null for the genesis.
export const buildEvent2 = (
  author: Author,
  srv: string | null,
  t: string,
  L: 'a' | 'c',
  content: Record<string, unknown>,
  chain: ChainFields,
  ts: number,
  rules: number
): { id: string; wire: WireV2 } => {
  const core: CoreV2 = {
    v: 2,
    t,
    L,
    a: keyId(author.ik.pk),
    dev: keyId(author.dk.pk),
    seq: chain.seq,
    ts,
    ch: contentHash(content as Content),
  }
  if (srv !== null) core.srv = srv
  if (chain.ap) core.ap = chain.ap.slice(0, LIMITS2.ap)
  if (chain.aprev !== undefined) core.aprev = chain.aprev
  if (chain.iprev !== undefined) core.iprev = chain.iprev
  if (L === 'c') core.prev = (chain.prev ?? []).slice(0, LIMITS2.prev)
  if (chain.cprev !== undefined) core.cprev = chain.cprev
  const quantum = identitySigned(rules, L, t)
  const texts = quantum ? identityTexts(author.ik) : null
  if (texts) core.ikd = texts.d
  const idBytes = eventIdBytes2(core)
  const input = sigInput2(idBytes)
  const wire: WireV2 = { ev: core, c: content, sig: b64u(sign(author.dk.sk, input)) }
  if (texts) {
    wire.isig = b64u(hybridSign(author.ik.sk, input))
    wire.ikh = texts.h
  }
  return { id: b64u(idBytes), wire }
}

export type Invalid2 = 'shape' | 'size' | 'server' | 'signature' | 'content' | 'newer'

// A v2 event that passed `validate2`.
export type CheckedWire2 = Proven<WireV2, 'checked'>

export type Checked2 = { ok: true; id: string; wire: CheckedWire2 } | { ok: false; why: Invalid2 }

const ids = (x: unknown, min: number, max: number) =>
  Array.isArray(x) &&
  x.length >= min &&
  x.length <= max &&
  new Set(x).size === x.length &&
  x.every(isEventId)

const isCore2 = (x: unknown): x is CoreV2 => {
  if (!isRecord(x) || !hasKeys(x, ['v', 't', 'L', 'a', 'dev', 'seq', 'ts', 'ch'])) return false
  const genesis = x.t === 'genesis'
  const acl = x.L === 'a'
  return (
    x.v === 2 &&
    isTypeName(x.t) &&
    (acl || x.L === 'c') &&
    (!genesis || acl) &&
    isKeyId(x.a) &&
    isKeyId(x.dev) &&
    isInt(x.seq) &&
    isInt(x.ts) &&
    typeof x.ch === 'string' &&
    bytesOf(x.ch, 32) !== null &&
    (genesis
      ? x.srv === undefined && x.ap === undefined && x.seq === 0
      : typeof x.srv === 'string' && bytesOf(x.srv, 32) !== null && ids(x.ap, 1, LIMITS2.ap)) &&
    (x.aprev === undefined || (acl && isEventId(x.aprev))) &&
    (x.iprev === undefined || (acl && isEventId(x.iprev))) &&
    (acl ? x.prev === undefined : ids(x.prev ?? [], 0, LIMITS2.prev)) &&
    (x.cprev === undefined || (!acl && isEventId(x.cprev))) &&
    (x.ikd === undefined || ((acl || x.t === SEAL) && bytesOf(x.ikd, 32) !== null))
  )
}

// The id a v2 event claims, when its core is well formed.
export const claimedId2 = (raw: unknown): string | null => {
  if (!isRecord(raw) || !isCore2(raw.ev)) return null
  try {
    return eventId2(raw.ev)
  } catch {
    return null
  }
}

// A signed core and the identity signature that may come with it (`isig` under `ikh`).
export interface SignedHeader {
  ev: CoreV2
  sig: string
  isig?: string
  ikh?: string
}

// A wire's signed core, with its identity signature when it has one.
export const headerOf = (w: WireV2): SignedHeader => {
  const h: SignedHeader = { ev: w.ev, sig: w.sig }
  if (w.isig !== undefined) h.isig = w.isig
  if (w.ikh !== undefined) h.ikh = w.ikh
  return h
}

// A signed core of the same server (one side of a proof), verified: its device's signature, and
// its identity's hybrid signature, which `identity` asks for (rules 6) or not (earlier rules);
// where the rules are unknown, one that comes is checked. An identity signature is only on the
// events rules 6 signs so (identitySigned), under a hybrid key holding the poster's key whose
// digest the core names.
const signedHeader = (
  x: unknown,
  srv: string | null,
  identity: boolean | undefined
): x is SignedHeader => {
  if (!isRecord(x) || !isCore2(x.ev) || x.ev.t === 'genesis' || x.ev.srv !== srv) return false
  const s = bytesOf(x.sig, 64)
  const pk = keyBytes(x.ev.dev)
  let input: Uint8Array
  try {
    input = sigInput2(eventIdBytes2(x.ev))
    if (!s || !pk || !verify(pk, input, s)) return false
  } catch {
    return false
  }
  if (identity === false || (identity === undefined && x.isig === undefined && x.ikh === undefined))
    return true
  if (!identitySigned(RULES_QUANTUM, x.ev.L, x.ev.t)) return false
  const key = hybridKeyOf(x.ev.a, x.ikh)
  if (!key || !isHybridSig(x.isig) || x.ev.ikd !== pinDigest(key)) return false
  try {
    return verifyHybridSig(key, input, fromB64u(x.isig))
  } catch {
    return false
  }
}

// A dropped event's header or a proof side: the core of server `srv` with id `id`, signed by its
// device (the signature covers the core, so content the header left out doesn't matter), and in a
// room of rules 6 by its identity. `rules`: the room's, when known.
export const headerOk = (
  id: string,
  x: unknown,
  srv: string,
  rules?: number | null
): x is SignedHeader => {
  if (!signedHeader(x, srv, rules == null ? undefined : quantumRules(rules))) return false
  try {
    return eventId2(x.ev) === id
  } catch {
    return false
  }
}

export const TAG_UPGRADE = 'rchat-p2p-upgrade2\0'

export const upgradeInput = (srv: string, g: unknown) =>
  concat(utf8(TAG_UPGRADE), utf8(srv), utf8('\0'), canonicalBytes(g))

// A co-owner's countersignature of an upgrade of server `srv` to the new genesis `g`: in a room
// of rules 6 its identity's hybrid signature `s` with its hybrid key `k`, before an Ed25519 one.
export const signUpgrade = (ik: KeyPair, srv: string, g: unknown, rules: unknown) =>
  quantumRules(rules)
    ? { s: b64u(hybridSign(ik.sk, upgradeInput(srv, g))), k: identityTexts(ik).h }
    : b64u(sign(ik.sk, upgradeInput(srv, g)))

// Whether `sig` is identity `ik`'s countersignature in the form of the room's rules (either form
// where they are unknown).
export const upgradeSigOk = (
  ik: string,
  srv: string,
  g: unknown,
  sig: unknown,
  rules?: unknown
) => {
  const msg = () => upgradeInput(srv, g)
  const hybrid = rules === undefined ? isRecord(sig) : quantumRules(rules)
  return hybrid
    ? isRecord(sig) && hybridBy(ik, sig.k, msg, sig.s)
    : typeof sig === 'string' && signedBy(ik, msg, sig)
}

// Identity records: a device revocation is signed by the identity's primary or recovery
// key over (srv, dk, seen), any member may relay it; a rotation by its recovery key over the
// record, its position (iprev) and the device that posts it, which must be the identity's (two
// relayed copies of one record would contest it). On rules 2 the identity key is both the
// recovery and the primary key. From rules 6 a record its identity posts is signed by the event's
// identity signature; a relayed revocation carries the identity's hybrid signature over the record
// (`rec`) and its hybrid key (`rkh`).
export const TAG_REVOKE = 'rchat-p2p-revoke2\0'

export const TAG_ROTATE = 'rchat-p2p-rotate2\0'

export const revokeInput = (srv: string, c: { ik: unknown; dk: unknown; seen: unknown }) =>
  concat(
    utf8(TAG_REVOKE),
    utf8(srv),
    utf8('\0'),
    canonicalBytes({ ik: c.ik, dk: c.dk, seen: c.seen })
  )

const rotateInput = (
  srv: string,
  dev: string,
  iprev: string | undefined,
  c: { ik: unknown; pcert?: unknown; keep?: unknown; seen?: unknown }
) =>
  concat(
    utf8(TAG_ROTATE),
    utf8(srv),
    utf8('\0'),
    canonicalBytes({
      ik: c.ik,
      dev,
      iprev: iprev ?? '',
      pcert: c.pcert ?? '',
      keep: c.keep ?? [],
      seen: c.seen ?? {},
    })
  )

export const signRevocation2 = (ik: KeyPair, srv: string, dk: string, seen: number) =>
  b64u(sign(ik.sk, revokeInput(srv, { ik: keyId(ik.pk), dk, seen })))

// The content of a revocation an identity posts itself in server `srv` of `rules`: from rules 6
// the event's identity signature signs it.
export const ownRevocation = (
  ik: KeyPair,
  srv: string,
  dk: string,
  seen: number,
  rules: unknown
) => {
  const c = { ik: keyId(ik.pk), dk, seen }
  return quantumRules(rules) ? c : { ...c, rec: signRevocation2(ik, srv, dk, seen) }
}

// The content of a rotation an identity posts from device `dev` at position `iprev`.
export const ownRotation = (
  ik: KeyPair,
  srv: string,
  dev: string,
  iprev: string | undefined,
  c: { pcert: string; keep: string[]; seen: Record<string, number> },
  rules: unknown
) => {
  const out = { ik: keyId(ik.pk), ...c }
  return quantumRules(rules) ? out : { ...out, rsig: signRotation2(ik, srv, dev, iprev, c) }
}

// A revocation another member relays in a room of rules 6.
export const signRevocation6 = (ik: KeyPair, srv: string, dk: string, seen: number) => ({
  rec: b64u(hybridSign(ik.sk, revokeInput(srv, { ik: keyId(ik.pk), dk, seen }))),
  rkh: identityTexts(ik).h,
})

export const signRotation2 = (
  ik: KeyPair,
  srv: string,
  dev: string,
  iprev: string | undefined,
  c: { pcert?: string; keep?: string[]; seen?: Record<string, number> }
) => b64u(sign(ik.sk, rotateInput(srv, dev, iprev, { ...c, ik: keyId(ik.pk) })))

const signedBy = (ik: unknown, msg: () => Uint8Array, sig: unknown) => {
  const pk = keyBytes(ik)
  const sb = bytesOf(sig, 64)
  try {
    return !!pk && !!sb && verify(pk, msg(), sb)
  } catch {
    return false
  }
}

// A hybrid signature by identity `ik` under its hybrid key `keyh` (pinned at admission).
const hybridBy = (ik: unknown, keyh: unknown, msg: () => Uint8Array, sig: unknown) => {
  const key = hybridKeyOf(ik, keyh)
  try {
    return !!key && isHybridSig(sig) && verifyHybridSig(key, msg(), fromB64u(sig))
  } catch {
    return false
  }
}

// `known`: whether the rules are the room's (else the current ones, with either form of a record
// that verifies); `hybrid`: whether the event carries its identity's signature.
const contentOk2 = (
  ev: CoreV2,
  c: Record<string, unknown>,
  rules: number,
  known: boolean,
  hybrid: boolean
) => {
  if (!knownRules(rules)) return true
  if (ev.L === 'c') return checkContent(ev.t, c)
  if (!KNOWN_ACL.includes(ev.t)) return true
  if (!aclContentOk(ev.t, c, rules)) return false
  const srv = ev.srv ?? null
  const quantum = known && quantumRules(rules)
  if (ev.t === 'device_revoke') {
    if (srv === null) return false
    if (c.ik === ev.a && (quantum || (!known && hybrid))) return true
    const rec = () => revokeInput(srv, c as { ik: unknown; dk: unknown; seen: unknown })
    return (known ? quantum : isHybridSig(c.rec))
      ? hybridBy(c.ik, c.rkh, rec, c.rec)
      : signedBy(c.ik, rec, c.rec)
  }
  if (ev.t === 'primary_rotate') {
    if (srv === null || c.ik !== ev.a) return false
    if (quantum || (!known && hybrid)) return true
    return signedBy(c.ik, () => rotateInput(srv, ev.dev, ev.iprev, c as { ik: unknown }), c.rsig)
  }
  if (ev.t === 'proof') {
    const identity = known ? quantum : undefined
    return (
      signedHeader(c.x, srv, identity) &&
      signedHeader(c.y, srv, identity) &&
      (c.x as { ev: CoreV2 }).ev.dev === (c.y as { ev: CoreV2 }).ev.dev
    )
  }
  if (ev.t === 'upgrade') {
    if (!isRecord(c.g) || srv === null) return false
    const sigs = c.sigs ?? {}
    if (!isRecord(sigs)) return false
    for (const [ik, sg] of Object.entries(sigs))
      if (!upgradeSigOk(ik, srv, c.g, sg, known ? rules : undefined)) return false
  }
  return true
}

// Schema, sizes, id, `ch` and the device's signature: everything that needs no other event. The
// device's binding to its identity, the chains and authority are admission (acl/admit.ts).
// `srv`: the server the event must belong to; null to check a genesis on its own. `rules`: the
// server's rules version; content of a version this client doesn't know is not checked.
// `rules`: the room's rules, when the caller knows them; a genesis is read under its own.
export const validate2 = (raw: unknown, srv: string | null, rules?: number): Checked2 => {
  const v = wireChecks(raw, srv, rules, true)
  return v.ok ? { ok: true, id: v.id, wire: v.wire as CheckedWire2 } : v
}

// The signature checks validate2 makes of an event unsigned2 passed (`id`, `w` as it answered):
// its device's, and its identity's when it carries one. Both pass: validate2 passes it.
export const sigJobs = (id: string, w: WireV2): SigJob[] => {
  const msg = sigInput2(fromB64u(id))
  const jobs: SigJob[] = [
    { kind: 'ed25519', key: keyBytes(w.ev.dev)!, msg, sig: bytesOf(w.sig, 64)! },
  ]
  if (w.isig !== undefined)
    jobs.push({ kind: 'h1', key: hybridKeyOf(w.ev.a, w.ikh)!, msg, sig: fromB64u(w.isig) })
  return jobs
}

// validate2 of a batch, its signatures checked at once by `verify` (verify_pool.ts), which answers
// each job in order.
export async function validateMany(
  items: readonly { raw: unknown; srv: string | null; rules?: number }[],
  verify: (jobs: SigJob[]) => Promise<boolean[]>
): Promise<Checked2[]> {
  const pre = items.map(it => wireChecks(it.raw, it.srv, it.rules, false))
  const jobs: SigJob[] = []
  const spans = pre.map(v => {
    const from = jobs.length
    if (v.ok) jobs.push(...sigJobs(v.id, v.wire))
    return [from, jobs.length] as const
  })
  const ok = await verify(jobs)
  return pre.map((v, i): Checked2 => {
    if (!v.ok) return v
    const [from, to] = spans[i]
    for (let j = from; j < to; j++) if (ok[j] !== true) return { ok: false, why: 'signature' }
    return { ok: true, id: v.id, wire: v.wire as CheckedWire2 }
  })
}

// What validate2 checks but the device's signature: an event a checkpoint's signer vouches for by
// its id. It is not a checked wire: its signature is checked when the joiner admits it itself.
export const unsigned2 = (
  raw: unknown,
  srv: string | null,
  rules?: number
): { ok: true; id: string; wire: WireV2 } | { ok: false; why: Invalid2 } =>
  wireChecks(raw, srv, rules, false)

const wireChecks = (
  raw: unknown,
  srv: string | null,
  given: number | undefined,
  signed: boolean
): { ok: true; id: string; wire: WireV2 } | { ok: false; why: Invalid2 } => {
  if (!isRecord(raw) || !hasKeys(raw, ['ev', 'c', 'sig'])) return { ok: false, why: 'shape' }
  const { ev, c, sig } = raw
  if (newerEvent(ev)) return { ok: false, why: 'newer' }
  if (!isCore2(ev) || (c !== null && !isRecord(c))) return { ok: false, why: 'shape' }
  // The rules the event is read under: a genesis's own, else the room's when the caller knows them.
  const known =
    ev.t === 'genesis' ? (c && typeof c.rules === 'number' ? c.rules : undefined) : given
  const rules = known ?? RULES_VERSION
  const hybridMax =
    ev.L === 'a' && (known === undefined || quantumRules(known)) ? HYBRID_CONTENT[ev.t] : undefined
  const cMax =
    ev.L === 'a'
      ? ev.t === 'migrate'
        ? LIMITS2.migrateContent
        : (hybridMax ?? LIMITS2.aclContent)
      : contentMax(c)
  if (sizeOf(ev) > LIMITS2.core || (c !== null && sizeOf(c) > cMax))
    return { ok: false, why: 'size' }
  if (ev.t === 'genesis' ? srv !== null : ev.srv !== srv) return { ok: false, why: 'server' }
  let idBytes: Uint8Array
  try {
    idBytes = eventIdBytes2(ev)
  } catch {
    return { ok: false, why: 'shape' }
  }
  const s = bytesOf(sig, 64)
  const pk = keyBytes(ev.dev)
  const input = sigInput2(idBytes)
  if (!s || !pk || (signed && !runSigJob({ kind: 'ed25519', key: pk, msg: input, sig: s })))
    return { ok: false, why: 'signature' }
  // Rules 6 control events: the identity's hybrid signature, under a hybrid key that holds the
  // poster's Ed25519 key. Where the rules are unknown, one that comes is checked and kept, for
  // admission to require; other events' `isig` and `ikh` are not read.
  const { isig, ikh } = raw
  const quantum =
    known === undefined
      ? (ev.L === 'a' ? ev.t !== 'genesis' : ev.t === SEAL) &&
        (isig !== undefined || ikh !== undefined)
      : identitySigned(known, ev.L, ev.t)
  const ikKey = quantum ? hybridKeyOf(ev.a, ikh) : null
  if (quantum && (!ikKey || !isHybridSig(isig) || ev.ikd !== pinDigest(ikKey)))
    return { ok: false, why: 'signature' }
  if (
    quantum &&
    signed &&
    !runSigJob({ kind: 'h1', key: ikKey!, msg: input, sig: fromB64u(isig as string) })
  )
    return { ok: false, why: 'signature' }
  if (c !== null) {
    if (!contentOk2(ev, c, rules, known !== undefined, quantum))
      return { ok: false, why: 'content' }
    let hash: string
    try {
      hash = contentHash(c as Content)
    } catch {
      return { ok: false, why: 'content' }
    }
    if (hash !== ev.ch) return { ok: false, why: 'content' }
  } else if (ev.L === 'a') return { ok: false, why: 'content' }
  const wire: WireV2 = quantum
    ? { ev, c, sig: sig as string, isig: isig as string, ikh: ikh as string }
    : { ev, c, sig: sig as string }
  return { ok: true, id: b64u(idBytes), wire }
}

// The ACL types whose content has a schema (acl/rules.ts); others are stored and inert.
const KNOWN_ACL: readonly string[] = [
  'genesis',
  'add',
  'uninvite',
  'join',
  'leave',
  'kick',
  'ban',
  'unban',
  'timeout',
  'role_create',
  'role_move',
  'role_bits',
  'role_del',
  'assign',
  'revoke',
  'channel',
  'chperm',
  'settings',
  'code',
  'code_revoke',
  'profile',
  'mark',
  'device_add',
  'device_revoke',
  'primary_rotate',
  'proof',
  'upgrade',
  'migrate',
  'admin',
  'join_mode',
]

// A proof side as the ACL core reads it (acl/admit.ts ProofHeader), from a verified signed core.
const proofHeaderOf = (x: SignedHeader): ProofHeader => {
  const h: ProofHeader = { id: eventId2(x.ev), a: x.ev.a, dev: x.ev.dev, seq: x.ev.seq, L: x.ev.L }
  if (x.ev.aprev !== undefined) h.aprev = x.ev.aprev
  if (x.ev.cprev !== undefined) h.cprev = x.ev.cprev
  if (x.ev.ap) h.ap = x.ev.ap
  if (x.ikh !== undefined) h.ikh = x.ikh
  return h
}

// A validated v2 ACL event as the ACL core reads it (a proof's sides as headers; a relayed
// device revocation acting for its `ik`).
export const aclEvOf = (id: string, w: WireV2): AclEv => {
  const ik = w.c?.ik
  const relay = w.ev.t === 'device_revoke' && typeof ik === 'string' && ik !== w.ev.a
  const e: AclEv = {
    id,
    t: w.ev.t,
    a: relay ? ik : w.ev.a,
    dev: w.ev.dev,
    seq: w.ev.seq,
    ap: w.ev.ap ?? [],
    ts: w.ev.ts,
    c: (w.c ?? {}) as AclContent,
  }
  if (w.ev.t === 'proof' && w.c)
    e.c = {
      ...w.c,
      x: proofHeaderOf(w.c.x as unknown as SignedHeader),
      y: proofHeaderOf(w.c.y as unknown as SignedHeader),
    } as unknown as AclContent
  if (relay) e.relay = w.ev.a
  if (w.ikh !== undefined) e.ikh = w.ikh
  if (w.ev.aprev !== undefined) e.aprev = w.ev.aprev
  if (w.ev.iprev !== undefined) e.iprev = w.ev.iprev
  return e
}

// A validated v2 content event as content admission and visibility read it.
export const contentEvOf = (id: string, w: WireV2): ContentEv => {
  const m: ContentEv = {
    id,
    t: w.ev.t,
    a: w.ev.a,
    dev: w.ev.dev,
    seq: w.ev.seq,
    ap: w.ev.ap ?? [],
    ts: w.ev.ts,
    c: w.c,
  }
  if (w.ev.cprev !== undefined) m.cprev = w.ev.cprev
  if (w.ikh !== undefined) m.ikh = w.ikh
  return m
}
