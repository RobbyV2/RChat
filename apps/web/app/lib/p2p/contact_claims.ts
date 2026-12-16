import { jsonText } from './canonical'
import {
  CHAIN_MAX,
  readOf,
  recordId,
  safetyHalf,
  viewOf,
  type CertV2,
  type ChainKey,
  type ChainRecord,
  type ChainView,
  type CreationRecord,
  type Head,
  type ProfileV2,
  type RevocationV2,
  type SuccessionV1,
  type SuccessionV2,
} from './chain'
import { answer, core, type Claims } from './core_load'
import type { Succession } from './keys'
import { LOCAL, type Local } from './limits'

// What one contact holds about an identity's protection: its creation-record
// state (known, none, unknown) with the pending claims, the chain and the devices it trusts by
// the epoch rule, the succession claims (v1 with or without `new_cr`, v2) with the held ones, and the badge
// against the chain's heads. A pure state machine over verified records: it signs nothing,
// stores nothing and applies no move by itself.
// The P2P module holds it; this class reads it back.

export type CrState = 'known' | 'none' | 'unknown'

// Where a message came from: a contact code or card the user opened, the hello of a handshake the
// user accepted, a QR or safety-number check done in person, a server introduction, or a store
// an older version wrote.
export type Src = 'card' | 'hello' | 'qr' | 'safety' | 'server' | 'carried'

export const CLAIMS_MAX = 4
export const HELD_MS = 30 * 86_400_000
export const HELD_RECORDS = CHAIN_MAX + 1

// What a contact keeps and reads back, from the account's limits (limits.ts `contacts`).
export type ClaimLimits = Pick<
  Local['contacts'],
  'certs2Kept' | 'revs2Kept' | 'profiles2Kept' | 'badgesHeld' | 'storedRecords' | 'storedV1'
>

// What the instance's badge token names: the account, the identity and the head it was issued for.
export interface BadgeToken {
  sub: string
  ik: string
  head?: Head
  iat: number
}

export type ClaimMsg =
  | { k: 'cr'; cr: unknown }
  | { k: 'rec'; rec: unknown }
  | { k: 'cert1'; cert: unknown }
  | { k: 'rev1'; rev: unknown }
  | { k: 'profile1'; profile: unknown }
  | { k: 'cert2'; cert: unknown }
  | { k: 'rev2'; rev: unknown }
  | { k: 'profile2'; profile: unknown }
  // a succession with the new identity's creation record beside it (`succ_cr`, or its hello's
  // `keys`), and for a v2 the old chain a hello's `keys_old` brings
  | { k: 'succ'; succ: unknown; succ_cr?: unknown; chain?: unknown }
  | { k: 'badge'; token: BadgeToken }

export interface SuccClaim {
  old: string
  new: string
  v: 1 | 2
  succ: Succession | SuccessionV1 | SuccessionV2
  // the new identity's creation record; none for a v1 without `new_cr`
  cr?: CreationRecord
  // v2: the head it names and the key in force there, which signed it
  head?: Head
  by?: ChainKey
  direct: boolean
  legacy?: boolean
  accepted?: boolean
  verified?: boolean
  dead?: boolean
}

interface HeldSucc {
  succ: SuccessionV2
  cr: CreationRecord
  chain: ChainRecord[]
  src: Src
  at: number
}

export type WarningCode = 'impersonation' | 'ik-hot' | 'phrase' | 'move-dead'

export const warningText = (code: WarningCode, name: string): string =>
  code === 'impersonation'
    ? `Someone may be impersonating ${name}. Check their safety number.`
    : code === 'ik-hot'
      ? `Someone has ${name}'s identity key. Ask them to move to a new identity.`
      : code === 'phrase'
        ? `Someone has ${name}'s backup phrase. Ask them to move to a new identity.`
        : `This move was signed with a backup phrase ${name} has since replaced. Verify it in person.`

export const MANY_RECORDS = 'Many records claimed. Verify in person.'
export const MANY_MOVES = 'Many moves claimed. Verify in person.'
export const SCAN = 'Scan their code.'

