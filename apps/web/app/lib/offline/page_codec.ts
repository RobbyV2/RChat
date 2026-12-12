import { decode, type Message, type UserRef } from '../api/gen'
import { arr, int, jsonObject, lit, obj, parseJson, type Infer } from '../schema'

export const PAGE_N = 500
export const PAGE_BYTES = 128 * 1024
const enc = new TextEncoder()
const compact = obj({
  v: lit(1),
  ch: int({ min: 1 }).nullable(),
  dm: int({ min: 1 }).nullable(),
  u: arr(jsonObject, { max: 2 * PAGE_N }),
  m: arr(jsonObject, { max: PAGE_N }),
})
type CompactPage = Infer<typeof compact>

const fields = [
  ['thread_root_id', 'r', null],
  ['content', 'c', ''],
  ['reply_count', 'n', 0],
  ['media', 'M', null],
  ['embeds', 'E', []],
  ['kind', 'k', 'user'],
  ['call', 'C', null],
  ['reactions', 'R', []],
  ['edited_at', 'e', null],
  ['forward', 'F', null],
  ['pinned_at', 'p', null],
  ['pin_message_id', 'P', null],
  ['group_mentions', 'G', []],
  ['poll', 'O', null],
  ['webhook', 'W', null],
] as const satisfies ReadonlyArray<readonly [keyof Message, string, unknown]>
const known = new Set([
  'id',
  'created_at',
  'author',
  'reply_to',
  'channel_id',
  'dm_id',
  ...fields.map(([k]) => k),
])
const object = (x: unknown): x is Record<string, unknown> =>
  x !== null && typeof x === 'object' && !Array.isArray(x)
const absent = (v: unknown) => object(v) && v.absent === 1 && Object.keys(v).length === 1

function valid(ok: unknown): asserts ok {
  if (!ok) throw new Error('Invalid offline page')
}

function checkedUser(raw: Record<string, unknown>) {
  const read = decode.UserRef.parse(
    raw.raw ?? {
      username: raw.n,
      display_name: raw.d ?? raw.n,
      avatar_kind: raw.k ?? 'identicon',
      avatar_color: raw.c ?? null,
      avatar_image: null,
    }
  )
  valid(read.ok && read.value.username === raw.n)
  valid(read.value.username.length <= 512 && read.value.display_name.length <= 4096)
  return read.value
}

export function encodePage(rows: readonly Message[]): CompactPage {
  const ch = rows[0]?.channel_id ?? null
  const dm = rows[0]?.dm_id ?? null
  const u: CompactPage['u'] = []
  const seen = new Map<string, number>()
  const author = (user: UserRef) => {
    const key = JSON.stringify(user)
    const hit = seen.get(key)
    if (hit !== undefined) return hit
    const index = u.push({ n: user.username, raw: user }) - 1
    seen.set(key, index)
    return index
  }
  let last = 0
  let time = 0
  const m = rows.map(row => {
    valid(row.channel_id === ch && row.dm_id === dm && (ch === null) !== (dm === null))
    valid(row.id > last && Number.isSafeInteger(row.id) && Number.isSafeInteger(row.created_at))
    const out: Record<string, unknown> = {
      i: row.id - last,
      t: row.created_at - time,
      a: author(row.author),
    }
    last = row.id
    time = row.created_at
    for (const [name, short, initial] of fields) {
      const value = row[name]
      if (value === undefined) out[short] = { absent: 1 }
      else if (Array.isArray(initial) && Array.isArray(value) && !value.length) continue
      else if (value !== initial)
        out[short] = short === 'e' && typeof value === 'number' ? value - time : value
    }
    if (row.reply_to) {
      const { author: who, ...quote } = row.reply_to
      out.Q = who ? { ...quote, a: author(who) } : row.reply_to
    }
    const extra = Object.entries(row).filter(([name, v]) => v !== undefined && !known.has(name))
    if (extra.length) out.x = Object.fromEntries(extra)
    return out
  })
  return { v: 1, ch, dm, u, m }
}

