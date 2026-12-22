import { decode, type Message } from '../api/gen'
import { editedQuote } from '../replies'
import { lastingMessage } from '../selection'

export type Scope = `c:${number}` | `d:${number}`
export type Part = Scope | `t:${number}`
export type Span = [number, number]
export const idOk = (id: number) => Number.isSafeInteger(id) && id > 0

export function scopeOf(m: Message): Scope {
  if (m.channel_id === null && m.dm_id !== null && idOk(m.dm_id)) return `d:${m.dm_id}`
  if (m.dm_id === null && m.channel_id !== null && idOk(m.channel_id)) return `c:${m.channel_id}`
  throw new Error('Expected one hosted destination')
}

export function partOf(m: Message): Part {
  if (m.thread_root_id === null) return scopeOf(m)
  if (!idOk(m.thread_root_id) || m.thread_root_id >= m.id) throw new Error('Invalid thread root')
  return `t:${m.thread_root_id}`
}

export function textCopy(m: Message): Message | null {
  if (
    m.kind !== 'user' ||
    !m.content ||
    m.forward ||
    m.follow ||
    m.e2ee ||
    m.unreadable ||
    m.expires_at != null
  )
    return null
  // A text copy has no remote fetches or quoted previews. The referenced message may
  // disappear, be hidden, or lie outside the pages this device has opened.
  return {
    id: m.id,
    created_at: m.created_at,
    edited_at: m.edited_at,
    expires_at: null,
    channel_id: m.channel_id,
    dm_id: m.dm_id,
    thread_root_id: m.thread_root_id,
    content: m.content,
    kind: m.kind,
    author: {
      username: m.author.username,
      display_name: m.author.display_name,
      avatar_kind: 'identicon',
      avatar_color: null,
      avatar_image: null,
    },
    call: null,
    media: null,
    reply_to: null,
    forward: null,
    reply_count: m.reply_count,
    embeds: [],
    pin_message_id: null,
    pinned_at: m.pinned_at,
    poll: null,
    webhook: null,
  }
}

export function addSpan(spans: Span[], [from, to]: Span): Span[] {
  if (from > to) return spans
  if (!Number.isSafeInteger(from) || from < 0 || !Number.isSafeInteger(to))
    throw new Error('Invalid message range')
  const out: Span[] = []
  for (const pair of spans) {
    if (pair[1] < from - 1) out.push(pair)
    else if (pair[0] > to + 1) {
      out.push([from, to])
      from = pair[0]
      to = pair[1]
    } else {
      from = Math.min(from, pair[0])
      to = Math.max(to, pair[1])
    }
  }
  out.push([from, to])
  return out
}

export const removeBelow = (spans: Span[], floor: number): Span[] =>
  spans.filter(([, b]) => b >= floor).map(([a, b]) => [Math.max(floor, a), b])

export function gaps(spans: Span[], from: number, to: number): Span[] {
  const holes: Span[] = []
  for (const [a, b] of spans) {
    if (a > to) break
    if (a > from) holes.push([from, a - 1])
    from = Math.max(b + 1, from)
    if (from > to) return holes
  }
  if (from <= to) holes.push([from, to])
  return holes
}

export type Update =
  | { kind: 'viewed'; rows: Message[]; range?: { part: Part; from: number; to: number } }
  | {
      kind: 'page'
      rows: Message[]
      span: Span
      cursor: string
      floor: number | null
      floorId: number | null
    }
  | {
      kind: 'changes'
      rows: Message[]
      deleted: number[]
      cursor: string
      touched?: ReadonlySet<number>
    }
  | { kind: 'live'; rows: Message[]; deleted: number[] }
  | { kind: 'withdraw'; deleted: number[]; text: number[]; refs: number[]; cursor: string }
  | { kind: 'trim'; keep: number }
  | { kind: 'denied' | 'gone' }

export interface Snapshot {
  scope: Scope
  mode: 'manual' | 'auto'
  state: 'available' | 'unavailable' | 'deleted'
  spans: Span[]
  cursor: string | null
  floor: number | null
  floorId: number | null
  rows: Message[]
}

export function emptyCopy(scope: Scope, mode: Snapshot['mode']): Snapshot {
  return {
    scope,
    mode,
    state: 'available',
    spans: [],
    cursor: null,
    floor: null,
    floorId: null,
    rows: [],
  }
}

function clean(m: Message, scope: Scope) {
  if (!idOk(m.id) || scopeOf(m) !== scope) throw new Error('Wrong offline scope')
  partOf(m)
  // Only API rows, never UI projections or an opened encrypted message. A page with
  // unsupported rows cannot advance coverage or its journal position.
  if (m.e2ee || !lastingMessage(m) || m.sender_previews || m.automation || m.author.avatar_pic)
    return null
  const wire = decode.Message.parse(m)
  if (!wire.ok) throw new Error('Invalid message')
  return wire.value
}

const ascending = (a: Message, b: Message) => a.id - b.id

export function trimNewest(rows: Message[], keep: number) {
  if (!Number.isSafeInteger(keep) || keep < 0) throw new Error('Invalid message limit')
  const top = rows.filter(m => m.thread_root_id === null).sort(ascending)
  const last = keep > 0 ? top.slice(-keep) : []
  const held = new Set(last.map(m => m.id))
  return {
    rows: rows.filter(m => held.has(m.thread_root_id ?? m.id)),
    floor: last[0]?.id ?? null,
    dropped: top.length - last.length,
  }
}

