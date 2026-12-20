import { KEYS_RECORDS } from './acl/constants.gen'
import { isRecord } from '../bytes'
import { jsonText } from './canonical'
import { answer, core, type ChainRead } from './core_load'
import type { KeyPair } from './keys'

// The key chain of an identity made with a recovery key: the creation record (n = 0, signed by
// the identity key and the recovery key) and up to CHAIN_MAX records after it, each signed by the
// recovery key in force. Creation and chain records are closed formats, and a record's identity
// is the SHA-256 of its canonical form without its signatures. Also the records that hang off the
// chain: v2 certificates, revocations and profiles, successions and the v2 badge proof.
//
// Keys are named by their Ed25519 ids. Every signature is a hybrid one (Ed25519 and ML-DSA-65) by
// the hybrid key of the same seed, which the chain carries: the creation record the identity's,
// the recovery key's and the primary's (`ikh`, `rkh`, `pkh`), a chain record its primary's and a
// reset's next recovery key's. Records a primary signs carry its hybrid key too; it counts only
// where the chain holds that hybrid key for the primary.
// The P2P module reads and writes all of them.

export { CHAIN_MAX, KEEP_MAX, KEYS_RECORDS, KEYS_BYTES } from './acl/constants.gen'

export const TAG2 = {
  create: 'rchat-p2p-create1\0',
  chain: 'rchat-p2p-chain1\0',
  cert: 'rchat-p2p-cert2\0',
  crevoke: 'rchat-p2p-crevoke2\0',
  profile: 'rchat-p2p-profile2\0',
  succ1: 'rchat-p2p-succ1\0',
  succ2: 'rchat-p2p-succ2\0',
  bind: 'rchat-p2p-bind2\0',
} as const

export interface CreationRecord {
  v: 1
  ik: string
  n: 0
  rk: string
  pk: string
  ikh: string
  rkh: string
  pkh: string
  at: number
  sig_ik: string
  sig_rk: string
}

export interface ChainRecord {
  v: 1
  ik: string
  n: number
  prev: string
  pk: string
  pkh: string
  keep: string[]
  rk?: string
  rkh?: string
  at: number
  sig: string
  sig_next?: string
}

// A key of the chain: its id, and the hybrid key that signs for it.
export interface ChainKey {
  id: string
  h: string
}

export const chainKey = (k: KeyPair): ChainKey => answer(core().chainKeyOf(k.sk))

export interface Keys {
  cr: CreationRecord
  chain: ChainRecord[]
}

export interface Head {
  n: number
  d: string
}

const check = (x: unknown, ok: (text: string) => boolean) => ok(jsonText(x))

const headText = (h: Head) => JSON.stringify({ n: h.n, d: h.d })

export const recordId = (r: CreationRecord | ChainRecord): string => {
  const d = core().recordId(jsonText(r))
  if (d === undefined) throw new Error('not canonical')
  return d
}

export const headOf = (r: CreationRecord | ChainRecord): Head => ({ n: r.n, d: recordId(r) })

export const makeCreation = (ik: KeyPair, rk: KeyPair, pk: ChainKey, at: number): CreationRecord =>
  answer(core().makeCreation(ik.sk, rk.sk, jsonText(pk), at))

const makeRecord = (
  kind: ChainKind,
  ik: string,
  rk: KeyPair,
  next: KeyPair | undefined,
  prev: Head,
  pk: ChainKey,
  keep: string[],
  at: number
): ChainRecord =>
  answer(
    core().makeRecord(kind, ik, rk.sk, next?.sk, headText(prev), jsonText(pk), jsonText(keep), at)
  )

export const makeRecovery = (
  ik: string,
  rk: KeyPair,
  prev: Head,
  pk: ChainKey,
  keep: string[],
  at: number
): ChainRecord => makeRecord('recovery', ik, rk, undefined, prev, pk, keep, at)

export const makeReset = (
  ik: string,
  rk: KeyPair,
  next: KeyPair,
  prev: Head,
  pk: ChainKey,
  keep: string[],
  at: number
): ChainRecord => makeRecord('reset', ik, rk, next, prev, pk, keep, at)

export const makeRemoval = (
  ik: string,
  rk: KeyPair,
  prev: Head,
  pk: ChainKey,
  keep: string[],
  at: number
): ChainRecord => makeRecord('removal', ik, rk, undefined, prev, pk, keep, at)

export const isCreation = (x: unknown): x is CreationRecord => check(x, t => core().isCreation(t))

export const isChainRecord = (x: unknown): x is ChainRecord =>
  check(x, t => core().isChainRecord(t))

export type ChainKind = 'recovery' | 'reset' | 'removal'

export const kindOf = (r: ChainRecord): ChainKind =>
  r.rk === undefined ? 'recovery' : r.rk === '' ? 'removal' : 'reset'

