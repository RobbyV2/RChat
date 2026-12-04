import { describe, expect, test } from 'bun:test'
import { appActionOf } from '../key_actions'
import { channelAfter, listedChannels, serverAfter } from '../nav_keys'
import { railEntries, railKeys, type Folder } from '../nav_layout'
import type { ChannelEnding, ChannelEntry, ChannelsState } from '../place/channels'
import { defaultBinds } from '../voice_input'

const PC = defaultBinds({ apple: false, desktop: false })
const MAC = defaultBinds({ apple: true, desktop: false })

// What the default keys of the app do for a press of `code` with the modifiers `held`.
const press = (
  code: string,
  held: Partial<Record<'ctrl' | 'meta' | 'shift' | 'alt', boolean>> = {},
  binds = PC
) =>
  appActionOf(
    binds,
    {
      code,
      ctrlKey: held.ctrl ?? false,
      metaKey: held.meta ?? false,
      shiftKey: held.shift ?? false,
      altKey: held.alt ?? false,
    },
    false
  )

const channel = (key: string, over: Partial<ChannelEntry> = {}): ChannelEntry => ({
  key,
  name: key,
  kind: 'text',
  private: false,
  active: false,
  connected: false,
  ...over,
})

const state = (active: string | null, folded = false): ChannelsState => {
  const on = (c: ChannelEntry) => ({ ...c, active: c.key === active })
  return {
    ready: true,
    ownPlace: false,
    canManage: false,
    uncategorized: [channel('lobby'), channel('voice', { kind: 'voice' })].map(on),
    loose: [],
    categories: [
      {
        key: 'work',
        name: 'Work',
        style: {} as never,
        open: !folded,
        channels: [channel('plans'), channel('notes')].map(on),
        rows: [],
      },
      {
        key: 'play',
        name: 'Play',
        style: {} as never,
        open: true,
        channels: [channel('games')].map(on),
        rows: [],
      },
    ],
    empty: null,
  }
}

const ending = (over: Partial<ChannelEnding>): ChannelEnding => ({
  scope: 'c1' as never,
  muted: false,
  bold: false,
  pings: 0,
  unread: false,
  typers: [],
  ...over,
})

const NONE = new Map<string, ChannelEnding>()

