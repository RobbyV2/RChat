import { AGREED as ACL_LIMITS } from './acl/constants.gen'
import type { AclContent } from './acl/rules'
import { DEFAULTS, RANGES as BOUNDS, REFRESH as RULES, START } from './limits.gen'

// The shared Rust ACL limits apply to all replicas. Device limits come from
// assets/p2p_limits.json, indexed by section.key or section.key.index for lists.
// The generated objects keep these values available before Wasm loads.
export type Agreed = Record<keyof typeof ACL_LIMITS, number>

const deepFreeze = <T>(x: T): T => {
  if (x && typeof x === 'object') {
    for (const v of Object.values(x)) deepFreeze(v)
    Object.freeze(x)
  }
  return x
}

export const AGREED: Readonly<Agreed> = Object.freeze(ACL_LIMITS)

export const agreedFrom = (genesis: AclContent): Agreed => {
  void genesis
  return AGREED
}

export type Local = typeof DEFAULTS

export const LOCAL: Readonly<Local> = deepFreeze(DEFAULTS)

export const flatLocal = (limits: Local): Record<string, number> => {
  const tree: Record<string, Record<string, number | number[]>> = limits
  const out: Record<string, number> = {}
  for (const [s, sec] of Object.entries(tree))
    for (const [k, v] of Object.entries(sec)) {
      if (Array.isArray(v)) v.forEach((x, i) => (out[`${s}.${k}.${i}`] = x))
      else out[`${s}.${k}`] = v
    }
  return out
}

type Range = readonly [number, number]
export const RANGES: Readonly<Record<string, Range>> = deepFreeze(BOUNDS)

// Names a device reads once, as the app starts, instead of from the account's limits: the
// evaluator's algorithm switches and acknowledgement counts, the wait for the instance's values
// (read before they are known) and the signature checks every account of the tab shares, each
// with a range that allows no other value. So are the caps and runner timings of automations,
// which the shared rules hold alike on every device.
export const START_ONLY: ReadonlySet<string> = new Set(START)

// Names that take whole numbers only: the default and both ends of the range are whole (a count,
// a size or a time, not a share). The instance derives the same from its copy of the registry.
export const WHOLE: ReadonlySet<string> = new Set(
  Object.entries(flatLocal(DEFAULTS))
    .filter(([name, v]) => [v, ...RANGES[name]].every(Number.isInteger))
    .map(([name]) => name)
)

// `v` as a value of the registry name `name`, inside its range. Null when `name` isn't one or
// `v` isn't a number it takes (a fraction where it takes whole numbers).
export const fit = (name: string, v: unknown): number | null => {
  if (!Object.hasOwn(RANGES, name) || typeof v !== 'number' || !Number.isFinite(v)) return null
  if (WHOLE.has(name) && !Number.isInteger(v)) return null
  const [lo, hi] = RANGES[name]
  return Math.min(hi, Math.max(lo, v))
}

// A refresh and the expiry it renews: `times` refreshes, each the sum of the intervals in
// `refresh`, fit in the expiry, and with `below` end before it.
export interface RefreshRule {
  refresh: readonly string[]
  expiry: string
  times: number
  below?: true
}

// Most refreshes are at most half their expiry, so one that comes late still lands before it.
// A voice participant whose session with us closed is heard of again only through others: a
// relay passes an unchanged state on at the first refresh at least relayMs after the last one it
// passed, so a newer state comes sooner than refreshMs plus relayMs. With gapMs past refreshMs,
// a refresh that comes within gapMs of a pass waits for the gap to end, and the pass then carries
// the newest refresh before it, up to refreshMs old. A newer state can take the whole of gapMs
// plus refreshMs, when a gap ends just as a refresh is due, so lostMs is more than that sum. An
// instance that breaks a rule leaves all its names at their defaults.
export const REFRESH: readonly RefreshRule[] = deepFreeze(RULES)

type Tree = Record<string, Record<string, unknown>>

export const localDefaults = (instance?: Record<string, number>): Local => {
  const out = structuredClone(DEFAULTS) as unknown as Tree
  if (!instance) return out as unknown as Local
  for (const [name, v] of Object.entries(instance)) {
    const x = fit(name, v)
    if (x === null) continue
    const [s, k, i] = name.split('.')
    if (i === undefined) out[s][k] = x
    else (out[s][k] as number[])[Number(i)] = x
  }
  const at = (t: Tree, name: string) => {
    const [s, k] = name.split('.')
    return t[s][k] as number
  }
  // Every rule the values break goes back to its defaults, all at once, so a rule another one
  // mends first still counts as broken. A default brought back can break another rule that
  // shares the name: until none is broken.
  for (;;) {
    const broken = REFRESH.filter(({ refresh, expiry, times, below }) => {
      const interval = refresh.reduce((sum, name) => sum + at(out, name), 0) * times
      return below ? interval >= at(out, expiry) : interval > at(out, expiry)
    })
    if (!broken.length) break
    for (const { refresh, expiry } of broken)
      for (const name of [...refresh, expiry]) {
        const [s, k] = name.split('.')
        out[s][k] = at(DEFAULTS as unknown as Tree, name)
      }
  }
  return out as unknown as Local
}

export const registryJson = (): {
  v: 1
  local: Record<string, [number, number, number]>
  start: string[]
  refresh: RefreshRule[]
} => {
  const local: Record<string, [number, number, number]> = {}
  for (const [k, v] of Object.entries(flatLocal(LOCAL))) local[k] = [v, ...RANGES[k]]
  return {
    v: 1,
    local,
    start: [...START_ONLY].sort(),
    refresh: REFRESH.map(rule => ({ ...rule, refresh: [...rule.refresh] })),
  }
}
