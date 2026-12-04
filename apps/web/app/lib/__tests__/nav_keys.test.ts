import { describe, expect, test } from 'bun:test'
import { channelAfter, channelMove, listedChannels, shortcutsKey } from '../nav_keys'
import type { ChannelEnding, ChannelEntry, ChannelsState } from '../place/channels'
import { SHORTCUTS, conflicts } from '../shortcuts'

const press = (
  key: string,
  held: Partial<Record<'ctrl' | 'meta' | 'shift' | 'alt', boolean>> = {}
) => ({
  key,
  ctrlKey: held.ctrl ?? false,
  metaKey: held.meta ?? false,
  shiftKey: held.shift ?? false,
  altKey: held.alt ?? false,
})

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
    expect(channelMove(press('ArrowUp', { alt: true }))).toEqual({ dir: -1, to: 'any' })
    expect(channelMove(press('ArrowDown', { alt: true }))).toEqual({ dir: 1, to: 'any' })
    expect(channelMove(press('ArrowDown', { alt: true, shift: true }))).toEqual({
      dir: 1,
      to: 'unread',
    })
    expect(channelMove(press('ArrowUp', { alt: true, shift: true, ctrl: true }))).toEqual({
      dir: -1,
      to: 'mention',
    })
    expect(channelMove(press('ArrowUp', { alt: true, shift: true, meta: true }))?.to).toBe(
      'mention'
    )
    const others = [
      press('ArrowUp'),
      press('ArrowUp', { shift: true }),
      press('ArrowUp', { alt: true, ctrl: true }),
      press('ArrowLeft', { alt: true }),
      press('k', { alt: true }),
    ].map(channelMove)
    expect(others).toEqual(others.map(() => null))
  })

  test('Mod+/ asks for the list of shortcuts, and nothing else does', () => {
    expect([press('/', { ctrl: true }), press('/', { meta: true })].map(shortcutsKey)).toEqual([
      true,
      true,
    ])
    expect(
      [press('/'), press('/', { ctrl: true, shift: true }), press('?', { ctrl: true })].map(
        shortcutsKey
      )
    ).toEqual([false, false, false])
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

  test('the keys are listed among the shortcuts, with no conflict', () => {
    const keys = SHORTCUTS.map(s => s.keys)
    for (const listed of [
      'Alt+Up / Alt+Down',
      'Alt+Shift+Up / Alt+Shift+Down',
      'Mod+Alt+Shift+Up / Mod+Alt+Shift+Down',
      'Mod+/',
    ])
      expect(keys).toContain(listed)
    expect(conflicts()).toEqual([])
  })
})