// Compact keys may only expand into the fields they abbreviate. In particular a payload
// extension cannot replace a row id, author or destination after validation.
export function decodePage(text: string): Message[] {
  valid(text.length <= PAGE_BYTES && enc.encode(text).length <= PAGE_BYTES)
  const parsed = parseJson(text, compact)
  valid(parsed.ok)
  const { ch, dm, u, m } = parsed.value
  valid(!m.length || (ch === null) !== (dm === null))
  const users = u.map(checkedUser)
  const author = (index: unknown) => {
    valid(
      typeof index === 'number' && Number.isSafeInteger(index) && index >= 0 && index < users.length
    )
    return users[index]
  }
  let id = 0
  let at = 0
  return m.map(raw => {
    valid(typeof raw.i === 'number' && Number.isSafeInteger(raw.i) && raw.i > 0)
    valid(typeof raw.t === 'number' && Number.isSafeInteger(raw.t))
    valid(!Object.hasOwn(raw, 'ch') && !Object.hasOwn(raw, 'dm'))
    id += raw.i
    at += raw.t
    const value: Record<string, unknown> = {
      id,
      author: author(raw.a),
      channel_id: ch,
      dm_id: dm,
      created_at: at,
      reply_to: null,
    }
    for (const [name, short, initial] of fields) {
      const item = raw[short]
      if (absent(item)) continue
      if (item === undefined) value[name] = Array.isArray(initial) ? [] : initial
      else value[name] = short === 'e' && typeof item === 'number' ? item + at : item
    }
    if (raw.Q != null) {
      valid(object(raw.Q))
      const { a, ...ref } = raw.Q
      value.reply_to = a === undefined ? ref : { ...ref, author: author(a) }
    }
    if (raw.x !== undefined) {
      valid(object(raw.x))
      for (const [name, extra] of Object.entries(raw.x)) {
        valid(
          !known.has(name) && name !== '__proto__' && name !== 'constructor' && name !== 'prototype'
        )
        value[name] = extra
      }
    }
    const row = decode.Message.parse(value)
    valid(row.ok)
    return row.value
  })
}

async function transform(input: Uint8Array, inflate: boolean) {
  valid(input.length <= PAGE_BYTES + 1024)
  const stream = new Blob([input.slice()]).stream()
  const reader = (
    inflate
      ? stream.pipeThrough(new DecompressionStream('deflate'))
      : stream.pipeThrough(new CompressionStream('deflate'))
  ).getReader()
  const limit = inflate ? PAGE_BYTES : PAGE_BYTES + 1024
  const parts: Uint8Array[] = []
  let size = 0
  try {
    for (;;) {
      const part = await reader.read()
      if (part.done) break
      size += part.value.length
      valid(size <= limit)
      parts.push(part.value)
    }
  } finally {
    await reader.cancel().catch(() => {})
  }
  const result = new Uint8Array(size)
  let at = 0
  for (const part of parts) {
    result.set(part, at)
    at += part.length
  }
  return result
}

export interface PackedPage {
  first: number
  last: number
  n: number
  data: Uint8Array
}

export async function* packPages(rows: Message[]): AsyncGenerator<PackedPage> {
  for (let i = 0; i < rows.length;) {
    let end = Math.min(i + PAGE_N, rows.length)
    for (;;) {
      const data = enc.encode(JSON.stringify(encodePage(rows.slice(i, end))))
      if (data.length <= PAGE_BYTES) {
        yield {
          first: rows[i].id,
          last: rows[end - 1].id,
          n: end - i,
          data: await transform(data, false),
        }
        i = end
        break
      }
      valid(end - i > 1)
      end = i + Math.max(1, Math.floor(((end - i) * PAGE_BYTES) / data.length))
    }
  }
}

export async function unpackPage(page: PackedPage) {
  valid(page.data instanceof Uint8Array && page.n >= 1 && page.n <= PAGE_N)
  const bytes = await transform(page.data, true)
  const rows = decodePage(new TextDecoder('utf-8', { fatal: true }).decode(bytes))
  valid(rows.length === page.n && rows[0].id === page.first && rows.at(-1)?.id === page.last)
  return rows
}
