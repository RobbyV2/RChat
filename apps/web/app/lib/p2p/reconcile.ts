import { sha256 } from '../crypto/hash'
import { b64u, fromB64u, utf8 } from './canonical'
import { isEventId } from './content'
import { arr, guarded, obj } from '../schema'

// Range-based set reconciliation of event ids (in the manner of Negentropy). Both sides order
// their ids the same way (as strings), and compare ranges [lo, hi) by a fingerprint: the count and
// four 32-bit sums of the ids' first 16 bytes. The asking side opens with BRANCH ranges over the
// whole set; the other answers each range whose fingerprint differs with its ids when it holds at
// most LEAF of them there, or with BRANCH smaller ranges of its own; the asking side asks again for
// the ranges that still differ. It learns what it lacks (`need`) and what the other lacks (`have`)
// in about log_BRANCH(n / LEAF) + 1 rounds.

export const BRANCH = 16
export const LEAF = 64
// Ranges per question (one opening), and per answer: each asked range answered with its ids or
// BRANCH ranges, so an answer holds at most 256 ranges or 1,024 ids (about 48 KB).
export const ASK_MAX = BRANCH
export const RANGES_MAX = ASK_MAX * BRANCH
export const IDS_MAX = ASK_MAX * LEAF

// A range of ids: from `lo` ('' is the start) up to `hi` (null is the end), with the sender's
// fingerprint over it, or its ids there. Bounds are the shortest prefixes that split the sender's
// ids where it split them.
export interface Range {
  lo: string
  hi: string | null
  fp?: string
  ids?: string[]
}

export class IdSet {
  readonly ids: string[]
  private sums: Uint32Array
  private members: Set<string>
  constructor(ids: Iterable<string>) {
    this.ids = [...new Set(ids)].sort()
    this.members = new Set(this.ids)
    const n = this.ids.length
    this.sums = new Uint32Array((n + 1) * 4)
    // An id's bytes (event ids are hashes); anything else, hashed.
    const bytes = (id: string) => {
      try {
        const b = fromB64u(id)
        if (b.length >= 16) return b
      } catch {
        // not an event id
      }
      return sha256(utf8(id))
    }
    for (let i = 0; i < n; i++) {
      const b = bytes(this.ids[i])
      const v = new DataView(b.buffer, b.byteOffset, Math.min(16, b.length))
      for (let l = 0; l < 4; l++)
        this.sums[(i + 1) * 4 + l] =
          this.sums[i * 4 + l] + (l * 4 + 4 <= v.byteLength ? v.getUint32(l * 4, true) : 0)
    }
  }
  get size() {
    return this.ids.length
  }
  has(id: string) {
    return this.members.has(id)
  }
  // The first index whose id is at or past `bound` (the end for null).
  at(bound: string | null): number {
    if (bound === null) return this.ids.length
    let lo = 0
    let hi = this.ids.length
    while (lo < hi) {
      const m = (lo + hi) >> 1
      if (this.ids[m] < bound) lo = m + 1
      else hi = m
    }
    return lo
  }
  fp(a: number, b: number): string {
    const out = new Uint8Array(20)
    const v = new DataView(out.buffer)
    v.setUint32(0, b - a, true)
    for (let l = 0; l < 4; l++)
      v.setUint32(4 + l * 4, (this.sums[b * 4 + l] - this.sums[a * 4 + l]) >>> 0, true)
    return b64u(out)
  }
  // The shortest prefix of id `j` above id `j - 1`.
  private bound(j: number): string {
    const id = this.ids[j]
    const prev = this.ids[j - 1] ?? ''
    let k = 0
    while (k < id.length && id[k] === prev[k]) k++
    return id.slice(0, k + 1)
  }
  // BRANCH ranges covering [lo, hi) by this set's ids in it, with their fingerprints.
  split(lo: string, hi: string | null): Range[] {
    const a = this.at(lo)
    const b = this.at(hi)
    const n = b - a
    const parts = Math.min(BRANCH, Math.max(1, n))
    const out: Range[] = []
    let start = lo
    let i = a
    for (let p = 1; p <= parts; p++) {
      const j = p === parts ? b : a + Math.floor((n * p) / parts)
      const end = p === parts ? hi : this.bound(j)
      out.push({ lo: start, hi: end, fp: this.fp(i, j) })
      start = end as string
      i = j
    }
    return out
  }
}

