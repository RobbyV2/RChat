import { answer as fromCore, core, type IdSetCore, type ReconcilerCore } from './core_load'

// Range-based set reconciliation of event ids (in the manner of Negentropy). Both sides order
// their ids the same way (as strings), and compare ranges [lo, hi) by a fingerprint: the count and
// four 32-bit sums of the ids' first 16 bytes. The asking side opens with BRANCH ranges over the
// whole set; the other answers each range whose fingerprint differs with its ids when it holds at
// most LEAF of them there, or with BRANCH smaller ranges of its own; the asking side asks again for
// the ranges that still differ. It learns what it lacks (`need`) and what the other lacks (`have`)
// in about log_BRANCH(n / LEAF) + 1 rounds.
// The P2P module reconciles.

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

const rangesText = (ranges: readonly Range[]) => JSON.stringify(ranges)

// Ranges as frames carry them: their fields in the order this client has always sent them.
const rangesOf = (text: string): Range[] =>
  fromCore<Range[]>(text).map(({ lo, hi, fp, ids }) => ({
    lo,
    hi,
    ...(fp !== undefined ? { fp } : {}),
    ...(ids !== undefined ? { ids } : {}),
  }))

export class IdSet {
  readonly c: IdSetCore
  readonly ids: string[]

  constructor(ids: Iterable<string>) {
    this.c = new (core().IdSet)(JSON.stringify([...ids]))
    this.ids = fromCore(this.c.ids())
  }

  get size() {
    return this.c.size()
  }

  has(id: string) {
    return this.c.has(id)
  }

  // The first index whose id is at or past `bound` (the end for null).
  at(bound: string | null): number {
    return this.c.at(bound ?? undefined)
  }

  fp(a: number, b: number): string {
    return this.c.fp(a, b)
  }

  // BRANCH ranges covering [lo, hi) by this set's ids in it, with their fingerprints.
  split(lo: string, hi: string | null): Range[] {
    return rangesOf(this.c.split(lo, hi ?? undefined))
  }
}

// The asking side's first frame.
export const opening = (set: IdSet): Range[] => set.split('', null)

// The answering side: each range that differs, as its ids or as smaller ranges.
export function answer(set: IdSet, ranges: readonly Range[]): Range[] {
  return rangesOf(set.c.answer(rangesText(ranges)))
}

// The asking side takes an answer: ids lists settle their ranges into `need` and `have`; the
// ranges whose fingerprints still differ are asked about again.
export function follow(
  set: IdSet,
  ranges: readonly Range[],
  out: { need: Set<string>; have: Set<string> }
): Range[] {
  const r = fromCore<{ next: Range[]; need: string[]; have: string[] }>(
    set.c.follow(rangesText(ranges))
  )
  for (const id of r.need) out.need.add(id)
  for (const id of r.have) out.have.add(id)
  return rangesOf(JSON.stringify(r.next))
}

// The asking side over a run: the ranges still to ask about, ASK_MAX at a time, and how deep
// the splitting went (`levels`).
export class Reconciler {
  private c: ReconcilerCore
  private learned = { need: [] as string[], have: [] as string[], levels: 1, frames: 0 }

  constructor(readonly set: IdSet) {
    this.c = new (core().Reconciler)(JSON.stringify(set.ids))
  }

  get need() {
    return new Set(this.learned.need)
  }

  get have() {
    return new Set(this.learned.have)
  }

  get levels() {
    return this.learned.levels
  }

  get frames() {
    return this.learned.frames
  }

  // The next question, or null once every range agrees or is settled.
  next(): Range[] | null {
    const q = this.c.next()
    this.learned = fromCore(this.c.learned())
    return q === undefined ? null : rangesOf(q)
  }

  // The answer to the last question.
  take(answer: readonly Range[]) {
    this.c.take(rangesText(answer))
    this.learned = fromCore(this.c.learned())
  }
}

// Ranges as a frame carries them: null when a known field is malformed (a strike); unknown
// fields are left out.
export function parseRanges(x: unknown, max = RANGES_MAX): Range[] | null {
  let text: string
  try {
    text = JSON.stringify(x)
  } catch {
    return null
  }
  const read = text === undefined ? undefined : core().parseRanges(text, max)
  return read === undefined ? null : rangesOf(read)
}
