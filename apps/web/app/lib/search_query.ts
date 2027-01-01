import { unnamed, type Label } from './label'

// The message search language, read once into a typed query that every search takes: the
// instance's search (as request filters), the P2P index, encrypted DM search on this device and
// the search panel's chips.
//
//   words              every word must match
//   "a phrase"         the exact text, straight or typographic quotes
//   -word  -"phrase"   leave out messages with it
//   from:pat  -from:pat
//   in:general         one channel of the place, by name
//   has:file|image|video|link|poll  -has:link
//   mentions:pat
//   pinned:true|false
//   before:2026-11-01  after:2026-11-01  during:2026-11-01  (also today, yesterday)
//
// Dates are message creation dates, in the device's time zone. A value may be quoted
// (`from:"pat smith"`). An operator whose value does not read applies nothing and is listed in
// `invalid`.

export const HAS_KINDS = ['file', 'image', 'video', 'link', 'poll'] as const
export type HasKind = (typeof HAS_KINDS)[number]

// Words, authors or kinds one search may leave out, each; the instance caps them the same way.
export const EXCLUSIONS_MAX = 10

export interface Narrowing {
  phrases: readonly string[]
  // Lowercase words and phrases a message must not contain.
  not: readonly string[]
  notFrom: readonly string[]
  has: readonly HasKind[]
  notHas: readonly HasKind[]
  // Lowercase, without `@`.
  mentions: string | null
  pinned: boolean | null
}

export interface SearchQuery {
  // The words and phrases a message must hold, as one text.
  text: string
  from: string | null
  in: string | null
  beforeTs: number | null
  afterTs: number | null
  narrow: Narrowing
  // Operators as typed whose value does not read.
  invalid: readonly string[]
}

export const NO_NARROWING: Narrowing = {
  phrases: [],
  not: [],
  notFrom: [],
  has: [],
  notHas: [],
  mentions: null,
  pinned: null,
}

export const narrowed = (n: Narrowing | undefined): boolean =>
  !!n &&
  (n.not.length > 0 ||
    n.notFrom.length > 0 ||
    n.has.length > 0 ||
    n.notHas.length > 0 ||
    n.mentions !== null ||
    n.pinned !== null)

// How dates read: `today` as YYYY-MM-DD, and the first second of a day in unix seconds.
export interface Days {
  today: string
  start: (date: string) => number | null
}

const QUOTES = new Set(['"', '“', '”', '„', '‟', '«', '»'])
const KEYS = ['from', 'in', 'has', 'mentions', 'pinned', 'before', 'after', 'during'] as const
type Key = (typeof KEYS)[number]
const NEGATABLE: readonly Key[] = ['from', 'has']

interface Token {
  raw: string
  value: string
  quoted: boolean
  key: Key | null
  exclude: boolean
}

const keyOf = (word: string): { key: Key; exclude: boolean; rest: string } | null => {
  const exclude = word.startsWith('-')
  const body = exclude ? word.slice(1) : word
  const at = body.indexOf(':')
  if (at <= 0) return null
  const key = body.slice(0, at).toLowerCase() as Key
  if (!KEYS.includes(key) || (exclude && !NEGATABLE.includes(key))) return null
  return { key, exclude, rest: body.slice(at + 1) }
}

// Splits on spaces outside quotes; a quote closes at the next quote of any kind.
const tokens = (text: string): Token[] => {
  const out: Token[] = []
  const chars = Array.from(text)
  let i = 0
  while (i < chars.length) {
    if (/\s/u.test(chars[i])) {
      i++
      continue
    }
    const start = i
    let quoted = false
    let open = false
    let value = ''
    while (i < chars.length && (open || !/\s/u.test(chars[i]))) {
      if (QUOTES.has(chars[i])) {
        open = !open
        quoted = true
      } else value += chars[i]
      i++
    }
    const raw = chars.slice(start, i).join('')
    const head = keyOf(raw)
    if (head) {
      const v = Array.from(head.rest)
        .filter(c => !QUOTES.has(c))
        .join('')
      out.push({ raw, value: v, quoted, key: head.key, exclude: head.exclude })
    } else {
      const exclude = raw.startsWith('-') && value.length > 1
      out.push({ raw, value: exclude ? value.slice(1) : value, quoted, key: null, exclude })
    }
  }
  return out
}

