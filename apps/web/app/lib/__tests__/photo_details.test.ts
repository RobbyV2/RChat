import { describe, expect, test } from 'bun:test'
import { createHash } from 'node:crypto'
import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'
import {
  DetailsStay,
  PHOTO_MAX_BYTES,
  PHOTO_REFUSALS,
  cleanFile,
  parsePhotoDetails,
  photoDetailsValue,
} from '../photo_details'
import { photoJs, photoWasm } from './helpers/photo'

const CASES = join(
  fileURLToPath(new URL('.', import.meta.url)),
  '..',
  '..',
  '..',
  '..',
  '..',
  'assets',
  'strip_cases'
)

interface Case {
  file: string
  kind: string
  bytes: number
  clean: string
  gone: string[]
}

const cases = JSON.parse(readFileSync(join(CASES, 'cases.json'), 'utf8')) as Case[]

const photo = (name: string) =>
  new File([new Uint8Array(readFileSync(join(CASES, name)))], name, {
    type: 'image/jpeg',
    lastModified: 7,
  })

const sha256 = (bytes: Uint8Array) => createHash('sha256').update(bytes).digest('hex')

const holds = (bytes: Uint8Array, text: string) =>
  Buffer.from(bytes).includes(Buffer.from(text, 'latin1'))

describe('photo details leave a file on the device as an instance takes them out', () => {
  for (const [build, load] of [
    ['WebAssembly', photoWasm],
    ['JavaScript', photoJs],
  ] as const)
    test(`every case comes out of the ${build} build as its list says`, async () => {
      expect(cases.length).toBeGreaterThanOrEqual(11)
      const photos = await load()
      for (const item of cases) {
        const file = photo(item.file)
        const head = new Uint8Array(await file.slice(0, photos.photo_head()).arrayBuffer())
        expect(photos.photo_kind(head)).toBe(item.kind)
        const clean = await cleanFile(file, false, async () => photos)
        const bytes = new Uint8Array(await clean.arrayBuffer())
        expect([item.file, bytes.length, sha256(bytes)]).toEqual([
          item.file,
          item.bytes,
          item.clean,
        ])
        expect(item.gone.filter(text => holds(bytes, text))).toEqual([])
        expect([clean.name, clean.type, clean.lastModified]).toEqual([item.file, 'image/jpeg', 7])
      }
    })

  test('a file that is no photo, or one already clean, stays the same file', async () => {
    const notes = new File(['plain text'], 'notes.txt', { type: 'text/plain' })
    const sent: File = await cleanFile(notes, false, photoWasm)
    expect(sent).toBe(notes)
    const once = await cleanFile(photo('turned.jpg'), false, photoWasm)
    expect(await cleanFile(once, false, photoWasm)).toBe(once)
  })

  test('a sender who keeps photo details sends the file as it is, without the module', async () => {
    const file = photo('turned.jpg')
    const kept: File = await cleanFile(file, true, () => Promise.reject(new Error('not loaded')))
    expect(kept).toBe(file)
  })

  test('a photo whose details cannot be taken out does not leave', async () => {
    const refusal = async (run: Promise<unknown>) => {
      try {
        await run
        return 'left'
      } catch (e) {
        return e instanceof DetailsStay ? e.message : String(e)
      }
    }
    const file = photo('turned.jpg')
    expect(await refusal(cleanFile(file, false, () => Promise.reject(new Error('no'))))).toBe(
      PHOTO_REFUSALS.module
    )
    const cut = new File([new Uint8Array([0xff, 0xd8, 0xff, 0xe1, 0xff])], 'cut.jpg')
    expect(await refusal(cleanFile(cut, false, photoWasm))).toBe(PHOTO_REFUSALS.unreadable)
    const head = new Uint8Array(readFileSync(join(CASES, 'text.png')))
    const huge = Object.defineProperty(new File([head], 'huge.png'), 'size', {
      value: PHOTO_MAX_BYTES + 1,
    })
    expect(await refusal(cleanFile(huge, false, photoWasm))).toBe(PHOTO_REFUSALS.large)
  })
})

describe('the choice to keep photo details', () => {
  test('is off unless the account says so', () => {
    expect(parsePhotoDetails(null)).toBe(false)
    expect(parsePhotoDetails(photoDetailsValue(true))).toBe(true)
    expect(parsePhotoDetails(photoDetailsValue(false))).toBe(false)
    for (const bad of ['', '{', '[]', '{"v":2,"keep":true}', '{"v":1,"keep":"yes"}', 'true'])
      expect(parsePhotoDetails(bad)).toBe(false)
  })
})
