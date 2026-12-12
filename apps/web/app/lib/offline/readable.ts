import type { FileSink } from '../platform/sharing'
import { exported, lastingMessage, type ExportedMessage } from '../selection'
import type { Message } from '../types'
import { exportIndex, exportPage, partName, type Volume } from './export_html'
import { portable } from './export_names'
import { ZipWriter } from './zip'

export interface ReadableOrigin {
  origin: string
  host: string
  instance: string
  username: string
  conversation:
    | { kind: 'channel'; server: string; channel: number; thread: number | null }
    | { kind: 'dm'; dm: number; thread: number | null }
    | {
        kind: 'peer'
        identity: string
        room: string
        channel: string | null
        thread: string | null
      }
}

export type ReadableRow = Omit<ExportedMessage, 'id'> & { id: string | number }
export interface MessageChoice {
  id: number | string
  message: Message
  opened?: { text: string; poll?: Message['poll'] }
}

// Keep the selection export's allowlist. In particular, never spread a live message, user,
// signed P2P payload or opened envelope into a file. Quotes may point outside the selection.
export function readableRow(choice: MessageChoice, encrypted: boolean): ReadableRow | null {
  const { message: m, id, opened } = choice
  if (
    !lastingMessage(m) ||
    m.forward ||
    m.follow ||
    (m.kind !== 'user' && m.kind !== 'poll') ||
    (typeof id === 'string' && !encrypted) ||
    (m.e2ee && (!encrypted || m.e2ee.timer !== 0 || !opened))
  )
    return null
  const row = exported(
    m.e2ee && opened ? { ...m, content: opened.text, poll: opened.poll ?? null, media: null } : m
  )
  if (!row.content && !row.poll && !row.attachment) return null
  return { ...row, id, reply_to: null }
}

const encode = (s: string) => new TextEncoder().encode(s)

export function exportFolder(source: ReadableOrigin) {
  const c = source.conversation
  const base = [portable(source.host), portable(source.username)]
  if (c.kind === 'channel') base.push('servers', portable(c.server), String(c.channel))
  else if (c.kind === 'dm') base.push('dms', String(c.dm))
  else base.push('p2p', portable(c.identity), portable(c.room), portable(c.channel ?? 'dm'))
  if (c.thread !== null) base.push('threads', portable(String(c.thread)))
  return base.join('/')
}

const readme = `RChat message selection

Extract this ZIP file and open index.html to read your messages offline.
The matching JSON Lines files contain one saved message per line.
This file includes unfiltered text and names. Keep it private.
It omits disappearing messages, forwarded copies, unreadable messages, system
events, quoted previews, attachment contents and private keys.
`

export interface ReadableRequest {
  origin: ReadableOrigin
  now: number
  title: string
  encrypted: boolean
  rows: AsyncIterable<MessageChoice>
  progress?(written: number, omitted: number): void
}

const VOLUME_ROWS = 500
const VOLUME_BYTES = 1 << 20
const MAX_MESSAGES = 100_000

export async function readableArchive(write: FileSink['write'], req: ReadableRequest) {
  const zip = new ZipWriter(write, { now: req.now })
  const folder = exportFolder(req.origin)
  const volumes: Volume[] = []
  const text = (name: string, data: string) => zip.add(name, [encode(data)])
  let rows: ReadableRow[] = []
  let lines: Uint8Array[] = []
  let size = 0
  let count = 0
  let omitted = 0
  const flush = async (more: boolean) => {
    const n = volumes.length + 1
    const path = folder + '/' + partName(n)
    const bytes = new Uint8Array(size)
    let offset = 0
    for (const line of lines) {
      bytes.set(line, offset)
      offset += line.length
    }
    await zip.add(path + '.jsonl', [bytes])
    await text(path + '.html', exportPage(req.title, folder.split('/').length, rows, n, more))
    volumes.push({
      n,
      count: rows.length,
      start: rows[0].created_at,
      end: rows[rows.length - 1].created_at,
    })
    count += rows.length
    req.progress?.(count, omitted)
    size = 0
    rows = []
    lines = []
  }
  for await (const choice of req.rows) {
    if (count + rows.length + omitted >= MAX_MESSAGES)
      throw new Error('Choose up to 100,000 messages.')
    const row = readableRow(choice, req.encrypted)
    if (!row) {
      omitted++
      continue
    }
    const line = encode(JSON.stringify(row) + '\n')
    if (line.byteLength > VOLUME_BYTES) throw new Error('One message is too large to export.')
    if (rows.length && (rows.length >= VOLUME_ROWS || size + line.byteLength > VOLUME_BYTES))
      await flush(true)
    rows.push(row)
    lines.push(line)
    size += line.byteLength
  }
  if (!rows.length)
    throw new Error('No readable messages in this selection. Check the export options.')
  await flush(false)
  await text(
    folder + '/meta.json',
    JSON.stringify({
      v: 1,
      ...req.origin,
      exported_at: Math.floor(req.now / 1000),
      count,
      omitted,
      volumes,
    })
  )
  await text('index.html', exportIndex(req.title, folder, volumes, omitted))
  await text('README.txt', readme)
  const bytes = await zip.finish()
  return { count, omitted, bytes }
}