describe('the keys that move between channels', () => {
  test('Alt with an arrow moves; Shift looks for unread, Mod and Shift for a mention', () => {
    expect(press('ArrowUp', { alt: true })).toBe('channelUp')
    expect(press('ArrowDown', { alt: true })).toBe('channelDown')
    expect(press('ArrowDown', { alt: true, shift: true })).toBe('unreadDown')
    expect(press('ArrowUp', { alt: true, shift: true, ctrl: true })).toBe('mentionUp')
    expect(press('ArrowUp', { alt: true, shift: true, meta: true }, MAC)).toBe('mentionUp')
    expect(press('ArrowUp', { alt: true, shift: true, ctrl: true }, MAC)).toBeNull()
    expect([
      press('ArrowUp'),
      press('ArrowUp', { shift: true }),
      press('ArrowLeft', { alt: true }),
      press('KeyK', { alt: true }),
    ]).toEqual([null, null, null, null])
  })

  test('Mod+/ asks for the list of shortcuts, and nothing else does', () => {
    expect(press('Slash', { ctrl: true })).toBe('shortcuts')
    expect(press('Slash', { meta: true }, MAC)).toBe('shortcuts')
    expect([press('Slash'), press('Slash', { ctrl: true, shift: true })]).toEqual([null, null])
  })

  test('the list is the text channels in the order shown, a folded category only when asked', () => {
    expect(listedChannels(state('lobby'), false).map(c => c.key)).toEqual([
      'lobby',
      'plans',
      'notes',
      'games',
    ])
    expect(listedChannels(state('notes', true), false).map(c => c.key)).toEqual([
      'lobby',
      'notes',
      'games',
    ])
    expect(listedChannels(state('notes', true), true).map(c => c.key)).toEqual([
      'lobby',
      'plans',
      'notes',
      'games',
    ])
  })

  test('a move goes to the neighbour and around the ends', () => {
    const go = (active: string | null, dir: -1 | 1) =>
      channelAfter(state(active), NONE, { dir, to: 'any' })
    expect(go('plans', 1)).toBe('notes')
    expect(go('plans', -1)).toBe('lobby')
    expect(go('games', 1)).toBe('lobby')
    expect(go('lobby', -1)).toBe('games')
    expect(go(null, 1)).toBe('lobby')
    expect(go(null, -1)).toBe('games')
  })

  test('an unread move skips read and muted channels, and reaches into a folded category', () => {
    const ends = new Map([
      ['plans', ending({ unread: true })],
      ['notes', ending({ unread: true, muted: true })],
      ['games', ending({ unread: false, pings: 0 })],
    ])
    expect(channelAfter(state('lobby', true), ends, { dir: 1, to: 'unread' })).toBe('plans')
    expect(channelAfter(state('plans'), ends, { dir: 1, to: 'unread' })).toBeNull()
    expect(channelAfter(state('games'), ends, { dir: -1, to: 'unread' })).toBe('plans')
  })

  test('a mention move goes only where you are mentioned', () => {
    const ends = new Map([
      ['plans', ending({ unread: true })],
      ['notes', ending({ unread: true, pings: 2 })],
      ['games', ending({ unread: true, mentioned: true })],
    ])
    expect(channelAfter(state('lobby'), ends, { dir: 1, to: 'mention' })).toBe('notes')
    expect(channelAfter(state('notes'), ends, { dir: 1, to: 'mention' })).toBe('games')
    expect(channelAfter(state('lobby'), ends, { dir: -1, to: 'mention' })).toBe('games')
    expect(channelAfter(state('lobby'), NONE, { dir: 1, to: 'mention' })).toBeNull()
  })
})

describe('server keys', () => {
  test('Mod+Alt+Up and Mod+Alt+Down move a server, and leave the channel keys alone', () => {
    expect(press('ArrowUp', { ctrl: true, alt: true })).toBe('serverUp')
    expect(press('ArrowDown', { meta: true, alt: true }, MAC)).toBe('serverDown')
    expect(press('ArrowDown', { ctrl: true })).toBeNull()
    expect(press('ArrowDown', { ctrl: true, alt: true, shift: true })).toBe('mentionDown')
  })

  test('a move goes around the ends of the rail', () => {
    const order = ['a', 'b', 'c']
    expect(serverAfter(order, 'b', 1)).toBe('c')
    expect(serverAfter(order, 'c', 1)).toBe('a')
    expect(serverAfter(order, 'a', -1)).toBe('c')
  })

  test('from a server the rail does not list, a move goes to its first or last', () => {
    expect(serverAfter(['a', 'b'], 'preview', 1)).toBe('a')
    expect(serverAfter(['a', 'b'], 'preview', -1)).toBe('b')
    expect(serverAfter([], 'preview', 1)).toBeNull()
    expect(serverAfter(['a'], 'a', 1)).toBeNull()
  })

  test('the rail entries count a folder as one, with its servers in order', () => {
    const folder: Folder = { id: 'f', name: null, servers: ['d', 'a'], open: false }
    expect(railEntries(['a', 'b', 'c', 'd'], n => n, ['b', folder])).toEqual([
      ['b'],
      ['d', 'a'],
      ['c'],
    ])
  })

  test('the rail order puts the servers of a folder in its place and new servers last', () => {
    const folder: Folder = { id: 'f', name: null, servers: ['d', 'a'], open: false }
    expect(railKeys(['a', 'b', 'c', 'd'], n => n, ['b', folder])).toEqual(['b', 'd', 'a', 'c'])
  })
})