export type ClaimRef = { kind: 'cr'; id: string } | { kind: 'succ'; new: string }

export type ClaimView =
  { kind: 'cr'; id: string; cr: CreationRecord } | ({ kind: 'succ' } & SuccClaim)

// Copies of one record may differ in their signatures.
const copyOf = (r: ChainRecord) => `${recordId(r)} ${r.sig} ${r.sig_next ?? ''}`

// What the module stored, as `toJSON` gives it.
interface Stored {
  st: CrState
  cr?: CreationRecord
  recs: ChainRecord[]
  certs1: string[]
  revs1: string[]
  certs2: CertV2[]
  revs2: RevocationV2[]
  profiles2: ProfileV2[]
  proof: boolean
  pending: CreationRecord[]
  crOverflow: boolean
  heldRecs: ChainRecord[]
  succ: SuccClaim[]
  succOverflow: boolean
  heldSucc: HeldSucc[]
  warning: WarningCode | null
  badge?: BadgeToken
  badgeTodo: BadgeToken[]
  now: number
}

// The limits the module keeps a contact under, read from the account's limits.
const limitsText = (lim: ClaimLimits) =>
  JSON.stringify({
    certs2Kept: lim.certs2Kept,
    revs2Kept: lim.revs2Kept,
    profiles2Kept: lim.profiles2Kept,
    badgesHeld: lim.badgesHeld,
    storedRecords: lim.storedRecords,
    storedV1: lim.storedV1,
  })

const refText = (ref: ClaimRef) =>
  JSON.stringify(ref.kind === 'cr' ? { kind: 'cr', id: ref.id } : { kind: 'succ', new: ref.new })

export class ContactClaims {
  #c: Claims
  #stored: Stored | null = null

  constructor(
    readonly ik: string,
    src: Src,
    first: readonly ClaimMsg[] = [],
    now = 0,
    lim: ClaimLimits = LOCAL.contacts,
    from?: Claims
  ) {
    this.#c = from ?? new (core().Claims)(ik, src, jsonText(first), now, limitsText(lim))
  }