export interface ChainView {
  cr: CreationRecord
  heads: Head[]
  top: number
  frozen: boolean
  has(d: string): boolean
  verifies(r: ChainRecord): boolean
  counts(d: string): boolean
  dead(d: string): boolean
  deadKey(key: string): boolean
  under(a: string, b: string): boolean
  primary(h: Head): string
  // The hybrid key of the head's primary.
  primaryKey(h: Head): string
  inForce(h: Head): string
  // The hybrid key of the recovery key in force at the head.
  inForceKey(h: Head): string
  trusted(h: Head): string[]
  signer(d: string): string
  record(d: string): ChainRecord | undefined
  records(): ChainRecord[]
  recoveryKeys(h: Head): ChainKey[]
}

const views = new WeakMap<ChainView, ChainRead>()

// The chain the module read, as a view.
export const viewOf = (read: ChainRead): ChainView => {
  const view: ChainView = {
    cr: answer(read.creation()),
    heads: answer(read.heads()),
    top: read.top(),
    frozen: read.frozen(),
    has: d => read.has(d),
    verifies: r => check(r, t => read.verifies(t)),
    counts: d => read.counts(d),
    dead: d => read.dead(d),
    deadKey: key => read.deadKey(key),
    under: (a, b) => read.under(a, b),
    primary: h => read.primary(headText(h)),
    primaryKey: h => read.primaryKey(headText(h)),
    inForce: h => read.inForce(headText(h)),
    inForceKey: h => read.inForceKey(headText(h)),
    trusted: h => answer(read.trusted(headText(h))),
    signer: d => read.signer(d),
    record: d => {
      const r = read.record(d)
      return r === undefined ? undefined : answer(r)
    },
    records: () => answer(read.records()),
    recoveryKeys: h => answer(read.recoveryKeys(headText(h))),
  }
  views.set(view, read)
  return view
}

// What the module holds for a view.
export const readOf = (view: ChainView): ChainRead => {
  const read = views.get(view)
  if (!read) throw new Error('not a chain the module read')
  return read
}

export const readChain = (cr: CreationRecord, recs: Iterable<ChainRecord>): ChainView => {
  return viewOf(core().readChain(jsonText(cr), jsonText([...recs])))
}

// A `{cr, chain}` with more chain records than it may hold is refused before any is read.
const overCap = (x: unknown) =>
  isRecord(x) && Array.isArray(x.chain) && x.chain.length > KEYS_RECORDS - 1

// The `{cr, chain}` a value holds, when it is one.
export const readKeys = (x: unknown): Keys | null => {
  if (overCap(x)) return null
  const keys = core().readKeys(jsonText(x))
  return keys === undefined ? null : answer(keys)
}

export const keysOf = (view: ChainView): Keys => ({ cr: view.cr, chain: view.records() })

// ----- Certificate v2 -----

export interface CertV2 {
  v: 2
  ik: string
  dk: string
  pk: string
  pkh: string
  n: number
  created: number
  label: string
  sig: string
}

export const signCertV2 = (
  pk: KeyPair,
  ik: string,
  n: number,
  dk: string,
  created: number,
  label: string
): CertV2 => answer(core().signCertV2(pk.sk, ik, n, dk, created, label))

export const verifyCertV2 = (x: unknown, ik?: string): x is CertV2 =>
  check(x, t => core().verifyCertV2(t, ik))

// ----- Revocation v2 -----

export interface RevocationV2 {
  v: 2
  ik: string
  dk: string
  pk: string
  n: number
  revoked_at: number
  successor?: string
  sig: string
}

// Signed by the head's primary or by the recovery key; `pk` and `n` name the head either way.
export const signRevocationV2 = (
  by: KeyPair,
  ik: string,
  pk: string,
  n: number,
  dk: string,
  revokedAt: number,
  successor?: string
): RevocationV2 => answer(core().signRevocationV2(by.sk, ik, pk, n, dk, revokedAt, successor))

export const isRevocationV2 = (x: unknown, ik?: string): x is RevocationV2 =>
  check(x, t => core().isRevocationV2(t, ik))

export const verifyRevocationV2 = (x: unknown, by: ChainKey, ik?: string): x is RevocationV2 =>
  check(x, t => core().verifyRevocationV2(t, jsonText(by), ik))

export const revocationSigner = (r: RevocationV2, keys: Iterable<ChainKey>): ChainKey | null => {
  const by = core().revocationSigner(jsonText(r), jsonText([...keys]))
  return by === undefined ? null : answer(by)
}

// ----- Profile v2 -----

export interface ProfileV2 {
  v: 2
  ik: string
  pk: string
  pkh: string
  n: number
  name: string
  color?: string
  updated: number
  sig: string
}

export const signProfileV2 = (
  pk: KeyPair,
  ik: string,
  n: number,
  name: string,
  updated: number,
  color?: string
): ProfileV2 => answer(core().signProfileV2(pk.sk, ik, n, name, updated, color))

