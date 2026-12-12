import { expect, test } from 'bun:test'
import {
  readableArchive,
  readableRow,
  type MessageChoice,
  type ReadableOrigin,
} from '../offline/readable'
import { blobReader, entryChunks, readZip } from '../offline/zip'
import { samePicks } from '../selection_pages'
import { emptySelection, selectAll, toggle } from '../selection'
import { msg, user } from './fixtures'

const origin: ReadableOrigin = {
  username: 'alice',
  instance: '123',
  host: 'example.test',
  origin: 'https://example.test',
  conversation: { kind: 'channel', server: 'club', channel: 2, thread: null },
}

test('no signed material, timer, hidden quote or unknown author field reaches a file', () => {
  const message = msg(1, {
    channel_id: null,
    dm_id: 2,
    content: 'outer',
    author: Object.assign(user('bob'), { is_site_admin: true }),
    e2ee: {
      group: 'group',
      sender_leaf: 1,
      epoch: 1,
      device: 'one',
      env: 'ciphertext',
      timer: 0,
      expires_at: null,
      media: null,
      frank: 'frank',
    },
    reply_to: {
      id: 99,
      content: 'hidden quote',
      author: null,
      has_media: false,
      deleted: false,
      forward: null,
      mention: false,
    },
  })
  const choice = { message, id: message.id, opened: { text: 'opened' } }
  expect(readableRow({ message, id: 1 }, true)).toBeNull()
  expect(readableRow(choice, false)).toBeNull()
  const row = readableRow(choice, true)
  expect(row?.content).toBe('opened')
  expect(/outer|ciphertext|site_admin|frank|hidden quote|99/.test(JSON.stringify(row))).toBe(false)
  message.e2ee!.timer = 10
  expect(readableRow(choice, true)).toBeNull()
  expect(readableRow({ id: 'event', message: msg(1) }, false)).toBeNull()
  expect(readableRow({ id: 'event', message: msg(1, { expires_at: 1000 }) }, true)).toBeNull()
})

test('large selections have linked static pages and escaped names and text', async () => {
  const chunks: BlobPart[] = []
  async function* rows(): AsyncGenerator<MessageChoice> {
    for (let i = 1; i <= 501; i++)
      yield { id: i, message: msg(i, { content: '</p>\n<script>alert("hi")</script>' }) }
    yield { id: 502, message: msg(502, { expires_at: 9000, content: 'temporary' }) }
  }
  const result = await readableArchive(
    async bytes => {
      chunks.push(bytes.slice())
    },
    {
      origin,
      title: '<img src=x>',
      rows: rows(),
      now: Date.UTC(2026, 1, 2),
      encrypted: false,
    }
  )
  expect(result.count).toBe(501)
  expect(result.omitted).toBe(1)
  const file = new Blob(chunks)
  const read = blobReader(file)
  const entries = await readZip(read, file.size)
  const text = async (suffix: string) => {
    const pieces: BlobPart[] = []
    for await (const bytes of entryChunks(
      read,
      entries.find(e => e.name.endsWith(suffix))!
    ))
      pieces.push(bytes.slice())
    return new Blob(pieces).text()
  }
  const first = await text('0001.html')
  expect(/<script|<img/.test(first)).toBe(false)
  expect(first).toContain("default-src 'none'")
  expect(first).toContain('messages-0002.html')
  expect(first).toContain('&lt;script&gt;')
  expect(await text('index.html')).toContain('example.test/alice/servers/club/2/messages-0001.html')
  expect((await text('0001.jsonl')).trim().split('\n')).toHaveLength(500)
  expect(await text('0002.jsonl')).not.toContain('temporary')
})

test('updating an estimate leaves consent valid, changing the selection revokes it', () => {
  const first = selectAll(emptySelection('d2'))
  expect(samePicks(first, { ...first, estimate: 25 })).toBe(true)
  expect(samePicks(first, toggle(first, msg(42)))).toBe(false)
  expect(samePicks(first, selectAll(emptySelection('d4')))).toBe(false)
})