  #changed<T>(result: T): T {
    this.#stored = null
    return result
  }

  get #s(): Stored {
    const stored = this.#stored ?? answer<Stored>(this.#c.toJSON())
    this.#stored = stored
    return stored
  }

  get st() {
    return this.#s.st
  }
  get cr() {
    return this.#s.cr ?? undefined
  }
  get recs() {
    return new Map(this.#s.recs.map(r => [copyOf(r), r] as const))
  }
  get certs1() {
    return new Set(this.#s.certs1)
  }
  get revs1() {
    return new Set(this.#s.revs1)
  }
  get certs2() {
    return this.#s.certs2
  }
  get revs2() {
    return this.#s.revs2
  }
  get profiles2() {
    return this.#s.profiles2
  }
  // a record signed by the identity key other than the creation record and the creating
  // device's v1 certificate
  get proof() {
    return this.#s.proof
  }
  get pending() {
    return this.#s.pending
  }
  get crOverflow() {
    return this.#s.crOverflow
  }
  // chain records an unknown contact holds for whichever claim is pinned
  get heldRecs() {
    return this.#s.heldRecs
  }
  get succ() {
    return this.#s.succ
  }
  get succOverflow() {
    return this.#s.succOverflow
  }
  get heldSucc() {
    return this.#s.heldSucc
  }
  get warning() {
    return this.#s.warning ?? null
  }
  get badge() {
    return this.#s.badge ?? undefined
  }
  get badgeTodo() {
    return this.#s.badgeTodo
  }
  get now() {
    return this.#s.now
  }
  set now(now: number) {
    this.#changed(this.#c.setNow(now))
  }

  receive(m: ClaimMsg, src: Src, now: number = this.now): void {
    this.#changed(this.#c.receive(jsonText(m), src, now))
  }

  chain(): ChainView | undefined {
    const read = this.#c.chain()
    return read ? viewOf(read) : undefined
  }

  // The devices it trusts: by the epoch rule over the chain, else the v1 certificates.
  trusted(): string[] {
    return answer(this.#c.trusted())
  }

  // The name shown: a protected identity's latest v2 profile of the current epoch, else the
  // card's name.
  name(cardName?: string): string | undefined {
    return this.#c.name(cardName)
  }

  // The half the safety number screen compares: a known record's, the single pending claim's (a
  // match is Verify), the identity key's once proof says it is in use; otherwise none, and the
  // screen says to scan their code.
  half(): string | null {
    return this.#c.half() ?? null
  }

  accept(ref: ClaimRef): boolean {
    return this.#changed(this.#c.accept(refText(ref)))
  }

  verify(ref: ClaimRef): boolean {
    return this.#changed(this.#c.verify(refText(ref)))
  }

  undo(ref: ClaimRef): boolean {
    return this.#changed(this.#c.undo(refText(ref)))
  }

  claims(): ClaimView[] {
    return [
      ...this.pending.map(cr => ({ kind: 'cr' as const, id: recordId(cr), cr })),
      ...this.succ.map(c => ({ kind: 'succ' as const, ...c })),
    ]
  }

  // What waits unchecked: v2 moves, chain records and badge tokens.
  held(): { succ: SuccessionV2[]; recs: ChainRecord[]; badges: BadgeToken[] } {
    return answer(this.#c.held())
  }

  warnings(name: string): string[] {
    return answer(this.#c.warnings(name))
  }

  toJSON(): Record<string, unknown> {
    return answer(this.#c.toJSON())
  }

  // Reads what `toJSON` wrote, checking every record again; null when it isn't one.
  static parse(x: unknown, lim: ClaimLimits = LOCAL.contacts): ContactClaims | null {
    const c = core().Claims.parse(jsonText(x), limitsText(lim))
    if (!c) return null
    const ik = (x as { ik: string }).ik
    return new ContactClaims(ik, 'carried', [], 0, lim, c)
  }
}

// A badge token against the chain a contact holds for its identity: with no chain, any token
// (take); else ignore a token with no head, one whose head is older than a record held, and one
// naming an unknown head that isn't deeper; a deeper unknown head waits for the chain.
export const tokenOk = (
  tok: BadgeToken,
  view: ChainView | undefined
): 'take' | 'wait' | 'ignore' =>
  view ? (readOf(view).tokenOk(JSON.stringify(tok)) as 'take' | 'wait' | 'ignore') : 'take'

// What a server's members show for a member's moves: the distinct verified `succ` values of all
// of its `profile` writes, never only the register's current value.
export const serverSuccClaims = (
  writes: readonly { succ?: { new: string; verified: boolean } }[]
): string[] => answer(core().serverSuccClaims(JSON.stringify(writes)))

// The half the user's own client shows.
export const ownHalf = (ik: string, cr?: CreationRecord) => safetyHalf(ik, cr?.rk)

// ----- Restoring from the phrase -----

export type Restore =
  // the phrase's key is in force at a head: the next record goes after it
  | { kind: 'record'; ik: string; cr: CreationRecord; chain: ChainRecord[]; head: Head }
  // no record can follow: the chain is at its cap, or rival resets froze it (the move is signed
  // by the phrase's branch key at `head`)
  | { kind: 'move'; why: 'at-cap' }
  | { kind: 'move'; why: 'frozen'; ik: string; head: Head }
  | { kind: 'fetch' }
  | { kind: 'none'; why: 'no-id' | 'no-record' }

// Every distinct id from every source is tried against what was fetched, and the best outcome
// wins: a record, then the move, then keep fetching, then nothing.
export const rankRestore = (
  rk: string,
  ids: readonly string[],
  fetched: { crs: readonly unknown[]; recs: readonly unknown[] }
): Restore =>
  answer(
    core().rankRestore(
      rk,
      JSON.stringify(ids),
      JSON.stringify(fetched.crs),
      JSON.stringify(fetched.recs)
    )
  )
