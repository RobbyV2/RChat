import { expect, test } from 'bun:test'
import { readBackup, writeBackup } from '../offline/backup'
import { blobReader, readZip } from '../offline/zip'
import { msg } from './fixtures'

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
