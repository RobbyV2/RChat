import { jsonText } from '../canonical'
import type { ChainRecord, CreationRecord, Head } from '../chain'
import { answer, core } from '../core_load'

// The protection state (rules 3): for every identity whose creation record a set of
// admitted ACL events holds, whether the record is void or the identity frozen, the keys of its
// chain heads, the head each of its records was made under, and the records that are inert. A
// function of the set alone: the causal order, the records' signers and the chain records they
// carry. The P2P module computes it.

// ----- Rules-3 content fields -----

export interface Idb3 {
  ik: string
  dcert: string
  cr?: CreationRecord
  chain?: ChainRecord[]
  by?: string
}

export interface OwnerBundle3 {
  ik: string
  dk: string
  dcert: string
  cr?: CreationRecord
  chain?: ChainRecord[]
  by?: string
}

export interface DeviceAdd3 {
  dcert: string
  by?: string
}

export interface DeviceRevoke3 {
  ik: string
  dk: string
  rec: string
  seen: number
  by?: string
}

export interface PrimaryRotate3 {
  ik: string
  pcert: string
  keep: string[]
  seen: Record<string, number>
  rsig: string
  chain?: ChainRecord[]
  by?: string
}

export interface Add3 {
  to: string
  code?: string
  head?: Head
}

export type UpgradeSig3 = string | { by: string; sig: string; chain?: ChainRecord[] }

export interface Upgrade3 {
  g: unknown
  sigs: Record<string, UpgradeSig3>
}

// ----- Input -----

// What the protection state reads of an event: its type, acting identity, signing device and
// content.
export interface KeyEv {
  id: string
  t: string
  a: string
  dev: string
  c: Record<string, unknown>
}

export interface KeysCtx {
  ev(id: string): KeyEv
  // B(e): the strict causal past
  anc(id: string): ReadonlySet<string>
  // an identity op at admission (the genesis, a device_add, a rotation, a join that introduces
  // its device)
  intro(id: string): boolean
}

// ----- Output -----

export type ProtectionState = 'none' | 'protected' | 'void' | 'frozen'

export interface IdentityKeys {
  st: Exclude<ProtectionState, 'none'>
  // void: another creation record, or a record signed by the identity key
  why?: 'cr' | 'ik'
  // the keys a record positioned on the whole set may be signed by: recovery keys, primaries
  rec: string[]
  prim: string[]
  // the identities of the creation records the set carries (one, or several when void)
  crs: string[]
  cr?: CreationRecord
  // every chain record the set carries for the identity
  chain: ChainRecord[]
  heads: Head[]
}

// A record's admitted signer and the head of its own position it was made under.
export interface RecordAt {
  by: string
  head?: Head
  // signed by the head's recovery key (else by its primary)
  rk: boolean
  // a rotation not signed by the identity key: the single chain head of its position, when it
  // is a chain record, with the devices it keeps (the sibling rule)
  head1?: { d: string; keep: string[] }
}

export interface Protection {
  ids: Map<string, IdentityKeys>
  // per record (a rotation, a device certificate, a revocation) and per `${upgrade} ${ik}`
  records: Map<string, RecordAt>
  inert: Set<string>
  // the valid rotations of protected identities
  lineage: Set<string>
  // the frozen identities, each with the carriers of its rival records
  frozen: Map<string, string[]>
  rivalCarriers: Set<string>
  inertUpgrades: Set<string>
}

export const stateOf = (p: Protection, ik: string): ProtectionState => p.ids.get(ik)?.st ?? 'none'

// The events of a set for the module, each with the part of its causal past in the set and
// whether it is an introduction.
const eventsOf = (ids: Iterable<string>, cx: KeysCtx) => {
  const set = new Set(ids)
  return jsonText(
    [...set].map(id => {
      const { t, a, dev, c } = cx.ev(id)
      return {
        id,
        t,
        a,
        dev,
        c,
        past: [...cx.anc(id)].filter(x => set.has(x)),
        intro: cx.intro(id),
      }
    })
  )
}

interface Shown {
  ids: Record<string, IdentityKeys>
  records: Record<string, RecordAt>
  inert: string[]
  lineage: string[]
  frozen: Record<string, string[]>
  rivalCarriers: string[]
  inertUpgrades: string[]
}

// The set each protection state was computed over.
const sources = new WeakMap<Protection, { ids: string[]; ghosts: string[] }>()

export function protection(
  ids: readonly string[],
  cx: KeysCtx,
  ghosts: readonly string[] = []
): Protection {
  const shown = answer<Shown>(
    core().protection(eventsOf([...ids, ...ghosts], cx), jsonText(ids), jsonText(ghosts))
  )
  const out: Protection = {
    ids: new Map(Object.entries(shown.ids)),
    records: new Map(Object.entries(shown.records)),
    inert: new Set(shown.inert),
    lineage: new Set(shown.lineage),
    frozen: new Map(Object.entries(shown.frozen)),
    rivalCarriers: new Set(shown.rivalCarriers),
    inertUpgrades: new Set(shown.inertUpgrades),
  }
  sources.set(out, { ids: [...ids], ghosts: [...ghosts] })
  return out
}

// The creation record an introduction carries for identity `a`.
export const creationOf = (e: KeyEv, a: string = e.a): CreationRecord | undefined => {
  const cr = core().creationOf(jsonText(e), a)
  return cr === undefined ? undefined : answer(cr)
}

// The chain records an event carries for identity `a`: an introduction's, or a rotation's.
export const carriedOf = (e: KeyEv, a: string = e.a): ChainRecord[] =>
  answer(core().carriedOf(jsonText(e), a))

// The key a record names as its signer: an absent `by` means the identity key.
export const signerOf = (e: KeyEv): string => core().signerOf(jsonText(e))

// The devices an in-force rotation r drops: every device of its identity that an event of
// E introduces, that r neither keeps nor is posted by, and whose introduction is not after r. A
// rotation in keep doesn't drop what a sibling carrier in E introduces or keeps.
export function droppedBy(
  r: KeyEv,
  E: readonly string[],
  cx: KeysCtx,
  p: Protection,
  devCap: number
): string[] {
  const from = sources.get(p)
  if (!from) throw new Error('not a protection state of the module')
  const events = eventsOf([...from.ids, ...from.ghosts, ...E, r.id], cx)
  return answer(
    core().droppedBy(events, jsonText(from.ids), jsonText(from.ghosts), r.id, jsonText(E), devCap)
  )
}

// A void device of identity `a`: some event of the set introduces it, and every one of its
// introductions is in X.
export function voidDevice(
  X: ReadonlySet<string>,
  cx: KeysCtx,
  ids: readonly string[],
  a: string,
  dev: string
): boolean {
  return core().voidDevice(eventsOf(ids, cx), jsonText([...X]), jsonText(ids), a, dev)
}