const withdrawn = (m: Message): Message => ({
  id: m.id,
  author: m.author,
  channel_id: m.channel_id,
  dm_id: m.dm_id,
  thread_root_id: m.thread_root_id,
  created_at: m.created_at,
  content: 'This message was edited after you lost access',
  kind: 'user',
  expires_at: null,
  edited_at: null,
  call: null,
  pinned_at: null,
  pin_message_id: null,
  media: null,
  embeds: [],
  reply_count: m.reply_count,
  reply_to: null,
  poll: null,
  forward: null,
  webhook: null,
})

export function applyUpdate(copy: Snapshot, event: Update): Snapshot {
  if (event.kind === 'gone' || (event.kind === 'denied' && copy.mode === 'auto'))
    return {
      ...emptyCopy(copy.scope, copy.mode),
      state: event.kind === 'gone' ? 'deleted' : 'unavailable',
    }
  if (copy.state === 'deleted') return copy
  if (event.kind === 'denied') return { ...copy, state: 'unavailable' }
  if (copy.state === 'unavailable' && event.kind !== 'page' && event.kind !== 'withdraw')
    return copy
  if (event.kind === 'trim') {
    if (copy.mode === 'manual') return copy
    const { rows, floor } = trimNewest(copy.rows, event.keep)
    return { ...copy, rows, spans: floor === null ? [] : removeBelow(copy.spans, floor) }
  }
  const next = { ...copy }
  const hidden = new Set('deleted' in event ? event.deleted : [])
  const text = new Set(event.kind === 'withdraw' ? event.text : [])
  const refs = new Set(event.kind === 'withdraw' ? event.refs : [])
  const skip = event.kind === 'changes' ? event.touched : undefined
  const incoming = new Map<number, Message>()
  if ('rows' in event) {
    for (const raw of event.rows) {
      if (skip?.has(raw.id)) continue
      if (incoming.has(raw.id)) throw new Error('Duplicate message')
      const m = clean(raw, copy.scope)
      if (!m) {
        if (event.kind === 'page' || event.kind === 'changes')
          throw new Error('Offline keys or expiry handling required')
        hidden.add(raw.id)
        continue
      }
      incoming.set(m.id, m)
    }
  }
  for (const id of skip ?? []) hidden.delete(id)
  const data = new Map(copy.rows.map(row => [row.id, row]))
  if (event.kind === 'viewed' && event.range) {
    // Ordinary history covers one list only. It can retire old rows of that list,
    // but cannot establish whole-scope coverage or advance a journal cursor.
    const { part, from, to } = event.range
    if (!Number.isSafeInteger(from) || from < 0 || !idOk(to) || from > to)
      throw new Error('Invalid viewed range')
    for (const m of incoming.values())
      if (partOf(m) !== part || m.id < from || m.id > to)
        throw new Error('Message outside viewed range')
    for (const m of data.values())
      if (partOf(m) === part && m.id >= from && m.id <= to && !incoming.has(m.id)) hidden.add(m.id)
  }
  if (event.kind === 'page') {
    const [from, to] = event.span
    if (from > to) throw new Error('Invalid history interval')
    if ((event.floor === null) !== (event.floorId === null))
      throw new Error('Incomplete history floor')
    if (copy.floor !== null && (event.floor === null || event.floor < copy.floor))
      next.spans = removeBelow(copy.spans, copy.floorId ?? 0)
    if (event.floor !== null && (copy.floor === null || event.floor > copy.floor)) {
      // A tighter history gate invalidates previously held replies whose roots we
      // cannot establish are above the floor. Re-read them under the new gate.
      next.spans = []
      data.clear()
    }
    next.state = 'available'
    next.floor = event.floor
    next.floorId = event.floorId
    next.spans = addSpan(next.spans, event.span)
    next.cursor ??= event.cursor
    for (const m of incoming.values()) {
      if (m.id < from || m.id > to || (event.floor !== null && m.created_at < event.floor))
        throw new Error('Message outside returned range')
    }
    for (const id of data.keys()) if (id >= from && id <= to && !incoming.has(id)) hidden.add(id)
  } else if (event.kind === 'changes' || event.kind === 'withdraw') next.cursor = event.cursor
  for (const m of incoming.values()) {
    if (next.floor !== null && m.created_at < next.floor)
      throw new Error('Message below history floor')
    if (
      event.kind !== 'changes' ||
      data.has(m.id) ||
      next.spans.some(([a, b]) => a <= m.id && m.id <= b)
    )
      data.set(m.id, m)
  }
  const removed = new Set(hidden)
  for (const m of data.values())
    if (m.thread_root_id !== null && hidden.has(m.thread_root_id)) removed.add(m.id)
  const rows: Message[] = []
  for (let m of data.values()) {
    if (removed.has(m.id)) continue
    if (text.has(m.id)) m = withdrawn(m)
    if (refs.has(m.id)) m = { ...m, reply_to: null, forward: null }
    const q = m.reply_to
    if (q && (removed.has(q.id) || text.has(q.id))) m = { ...m, reply_to: null }
    else if (q) {
      const changed = incoming.get(q.id)
      if (changed && data.has(q.id)) m = { ...m, reply_to: editedQuote(q, changed) }
    }
    rows.push(m)
  }
  next.rows = rows.sort(ascending)
  return next
}
