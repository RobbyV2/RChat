import { describe, expect, test } from 'bun:test'
import {
  findGifs,
  GIF_LIBRARY,
  gifLabel,
  gifProblem,
  importGifs,
  openGifLibrary,
  removePeerGifs,
} from '../gif_library'
import { completeGif, gifFrames } from '../sniff'
import { memoryRecords } from '../platform/memory_records'
import type { RecordStore, Stored } from '../platform/records'
import { testAccount } from './test_account'
import { createPeerFixture } from './peer_fixture'
import { testClock } from './helpers/test_clock'
import { photoWasm } from './helpers/photo'

const frame = [0x2c, 0, 0, 0, 0, 1, 0, 1, 0, 0, 2, 2, 0x44, 1, 0]
const gif = (red = 0, frames = 2, extra: number[] = []) =>
  new Uint8Array([
    ...new TextEncoder().encode('GIF89a'),
    1,
    0,
    1,
    0,
    0x80,
    0,
    0,
    red,
    0,
    0,
    255,
    255,
    255,
    ...extra,
    ...Array.from({ length: frames }, () => frame).flat(),
    0x3b,
  ])
const file = (red = 0, name = 'Happy-dance.gif') => new File([gif(red)], name)
const library = () => openGifLibrary(testAccount('one'), null, memoryRecords(), photoWasm)!

