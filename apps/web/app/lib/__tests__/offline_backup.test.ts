import { expect, test } from 'bun:test'
import { readBackup, writeBackup, type BackupSource } from '../offline/backup'
import { blobReader, readZip, ZipWriter } from '../offline/zip'
import { media, msg, user } from './fixtures'

test('account backup round trips and verifies checksums', async () => {
  const chunks: BlobPart[] = []
  await writeBackup(
    bytes => {
      chunks.push(bytes.slice())
    },
    {
      origin: 'https://example.test',
      instance: 'one',
      username: 'alice',
      exportedAt: Date.UTC(2026, 1, 2),
      scopes: [
        {
          scope: 'c:2',
          server: 'club',
          label: 'general',
          sensitive: true,
          count: 1,
          sha256: '',
          rows: [msg(2, { channel_id: 2, dm_id: null, content: 'hello' })],
        },
      ],
    }
  )
  const file = new Blob(chunks)
  const restored = await readBackup(file)
  expect(restored.origin).toBe('https://example.test')
  expect(restored.scopes[0].rows[0].content).toBe('hello')
  const entries = await readZip(blobReader(file), file.size)
  expect(entries.map(entry => entry.name)).toEqual(['scopes/c-2.jsonl', 'manifest.json'])
})

test('account backup rejects a changed row', async () => {
  const chunks: BlobPart[] = []
  await writeBackup(
    bytes => {
      chunks.push(bytes.slice())
    },
    {
      origin: 'https://example.test',
      instance: 'one',
      username: 'alice',
      exportedAt: Date.UTC(2026, 1, 2),
      scopes: [
        {
          scope: 'd:2',
          server: null,
          count: 1,
          sha256: '',
          rows: [msg(2, { channel_id: null, dm_id: 2 })],
        },
      ],
    }
  )
  const file = new Blob(chunks)
  const entries = await readZip(blobReader(file), file.size)
  const raw = new Uint8Array(await file.arrayBuffer())
  const row = entries.find(entry => entry.name === 'scopes/d-2.jsonl')!
  raw[row.data] ^= 1
  await expect(readBackup(new Blob([raw]))).rejects.toThrow(/checksum/)
})

test('web backups keep only portable hosted text and refuse unusable copies', async () => {
  const row = msg(2, {
    content: 'café 🌱',
    thread_root_id: 1,
    media: media({ filename: 'private-file' }),
    author: user('bea', { avatar_image: 'private-avatar' }),
  })
  const source: BackupSource = {
    origin: 'https://example.test',
    instance: 'one',
    username: 'alice',
    exportedAt: Date.UTC(2026, 1, 2),
    scopes: [{ scope: 'c:1', server: 'club', count: 1, sha256: '', rows: [row] }],
  }
  const chunks: BlobPart[] = []
  await writeBackup(bytes => {
    chunks.push(bytes.slice())
  }, source)
  const file = new Blob(chunks)
  expect(await file.text()).not.toContain('private-')
  const restored = await readBackup(file)
  expect(restored.scopes[0].rows[0].content).toBe(row.content)
  expect(restored.scopes[0].rows[0].thread_root_id).toBe(1)
  expect(restored.scopes[0].rows[0].media).toBeNull()
  for (const rows of [[], [row, row], [msg(2, { expires_at: 10 })], [msg(2, { channel_id: 3 })]]) {
    source.scopes[0].rows = rows
    await expect(writeBackup(() => {}, source)).rejects.toThrow()
  }
})

test('a web backup must contain exactly the files in its manifest', async () => {
  const chunks: BlobPart[] = []
  const out = new ZipWriter(
    bytes => {
      chunks.push(bytes.slice())
    },
    { now: Date.UTC(2026, 1, 2) }
  )
  const manifest = {
    v: 1,
    kind: 'rchat-offline-backup',
    origin: 'https://example.test',
    instance: 'one',
    username: 'alice',
    exported_at: 100,
    scopes: [],
  }
  await out.add('scopes/c-1.jsonl', [])
  await out.add('manifest.json', [new TextEncoder().encode(JSON.stringify(manifest))])
  await out.finish()
  await expect(readBackup(new Blob(chunks))).rejects.toThrow(/manifest/)
})
