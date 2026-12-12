import assert from 'node:assert/strict'
import { describe, expect, test } from 'bun:test'
import { entryKey, exportNames, portable } from '../offline/export_names'
import { blobReader, crc32, entryChunks, readZip, ZipWriter } from '../offline/zip'
import { bufferedFile, saveStream } from '../platform/save_stream'

const utf8 = new TextEncoder()
const data = utf8.encode('雪と氷')
const now = Date.UTC(2026, 10, 6)

async function archive(zip64: boolean) {
  const chunks: BlobPart[] = []
  const out = new ZipWriter(
    bytes => {
      chunks.push(bytes.slice())
    },
    { zip64, now }
  )
  await out.add('two/会話', [data.subarray(0, 2), data.subarray(2)])
  await out.add('empty', [])
  const bytes = await out.finish()
  const blob = new Blob(chunks)
  expect(bytes).toBe(blob.size)
  await assert.rejects(out.finish())
  return blob
}

describe('stored ZIP archives', () => {
  test('the standard CRC test vector, in two pieces', () => {
    expect(crc32(utf8.encode('456789'), crc32(utf8.encode('123')))).toBe(0xcbf43926)
  })

  for (const extended of [false, true]) {
    test(extended ? 'ZIP64' : '32-bit directory', async () => {
      const blob = await archive(extended)
      const read = blobReader(blob)
      const list = await readZip(read, blob.size)
      expect(list.map(e => [e.name, e.size])).toEqual([
        ['two/会話', data.length],
        ['empty', 0],
      ])
      const bytes: number[] = []
      for await (const part of entryChunks(read, list[0], 3)) bytes.push(...part)
      expect(bytes).toEqual([...data])
      const changed = async (start: number, end: number) => {
        const b = await read(start, end)
        if (start === list[0].data) b[0] ^= 1
        return b
      }
      const drain = async () => {
        for await (const chunk of entryChunks(changed, list[0]))
          expect(chunk.length).toBeGreaterThan(0)
      }
      await assert.rejects(drain(), /checksum/)
      await assert.rejects(readZip(read, blob.size - 1))
      const raw = new Uint8Array(await blob.arrayBuffer())
      raw[30] ^= 1
      await assert.rejects(readZip(blobReader(new Blob([raw])), raw.length))
    })
  }

  test('a forged directory length cannot request an unbounded slice', async () => {
    const raw = new Uint8Array(await (await archive(false)).arrayBuffer())
    new DataView(raw.buffer).setUint32(raw.length - 10, 0x7fff_ffff, true)
    const lengths: number[] = []
    await assert.rejects(
      readZip(async (a, b) => {
        lengths.push(b - a)
        return raw.subarray(a, b)
      }, raw.length)
    )
    expect(lengths).toEqual([22])
  })

  test('portable names are canonical, unique and bounded by bytes', async () => {
    for (const n of [
      '../data',
      'D:/a',
      '/root',
      'hello//a',
      'folder/./a',
      'x\\y',
      'NUL.txt',
      'a\u0000b',
    ])
      expect(() => entryKey(n)).toThrow()
    const make = exportNames()
    expect(make('abc')).toBe('abc')
    expect(make('ABC')).toBe('ABC-2')
    expect(make('CON.txt')).toBe('_CON.txt')
    expect(make('cafe\u0301')).toBe('café')
    expect(make('café')).toBe('café-2')
    expect(utf8.encode(portable('😀'.repeat(100))).length).toBeLessThanOrEqual(220)
    const writer = new ZipWriter(() => {}, { now })
    await writer.add('README', [])
    await assert.rejects(writer.add('readme', []))
  })
})

test('a cancelled, refused or oversized download never publishes a partial file', async () => {
  let saves = 0
  const file = () =>
    bufferedFile(
      () => {
        saves++
        return true
      },
      'my.zip',
      'application/zip',
      3
    )
  const stopped = new AbortController()
  await assert.rejects(
    saveStream(file(), stopped.signal, async write => {
      await write(new Uint8Array(2))
      stopped.abort()
    })
  )
  await assert.rejects(saveStream(file(), new AbortController().signal, w => w(data)))
  expect(saves).toBe(0)
  await saveStream(file(), new AbortController().signal, w => w(data.subarray(0, 3)))
  expect(saves).toBe(1)
})
