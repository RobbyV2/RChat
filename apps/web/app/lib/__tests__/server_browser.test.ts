import { describe, expect, test } from 'bun:test'
import { add, candidate, changeBlock, withAudience } from '../server_browser/draft'
import { catalog, clearFilter, nextCard, type Listing } from '../server_browser/catalog'
import { browserSetting, defaults, setMark, visits } from '../server_browser/preferences'
import {
  defaultLayout,
  moveBlock,
  nextPreview,
  parseLayout,
  publicLayout,
  putBlock,
  sameLayout,
  visibleBlocks,
  type PreviewFacts,
  type PreviewLayout,
} from '../server_browser/preview'

const facts: PreviewFacts = {
  description: 'A night out',
  counts: { members: 28, online: 10 },
  channels: new Map([['1', { name: 'showtime', kind: 'text' }]]),
  voice: 3,
}
const layout: PreviewLayout = {
  v: 1,
  blocks: [
    { kind: 'note', text: 'Live tonight', audience: 'members' },
    { kind: 'topics', tags: ['Rock', 'Folk'], audience: 'invite' },
    { kind: 'channel', id: '1', audience: 'members' },
    { kind: 'channel', id: '2', audience: 'members' },
    { kind: 'members', audience: 'members' },
    { kind: 'voice', audience: 'members' },
  ],
}
const visible = visibleBlocks(layout, facts, 'members', text => text.toLowerCase())

describe('server previews', () => {
  test('the invite projection excludes private text, activity and channel ids', () => {
    const topics = [layout.blocks[1]]
    expect(publicLayout(layout)).toEqual({ v: 1, blocks: topics })
    expect(visibleBlocks(layout, facts, 'invite', text => text)).toEqual([
      { kind: 'topics', tags: ['Rock', 'Folk'] },
    ])
  })
  test('names come only from current visible channels and text uses the viewer filter', () => {
    expect(visible).toEqual([
      { kind: 'note', text: 'live tonight' },
      { kind: 'topics', tags: ['rock', 'folk'] },
      { kind: 'channel', id: '1', name: 'showtime', voice: false },
      { kind: 'members', count: 28 },
      { kind: 'voice', count: 3 },
    ])
    expect(
      visibleBlocks(
        layout,
        { ...facts, counts: null, channels: new Map(), voice: 0 },
        'members',
        () => '***'
      )
    ).toEqual([
      { kind: 'note', text: '***' },
      { kind: 'topics', tags: ['***', '***'] },
    ])
  })
  test('empty and missing layouts differ and unsupported edits fail closed', () => {
    expect(parseLayout(undefined)).toEqual(defaultLayout)
    expect(parseLayout({ v: 1, blocks: [] })).toEqual({ v: 1, blocks: [] })
    for (const value of [
      { v: 2, blocks: [] },
      { ...layout, style: 'new' },
      { v: 1, blocks: [{ kind: 'unknown' }] },
      { v: 1, blocks: [{ ...layout.blocks[0], extra: 1 }] },
      { v: 1, blocks: [{ kind: 'members', audience: 'invite' }] },
      { v: 1, blocks: [layout.blocks[0], layout.blocks[0]] },
      { v: 1, blocks: [{ ...layout.blocks[0], text: 'ambiguous\u202e' }] },
      { v: 1, blocks: [{ ...layout.blocks[1], tags: ['Rock', 'ＲＯＣＫ'] }] },
      { v: 1, blocks: [{ ...layout.blocks[1], tags: [] }] },
    ])
      expect(parseLayout(value)).toBeNull()
  })
  test('editing a full layout preserves positions and allows replacing content', () => {
    expect(putBlock(layout, defaultLayout.blocks[0])).toBeNull()
    const note = { kind: 'note', audience: 'invite', text: 'Friday' } as const
    const next = putBlock(layout, note)!
    expect(next.blocks[0]).toEqual(note)
    expect(moveBlock(next, 'note', -1)).toBe(next)
    expect(moveBlock(next, 'note', 1).blocks[1]).toEqual(note)
    expect(moveBlock(next, 'channel/2', -1).blocks[2]).toEqual(layout.blocks[3])
    expect(layout.blocks[0]).not.toEqual(note)
  })
})

const row = (key: string, values: Partial<Listing> = {}): Listing => ({
  key,
  actor: 'a',
  source: 'hosted',
  title: 'Café',
  account: 'Local',
  folder: null,
  blocks: [],
  channels: [],
  unread: false,
  pings: 0,
  muted: false,
  voice: 0,
  pinned: false,
  hidden: false,
  lastVisit: null,
  ...values,
})

