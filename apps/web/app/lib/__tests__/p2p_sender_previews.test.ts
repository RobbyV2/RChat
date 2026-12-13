import { describe, expect, test } from 'bun:test'
import { toWire, bit } from '../perms'
import { b64u } from '../p2p/canonical'
import { checkContent, contentMax, fitContent, sizeOf } from '../p2p/content'
import {
  PREVIEW_CAPS,
  parsePreviews,
  prevField,
  shownPreviews,
  type SenderPreview,
} from '../p2p/sender_previews'
import {
  DEFAULT_PREVIEW_MODE,
  parsePreviewMode,
  previewImagePath,
  previewModeKey,
  previewModeValue,
  senderChip,
} from '../link_previews'
import { Hub, ManualClock } from './p2p_net'
import { joinWithCode, makeMember, pump } from './p2p_server_net'

// A JPEG header saying `w` x `h`, padded with `fill` bytes of scan data.
const jpeg = (w: number, h: number, fill = 8) =>
  new Uint8Array([
    0xff,
    0xd8,
    0xff,
    0xe0,
    0x00,
    0x10,
    0x4a,
    0x46,
    0x49,
    0x46,
    0x00,
    0x01,
    0x01,
    0x00,
    0x00,
    0x01,
    0x00,
    0x01,
    0x00,
    0x00,
    0xff,
    0xc0,
    0x00,
    0x11,
    0x08,
    h >> 8,
    h & 255,
    w >> 8,
    w & 255,
    0x03,
    0x01,
    0x22,
    0x00,
    0x02,
    0x11,
    0x01,
    0x03,
    0x11,
    0x01,
    0xff,
    0xda,
    0x00,
    0x0c,
    0x03,
    0x01,
    0x00,
    0x02,
    0x11,
    0x03,
    0x11,
    0x00,
    0x3f,
    0x00,
    ...new Array<number>(fill).fill(7),
  ])

const thumb = (fill = 8) => b64u(jpeg(160, 120, fill))

const card = (url: string, more: Partial<SenderPreview> = {}): SenderPreview => ({
  url,
  title: 'Title',
  ...more,
})

describe('previews a message carries', () => {
  test('only readable cards are kept, cut to the card caps', () => {
    expect(parsePreviews(undefined)).toEqual([])
    expect(parsePreviews('nonsense')).toEqual([])
    const read = parsePreviews([
      7,
      { url: 'javascript:alert(1)', title: 'no' },
      { url: 'https://a.example/', title: 'x'.repeat(400), site: 5, w: 10, h: 10 },
      { url: 'https://a.example/', title: 'again' },
      { url: 'https://b.example/' },
      { url: 'https://c.example/', thumb: 'x'.repeat(9000), desc: ' About ' },
      { url: 'https://d.example/', thumb: thumb(), w: 640, h: 480, more: 'ignored' },
      { url: 'https://e.example/', title: 'fourth' },
    ])
    expect(read.map(c => c.url)).toEqual([
      'https://a.example/',
      'https://c.example/',
      'https://d.example/',
    ])
    expect([...read[0].title!].length).toBe(PREVIEW_CAPS.title)
    expect(Object.keys(read[0]).sort()).toEqual(['title', 'url'])
    expect(read[1]).toEqual({ url: 'https://c.example/', desc: 'About' })
    expect(read[2]).toEqual({ url: 'https://d.example/', thumb: thumb(), w: 640, h: 480 })
  })

  test('a card shows only for a link the text has in the open', () => {
    const prev = [
      card('https://a.example/x'),
      card('https://hidden.example/'),
      card('https://gone.example/'),
    ]
    const body = 'see https://A.example/x#top and ||https://hidden.example||'
    expect(shownPreviews(body, prev).map(c => c.url)).toEqual(['https://a.example/x'])
    expect(shownPreviews('no links here', prev)).toEqual([])
    expect(shownPreviews('https://a.example/x', 'garbage')).toEqual([])
  })

  test('thumbnails go from the last card back until the message fits', () => {
    const big = thumb(5600)
    const prev = ['a', 'b', 'c'].map(n => card(`https://${n}.example/`, { thumb: big, w: 9, h: 9 }))
    const content = { body: 'https://a.example/ https://b.example/ https://c.example/', prev }
    expect(sizeOf(content)).toBeGreaterThan(contentMax(content))
    const fitted = fitContent(content)!
    expect(sizeOf(fitted)).toBeLessThanOrEqual(contentMax(fitted))
    const kept = fitted.prev as SenderPreview[]
    expect(kept.map(c => !!c.thumb)).toEqual([true, true, false])
    expect(kept[2]).toEqual({ url: 'https://c.example/', title: 'Title' })
    expect(content.prev[2].thumb).toBe(big)
    expect(contentMax(fitted)).toBe(contentMax({ body: 'x' }))
  })

  test('a peer that does not read previews takes the message as text', () => {
    expect(
      checkContent('msg', { body: 'https://a.example/', prev: [card('https://a.example/')] })
    ).toBe(true)
    expect(checkContent('msg', { body: 'https://a.example/', prev: 'whatever' })).toBe(true)
    expect(prevField([])).toEqual({})
  })
})

