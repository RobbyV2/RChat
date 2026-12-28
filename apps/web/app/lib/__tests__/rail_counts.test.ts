import { describe, expect, test } from 'bun:test'
import { EMPTY_NOTIFY, setLevel, setMute, type NotifyPrefs } from '../notify'
import type { Contact } from '../p2p/contacts'
import { p2pTileCount } from '../p2p/alerts'
import type { RoomSummary } from '../p2p/app/store'
import { dmPings, scopePings, serverPings, totalPings, type PingCount } from '../pings'
import {
  allPings,
  badgePings,
  dmPingCount,
  dmsUnread,
  dmTile,
  scopePingCount,
  serverPingCount,
  serverUnread,
  unreadMentions,
} from '../selectors'
import { useStore } from '../store'
import { testAccount } from './test_account'
import type { RChatState } from '../store_types'

const ping = (scope: string, n: number, server: string | null = null): PingCount => ({
  scope,
  server,
  bulk: n,
  bulkUntil: 100,
  ids: [],
})

const contact = (ik: string, state: Contact['state'] = 'mutual') =>
  ({ ik, state, name: ik, added: 1 }) as Contact

const room = (id: string, peer: string, pings: number, unread = 0) =>
  ({ id, peer, pings, unread }) as RoomSummary

const state = (over: Partial<RChatState> = {}): RChatState => ({
  ...useStore.getState(),
  pings: {},
  groupPings: {},
  reads: {},
  notifyPrefs: EMPTY_NOTIFY,
  ...over,
})

const quiet = (room: string): NotifyPrefs => ({
  ...EMPTY_NOTIFY,
  p2p: { [room]: { level: 'nothing' } },
})

test('accounts with shared empty ping lists retain their own mention snapshot', () => {
  const a = testAccount('alex').store.getState()
  const b = testAccount('bea').store.getState()
  expect(a.pings).toBe(b.pings)
  const first = unreadMentions(a)
  expect(unreadMentions(b)).not.toBe(first)
  expect(unreadMentions(a)).toBe(first)
})

test('returning to an account keeps its badge, mention, unread and peer caches', () => {
  let scans = 0
  const reads = new Proxy(
    { c1: { server: 'garden', lastRead: 0, latest: 12 }, d5: { lastRead: 0, latest: 7 } },
    {
      ownKeys: target => {
        scans++
        return Reflect.ownKeys(target)
      },
    }
  )
  const a = state({
    reads,
    groupPings: { c1: { server: 'garden', items: [{ message_id: 12, kinds: ['everyone'] }] } },
  })
  const b = state({
    pings: a.pings,
    groupPings: { c2: { server: 'den', items: [{ message_id: 14, kinds: ['role'] }] } },
  })
  const peer = { rooms: {}, contacts: [] }
  const badge = badgePings(a)
  const mentions = unreadMentions(a)
  const tile = dmTile(a, peer)
  expect(serverUnread(a, 'garden')).toBe(true)
  expect(dmsUnread(a)).toBe(true)
  const before = scans
  expect(before).toBeGreaterThan(0)
  expect(unreadMentions(b).servers.has('den')).toBe(true)
  expect(dmTile(b, peer).unread).toBe(false)
  expect(serverUnread(b, 'garden')).toBe(false)
  expect(badgePings(a)).toBe(badge)
  expect(unreadMentions(a)).toBe(mentions)
  expect(dmTile(a, peer)).toBe(tile)
  expect(dmsUnread(a)).toBe(true)
  expect(serverUnread(a, 'garden')).toBe(true)
  expect(scans).toBe(before)
  expect(
    dmsUnread({ ...a, notifyPrefs: setMute(EMPTY_NOTIFY, { kind: 'dm', id: 5 }, 'forever') })
  ).toBe(false)
  expect(badgePings({ ...a, reads: { c1: { ...reads.c1, lastRead: 12 } } })).toEqual({})
})

test('indexed counts match the visible DM, friend, thread, group and server pings', () => {
  const s = state({
    pings: {
      friends: ping('friends', 3),
      d1: ping('d1', 1),
      t11: { ...ping('d1', 1), ids: [123] },
      c3: ping('c3', 2, 'a'),
      t17: ping('c3', 4, 'a'),
      c4: ping('c4', 8, 'b'),
    },
    groupPings: { c3: { server: 'a', items: [{ message_id: 20, kinds: ['role'] }] } },
  })
  for (const state of [
    s,
    { ...s, notifyPrefs: setLevel(EMPTY_NOTIFY, { kind: 'server', name: 'a' }, 'nothing') },
  ]) {
    const shown = badgePings(state)
    expect(allPings(state)).toBe(totalPings(shown))
    expect(dmPingCount(state)).toBe(dmPings(shown) + scopePings(shown, 'friends'))
    for (const scope of ['friends', 'd1', 'c3', 'c4', 'missing'])
      expect(scopePingCount(state, scope)).toBe(scopePings(shown, scope))
    for (const name of ['a', 'b', 'missing'])
      expect(serverPingCount(state, name)).toBe(serverPings(shown, name))
  }
})

