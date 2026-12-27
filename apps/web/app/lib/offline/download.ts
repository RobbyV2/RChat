import { decode, type Message } from '../api/gen'
import { bool, int, lit, obj, str, type Infer } from '../schema'
import { lastingMessage } from '../selection'
import { idOk, partOf, scopeOf, type Scope } from './copy_layout'
import { MIB } from './retention'
import { forumText, type SavedMessage } from './forum'
import { roomSchedule } from './room_events'

const count = int({ min: 0 })
const label = str({ min: 1, max: 512 })
const scope = str({ max: 20 })
  .refine(s => /^[cd]:[1-9]\d*$/.test(s) && idOk(Number(s.slice(2))), 'a conversation')
  .map(s => s as Scope)
export const destination = obj({ scope, server: label.nullable(), label, sensitive: bool })
export type Destination = Infer<typeof destination>
const edition = obj({
  id: label,
  forum: decode.ForumConfig.optional(),
  schedule: roomSchedule.optional(),
  before: int({ min: 1 }).nullable(),
  held: count,
  bytes: count,
  files: count,
  omitted: count,
  missing: count,
  first: count,
  last: count,
  started: count,
  synced: count,
  fileLimit: int({ min: 0, max: 16 * MIB }),
})
export type Edition = Infer<typeof edition>
export const download = obj({
  v: lit(1),
  ...destination.shape,
  revision: label,
  saved: edition.nullable(),
  pending: edition.nullable(),
  denied: bool,
}).refine(
  d =>
    !!(d.pending || d.saved) &&
    !!d.server === d.scope.startsWith('c:') &&
    (!!d.server || (!d.saved?.forum && !d.pending?.forum)) &&
    !d.pending?.schedule &&
    (!d.saved?.schedule ||
      (d.scope === `c:${d.saved.schedule.channel_id}` &&
        d.server === d.saved.schedule.server &&
        !d.saved.forum &&
        !d.saved.held)) &&
    d.saved?.id !== d.pending?.id,
  'a saved conversation'
)
export type Download = Infer<typeof download>

export function checkedDownload(data: unknown) {
  const parsed = download.parse(data)
  if (!parsed.ok) throw new Error('Damaged download record')
  return parsed.value
}

export const displayed = (d: Download) => d.saved ?? d.pending!

export function newDownload(
  target: Destination,
  started: number,
  fileLimit: number,
  saved: Edition | null
) {
  return checkedDownload({
    ...target,
    v: 1,
    revision: crypto.randomUUID(),
    saved,
    denied: false,
    pending: {
      id: crypto.randomUUID(),
      before: null,
      held: 0,
      bytes: 0,
      files: 0,
      omitted: 0,
      missing: 0,
      first: 0,
      last: 0,
      started,
      synced: 0,
      fileLimit,
    },
  })
}

// An edited or deleted quote outside this copy cannot be reconciled from a page.
export function downloadable(scope: Scope, message: Message): Message | null {
  if (!idOk(message.id) || scopeOf(message) !== scope)
    throw new Error('Unexpected message destination')
  partOf(message)
  if (
    !lastingMessage(message) ||
    message.e2ee ||
    message.forward ||
    message.follow ||
    message.automation ||
    message.sender_previews
  )
    return null
  const row = decode.Message.parse({
    ...message,
    reply_to: null,
    media: message.media?.expires_at != null ? null : message.media,
  })
  if (!row.ok) throw new Error('Invalid message data')
  return row.value
}

export function validateBatch(d: Download, rows: Message[], next: number | null) {
  if (!d.pending || d.denied || rows.length > 5000) throw new Error('Unexpected history page')
  let last = 0
  for (const m of rows) {
    if (
      m.id <= last ||
      (d.pending.before !== null && m.id >= d.pending.before) ||
      scopeOf(m) !== d.scope ||
      !idOk(m.id)
    )
      throw new Error('History cursor did not advance')
    last = m.id
  }
  if (next !== null && rows[0]?.id !== next) throw new Error('Unexpected history cursor')
}

export interface LocalFile {
  id: number
  blob: Blob
  hash: string
}
export interface LocalQuery {
  before?: number
  text?: string
  pins?: boolean
  root?: number | null
  post?: number
  signal?: AbortSignal
}
export function localMatch(m: SavedMessage, q: LocalQuery) {
  return (
    (!q.before || m.id < q.before) &&
    (!q.pins || m.pinned_at != null || m.offlineForum?.post?.pinned != null) &&
    (q.root === undefined || m.thread_root_id === q.root) &&
    (q.post === undefined || m.id === q.post || m.thread_root_id === q.post) &&
    (!q.text || forumText(m).toLowerCase().includes(q.text.toLowerCase()))
  )
}