const nextDay = (date: string): string | null => {
  const m = /^(\d{4})-(\d{2})-(\d{2})$/.exec(date)
  if (!m) return null
  const d = new Date(Date.UTC(Number(m[1]), Number(m[2]) - 1, Number(m[3]) + 1))
  return d.toISOString().slice(0, 10)
}

const dayOf = (value: string, days: Days): string | null => {
  const v = value.trim().toLowerCase()
  if (v === 'today') return days.today
  if (v === 'yesterday') {
    const m = /^(\d{4})-(\d{2})-(\d{2})$/.exec(days.today)
    if (!m) return null
    return new Date(Date.UTC(Number(m[1]), Number(m[2]) - 1, Number(m[3]) - 1))
      .toISOString()
      .slice(0, 10)
  }
  if (!/^\d{4}-\d{2}-\d{2}$/.test(v)) return null
  const [y, mo, d] = v.split('-').map(Number)
  const back = new Date(Date.UTC(y, mo - 1, d))
  return back.getUTCMonth() === mo - 1 && back.getUTCDate() === d ? v : null
}

const addOnce = <T>(list: T[], v: T) => {
  if (list.length < EXCLUSIONS_MAX && !list.includes(v)) list.push(v)
}

const tightest = (a: number | null, b: number | null, pick: (x: number, y: number) => number) =>
  a === null ? b : b === null ? a : pick(a, b)