describe('the DM tile count', () => {
  const pings = {
    d5: ping('d5', 2),
    friends: ping('friends', 1),
    c3: ping('c3', 4, 'lounge'),
  }

  test('instance DM and friend pings, without server pings', () => {
    expect(dmTile(state({ pings }), { rooms: {}, contacts: [] }).pings).toBe(3)
  })

  test('adds the pings of P2P conversations with listed contacts', () => {
    const p2p = {
      rooms: { r1: room('r1', 'ann', 2), r2: room('r2', 'bea', 5) },
      contacts: [contact('ann'), contact('bea', 'blocked')],
    }
    expect(dmTile(state({ pings }), p2p).pings).toBe(5)
  })

  test('a P2P conversation set to Nothing does not count', () => {
    const p2p = { rooms: { r1: room('r1', 'ann', 2) }, contacts: [contact('ann')] }
    expect(dmTile(state({ pings, notifyPrefs: quiet('r1') }), p2p).pings).toBe(3)
  })
})

describe('the DM tile dot', () => {
  const none = { rooms: {}, contacts: [] }

  test('off with nothing unread anywhere', () => {
    expect(dmTile(state(), none).unread).toBe(false)
  })

  test('on for an unread instance DM', () => {
    expect(dmTile(state({ reads: { d5: { lastRead: 1, latest: 3 } } }), none).unread).toBe(true)
  })

  test('on for an unread P2P conversation with a listed contact only', () => {
    const listed = { rooms: { r1: room('r1', 'ann', 0, 2) }, contacts: [contact('ann')] }
    const unlisted = {
      rooms: { r1: room('r1', 'ann', 0, 2) },
      contacts: [contact('ann', 'outgoing')],
    }
    expect(dmTile(state(), listed).unread).toBe(true)
    expect(dmTile(state(), unlisted).unread).toBe(false)
  })
})

describe('the DM tile counts', () => {
  const p2p = {
    rooms: { r1: room('r1', 'ann', 2, 1) },
    contacts: [contact('ann')],
  }
  const pings = { d5: ping('d5', 2) }

  test('are computed once while what they count stays the same', () => {
    const s = state({ pings })
    const tile = dmTile(s, p2p)
    expect(tile).toEqual({ pings: 4, unread: true })
    expect(dmTile({ ...s, rtcTick: s.rtcTick + 1 }, p2p)).toBe(tile)
    expect(dmTile({ ...s, toast: { id: 1, text: 'Saved' } }, { ...p2p })).toBe(tile)
  })

  test('are computed again when the pings, reads, settings or P2P conversations change', () => {
    const s = state({ pings })
    const tile = dmTile(s, p2p)
    expect(dmTile(s, { ...p2p, rooms: { ...p2p.rooms } })).not.toBe(tile)
    expect(dmTile(s, { ...p2p, contacts: [...p2p.contacts] })).not.toBe(tile)
    expect(dmTile({ ...s, pings: { ...pings } }, p2p)).not.toBe(tile)
    expect(dmTile({ ...s, reads: {} }, p2p)).not.toBe(tile)
    expect(dmTile({ ...s, notifyPrefs: quiet('r1') }, p2p)).toEqual({ pings: 2, unread: true })
  })
})

describe('the P2P tile count', () => {
  const base = { contacts: [], serverInvites: [], coOwnerAsks: [], transferAsks: [] }

  test('zero with nothing waiting', () => {
    expect(p2pTileCount(base)).toBe(0)
  })

  test('message requests, server invites and asks, and no conversation pings', () => {
    expect(
      p2pTileCount({
        contacts: [contact('ann', 'incoming'), contact('bea'), contact('cy', 'incoming')],
        serverInvites: [{ room: 'r', name: 'Den', from: 'bea', at: 1 }],
        coOwnerAsks: [{ key: 'k', from: 'bea', name: 'Den' }],
        transferAsks: [
          { key: 't', kind: 'take', from: 'bea', room: 'r', to: 'me', name: 'Den' },
          { key: 'u', kind: 'cosign', from: 'bea', room: 's', to: 'me', name: 'Nook' },
        ],
      })
    ).toBe(6)
  })
})
