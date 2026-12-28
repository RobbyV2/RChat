import { expect, test } from 'bun:test'
import { railActivity } from '../client/rail_activity'
import { EMPTY_NOTIFY, pruneNotify, setLevel, setMute, setSuppress } from '../notify'
import { listedStore } from '../p2p/inbox_source'
import { me, serverDetail, summary, textChannel } from './fixtures'
import { testAccount } from './test_account'
import { createPeerFixture } from './peer_fixture'
import type { Contact } from '../p2p/contacts'
import type { RoomSummary } from '../p2p/app/store'

const contact: Contact = {
  ik: 'sam',
  name: 'Sam',
  petname: null,
  profile: null,
  certs: [],
  revocations: [],
  state: 'mutual',
  ignored: false,
  intros: [],
  verified: false,
  verifiedAt: null,
  warning: null,
  notice: null,
  host: 'elsewhere',
  added: 0,
  lastSeen: null,
}
const room: RoomSummary = {
  id: 'same-room',
  peer: 'sam',
  seq: 10,
  unread: 1,
  pings: 4,
  lastTs: 1,
  count: 1,
  bytes: 12,
  full: false,
  fullWhy: undefined,
  peerFull: false,
  gap: false,
}

test('typing skips every row, and a DM change only reads its owner', () => {
  const accounts = Array.from({ length: 8 }, (_, i) => testAccount('user' + i))
  const checked: number[] = []
  const source = railActivity(accounts, account => {
    checked.push(accounts.indexOf(account))
    return false
  })
  let events = 0
  const off = source.subscribe(() => events++)
  try {
    checked.length = 0
    const original = source.snapshot()
    const { store } = accounts[3]
    for (let n = 0; n < 25; n++) store.getState().setDraft('d1', 'draft ' + n)
    store.setState(s => ({
      me: { ...s.me!, display_name: 'New name' },
      settings: { ...s.settings },
      rtcTick: s.rtcTick + 1,
    }))
    expect(checked).toEqual([])
    expect(source.snapshot()).toBe(original)
    expect(events).toBe(0)

    const d1 = { scope: 'd1', server: null, bulk: 3, bulkUntil: 3, ids: [] }
    store.setState({ pings: { d1 } })
    expect(checked).toEqual([3])
    expect(events).toBe(1)
    expect(source.snapshot()[3].pings).toBe(3)
    expect(original[3].pings).toBe(0)
    expect(source.snapshot()[1]).toBe(original[1])
    store.setState({ pings: { d1: { ...d1, lastMention: 3 } } })
    expect(source.snapshot()[3].mentioned).toBe(true)
    store.setState({ reads: { d1: { lastRead: 0, latest: 3 } } })
    expect(source.snapshot()[3].unread).toBe(true)
    store.setState({ notifyPrefs: setLevel(EMPTY_NOTIFY, { kind: 'dm', id: 1 }, 'nothing') })
    expect(source.snapshot()[3]).toMatchObject({ pings: 0, mentioned: false })
    expect(events).toBe(4)
    expect(checked).toEqual([3, 3, 3, 3])
  } finally {
    off()
  }
})

test('folded accounts react to group mentions, read marks, mute expiry, channels and membership', () => {
  const a = testAccount('alex')
  const source = railActivity([a], () => true)
  const off = source.subscribe(() => {})
  const target = () => source.snapshot()[0].serverTarget
  try {
    const reads = { c1: { server: 'garden', lastRead: 2, latest: 9 } }
    a.store.setState({ me: me('alex', { servers: [summary('garden')] }), reads })
    expect(target()).toBe('message')
    a.store.setState({
      groupPings: { c1: { server: 'garden', items: [{ message_id: 7, kinds: ['role'] }] } },
    })
    expect(target()).toBe('mention')
    a.store.setState({ reads: { c1: { ...reads.c1, lastRead: 7 } } })
    expect(target()).toBe('message')
    a.store.setState({ reads })
    expect(target()).toBe('mention')
    a.store.setState({ notifyPrefs: setSuppress(EMPTY_NOTIFY, 'garden', 'roles', true) })
    expect(target()).toBe('message')
    const expires = a.time.now() + 60000
    const muted = setMute(EMPTY_NOTIFY, { kind: 'server', name: 'garden' }, expires)
    a.store.setState({ notifyPrefs: muted })
    expect(target()).toBeUndefined()
    a.store.setState({ notifyPrefs: pruneNotify(muted, expires + 1) })
    expect(target()).toBe('mention')
    a.store.setState({ servers: { garden: serverDetail('garden') } })
    expect(target()).toBeUndefined()
    a.store.setState({
      servers: { garden: serverDetail('garden', { channels: [textChannel(1)] }) },
    })
    expect(target()).toBe('mention')
    a.store.setState({ me: me('alex') })
    expect(target()).toBeUndefined()
  } finally {
    off()
  }
})

