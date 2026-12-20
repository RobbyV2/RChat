import { isRecord } from '../../bytes'
import { parseLog, type PingRec, type PingText, type PingDisplay } from '../inbox'

export const INBOX_BATCH = 48
export interface PingSnapshot {
  list: PingRec[]
  readSeq: Map<string, number>
}
export type Preview = PingText | boolean | null
export type InboxQuery = { kind: 'inbox' } | { kind: 'previews'; ids: string[]; text: boolean }

export function inboxQuery(x: unknown): InboxQuery | null {
  if (!isRecord(x)) return null
  if (x.kind === 'inbox') return { kind: 'inbox' }
  const { ids, text } = x
  return x.kind === 'previews' &&
    typeof text === 'boolean' &&
    Array.isArray(ids) &&
    ids.length <= INBOX_BATCH &&
    ids.every(id => typeof id === 'string' && id.length && id.length <= 512)
    ? { kind: 'previews', ids, text }
    : null
}

export function snapshotOf(x: unknown): PingSnapshot | undefined {
  if (!isRecord(x) || !Array.isArray(x.list) || !(x.readSeq instanceof Map)) return
  for (const [key, seq] of x.readSeq) {
    if (typeof key !== 'string' || !Number.isSafeInteger(seq) || seq < 0) return
  }
  // The holder already opened the rows. The ordinary Rust decoder checks
  // their shape. Sealed records and unknown fields stay out of the reader.
  const list = parseLog({ v: 1, list: x.list })
  if (list.length !== x.list.length || list.some(row => 'box' in row)) return
  return { list: list as PingRec[], readSeq: x.readSeq }
}

const optional = (text: unknown) => text === null || typeof text === 'string'

export function previewsOf(x: unknown, count: number, text: boolean): Preview[] | undefined {
  if (!Array.isArray(x) || x.length !== count) return
  if (
    x.every(row =>
      !text
        ? typeof row === 'boolean'
        : row === null ||
          (isRecord(row) &&
            optional(row.content) &&
            optional(row.media) &&
            (row.edit === undefined || typeof row.edit === 'string') &&
            (row.automated === undefined || typeof row.automated === 'boolean') &&
            (row.expiresAtMs === undefined || Number.isSafeInteger(row.expiresAtMs)) &&
            typeof row.mediaSpoiler === 'boolean')
    )
  )
    return x
}

// A reader supplies only the ids of pings the holder already knows. Resolve
// each batch against the live room evaluator. A badge check needs no bodies.
export function inboxPublisher(
  pings: {
    read(): Promise<PingSnapshot | null>
    display(rows: readonly PingRec[]): Promise<PingDisplay>
    text(row: PingRec, display: PingDisplay): Promise<PingText | null>
    alive(row: PingRec, display: PingDisplay): Promise<boolean>
  },
  visible: (p: PingRec) => boolean
) {
  let known = new Map<string, PingRec>()
  return async (query: InboxQuery) => {
    if (query.kind === 'inbox') {
      const snap = await pings.read()
      if (!snap) return null
      const list = snap.list.filter(visible)
      known = new Map(list.map(p => [p.id, p]))
      return { list, readSeq: snap.readSeq }
    }
    const rows = query.ids.map(id => known.get(id))
    const allowed = (p: PingRec | undefined): p is PingRec => !!p && known.has(p.id) && visible(p)
    const display = await pings.display(rows.filter(allowed))
    const read = query.text ? pings.text : pings.alive
    const hidden = query.text ? null : false
    const previews = await Promise.all(rows.map(p => (allowed(p) ? read(p, display) : hidden)))
    return previews.map((out, i) => (allowed(rows[i]) ? out : hidden))
  }
}
