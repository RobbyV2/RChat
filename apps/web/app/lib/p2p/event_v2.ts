import { POLL_EVENTS, type Author } from './content'
import type { Proven } from './proven'
import { fromB64u, jsonText } from './canonical'
import { answer, core } from './core_load'
import type { AclEv } from './acl/rules'
import type { ContentEv } from './acl/visibility'
import { AGREED } from './limits'
import type { KeyPair, SigJob } from './keys'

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
  core().identitySigned(jsonText(rules), L, t)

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

// How many characters a field members write into an ACL event may take as it is typed: what this
// device shows of it (limits.ts `display`), and never more than fits the event.
export const fieldMax = (shown: number) => Math.min(shown, LIMITS2.aclContent / 4)

const textOrThrow = <T>(x: T | undefined): T => {
  if (x === undefined) throw new Error('not canonical')
  return x
}

export const eventIdBytes2 = (core_: CoreV2) => textOrThrow(core().eventIdBytes2(jsonText(core_)))

export const eventId2 = (core_: CoreV2) => textOrThrow(core().eventId2(jsonText(core_)))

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
): { id: string; wire: WireV2 } =>
  answer(
    core().buildEvent2(
      author.ik.sk,
      author.dk.sk,
      srv ?? undefined,
      t,
      L,
      jsonText(content),
      JSON.stringify(chain),
      ts,
      jsonText(rules)
    )
  )

export type Invalid2 = 'shape' | 'size' | 'server' | 'signature' | 'content' | 'newer'

// A v2 event that passed `validate2`.
export type CheckedWire2 = Proven<WireV2, 'checked'>

export type Checked2 = { ok: true; id: string; wire: CheckedWire2 } | { ok: false; why: Invalid2 }

// The id a v2 event claims, when its core is well formed.
export const claimedId2 = (raw: unknown): string | null => core().claimedId2(jsonText(raw)) ?? null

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

// A dropped event's header or a proof side: the core of server `srv` with id `id`, signed by its
// device (the signature covers the core, so content the header left out doesn't matter), and in a
// room of rules 6 by its identity. `rules`: the room's, when known.
export const headerOk = (
  id: string,
  x: unknown,
  srv: string,
  rules?: number | null
): x is SignedHeader =>
  core().headerOk(id, jsonText(x), srv, rules == null ? undefined : jsonText(rules))

export const TAG_UPGRADE = 'rchat-p2p-upgrade2\0'

export const upgradeInput = (srv: string, g: unknown) => core().upgradeInput(srv, jsonText(g))

// A co-owner's countersignature of an upgrade of server `srv` to the new genesis `g`: in a room
// of rules 6 its identity's hybrid signature `s` with its hybrid key `k`, before an Ed25519 one.
export const signUpgrade = (
  ik: KeyPair,
  srv: string,
  g: unknown,
  rules: unknown
): string | { s: string; k: string } =>
  answer(
    core().signUpgrade(ik.sk, srv, jsonText(g), rules === undefined ? undefined : jsonText(rules))
  )

// Whether `sig` is identity `ik`'s countersignature in the form of the room's rules (either form
// where they are unknown).
export const upgradeSigOk = (ik: string, srv: string, g: unknown, sig: unknown, rules?: unknown) =>
  core().upgradeSigOk(
    ik,
    srv,
    jsonText(g),
    jsonText(sig),
    rules === undefined ? undefined : jsonText(rules)
  )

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
  core().revokeInput(srv, jsonText(c))

const rulesText = (rules: unknown) => (rules === undefined ? undefined : jsonText(rules))

export const signRevocation2 = (ik: KeyPair, srv: string, dk: string, seen: number) =>
  core().signRevocation2(ik.sk, srv, dk, seen)

// The content of a revocation an identity posts itself in server `srv` of `rules`: from rules 6
// the event's identity signature signs it.
export const ownRevocation = (
  ik: KeyPair,
  srv: string,
  dk: string,
  seen: number,
  rules: unknown
): { ik: string; dk: string; seen: number; rec?: string } =>
  answer(core().ownRevocation(ik.sk, srv, dk, seen, rulesText(rules)))

// The content of a rotation an identity posts from device `dev` at position `iprev`.
export const ownRotation = (
  ik: KeyPair,
  srv: string,
  dev: string,
  iprev: string | undefined,
  c: { pcert: string; keep: string[]; seen: Record<string, number> },
  rules: unknown
): { ik: string; pcert: string; keep: string[]; seen: Record<string, number>; rsig?: string } =>
  answer(core().ownRotation(ik.sk, srv, dev, iprev, jsonText(c), rulesText(rules)))

// A revocation another member relays in a room of rules 6.
export const signRevocation6 = (
  ik: KeyPair,
  srv: string,
  dk: string,
  seen: number
): { rec: string; rkh: string } => answer(core().signRevocation6(ik.sk, srv, dk, seen))

export const signRotation2 = (
  ik: KeyPair,
  srv: string,
  dev: string,
  iprev: string | undefined,
  c: { pcert?: string; keep?: string[]; seen?: Record<string, number> }
) => core().signRotation2(ik.sk, srv, dev, iprev, JSON.stringify(c))

type Check2 = { ok: true; id: string; quantum: boolean } | { ok: false; why: Invalid2 }

// A wire the module passed, as the raw value it was given: its core, content and signature, and
// its identity's signature when it carries one.
const wireOf = (raw: unknown, quantum: boolean): WireV2 => {
  const { ev, c, sig, isig, ikh } = raw as WireV2
  return quantum ? { ev, c, sig, isig, ikh } : { ev, c, sig }
}

// Schema, sizes, id, `ch` and the device's signature: everything that needs no other event. The
// device's binding to its identity, the chains and authority are admission (acl/admit.ts).
// `srv`: the server the event must belong to; null to check a genesis on its own. `rules`: the
// room's rules, when the caller knows them; a genesis is read under its own.
export const validate2 = (raw: unknown, srv: string | null, rules?: number): Checked2 => {
  const v = wireChecks(raw, srv, rules, true)
  return v.ok ? { ok: true, id: v.id, wire: v.wire as CheckedWire2 } : v
}

// The signature checks validate2 makes of an event unsigned2 passed (`id`, `w` as it answered):
// its device's, and its identity's when it carries one. Both pass: validate2 passes it.
export const sigJobs = (id: string, w: WireV2): SigJob[] =>
  answer<{ h1: boolean; key: string; msg: string; sig: string }[]>(
    core().sigJobs(id, jsonText(w))
  ).map(j => ({
    kind: j.h1 ? 'h1' : 'ed25519',
    key: fromB64u(j.key),
    msg: fromB64u(j.msg),
    sig: fromB64u(j.sig),
  }))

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
  const r = answer<Check2>(
    core().checkWire2(jsonText(raw), srv ?? undefined, rulesText(given), signed)
  )
  return r.ok ? { ok: true, id: r.id, wire: wireOf(raw, r.quantum) } : r
}

// A validated v2 ACL event as the ACL core reads it (a proof's sides as headers; a relayed
// device revocation acting for its `ik`).
export const aclEvOf = (id: string, w: WireV2): AclEv => answer(core().aclEvOf(id, jsonText(w)))

// A validated v2 content event as content admission and visibility read it.
export const contentEvOf = (id: string, w: WireV2): ContentEv =>
  answer(core().contentEvOf(id, jsonText(w)))