// The asking side's first frame.
export const opening = (set: IdSet): Range[] => set.split('', null)

// The answering side: each range that differs, as its ids or as smaller ranges.
export function answer(set: IdSet, ranges: readonly Range[]): Range[] {
  const out: Range[] = []
  for (const r of ranges) {
    const a = set.at(r.lo)
    const b = set.at(r.hi)
    if (r.fp !== undefined && r.fp === set.fp(a, b)) continue
    if (b - a <= LEAF) out.push({ lo: r.lo, hi: r.hi, ids: set.ids.slice(a, b) })
    else out.push(...set.split(r.lo, r.hi))
  }
  return out
}

// The asking side takes an answer: ids lists settle their ranges into `need` and `have`; the
// ranges whose fingerprints still differ are asked about again.
export function follow(
  set: IdSet,
  ranges: readonly Range[],
  out: { need: Set<string>; have: Set<string> }
): Range[] {
  const next: Range[] = []
  for (const r of ranges) {
    const a = set.at(r.lo)
    const b = set.at(r.hi)
    if (r.ids) {
      const theirs = new Set(r.ids)
      for (const id of r.ids) if (!set.has(id)) out.need.add(id)
      for (let i = a; i < b; i++) if (!theirs.has(set.ids[i])) out.have.add(set.ids[i])
      continue
    }
    if (r.fp !== set.fp(a, b)) next.push({ lo: r.lo, hi: r.hi, fp: set.fp(a, b) })
  }
  return next
}

// The asking side over a run: the ranges still to ask about, ASK_MAX at a time, and how deep
// the splitting went (`levels`).
export class Reconciler {
  need = new Set<string>()
  have = new Set<string>()
  levels = 1
  frames = 0
  private queue: { r: Range; level: number }[]
  private asked: number[] = []
  constructor(readonly set: IdSet) {
    this.queue = opening(set).map(r => ({ r, level: 1 }))
  }
  // The next question, or null once every range agrees or is settled.
  next(): Range[] | null {
    if (!this.queue.length) return null
    const q = this.queue.splice(0, ASK_MAX)
    this.asked = q.map(x => x.level)
    this.frames++
    return q.map(x => x.r)
  }
  // The answer to the last question.
  take(answer: readonly Range[]) {
    const level = Math.max(1, ...this.asked) + 1
    for (const r of follow(this.set, answer, this)) {
      this.queue.push({ r, level })
      this.levels = Math.max(this.levels, level)
    }
  }
}

const isBound = (x: unknown) => typeof x === 'string' && /^[A-Za-z0-9_-]{1,64}$/.test(x)

const isFp = (x: unknown) => {
  if (typeof x !== 'string' || x.length !== 27) return false
  try {
    return fromB64u(x).length === 20
  } catch {
    return false
  }
}

const rangeFrame = obj({
  lo: guarded((x: unknown): x is string => x === '' || isBound(x), 'a lower bound'),
  hi: guarded((x: unknown): x is string => isBound(x), 'an upper bound').nullable(),
  fp: guarded((x: unknown): x is string => isFp(x), 'a fingerprint').optional(),
  ids: arr(guarded(isEventId, 'an event id')).optional(),
})

// Ranges as a frame carries them: null when a known field is malformed (a strike); unknown
// fields are left out.
export function parseRanges(x: unknown, max = RANGES_MAX): Range[] | null {
  const read = arr(rangeFrame, { max }).parse(x)
  if (!read.ok) return null
  let ids = 0
  const out: Range[] = []
  for (const { lo, hi, fp, ids: list } of read.value) {
    if (hi !== null && lo >= hi) return null
    ids += list?.length ?? 0
    if (ids > IDS_MAX) return null
    out.push({
      lo,
      hi,
      ...(fp !== undefined ? { fp } : {}),
      ...(list !== undefined ? { ids: list } : {}),
    })
  }
  return out
}
