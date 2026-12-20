import { isRecord } from '../../bytes'
import type { HeldOriginal } from '../../forward_pill'
import { isAttachment, isEventId } from '../content'
import type { P2pMessage } from '../dm'

// A DM link can omit the room. The holder resolves it locally and returns
// the room with the row so the reader can check its own current view too.
export type LinkQuery =
  | { kind: 'link'; id: string; room: string | null; ch: string | null }
  | { kind: 'origin'; id: string; title: boolean }

export type Linked = Pick<HeldOriginal, 'room' | 'ch'> & { row: P2pMessage }
export type Origin = { at: HeldOriginal; watch: string[] }

const key = (s: unknown): s is string => typeof s === 'string' && !!s && s.length <= 512

export function linkQuery(raw: unknown): LinkQuery | null {
  if (!isRecord(raw) || (raw.kind !== 'origin' && raw.kind !== 'link')) return null
  const { kind, id, room, ch, title } = raw
  if (!isEventId(id)) return null
  if (kind === 'origin') return typeof title === 'boolean' ? { kind, id, title } : null
  if ((room !== null && !key(room)) || (ch !== null && (!key(ch) || room === null))) return null
  return { kind, id, room, ch }
}

export function originOf(raw: unknown, id: string, title: boolean): Origin | undefined {
  if (!isRecord(raw) || !isRecord(raw.at)) return
  const { watch } = raw
  const { room, ch, sender, threadTitle, ts, texts, atts } = raw.at
  if (
    key(room) &&
    (ch === null || key(ch)) &&
    key(sender) &&
    (threadTitle === undefined ||
      (typeof threadTitle === 'string' && threadTitle.length <= (title ? 120 : 0))) &&
    Array.isArray(ts) &&
    ts.length > 0 &&
    ts.length <= 2 &&
    ts.every(Number.isSafeInteger) &&
    Array.isArray(texts) &&
    texts.length &&
    texts.every(isEventId) &&
    Array.isArray(atts) &&
    atts.every(isAttachment) &&
    Array.isArray(watch) &&
    watch[0] === id &&
    watch.every(isEventId)
  )
    return { at: { room, ch, sender, ts, texts, atts, threadTitle }, watch }
}
