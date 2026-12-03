import { expect, test } from 'bun:test'
import { isUnsupported, unsupported } from '../place/feature'
import { defineHolderFeature, featureOf, HostedAccount, P2pIdentity } from '../place/holder'
import { unreadPlaces } from '../place/unread_places'
import type { Channel } from '../types'
import { me, serverDetail } from './fixtures'
import { createPeerFixture, peerServerView } from './peer_fixture'
import { testAccount } from './test_account'

const joined = (name: string) => ({
  name,
  display_name: name,
  creator: null,
  is_admin: false,
  banner_color: null,
  icon_image: null,
  icon_kind: 'identicon' as const,
  name_color: null,
  profiles_mode: 'all' as const,
  timed_out_remaining: null,
  timed_out_until: null,
})

test('an account and an identity are each one holder, with a side of their own', () => {
  const account = testAccount('ann')
  const app = createPeerFixture(account, 'ann')
  let built = 0
  const whose = defineHolderFeature<{ of: string }>('whose', {
    hostedAccount: () => ({ of: `account ${(built += 1)}` }),
    p2pIdentity: () => unsupported('Identities have none.'),
  })
  expect(HostedAccount.of(account)).toBe(HostedAccount.of(account))
  expect(P2pIdentity.of(app)).toBe(P2pIdentity.of(app))
  expect(P2pIdentity.of(app).account).toBe(account)
  expect(featureOf(whose, HostedAccount.of(account))).toEqual({ of: 'account 1' })
  expect(featureOf(whose, HostedAccount.of(account))).toEqual({ of: 'account 1' })
  const theirs = featureOf(whose, P2pIdentity.of(app))
  expect(isUnsupported(theirs) && theirs.line).toBe('Identities have none.')
  expect(featureOf(whose, HostedAccount.of(testAccount('bob')))).toEqual({ of: 'account 2' })
})

test('an account lists its servers and DMs with something unread', () => {
  const account = testAccount('ann')
  const calls: string[] = []
  account.store.setState({
    me: me('ann', { servers: [joined('harbor'), joined('quiet')] }),
    servers: {
      harbor: serverDetail('harbor', {
        channels: [{ id: 1, name: 'general', kind: 'text' } as Channel],
      }),
    },
    readsReady: true,
    reads: {
      c1: { lastRead: 1, latest: 2, server: 'harbor' },
      d7: { lastRead: 1, latest: 2 },
    },
    pings: { c1: { scope: 'c1', server: 'harbor', bulk: 2, bulkUntil: 0, ids: [] } },
    openLastDm: () => void calls.push('open'),
    markDmsRead: async () => void calls.push('read'),
    askMarkAllRead: () => void calls.push('all'),
  } as never)
  const unread = featureOf(unreadPlaces, HostedAccount.of(account))
  if (isUnsupported(unread)) throw new Error(unread.line)
  const state = unread.state.get()
  expect(unread.state.get()).toBe(state)
  expect(state.ready).toBe(true)
  expect(state.direct).toEqual({ unread: true, pings: 0 })
  expect(state.servers.map(r => [r.place.kind, r.place.id, r.pings, r.channels])).toEqual([
    ['hostedServer', state.servers[0]?.place.id ?? '', 2, 1],
  ])
  expect(state.servers[0]?.place.kind === 'hostedServer' && state.servers[0].place.server).toBe(
    'harbor'
  )
  expect([unread.direct.key, unread.direct.name, unread.direct.peer]).toEqual([
    'dms',
    'Direct messages',
    false,
  ])
  unread.direct.open()
  unread.direct.markRead()
  unread.markAll()
  expect(calls).toEqual(['open', 'read', 'all'])
})

test('an identity lists its rooms and conversations with something unread', () => {
  const account = testAccount('ann')
  const app = createPeerFixture(account, 'ann')
  const calls: string[] = []
  app.useP2p.setState({
    me: 'A',
    contacts: [
      {
        ik: 'B',
        name: 'Bob',
        petname: null,
        profile: null,
        certs: [],
        revocations: [],
        state: 'mutual',
        ignored: false,
        intros: [],
        verified: false,
        verifiedAt: null,
        added: 0,
      },
    ],
    rooms: { dm: { id: 'dm', peer: 'B', seq: 1, unread: 1, pings: 1, lastTs: 0 } },
    servers: {
      club: peerServerView('club', 'A', {
        channels: [{ id: 'general', name: 'general', kind: 'text' }],
        chans: { general: { unread: 3, pings: 0, readSeq: 0 } },
      } as never),
      still: peerServerView('still', 'A'),
    },
  } as never)
  Object.assign(app.p2p, { openHome: () => void calls.push('home') })
  Object.assign(app.p2pDm, { markAllRead: () => void calls.push('read') })
  const unread = featureOf(unreadPlaces, P2pIdentity.of(app))
  if (isUnsupported(unread)) throw new Error(unread.line)
  const state = unread.state.get()
  expect(unread.state.get()).toBe(state)
  expect(state.direct).toEqual({ unread: true, pings: 1 })
  expect(
    state.servers.map(r => [r.place.kind === 'p2pRoom' && r.place.room, r.pings, r.channels])
  ).toEqual([['club', 0, 1]])
  expect([unread.direct.key, unread.direct.name, unread.direct.peer]).toEqual([
    'p2p_dms',
    'P2P direct messages',
    true,
  ])
  unread.direct.open()
  unread.direct.markRead()
  expect(calls).toEqual(['home', 'read'])
})
