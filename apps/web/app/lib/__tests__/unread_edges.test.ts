import { expect, test } from 'bun:test'
import { indexUnread, unreadEdges, unreadTarget, type UnreadTarget } from '../unread_edges'
import { EMPTY_NOTIFY, setLevel, setMute, setSuppress } from '../notify'
import { unreadMentions } from '../selectors'
import { dmMentioned, serverMentioned } from '../p2p/alerts'
import { testAccount } from './test_account'

const row = (top: number, kind: UnreadTarget = 'message') => ({
  row: top,
  kind,
  top,
  bottom: top + 10,
})

test('each side targets the nearest mention first and then the nearest unread row', () => {
  const rows = [
    row(90),
    row(10, 'mention'),
    row(80),
    row(20, 'mention'),
    row(60, 'mention'),
    row(30),
    row(70, 'mention'),
    row(55),
  ]
  const edges = (top: number, height: number) => unreadEdges(indexUnread([...rows]), top, height)
  expect([edges(40, 15).top?.row, edges(40, 15).bottom?.row]).toEqual([20, 60])
  expect([edges(15, 60).top?.row, edges(15, 60).bottom?.row]).toEqual([undefined, 80])
  expect([edges(35, 65).top?.row, edges(0, 60).bottom?.row]).toEqual([20, 60])
  expect(edges(35, 0)).toEqual({ top: null, bottom: null })
  const plain = indexUnread([row(5), row(45), row(110), row(130)])
  expect([unreadEdges(plain, 60, 45).top?.row, unreadEdges(plain, 60, 45).bottom?.row]).toEqual([
    45, 110,
  ])
})

test('a row must be completely clipped on a side; a fractional sliver remains visible', () => {
  const a = indexUnread([row(0), row(20)])
  expect(unreadEdges(a, 9.9, 10.2)).toEqual({ top: null, bottom: null })
  expect([unreadEdges(a, 10, 10).top?.row, unreadEdges(a, 10, 10).bottom?.row]).toEqual([0, 20])
  expect(unreadEdges(indexUnread([]), 0, 80)).toEqual({ top: null, bottom: null })
  expect(unreadTarget(true, true, true)).toBeUndefined()
  expect(unreadTarget(false, false)).toBeUndefined()
  expect(unreadTarget(false, true)).toBe('mention')
})

test('hosted channel and DM rollups require an unmuted direct or unsuppressed group mention', () => {
  const account = testAccount('alex')
  const state = {
    ...account.store.getState(),
    pings: {
      t88: { scope: 'c3', server: 'site', bulk: 3, bulkUntil: 19, lastMention: 15, ids: [] },
      d4: { scope: 'd4', server: null, bulk: 2, bulkUntil: 20, lastMention: 18, ids: [] },
      d7: { scope: 'd7', server: null, bulk: 7, bulkUntil: 28, ids: [] },
      friends: { scope: 'friends', server: null, bulk: 4, bulkUntil: 8, ids: [] },
    },
    groupPings: {
      c5: { server: 'elsewhere', items: [{ message_id: 16, kinds: ['role' as const] }] },
    },
  }
  const known = unreadMentions(state)
  expect([...known.scopes].sort()).toEqual(['c3', 'c5', 'd4'])
  expect([...known.servers].sort()).toEqual(['elsewhere', 'site'])
  expect(known.dm).toBe(true)
  const prefs = setSuppress(
    setMute(
      setLevel(EMPTY_NOTIFY, { kind: 'dm', id: 4 }, 'nothing'),
      { kind: 'server', name: 'site' },
      'forever'
    ),
    'elsewhere',
    'roles',
    true
  )
  const quiet = unreadMentions({ ...state, notifyPrefs: prefs })
  expect([quiet.scopes.size, quiet.servers.size, quiet.dm]).toEqual([0, 0, false])
})

test('P2P mention targets require listed live evidence in a joined, visible and unmuted place', () => {
  const view = {
    id: 'server',
    me: 'join',
    channels: [{ id: 'ch' }],
    chans: { ch: { pings: 2, unread: 1 }, secret: { pings: 3, unread: 1 } },
  }
  const known = new Set(['server/ch', 'server/secret', 'dm'])
  expect(serverMentioned(view, EMPTY_NOTIFY, known)).toBe(true)
  expect(serverMentioned(view, EMPTY_NOTIFY, new Set(['server/secret']))).toBe(false)
  expect(serverMentioned({ ...view, me: 'leave' }, EMPTY_NOTIFY, known)).toBe(false)
  expect(
    serverMentioned(view, setMute(EMPTY_NOTIFY, { kind: 'p2ps', room: 'server' }, 'forever'), known)
  ).toBe(false)
  const rooms = { dm: { id: 'dm', peer: 'person', unread: 1, pings: 2 } }
  expect(dmMentioned(rooms, EMPTY_NOTIFY, new Set(['person']), known)).toBe(true)
  expect(dmMentioned(rooms, EMPTY_NOTIFY, new Set(), known)).toBe(false)
  expect(dmMentioned(rooms, EMPTY_NOTIFY, new Set(['person']), new Set())).toBe(false)
})