describe('the preview setting of an account', () => {
  test('is Ask until chosen, and bad values fall back to it', () => {
    expect(DEFAULT_PREVIEW_MODE).toBe('ask')
    expect(previewModeKey('alice')).toBe('rchat_link_previews:alice')
    for (const mode of ['off', 'ask', 'always'] as const)
      expect(parsePreviewMode(previewModeValue(mode))).toBe(mode)
    for (const raw of [null, '', '{', '[]', '{"v":2,"mode":"always"}', '{"v":1,"mode":"yes"}'])
      expect(parsePreviewMode(raw)).toBe('ask')
  })

  test('the chip follows the setting, the place and what the draft holds', () => {
    const links = 'https://a.example/'
    const held = (more: object) => ({ links, cards: [], off: false, busy: false, ...more })
    expect(senderChip('off', true, links, undefined).chip).toBeNull()
    expect(senderChip('ask', false, links, undefined).chip).toBeNull()
    expect(senderChip('ask', true, '', undefined).chip).toBeNull()
    expect(senderChip('ask', true, links, undefined).chip).toBe('add')
    expect(senderChip('ask', true, links, held({ busy: true }))).toEqual({
      chip: 'add',
      busy: true,
    })
    expect(senderChip('ask', true, links, held({ cards: [card(links)] })).chip).toBe('remove')
    expect(senderChip('ask', true, links, held({ off: true })).chip).toBe('add')
    expect(senderChip('ask', true, 'https://b.example/', held({ cards: [card(links)] })).chip).toBe(
      'add'
    )
    expect(senderChip('always', true, links, undefined).chip).toBe('remove')
    expect(senderChip('always', true, links, held({ off: true })).chip).toBe('add')
  })

  test('a picture is only ever asked for under the preview image path', () => {
    expect(previewImagePath('/api/v1/link_previews/image?k=12.aGk.ab01')).toBe(
      '/link_previews/image?k=12.aGk.ab01'
    )
    for (const bad of [
      null,
      'https://evil.example/api/v1/link_previews/image?k=1',
      '/api/v1/media/abc',
      '/api/v1/link_previews/image?k=1&x=2',
    ])
      expect(previewImagePath(bad)).toBeNull()
  })
})

describe('previews in a P2P room', () => {
  const setup = async () => {
    const hub = new Hub()
    const clock = new ManualClock()
    const a = await makeMember(hub, 'Alice', clock)
    const b = await makeMember(hub, 'Bob', clock)
    const room = await a.servers.create('Links')
    await joinWithCode(clock, a, room, b)
    const ch = a.servers.views.view(room)!.channels[0].id
    const read = async (p: typeof a, id: string) =>
      (await p.servers.loadChannel(room, ch)).messages.find(m => m.id === id)
    return { clock, a, b, room, ch, read }
  }

  test('the reader sees the cards of the links in the text, and an edit moves them', async () => {
    const { clock, a, b, room, ch, read } = await setup()
    const prev = [
      card('https://a.example/', { site: 'A', desc: 'About', thumb: thumb(), w: 4, h: 3 }),
      card('https://other.example/'),
    ]
    const id = await b.servers.messages.send(room, { ch, body: 'look https://a.example', prev })
    await pump(clock, async () => !!(await read(a, id)), 'delivered')
    expect((await read(a, id))?.prev).toEqual([prev[0]])
    expect((await read(a, id))?.body).toBe('look https://a.example')
    await b.servers.messages.edit(room, id, 'now https://b.example/')
    await pump(clock, async () => (await read(a, id))?.body === 'now https://b.example/', 'edited')
    expect((await read(a, id))?.prev).toBeUndefined()
  })

  test('cards show only while the author holds Embed links, and can be taken off', async () => {
    const { clock, a, b, room, ch, read } = await setup()
    const prev = [card('https://a.example/')]
    const id = await b.servers.messages.send(room, { ch, body: 'https://a.example/', prev })
    await pump(clock, async () => (await read(a, id))?.prev?.length === 1, 'card shows')
    await a.servers.messages.setPreviewsHidden(room, id, true)
    await pump(clock, async () => (await read(b, id))?.embedsHidden === true, 'taken off')
    expect((await read(b, id))?.prev).toBeUndefined()
    await b.servers.messages.setPreviewsHidden(room, id, false)
    await pump(clock, async () => (await read(a, id))?.prev?.length === 1, 'shown again')
    const embed = toWire(bit('EmbedLinks'), a.servers.views.view(room)!.rules)
    await a.servers.setOverwrite(room, ch, `u:${b.node.ik}`, 0, embed)
    await pump(clock, async () => !(await read(b, id))?.prev, 'the author lost Embed links')
    expect((await read(a, id))?.prev).toBeUndefined()
    expect((await read(a, id))?.body).toBe('https://a.example/')
    const plain = await b.servers.messages.send(room, {
      ch,
      body: 'https://a.example/ again',
      prev,
    })
    await pump(clock, async () => !!(await read(a, plain)), 'second message')
    expect((await read(a, plain))?.prev).toBeUndefined()
  })
})
