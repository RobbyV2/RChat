import { isRecord } from '../bytes'
import type { Proven } from './proven'
import { jsonText } from './canonical'
import { answer, core } from './core_load'
import type { Cert, Revocation } from './keys'
import { LIMITS, type EvType, type Content, type Author } from './content'

// ----- Format v1 (direct messages) -----

// Signed room events. The hashed core links the event into its room's DAG and
// binds the content through `ch`; the content sits outside the core, so a redaction can drop it
// and the event stays verifiable. Every event is validated in full before it is stored.
// Forward compatibility: fields this version doesn't know are kept (they are signed and hashed)
// but never read, and an event of a type it doesn't know is checked, stored and synced like any
// other but never shown, so the room's DAG stays whole when a newer peer writes one. The P2P
// module builds and checks them.
export interface Core {
  v: 1
  room: string
  // One of EV_TYPES, or a newer type this version stores without reading.
  type: EvType | (string & {})
  sender: string
  dev: string
  ts: number
  depth: number
  prev: string[]
  ch: string
}

export interface Wire {
  ev: Core
  c: Content | null
  sig: string
}

export const TAG_EVENT = 'rchat-p2p-ev1\0'

export const TAG_SIG = 'rchat-p2p-sig1\0'

const idOf = (bytes: Uint8Array | undefined) => {
  if (!bytes) throw new Error('not canonical')
  return bytes
}

export const eventIdBytes = (core_: Core) => idOf(core().eventIdBytes1(jsonText(core_)))

export const eventId = (core_: Core) => {
  const id = core().eventId1(jsonText(core_))
  if (id === undefined) throw new Error('not canonical')
  return id
}

// Signs a new event. `prev` are the room heads (deepest first), `depth` one more than theirs.
export const buildEvent = (
  author: Author,
  room: string,
  type: EvType,
  content: Content,
  prev: string[],
  depth: number,
  ts: number
): { id: string; wire: Wire } =>
  answer(
    core().buildEvent1(
      author.ik.sk,
      author.dk.sk,
      room,
      type,
      jsonText(content),
      jsonText(prev),
      depth,
      ts
    )
  )

// The redacted form: the core and signature only, still verifiable and still in the DAG.
export const redacted = (w: Wire): Wire => ({ ev: w.ev, c: null, sig: w.sig })

// The event an edit, redaction, reaction or pin is about. Decided by the type, so a field named
// `target` that a newer version adds to another type is never read as one.
export const targetOf = (w: { ev: Pick<Core, 'type'>; c: Content | null }): string | null =>
  (w.c && core().targetOf(w.ev.type, jsonText(w.c))) ?? null

// ----- Validation -----

export interface Devices {
  certs: Cert[]
  revocations: Revocation[]
}

export interface RoomAuth {
  room: string
  // The two identities of a DM.
  members: readonly string[] | null
  devices: (ik: string) => Devices | null
}

export type Invalid =
  | 'shape'
  | 'size'
  | 'room'
  | 'sender'
  | 'device'
  | 'revoked'
  | 'signature'
  | 'content'
  | 'prev'
  | 'depth'
  | 'auth'
  | 'newer'

// `revoked`: signed by a device that has since been revoked, with a time before the revocation.
// The signature alone can't tell that from a backdated event made with a stolen key, so the
// caller keeps it only when it is already stored or a good device of the sender vouches for it.
export type Checked =
  { ok: true; id: string; wire: CheckedWire; revoked: boolean } | { ok: false; why: Invalid }

// A v1 event that passed `validate`.
export type CheckedWire = Proven<Wire, 'checked'>

// The sender a raw event names, to look up its devices before it is checked.
const senderOf = (raw: unknown) =>
  isRecord(raw) && isRecord(raw.ev) && typeof raw.ev.sender === 'string' ? raw.ev.sender : null

// Signature, schema, sizes and membership: everything that needs no other event. Content may be
// null (redacted elsewhere). Prev ids are checked for shape and count; depth against known prevs
// happens when it is stored.
export const validate = (raw: unknown, auth: RoomAuth): Checked => {
  const sender = senderOf(raw)
  const devices = sender === null ? null : auth.devices(sender)
  const members = auth.members ? jsonText(auth.members) : undefined
  const r = answer<{ ok: true; id: string; revoked: boolean } | { ok: false; why: Invalid }>(
    core().validate1(jsonText(raw), auth.room, members, jsonText(devices))
  )
  if (!r.ok) return r
  const { ev, c, sig } = raw as { ev: Core; c: Content | null; sig: string }
  const wire: Wire = { ev, c: c ?? null, sig }
  return { ok: true, id: r.id, wire: wire as CheckedWire, revoked: r.revoked }
}

// The id an event claims, when its core is well formed (so a refused event isn't asked for again).
export const claimedId = (raw: unknown): string | null => core().claimedId1(jsonText(raw)) ?? null

// Rules that need the target event, checked when both are known. A DM has two members and no
// roles: edits and redactions only by the target's sender. A distinct kind for reactions on
// shared lines lets peers that only read reactions on posts keep these as opaque events.
export const authorizeTarget = (ev: Core, target: Wire | undefined): boolean =>
  core().authorizeTarget(jsonText(ev), target === undefined ? undefined : jsonText(target))

// ----- Ordering -----

// Display time: the sender's clock, at most futureMs ahead of when we got it, and never before
// its parents.
export const effTsOf = (ts: number, receivedAt: number, prevEffTs: number[]) =>
  core().effTsOf(ts, receivedAt, Float64Array.from(prevEffTs))

export const sortKeyOf = (effTs: number, depth: number, id: string) =>
  core().sortKeyOf(effTs, depth, id)

export const isLate = (effTs: number, receivedAt: number) => receivedAt - effTs > LIMITS.lateMs