export const parseSearch = (text: string, days: Days): SearchQuery => {
  const words: string[] = []
  const phrases: string[] = []
  const not: string[] = []
  const notFrom: string[] = []
  const has: HasKind[] = []
  const notHas: HasKind[] = []
  const invalid: string[] = []
  let from: string | null = null
  let place: string | null = null
  let mentions: string | null = null
  let pinned: boolean | null = null
  let beforeTs: number | null = null
  let afterTs: number | null = null
  for (const t of tokens(text)) {
    const value = t.value.trim()
    if (t.key === null) {
      if (!value) continue
      if (t.exclude) addOnce(not, value.toLowerCase())
      else if (t.quoted) phrases.push(value)
      else words.push(value)
      continue
    }
    const name = value.replace(/^@/, '').toLowerCase()
    const ok = ((): boolean => {
      switch (t.key) {
        case 'from':
          if (!name) return false
          if (t.exclude) addOnce(notFrom, name)
          else from = name
          return true
        case 'in': {
          const channel = value.replace(/^#/, '')
          if (!channel) return false
          place = channel
          return true
        }
        case 'mentions':
          if (!name) return false
          mentions = name
          return true
        case 'has': {
          const kind = HAS_KINDS.find(k => k === value.toLowerCase())
          if (!kind) return false
          addOnce(t.exclude ? notHas : has, kind)
          return true
        }
        case 'pinned': {
          const v = value.toLowerCase()
          if (v === 'true' || v === 'yes') pinned = true
          else if (v === 'false' || v === 'no') pinned = false
          else return false
          return true
        }
        case 'before':
        case 'after':
        case 'during': {
          const day = dayOf(value, days)
          const next = day === null ? null : nextDay(day)
          const start = day === null ? null : days.start(day)
          const end = next === null ? null : days.start(next)
          if (start === null || end === null) return false
          if (t.key !== 'after')
            beforeTs = tightest(beforeTs, t.key === 'before' ? start : end, Math.min)
          if (t.key !== 'before')
            afterTs = tightest(afterTs, t.key === 'after' ? end - 1 : start - 1, Math.max)
          return true
        }
      }
    })()
    if (!ok) invalid.push(t.raw)
  }
  return {
    text: [...words, ...phrases].join(' '),
    from,
    in: place,
    beforeTs,
    afterTs,
    narrow: { phrases, not, notFrom, has, notHas, mentions, pinned },
    invalid,
  }
}

// The days of this device: today by `now` (ms) and local midnights.
export const localDays = (now: number): Days => {
  const d = new Date(now)
  const pad = (n: number) => String(n).padStart(2, '0')
  return {
    today: `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}`,
    start: date => {
      const m = /^(\d{4})-(\d{2})-(\d{2})$/.exec(date)
      return m ? new Date(Number(m[1]), Number(m[2]) - 1, Number(m[3])).getTime() / 1000 : null
    },
  }
}

// What one found message shows, for the filters a device checks itself. `by` and `mentions`
// answer for a lowercase name as the side knows people.
export interface Facts {
  text: string
  by: (name: string) => boolean
  mentions: (name: string) => boolean
  mimes: readonly string[]
  pinned: boolean
  poll: boolean
}

const hasLink = (text: string) => {
  const t = text.toLowerCase()
  return t.includes('http://') || t.includes('https://')
}

const hasKind = (f: Facts, kind: HasKind): boolean => {
  switch (kind) {
    case 'file':
      return f.mimes.length > 0
    case 'image':
      return f.mimes.some(m => m.toLowerCase().startsWith('image/'))
    case 'video':
      return f.mimes.some(m => m.toLowerCase().startsWith('video/'))
    case 'link':
      return hasLink(f.text)
    case 'poll':
      return f.poll
  }
}

// Whether a message passes the narrowing filters, as the instance applies them.
export const narrows = (n: Narrowing, f: Facts): boolean => {
  const lower = f.text.toLowerCase()
  return (
    n.phrases.every(p => lower.includes(p.toLowerCase())) &&
    n.not.every(t => !lower.includes(t)) &&
    n.notFrom.every(name => !f.by(name)) &&
    n.has.every(k => hasKind(f, k)) &&
    n.notHas.every(k => !hasKind(f, k)) &&
    (n.mentions === null || f.mentions(n.mentions)) &&
    (n.pinned === null || n.pinned === f.pinned)
  )
}

// The narrowing filters as the instance's search reads them, with `file` among what messages
// have when `withFile`.
export const narrowParams = (n: Narrowing = NO_NARROWING, withFile = false) => {
  const has: HasKind[] = withFile ? ['file'] : []
  for (const k of n.has) if (!has.includes(k)) has.push(k)
  return {
    has: has.length ? has : undefined,
    not: n.not.length ? [...n.not] : undefined,
    not_from: n.notFrom.length ? [...n.notFrom] : undefined,
    not_has: n.notHas.length ? [...n.notHas] : undefined,
    mentions: n.mentions ?? undefined,
    pinned: n.pinned ?? undefined,
  }
}

export const sameNarrowing = (a: Narrowing | undefined, b: Narrowing | undefined) =>
  JSON.stringify(a ?? NO_NARROWING) === JSON.stringify(b ?? NO_NARROWING)

export interface QueryChip {
  key: string
  label: string
  // The query text without this operator.
  without: string
  invalid: boolean
}

// The operators of `text` as chips, in the order typed.
export const queryChips = (text: string, q: SearchQuery): QueryChip[] => {
  const all = tokens(text)
  return all.flatMap((t, i) => {
    if (t.key === null && !(t.exclude && t.value.trim())) return []
    const without = all
      .filter((_, j) => j !== i)
      .map(x => x.raw)
      .join(' ')
    return [{ key: `${i}:${t.raw}`, label: t.raw, without, invalid: q.invalid.includes(t.raw) }]
  })
}

// Operators the panel offers to add, with what each does.
export const SEARCH_EXAMPLES: readonly { op: string; does: Label }[] = [
  { op: 'from:', does: unnamed('Messages by someone') },
  { op: 'in:', does: unnamed('One channel') },
  { op: 'mentions:', does: unnamed('Messages that mention someone') },
  { op: 'has:image', does: unnamed('Messages with an image') },
  { op: 'has:link', does: unnamed('Messages with a link') },
  { op: 'pinned:true', does: unnamed('Pinned messages') },
  { op: 'before:', does: unnamed('Sent before a day (YYYY-MM-DD)') },
  { op: 'during:today', does: unnamed('Sent today') },
  { op: '-word', does: unnamed('Leave out messages with a word') },
  { op: '"exact phrase"', does: unnamed('Messages with these exact words') },
]
