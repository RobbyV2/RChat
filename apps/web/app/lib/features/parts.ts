// The parts of P2P events that features decide, from the registry's P2P parts: a part whose
// feature is off where the event was written hides the event (refuse-rule parts), and an own
// event with one is refused before it leaves.

import { loaded } from '../perms'
import { resolvedChoices } from './register'
import { isRecord } from '../bytes'
import { FEATURES, type FeatureKey } from './registry.gen'
import { Switches, p2pSiteChoices, isOff, type Off } from './switches'
import type { FeatureChoices } from './state'

const PARTS = new Map<string, FeatureKey>(
  FEATURES.flatMap(f =>
    Array.isArray(f.p2p) ? (f.p2p as readonly string[]).map(p => [p, f.key] as const) : []
  )
)

const filled = (x: unknown) => Array.isArray(x) && x.length > 0

// The parts an event of type `t` with content `c` carries.
export const partsOf = (t: string, c: Record<string, unknown>): string[] => {
  const out: string[] = []
  if (
    (t === 'msg' && (isRecord(c.poll) || (isRecord(c.fwd) && isRecord(c.fwd.poll)))) ||
    t === 'ballot' ||
    t === 'poll_opt' ||
    (t === 'poll_state' && c.open === true)
  )
    out.push('poll')
  if (t === 'react' && c.on === true) out.push('react_on')
  if (t === 'pin' && c.on === true) out.push('pin_on')
  if (t === 'msg' && typeof c.reply === 'string' && c.reply.length > 0) out.push('reply')
  if (t === 'msg' && isRecord(c.fwd)) out.push('fwd')
  if (t === 'msg' && typeof c.thread === 'string' && c.thread.length > 0) out.push('thread')
  if (t === 'msg' && (filled(c.att) || (isRecord(c.fwd) && filled(c.fwd.att)))) out.push('att')
  if ((t === 'msg' || t === 'edit') && filled(c.emb)) out.push('emb')
  return out
}

// The switches of a room for others' content, from its registers as written.
export const roomSwitches = (
  room: FeatureChoices | null,
  own: FeatureChoices | null = null,
  channel: FeatureChoices | null = null,
  textOnly = false
) => Switches.of({ site: p2pSiteChoices(own), server: room ?? {}, channel, textOnly })

// Voice frames can arrive many times per second. Keep the shared rule's decision for each
// immutable register until the room publishes a new one.
const EMPTY_REGISTER = {}
const registered = new WeakMap<object, Switches>()
export const registeredSwitches = (register: Record<string, unknown> | null | undefined) => {
  const key = register ?? EMPTY_REGISTER
  let switches = registered.get(key)
  if (!switches) {
    switches = roomSwitches(resolvedChoices(register))
    if (loaded()) registered.set(key, switches)
  }
  return switches
}

// The first part of an event whose feature is off under `switches`.
export const offPart = (t: string, c: Record<string, unknown>, switches: Switches): Off | null =>
  offParts(partsOf(t, c), switches)

export const offParts = (parts: readonly string[], switches: Switches): Off | null => {
  for (const part of parts) {
    const key = PARTS.get(part)
    if (key === undefined) continue
    const s = switches.on(key)
    if (isOff(s)) return s
  }
  return null
}
