import type { LetterThread } from '../api/gen'
import { arr, int, lit, obj, str, type Infer } from '../schema'

const id = str({ min: 43, max: 43 }).refine(x => /^[A-Za-z0-9_-]{43}$/.test(x), 'a Letter id')
const text = obj({
  author: str({ min: 1, max: 512 }),
  subject: str({ max: 400 }),
  body: str({ max: 40000 }),
  ts: int({ min: 1, max: 253402300799 }),
})
const message = obj({ id, ...text.shape, quotes: arr(text, { max: 200 }) })

const copy = obj({
  v: lit(1),
  cid: id,
  saved: int({ min: 1 }),
  messages: arr(message, { max: 5000 }),
}).refine(
  row => !!row.messages.length && new Set(row.messages.map(m => m.id)).size === row.messages.length,
  'a nonempty Letter'
)
export type LetterCopy = Infer<typeof copy>
export type CopyMessage = LetterCopy['messages'][number]

export function checkedCopy(raw: unknown, cid: string): LetterCopy {
  const result = copy.parse(raw)
  if (!result.ok || result.value.cid !== cid) throw new Error('This saved Letter is unavailable.')
  return result.value
}

// Only readable text is kept. Project every field explicitly so envelopes,
// upload handles, pending requests and opened sealed content never reach disk.
export function plainCopy(thread: LetterThread, saved: number): LetterCopy | null {
  if (thread.left || thread.folder === 'requests' || thread.folder === 'trash') return null
  const messages: CopyMessage[] = []
  for (const m of thread.messages) {
    if (m.cid !== thread.cid) throw new Error('Mismatched Letter')
    if (m.sealed || m.hidden || m.request || m.body === null) continue
    messages.push({
      id: m.id,
      author: m.author,
      body: m.body,
      subject: m.subject,
      ts: m.ts,
      quotes: (m.snapshots ?? []).map(({ author, subject, body, ts }) => ({
        author,
        subject,
        body,
        ts,
      })),
    })
  }
  return messages.length
    ? checkedCopy({ v: 1, cid: thread.cid, saved, messages }, thread.cid)
    : null
}

export function matchingMessages(row: LetterCopy, query: string) {
  const needle = query.trim().toLowerCase()
  return !needle
    ? row.messages
    : row.messages.filter(m =>
        [m, ...m.quotes].some(q =>
          [q.author, q.subject, q.body].some(value => value.toLowerCase().includes(needle))
        )
      )
}
