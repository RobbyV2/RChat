import { madeHere } from '../photo_details'
import { expect, test } from 'bun:test'
import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'
import { sha256 } from '@noble/hashes/sha2.js'
import { hex, unhex } from '../e2ee/bytes'
import {
  FILE_CHUNK,
  THUMB_MAX,
  fileChunks,
  sealedFileCapacity,
  fitThumb,
  openBytes,
  openFile,
  sealBytes,
  sealFile,
} from '../e2ee/file_seal'

const HERE = fileURLToPath(new URL('.', import.meta.url))
const v14 = JSON.parse(
  readFileSync(join(HERE, '../../../../../crates/e2ee/tests/vectors/v14.json'), 'utf8')
) as {
  in: { key: string; prefix: string; size: number }
  out: {
    padded: number
    sealed_size: number
    file_sha256: string
    chunk_sha256: string[]
    head: string
  }
}

const key = unhex(v14.in.key) as Uint8Array
const prefix = unhex(v14.in.prefix) as Uint8Array
const data = Uint8Array.from({ length: v14.in.size }, (_, i) => i % 251)
const STEP = FILE_CHUNK + 16

test('a recording must fit whole sealed chunks inside the upload limit', () => {
  expect(sealedFileCapacity(STEP - 1)).toBe(0)
  expect(sealedFileCapacity(STEP)).toBe(FILE_CHUNK)
  expect(sealedFileCapacity(2 * STEP - 1)).toBe(FILE_CHUNK)
  expect(sealedFileCapacity(2 * STEP)).toBe(2 * FILE_CHUNK)
})

test('files seal as the shared vector says', async () => {
  const sealed = await sealBytes(key, prefix, data)
  expect(fileChunks(data.length) * FILE_CHUNK).toBe(v14.out.padded)
  expect(sealed.length).toBe(v14.out.sealed_size)
  expect(hex(sha256(data))).toBe(v14.out.file_sha256)
  expect(hex(sealed.subarray(0, 32))).toBe(v14.out.head)
  const chunks = Array.from({ length: sealed.length / STEP }, (_, i) =>
    hex(sha256(sealed.subarray(i * STEP, (i + 1) * STEP)))
  )
  expect(chunks).toEqual(v14.out.chunk_sha256)
  expect(await openBytes(key, prefix, sealed, data.length)).toEqual(data)
})

test('a swapped, cut or relabelled chunk does not open', async () => {
  const sealed = await sealBytes(key, prefix, data)
  const swapped = sealed.slice()
  swapped.set(sealed.subarray(STEP, 2 * STEP), 0)
  swapped.set(sealed.subarray(0, STEP), STEP)
  expect(await openBytes(key, prefix, swapped, data.length)).toBeNull()
  expect(
    await openBytes(key, prefix, sealed.subarray(0, sealed.length - 1), data.length)
  ).toBeNull()
  expect(await openBytes(key, prefix, sealed.subarray(0, 2 * STEP), 100_000)).toBeNull()
})

test('a sealed file opens to the same name, type and bytes', async () => {
  const file = new File([data], 'plans.bin', { type: 'application/x-test' })
  const { sealed, key: k } = await sealFile(madeHere(file), {
    thumb: new Uint8Array(10),
    w: 4,
    h: 3,
  })
  expect(sealed.size).toBe(v14.out.sealed_size)
  expect([k.name, k.mime, k.size, k.w, k.h, !!k.thumb]).toEqual([
    'plans.bin',
    'application/x-test',
    data.length,
    4,
    3,
    true,
  ])
  const opened = await openFile(sealed, k)
  expect(opened?.type).toBe('application/x-test')
  expect(new Uint8Array(await (opened as Blob).arrayBuffer())).toEqual(data)
  expect(await openFile(sealed, { ...k, sha256: '00'.repeat(32) })).toBeNull()
})

test('the thumbnail stays at most 8 KiB', async () => {
  const sizes: number[] = []
  const thumb = await fitThumb(async side => {
    sizes.push(side)
    return new Uint8Array(side * 70)
  })
  expect(thumb?.length).toBeLessThanOrEqual(THUMB_MAX)
  expect(sizes).toEqual([160, 128, 96])
  expect(await fitThumb(async () => new Uint8Array(THUMB_MAX + 1))).toBeNull()
  const { key: k } = await sealFile(madeHere(new Blob([data])), {
    thumb: new Uint8Array(THUMB_MAX + 1),
  })
  expect(k.thumb).toBeUndefined()
})