describe('local GIF files', () => {
  test('a discarded preview cannot stall the next page', async () => {
    const mine = library()
    await mine.add(file())
    const [entry] = (await mine.list()).items
    const abort = new AbortController()
    const abandoned = entry.picture(abort.signal)
    abort.abort()
    const next = entry.picture()
    await expect(abandoned).rejects.toThrow()
    expect((await next).frames).toBe(2)
  })

  test('attachment names, search labels and still previews are independent', async () => {
    const mine = library()
    expect(await mine.add(file())).toBe('added')
    const list = await mine.list()
    expect(list.durable).toBe(false)
    const [item] = list.items
    expect(item.label).toBe('Happy dance')
    const { still, animation } = await item.picture()
    expect(gifFrames(new Uint8Array(await still.arrayBuffer()))?.frames).toBe(1)
    expect(gifFrames(new Uint8Array(await animation.arrayBuffer()))?.frames).toBe(2)
    const picked = await mine.attachment(item.id)
    expect(picked.name).toBe('animation.gif')
    expect(picked.type).toBe('image/gif')
    expect(picked.lastModified).toBe(0)
    expect(new Uint8Array(await picked.arrayBuffer())).toEqual(gif())
    expect((await mine.list()).items[0].used).toBeNull()
  })

  test('strips private comments before deduplication and keeps the existing label', async () => {
    const mine = library()
    const privateText = new TextEncoder().encode('https://internal.invalid/private')
    const marked = gif(0, 2, [0x21, 0xfe, privateText.length, ...privateText, 0])
    await mine.add(new File([marked], 'First.gif'))
    expect(await mine.add(file())).toBe('known')
    const list = await mine.list()
    expect(list.items.map(g => g.label)).toEqual(['First'])
    expect(new Uint8Array(await (await mine.attachment(list.items[0].id)).arrayBuffer())).toEqual(
      gif()
    )
  })

  test('the byte limit is checked before a read and extension and MIME are not proof', async () => {
    const mine = library()
    let read = false
    const large = Object.assign(new File([], 'big.gif'), {
      arrayBuffer: async () => {
        read = true
        return new ArrayBuffer(0)
      },
    })
    Object.defineProperty(large, 'size', { value: GIF_LIBRARY.file + 1 })
    await expect(mine.add(large)).rejects.toThrow('Choose a GIF up to')
    expect(read).toBe(false)
    const fake = new File(['<svg></svg>'], 'safe.gif', { type: 'image/gif' })
    await expect(mine.add(fake)).rejects.toThrow('complete GIF')
    expect((await mine.list()).items).toHaveLength(0)
  })

  test('the entire frame walk must fit, including later offsets and the trailer', async () => {
    const mine = library()
    const huge = gif()
    huge.set([0xff, 0xff], 19 + frame.length + 1)
    const many = gif(0, GIF_LIBRARY.frames + 1)
    const expensive = gif(0, 120)
    expensive.set([0, 4, 0, 4], 6)
    for (const data of [huge, many, expensive])
      await expect(mine.add(new File([data], 'big.gif'))).rejects.toThrow('fewer frames')
    const empty = gif(0, 0)
    const short = gif().slice(0, -1)
    const tail = new Uint8Array([...gif(), 0])
    const broken = gif()
    broken[19 + 5] = 0
    for (const data of [empty, short, tail, broken, gif().slice(0, -7)]) {
      expect(completeGif(data)).toBeNull()
      await expect(mine.add(new File([data], 'cut.gif'))).rejects.toThrow('complete GIF')
    }
  })

  test('edits preserve each other and a stale edit cannot revive a removed item', async () => {
    const time = testClock(1000)
    const account = testAccount('one')
    const store = memoryRecords()
    const mine = openGifLibrary(account, null, store)!
    const other = openGifLibrary(account, null, store)!
    await Promise.all([mine.add(file()), other.add(file(1, 'My dance.gif'))])
    const [first, second] = (await mine.list()).items
    await Promise.all([
      mine.update(first.id, { favorite: true }),
      other.update(first.id, { label: '  Café_swing.GIF' }),
      mine.used(first.id),
    ])
    time.advance(40)
    await other.used(second.id)
    const { items } = await other.list()
    expect(findGifs(items, 'CAFÉ sw', 'favorites').map(g => g.label)).toEqual(['Café swing'])
    expect(findGifs(items, 'swi cafe', 'all').map(g => g.id)).toEqual([first.id])
    expect(findGifs(items, '', 'recent').map(g => g.id)).toEqual([second.id, first.id])
    await other.remove(first.id)
    await expect(mine.update(first.id, { favorite: false })).rejects.toThrow('unavailable')
    await expect(mine.attachment(first.id)).rejects.toThrow('unavailable')
    await mine.clear()
    expect((await other.list()).items).toEqual([])
  })

  test('imports are bounded and report mixed results', async () => {
    const mine = library()
    const files = [file(), file(), new File([], 'no.gif'), file(1)]
    const report = await importGifs(mine, files, () => true)
    expect(report).toMatchObject({ added: 2, known: 1, skipped: 1 })
    expect(report.reason).toContain('complete GIF')
    const many = Array.from({ length: GIF_LIBRARY.batch + 2 }, (_, i) => file(i + 2))
    expect(await importGifs(mine, many, () => true)).toMatchObject({
      added: GIF_LIBRARY.batch,
      skipped: 2,
    })
    const limit = library()
    for (let i = 0; i < GIF_LIBRARY.count; i++) await limit.add(file(i))
    await expect(limit.add(file(GIF_LIBRARY.count))).rejects.toThrow('full')
    expect(await limit.add(file(0))).toBe('known')
  })

  test('the file chooser can be cleared immediately and closing stops the next import', async () => {
    const mine = library()
    const files = [file(), file(1)]
    const reading = importGifs(mine, files, () => true)
    files.length = 0
    expect((await reading).added).toBe(2)
    let live = true
    const closing = importGifs(mine, [file(2), file(3)], () => live)
    live = false
    expect((await closing).added).toBe(1)
    expect((await mine.list()).items).toHaveLength(3)
  })

  test('labels cannot keep path separators or controls and errors never echo local data', () => {
    const label = gifLabel(' x/\u202ersecret\\folder\u0000.gif ')
    expect(label).not.toMatch(/[\\/\u202e\p{Cc}]/u)
    expect(gifLabel('🎈'.repeat(160))).toBe('🎈'.repeat(GIF_LIBRARY.label))
    for (const name of ['name.gif.gif', '----.gif', '❤️.gif', '../.gif', '....', '...Two names...'])
      expect(gifLabel(gifLabel(name))).toBe(gifLabel(name))
    expect(gifProblem(new Error('/home/test/private.gif'))).not.toContain('private.gif')
  })

  test('invalid local values cannot become images or attachments', async () => {
    const store = memoryRecords()
    let raw = store.open<Stored>('unused')
    const observed: RecordStore = {
      ...store,
      open<T extends Stored>(name: string) {
        raw = store.open(name)
        return store.open<T>(name)
      },
    }
    const mine = openGifLibrary(testAccount('one'), null, observed)!
    await raw.put([{ id: 'bogus', at: 2 }])
    expect(await mine.list()).toMatchObject({ items: [], unreadable: 1 })
    await mine.clear()
    await mine.add(file())
    const [saved] = await raw.list()
    await raw.put([Object.assign({}, saved, { blob: new Blob([gif(2)], { type: 'image/gif' }) })])
    await expect(mine.attachment(saved.id)).rejects.toThrow('unavailable')
  })

  test('removing a P2P profile leaves hosted and other identity libraries alone', async () => {
    const store = memoryRecords()
    const ann = testAccount('ann')
    const app = createPeerFixture(ann, 'ann')
    const hosted = openGifLibrary(ann, null, store)!
    app.useP2p.setState({ me: 'A' })
    const first = openGifLibrary(ann, app, store)!
    await first.add(file())
    await hosted.add(file())
    app.useP2p.setState({ me: 'B' })
    const next = openGifLibrary(ann, app, store)!
    await next.add(file())
    await removePeerGifs(ann.conn.origin, 'ann', app.localId, 'A', store)
    expect((await next.list()).items).toHaveLength(1)
    expect((await hosted.list()).items).toHaveLength(1)
    app.useP2p.setState({ me: 'A' })
    expect((await openGifLibrary(ann, app, store)!.list()).items).toHaveLength(0)
    expect((await first.list()).items).toHaveLength(0)
  })

  test('the origin, account, P2P identity and session are independent boundaries', async () => {
    const store = memoryRecords()
    const ann = testAccount('ann')
    const mine = openGifLibrary(ann, null, store)!
    await mine.add(file())
    const app = createPeerFixture(ann, 'ann')
    app.useP2p.setState({ me: 'A' })
    const local = openGifLibrary(ann, app, store)!
    expect((await local.list()).items).toHaveLength(0)
    await local.add(file(1))
    for (const other of [testAccount('bob'), testAccount('ann', 'https://another.example')])
      expect((await openGifLibrary(other, null, store)!.list()).items).toHaveLength(0)
    const [entry] = (await local.list()).items
    app.useP2p.setState({ me: 'B' })
    await expect(entry.picture()).rejects.toThrow('profile')
    await expect(local.list()).rejects.toThrow('profile')
    expect((await openGifLibrary(ann, app, store)!.list()).items).toHaveLength(0)
    expect((await openGifLibrary(ann, null, store)!.list()).items).toHaveLength(1)
    ann.lifetime.endSession()
    await expect(mine.list()).rejects.toThrow('profile')
    ann.store.setState({ guest: true })
    expect(openGifLibrary(ann, null, store)).toBeNull()
  })
})