export const verifyProfileV2 = (x: unknown, ik?: string): x is ProfileV2 =>
  check(x, t => core().verifyProfileV2(t, ik))

// ----- Records against the heads -----

export const atHead = (view: ChainView, r: { n: number; pk: string; pkh: string }) =>
  check(r, t => readOf(view).atHead(t))

export const revokes = (view: ChainView, h: Head, r: RevocationV2): boolean =>
  check(r, t => readOf(view).revokes(headText(h), t))

export const trustedDevices = (
  view: ChainView,
  certs1: Iterable<string>,
  certs2: Iterable<CertV2>,
  revs2: Iterable<RevocationV2>
): string[] =>
  answer(
    readOf(view).trustedDevices(jsonText([...certs1]), jsonText([...certs2]), jsonText([...revs2]))
  )

// ----- Succession -----

export interface SuccessionV1 {
  v: 1
  old: string
  // The old identity key's hybrid key.
  oldh: string
  new: string
  new_cr: string
  at: number
  sig_old: string
  sig_new: string
}

export interface SuccessionV2 {
  v: 2
  old: string
  head: Head
  new: string
  new_cr: string
  at: number
  sig_old: string
  sig_new: string
}

export const signSuccessionV1 = (
  old: KeyPair,
  newRk: KeyPair,
  newCr: CreationRecord,
  at: number
): SuccessionV1 => answer(core().signSuccessionV1(old.sk, newRk.sk, jsonText(newCr), at))

export const signSuccessionV2 = (
  oldKey: KeyPair,
  old: string,
  head: Head,
  newRk: KeyPair,
  newCr: CreationRecord,
  at: number
): SuccessionV2 =>
  answer(core().signSuccessionV2(oldKey.sk, old, headText(head), newRk.sk, jsonText(newCr), at))

export const isSuccessionV1 = (x: unknown): x is SuccessionV1 =>
  check(x, t => core().isSuccessionV1(t))

export const verifySuccessionV1 = (x: unknown, newCr: unknown): x is SuccessionV1 =>
  check(x, t => check(newCr, c => core().verifySuccessionV1(t, c)))

export const isSuccessionV2 = (x: unknown): x is SuccessionV2 =>
  check(x, t => core().isSuccessionV2(t))

export const verifySuccessionV2New = (x: unknown, newCr: unknown): x is SuccessionV2 =>
  check(x, t => check(newCr, c => core().verifySuccessionV2New(t, c)))

export const succession2SignedBy = (x: SuccessionV2, by: string) =>
  check(x, t => core().succession2SignedBy(t, by))

export const verifySuccessionV2 = (x: unknown, newCr: unknown, by: string): x is SuccessionV2 =>
  check(x, t => check(newCr, c => core().verifySuccessionV2(t, c, by)))

export type Succession2 = SuccessionV1 | SuccessionV2

// A move as a profile write and a card carry it, in two sibling fields: `succ` and `succ_cr`.
export const readSuccession = (
  x: unknown
): { succ: Succession2; succ_cr: CreationRecord } | null => {
  const read = core().readSuccession(jsonText(x))
  return read === undefined ? null : answer(read)
}

// ----- Badge proof v2 -----

export const bindingBody2 = (sub: string, ik: string, head: Head, ts: number) => ({
  sub,
  ik,
  head: { n: head.n, d: head.d },
  ts,
})

export const bindingProof2 = (pk: KeyPair, sub: string, ik: string, head: Head, ts: number) =>
  core().bindingProof2(pk.sk, sub, ik, headText(head), ts)

export interface BindingRequest2 {
  ik: string
  ts: number
  proof: string
  cr: CreationRecord
  chain: ChainRecord[]
}

export const bindingRequest2 = (
  pk: KeyPair,
  sub: string,
  keys: Keys,
  head: Head,
  ts: number
): BindingRequest2 => ({
  ik: keys.cr.ik,
  ts,
  proof: bindingProof2(pk, sub, keys.cr.ik, head, ts),
  cr: keys.cr,
  chain: keys.chain,
})

// The head a proof was signed for: a head of the chain whose primary signed it. None when the
// request is over the bounds of a `{cr, chain}`, when a record of it doesn't attach, or after
// rival resets.
export const bindingHead2 = (sub: string, req: unknown): Head | null => {
  if (overCap(req)) return null
  const head = core().bindingHead2(sub, jsonText(req))
  return head === undefined ? null : answer(head)
}

// ----- Safety number -----

// What a safety number half hashes: the identity key, and for an identity made with a
// recovery key also the digest of that key.
export const safetyKey = (ik: string, rk?: string): Uint8Array => core().safetyKey(ik, rk)

export const safetyHalf = (ik: string, rk?: string) => core().safetyHalf(ik, rk)
