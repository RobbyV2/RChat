import { sha256Parts } from '../crypto/hash'
import { b64u } from './canonical'
import type { Rank } from './acl/rules'

// A room's current evaluation as stored next to its events, so a reload takes it instead of
// evaluating again: the decisions of the stratum loop and the fork points, for the events of the
// room in admission order. It is taken only for the same evaluator (`impl`), the same events and
// records (`digest`, `n`) and after the restore's own sample check; anything else is worked out
// again and stored over it.
export interface SavedEval {
  F: [string, number][]
  FI: [string, number][]
  RF: string[]
  PC: string[]
  // Bitsets over the index.
  X: number[]
  tail: number[]
  tailBy: [number, number[]][]
  marks: { r: number; dev: string; seen: number }[]
  // The events whose cutOrd isn't -1 or whose effOrd isn't -2, with their ranks.
  cut: [number, number, Rank | null][]
  eff: [number, number, Rank | null][]
  high: { target: [string, number[]][]; role: [string, number[]][] }
}

export interface StoredEval {
  room: string
  impl: number
  digest: string
  n: number
  ev: SavedEval
}

export const evalKey = (room: string) => `eval:${room}`

const enc = new TextEncoder()

// The indexed events of a room in admission order, and the headers held (every record restored
// is of the evaluator `impl` names).
export function digestOf(ids: readonly string[], headers: Iterable<string>) {
  const h = sha256Parts()
  for (const id of ids) h.update(enc.encode(`${id}\n`))
  for (const id of [...headers].sort()) h.update(enc.encode(`h:${id}\n`))
  return b64u(h.digest())
}

const isInt = (x: unknown): x is number => typeof x === 'number' && Number.isInteger(x)
const isStr = (x: unknown): x is string => typeof x === 'string'
const isArr = Array.isArray
const isRank = (x: unknown): x is Rank =>
  isArr(x) && x.length === 2 && typeof x[0] === 'number' && isStr(x[1])
const pairs = <V>(x: unknown, v: (y: unknown) => y is V): x is [string, V][] =>
  isArr(x) && x.every(p => isArr(p) && p.length === 2 && isStr(p[0]) && v(p[1]))
const ints = (x: unknown): x is number[] => isArr(x) && x.every(isInt)
const decided = (x: unknown, n: number): x is [number, number, Rank | null][] =>
  isArr(x) &&
  x.every(
    p =>
      isArr(p) &&
      p.length === 3 &&
      isInt(p[0]) &&
      p[0] >= 0 &&
      p[0] < n &&
      isInt(p[1]) &&
      (p[2] === null || isRank(p[2]))
  )

// A stored evaluation as read back: null unless every field has its shape for `n` events.
export function parseStoredEval(
  x: unknown,
  room: string,
  impl: number,
  n: number
): StoredEval | null {
  if (typeof x !== 'object' || x === null) return null
  const s = x as Partial<StoredEval>
  if (s.room !== room || s.impl !== impl || s.n !== n || !isStr(s.digest)) return null
  const e = s.ev as Partial<SavedEval> | undefined
  if (typeof e !== 'object' || e === null) return null
  const words = (n + 31) >>> 5
  const high = e.high as Partial<SavedEval['high']> | undefined
  if (
    !pairs(e.F, isInt) ||
    !pairs(e.FI, isInt) ||
    !isArr(e.RF) ||
    !e.RF.every(isStr) ||
    !isArr(e.PC) ||
    !e.PC.every(isStr) ||
    !ints(e.X) ||
    e.X.length !== words ||
    !ints(e.tail) ||
    e.tail.length !== words ||
    !isArr(e.tailBy) ||
    !e.tailBy.every(p => isArr(p) && p.length === 2 && isInt(p[0]) && p[0] < n && ints(p[1])) ||
    !isArr(e.marks) ||
    !e.marks.every(
      m =>
        typeof m === 'object' &&
        m !== null &&
        isInt(m.r) &&
        m.r < n &&
        isStr(m.dev) &&
        isInt(m.seen)
    ) ||
    !decided(e.cut, n) ||
    !decided(e.eff, n) ||
    typeof high !== 'object' ||
    high === null ||
    !pairs(high.target, ints) ||
    !pairs(high.role, ints)
  )
    return null
  return s as StoredEval
}