describe('searching joined servers', () => {
  const a = row('one', { channels: ['guitar'], blocks: visible, unread: true, lastVisit: 10 })
  const b = row('two', { actor: 'b', account: 'Elsewhere', source: 'peer', pings: 1 })
  const c = row('opaque', { title: 'Archery', pinned: true, muted: true })
  const d = row('private', {
    actor: 'other',
    hidden: true,
    folder: { key: 'f', name: 'Secret' },
    blocks: [{ kind: 'topics', tags: ['Hidden'] }],
  })
  const find = catalog([a, b, c, d])
  test('search folds accents and combines words from distinct visible fields', () => {
    expect(find({ ...clearFilter, text: ' CAFE rock    tonight guitar ' }).items).toEqual([a])
    expect(find({ ...clearFilter, text: 'opaque' }).items).toEqual([])
    expect(find({ ...clearFilter, topic: 'folk' }).items).toEqual([a])
    expect(find({ ...clearFilter, source: 'peer' }).items).toEqual([b])
    expect(find({ ...clearFilter, actor: 'b' }).items).toEqual([b])
  })
  test('hidden servers supply no labels or topics to visible filters', () => {
    const result = find(clearFilter)
    expect(result.items).toEqual([c, a, b])
    expect(result.actors.has('other')).toBe(false)
    expect(result.folders.size).toBe(0)
    expect(result.topics.has('hidden')).toBe(false)
    expect(find({ ...clearFilter, focus: 'hidden' }).items).toEqual([d])
  })
  test('keeps both memberships and orders pins before the selected sort', () => {
    expect(find({ ...clearFilter, order: 'unread' }).items).toEqual([c, b, a])
    expect(find({ ...clearFilter, order: 'recent' }).items).toEqual([c, a, b])
    expect(find({ ...clearFilter, focus: 'unread' }).items).toEqual([a, b])
    expect(find({ ...clearFilter, focus: 'mentions' }).items).toEqual([b])
    expect(find({ ...clearFilter, focus: 'muted' }).items).toEqual([c])
  })
  test('arrow keys handle incomplete rows and both reading directions', () => {
    expect(nextCard('ArrowRight', 1, 3, 5, false)).toBe(2)
    expect(nextCard('ArrowRight', 1, 3, 5, true)).toBe(0)
    expect(nextCard('ArrowRight', 2, 3, 5, false)).toBe(2)
    expect(nextCard('ArrowDown', 2, 3, 5, false)).toBe(4)
    expect(nextCard('ArrowUp', 4, 3, 5, false)).toBe(1)
    expect(nextCard('End', 0, 1, 5, false)).toBe(4)
    expect(nextCard('Home', 0, 1, 0, false)).toBeNull()
  })
})

describe('local server lists', () => {
  test('the instance, user and identity all scope pins and hidden choices', () => {
    const keys = ['a', 'b'].flatMap(origin =>
      ['u', 'v'].flatMap(owner =>
        [null, 'main', 'work'].map(local =>
          browserSetting.key({ scoped: key => origin + key }, owner, local)
        )
      )
    )
    expect(new Set(keys).size).toBe(12)
    const pin = setMark(defaults, 'name', 'pinned', true)!
    expect(setMark(pin, 'name', 'hidden', true)).toEqual({ pinned: [], hidden: ['name'] })
    expect(browserSetting.decode(browserSetting.encode(pin))).toEqual(pin)
    for (const invalid of [
      '{',
      '{"v":2,"hidden":[],"pinned":["name"]}',
      '{"v":1,"hidden":["x"],"pinned":["x"]}',
    ])
      expect(browserSetting.decode(invalid)).toEqual(defaults)
  })
  test('a room visited on another identity never affects recent order', () => {
    const latest = visits(
      [
        { kind: 'p2p', room: 'r', ch: 'general', at: 1 },
        { kind: 'p2p', room: 'r', ch: 'general', at: 7, local: 'alt' },
        { kind: 'p2p', room: 'r', ch: null, at: 8 },
      ],
      'main'
    )
    expect(latest.get('r')).toBe(1)
  })
})

describe('editing the server card', () => {
  test('adding channels skips selected channels and respects the block limit', () => {
    const first = add(defaultLayout, 'channel', ['1', '2'])
    expect(add(first, 'about', [])).toBe(first)
    expect(add(first, 'channel', ['1'])).toBe(first)
    expect(add(first, 'channel', ['1', '2']).blocks.at(-1)).toEqual({
      kind: 'channel',
      id: '2',
      audience: 'members',
    })
    expect(add(layout, 'online', [])).toBe(layout)
  })
  test('a blank draft is editable but cannot be saved', () => {
    const draft = add(defaultLayout, 'note', [])
    expect(candidate(draft)).toBeNull()
    const next = changeBlock(draft, draft.blocks[2], {
      kind: 'note',
      text: '  Brunch  ',
      audience: 'members',
    })
    expect(candidate(next)?.blocks[2]).toEqual({
      kind: 'note',
      text: 'Brunch',
      audience: 'members',
    })
    expect(withAudience(layout.blocks[2], 'invite')).toEqual(layout.blocks[2])
  })
  test('block and topic order matter, object field order does not', () => {
    const reordered = parseLayout(layout)!
    expect(sameLayout(layout, reordered)).toBe(true)
    expect(sameLayout(layout, moveBlock(layout, 'channel/1', 1))).toBe(false)
    const topics = layout.blocks[1]
    if (topics.kind !== 'topics') throw new Error('Missing topics')
    for (const change of [
      { ...topics, tags: [...topics.tags].reverse() },
      { ...topics, tags: topics.tags.slice(1) },
      withAudience(topics, 'members'),
    ]) {
      expect(sameLayout(layout, changeBlock(layout, topics, change))).toBe(false)
    }
  })

  test('a divergent room write at the same revision invalidates a draft', () => {
    const current = { revision: 1, layout }
    const before = { revision: 1, layout: defaultLayout }
    expect(() => nextPreview(current, { before, layout })).toThrow()
    expect(nextPreview(current, { before: current, layout: defaultLayout })).toEqual({
      revision: 2,
      layout: defaultLayout,
    })
  })
})
