// The P2P registers of feature choices: `features` (a room's) holds `{ sw: { [key]: boolean } }`.
// A write keeps every entry of the value it changes, keys this app does not know included, so an
// older app that turns one feature off never turns another back on. Concurrent writes read with
// `false` winning per key.

import { isTypeName } from '../p2p/content'
import type { FeatureChoices } from './state'

// The most entries a register's `sw` holds.
export const SWITCHES_MAX = 128

// Choices composed from the admitted latest writes. Their union may be larger than any
// individual write when two managers change different keys concurrently.
export const resolvedChoices = (
  c: Record<string, unknown> | null | undefined
): FeatureChoices | null => {
  const sw = c?.sw
  if (typeof sw !== 'object' || sw === null || Array.isArray(sw)) return null
  const entries = Object.entries(sw)
  const out: Record<string, boolean> = {}
  for (const [key, on] of entries) {
    if (!isTypeName(key) || typeof on !== 'boolean') return null
    out[key] = on
  }
  return out
}

// A signed write is read only if it fits the wire limit.
export const switchMap = (c: Record<string, unknown> | null | undefined): FeatureChoices | null => {
  const sw = c?.sw
  if (!sw || typeof sw !== 'object' || Object.keys(sw).length > SWITCHES_MAX) return null
  return resolvedChoices(c)
}

// One register value from the contents of its concurrent latest writes: the winner's choices,
// each turned off where any of the others has it off.
export const mergedSwitches = <C extends Record<string, unknown>>(
  win: C,
  maxes: readonly Record<string, unknown>[]
): C & { sw: FeatureChoices } => {
  const merged = { ...(switchMap(win) ?? {}) }
  for (const c of maxes) {
    for (const [key, on] of Object.entries(switchMap(c) ?? {}))
      merged[key] = merged[key] !== false && on === true
  }
  return { ...win, sw: merged }
}

// The content of a write that changes `change` and keeps the rest of `current`.
export const switchesContent = (
  current: Record<string, unknown> | null,
  change: FeatureChoices
): Record<string, unknown> => {
  const sw = { ...(resolvedChoices(current) ?? {}), ...change }
  if (Object.keys(sw).length > SWITCHES_MAX)
    throw new Error('This room has too many feature choices.')
  return { ...(current ?? {}), sw }
}