test('a subscription catches up with changes, keeps stable rows and releases its handlers', () => {
  const a = testAccount('alex')
  const b = testAccount('blair')
  const source = railActivity([a, b])
  const reads = { d1: { lastRead: 0, latest: 2 } }
  a.store.setState({ reads })
  b.store.setState({ reads })
  let first = 0,
    second = 0
  const off = source.subscribe(() => first++)
  const other = source.subscribe(() => second++)
  try {
    expect([first, second]).toEqual([1, 0])
    expect(source.snapshot().map(r => r.unread)).toEqual([true, true])
    a.store.setState({ reads: {} })
    expect([first, second]).toEqual([2, 1])
    off()
    b.store.setState({ reads: {} })
    expect([first, second]).toEqual([2, 2])
  } finally {
    off()
    other()
  }
  const last = source.snapshot()
  a.store.setState({ reads })
  expect(source.snapshot()).toBe(last)
  source.subscribe(() => first++)()
  expect(first).toBe(3)
  expect(source.snapshot()[0].unread).toBe(true)
})

test('same-named rooms contribute once per owner and identity, while an instance DM is counted once per account', () => {
  const a = testAccount('alex', 'https://rail-alpha.test')
  const b = testAccount('alex', 'https://rail-beta.test')
  const alpha = createPeerFixture(a, 'alex')
  const beta = createPeerFixture(b, 'alex')
  const source = railActivity([a, b])
  const off = source.subscribe(() => {})
  try {
    const work = a.identities.add('work')
    for (const app of [alpha, work, beta])
      app.useP2p.setState({
        account: 'alex',
        enabled: true,
        contacts: [contact],
        rooms: { [room.id]: room },
      })
    a.store.setState({
      pings: { d10: { scope: 'd10', server: null, bulk: 2, bulkUntil: 20, ids: [] } },
    })
    expect(source.snapshot().map(s => [s.pings, s.unread, s.peers.length])).toEqual([
      [10, true, 2],
      [4, true, 1],
    ])
    work.useP2p.setState({ contacts: [] })
    expect(source.snapshot().map(s => s.pings)).toEqual([6, 4])
    b.store.setState(s => ({ settings: { ...s.settings, p2p: false } }))
    expect(source.snapshot().map(s => s.pings)).toEqual([6, 0])
  } finally {
    off()
  }
})

test('peer drafts are ignored but peer metadata, counts and the matching account stay live', () => {
  const a = testAccount('alex', 'https://rail-owner.test')
  const b = testAccount('bea', 'https://rail-neighbor.test')
  const app = createPeerFixture(a, 'alex')
  const loaded = {}
  app.useP2p.setState({
    account: 'alex',
    enabled: true,
    contacts: [contact],
    rooms: { [room.id]: room },
    countsLoaded: loaded,
  })
  const listed = listedStore(app)
  const checks: string[] = []
  const source = railActivity([a, b], owner => {
    checks.push(owner.conn.origin)
    return false
  })
  const off = source.subscribe(() => {})
  const row = () => source.snapshot()[0]
  try {
    checks.length = 0
    app.useP2p.setState({ drafts: { dm: 'hello' }, typing: { dm: ['sam'] }, presence: {} })
    listed.setState({ by: new Map() })
    expect(checks).toEqual([])
    expect(row()).toMatchObject({ pings: 4, unread: true, mentioned: false })

    listed.setState({ loaded, mentions: new Set([room.id]) })
    expect(row().mentioned).toBe(true)
    listed.setState({ loaded: null })
    expect(row().mentioned).toBe(false)
    listed.setState({ loaded })
    expect(row().mentioned).toBe(true)
    app.useP2p.setState({ countsLoaded: {} })
    expect(row().mentioned).toBe(false)
    app.useP2p.setState({ rooms: {} })
    expect(row()).toMatchObject({ pings: 0, unread: false })
    app.useP2p.setState({ name: 'Work', ik: 'key', enabled: false })
    expect(row().peers[0]).toMatchObject({ name: 'Work', ik: 'key', enabled: false })
    app.useP2p.setState({ account: null })
    expect(row().peers).toHaveLength(0)
    app.useP2p.setState({ account: 'alex' })
    expect(row().peers).toHaveLength(1)

    a.store.setState({ guest: true })
    expect(row().peers).toHaveLength(0)
    expect(row().p2pAvailable).toBe(false)
    expect(new Set(checks)).toEqual(new Set([a.conn.origin]))
    checks.length = 0
    app.useP2p.setState({ name: 'Offline change' })
    expect(checks).toEqual([])
    a.store.setState({ guest: false })
    expect(row().peers[0].name).toBe('Offline change')

    a.store.setState({ me: me('new-user') })
    expect(row().peers).toHaveLength(0)
    a.identities.setAccount('new-user')
    const replacement = a.identities.get()!
    replacement.useP2p.setState({ account: 'new-user', name: 'New identity' })
    expect(row().peers[0].app).toBe(replacement)
    checks.length = 0
    app.useP2p.setState({ name: 'Old identity' })
    listed.setState({ mentions: new Set() })
    expect(checks).toEqual([])
  } finally {
    off()
  }
})
