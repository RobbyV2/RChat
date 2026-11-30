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

// A full snapshot covers the whole register. When a concurrent union no longer fits in
// one signed write, a sparse write covers only the names it contains. Each key follows its
// causally latest writers, with off winning concurrent choices.
export function readSwitches<C extends Record<string, unknown>>(
  writes: readonly number[],
  content: (n: number) => C,
  latest: (rows: readonly number[]) => { win: number; maxes: number[] } | undefined
): (C & { sw: FeatureChoices }) | undefined {
  const head = latest(writes)
  if (!head) return undefined
  const full: number[] = []
  const byKey = new Map<string, number[]>()
  for (const n of writes) {
    const c = content(n)
    if (c.sw_delta !== true) {
      full.push(n)
      continue
    }
    for (const key of Object.keys(c.sw as FeatureChoices)) {
      const list = byKey.get(key)
      if (list) list.push(n)
      else byKey.set(key, [n])
    }
  }
  const base = full.length === writes.length ? head : latest(full)
  const sw = base ? mergedSwitches(content(base.win), base.maxes.map(content)).sw : {}
  for (const [key, patches] of byKey) {
    const maxes = latest([...(base?.maxes ?? []), ...patches])?.maxes ?? []
    const choices = maxes
      .map(n => (content(n).sw as FeatureChoices)[key])
      .filter(x => x !== undefined)
    if (choices.length) sw[key] = !choices.includes(false)
    else delete sw[key]
  }
  const snap = { ...content(head.win) }
  delete snap.sw_delta
  return { ...snap, sw }
}

// The content of a write that changes `change` and keeps the rest of `current`.
export const switchesContent = (
  current: Record<string, unknown> | null,
  change: FeatureChoices
): Record<string, unknown> => {
  if (!switchMap({ sw: change })) throw new Error('Invalid feature choices.')
  const sw = { ...(resolvedChoices(current) ?? {}), ...change }
  const next = { ...(current ?? {}), sw }
  return Object.keys(sw).length <= SWITCHES_MAX ? next : { ...next, sw_delta: true, sw: change }
}

// Carry a large resolved choice map into another room as bounded signed writes. Each page
// names distinct keys. Reapplying a page keeps the same choices.
export const switchPages = (source: Record<string, unknown>): Record<string, unknown>[] => {
  const choices = resolvedChoices(source) ?? {}
  const keys = Object.keys(choices).sort()
  if (keys.length <= SWITCHES_MAX) return [source]
  const pages: Record<string, unknown>[] = []
  for (let i = 0; i < keys.length; i += SWITCHES_MAX) {
    const sw = Object.fromEntries(keys.slice(i, i + SWITCHES_MAX).map(k => [k, choices[k]]))
    pages.push({ ...source, sw_delta: true, sw })
  }
  return pages
}
