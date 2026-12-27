import { expect, test } from 'bun:test'
import type { AccountSession } from '../client/session'
import { flush, ManualTime } from '../clock'
import { wakuAccounts, type WakuNode } from '../waku/relay'

const today = '/rchat/1/m-01234567-3/proto'
const yesterday = '/rchat/1/m-abcdef01-2/proto'

// Opaque test bytes. The real frame parser and sender checks live in
// crates/mesh. Here the parser and reader recognize only fixture inputs.
function frame(id: number, old = false) {
  const payload = new Uint8Array(48)
  payload[0] = 0x61
  payload[1] = old ? 2 : 1
  payload[47] = id
  return payload
}

function fixture() {
  const time = new ManualTime(1_767_225_600_000 + 3 * 86_400_000)
  const session = new AbortController()
  const consent = new AbortController()
  const grant = new AbortController()
  const state = {
    instance: { id: 'site' },
    me: { username: 'ann' },
    token: {},
    guest: false,
    settings: { p2p: true },
    e2ee: { device: { shared: false } },
  }
  const changes = new Set<() => void>()
  const account = {
    id: 'ann@site',
    mode: 'shown',
    time,
    lifetime: { sessionMark: () => session.signal },
    store: {
      getState: () => state,
      subscribe: (fn: () => void) => {
        changes.add(fn)
        return () => changes.delete(fn)
      },
    },
  } as unknown as AccountSession

  const auth = { approved: true, member: true }
  const sent: [string, Uint8Array][] = []
  const received: Uint8Array[] = []
  const filters: {
    topics: readonly string[]
    signal: AbortSignal
    deliver: (topic: string, frame: Uint8Array) => void
  }[] = []
  const node: WakuNode = {
    session: session.signal,
    revoked: grant.signal,
    expiresAt: time.now() + 3_600_000,
    cluster: 66,
    authorized: () => auth.approved,
    async filter(topics, deliver, signal) {
      filters.push({ topics, deliver, signal })
      return true
    },
    async lightpush(topic, payload) {
      sent.push([topic, payload])
      return true
    },
  }
  const waku = wakuAccounts()
  const scope = {
    account,
    relay: true as const,
    signal: consent.signal,
    topics: [today, yesterday],
    accepts: (bytes: Uint8Array) =>
      auth.member && bytes[47] !== 0 ? (bytes[1] === 1 ? today : yesterday) : undefined,
    receive: (bytes: Uint8Array) => {
      received.push(bytes)
    },
  }
  const bind = () => waku.bindWakuNode(account, node)
  return {
    ...waku,
    account,
    bind,
    node,
    session,
    consent,
    grant,
    scope,
    time,
    auth,
    state,
    changes,
    filters,
    received,
    sent,
  }
}

test('a guest, unapproved provider, stale grant or public network never opens a filter', async () => {
  const f = fixture()
  expect(await f.openWakuMesh(f.scope)).toBeNull()
  const now = f.time.now()
  for (const invalid of [
    { cluster: 1 },
    { cluster: NaN },
    { expiresAt: now },
    { expiresAt: now + 3_600_001 },
    { session: new AbortController().signal },
    { revoked: AbortSignal.abort() },
  ])
    expect(f.bindWakuNode(f.account, { ...f.node, ...invalid })).toBeNull()
  f.auth.approved = false
  expect(f.bind()).toBeNull()
  f.auth.approved = true
  f.state.guest = true
  expect(f.bind()).toBeNull()
  f.state.guest = false
  f.state.settings.p2p = false
  expect(f.bind()).toBeNull()
  f.state.settings.p2p = true
  f.state.e2ee.device.shared = true
  expect(f.bind()).toBeNull()
  expect(f.filters).toHaveLength(0)
  expect(f.time.pending).toBe(0)
})

test('no automatic relay, no cross-account reuse, no unscoped subscription', async () => {
  const f = fixture()
  f.bind()
  expect(f.wakuMeshAvailable(f.account)).toBe(true)
  expect(f.wakuMeshAvailable(fixture().account)).toBe(false)
  expect(await f.openWakuMesh({ ...f.scope, relay: false as true })).toBeNull()
  for (const topic of [
    '/rchat/1/x-0123456789abcdef/proto',
    '/rchat/1/r-0123456789abcdef/proto',
    '/rchat/1/m-01234567-4/proto',
    '/rchat/1/m-01234567-1/proto',
    '/rchat/1/m-01234567-03/proto',
    today + '/extra',
  ])
    expect(await f.openWakuMesh({ ...f.scope, topics: [today, topic] })).toBeNull()
  expect(f.filters).toHaveLength(0)
  expect(f.sent).toHaveLength(0)
})

test('the signed-in scope verifies both directions, copies bytes, matches routes and suppresses echoes', async () => {
  const f = fixture()
  f.bind()
  const mesh = (await f.openWakuMesh(f.scope))!
  const filter = f.filters[0]
  expect(filter.topics).toEqual([today, yesterday])
  const radio = frame(9, true)
  const pending = mesh.publish(radio)
  radio.fill(0)
  expect(await pending).toBe(true)
  expect(f.sent).toEqual([[yesterday, frame(9, true)]])
  const hosted = frame(11)
  hosted[0] = 0x41
  for (const invalid of [frame(0), hosted, new Uint8Array(220), frame(9, true)]) {
    expect(await mesh.publish(invalid)).toBe(false)
    filter.deliver(invalid[1] === 2 ? yesterday : today, invalid)
  }
  filter.deliver(yesterday, frame(12))
  filter.deliver(today, frame(12))
  filter.deliver(today, frame(12))
  expect(await mesh.publish(frame(12))).toBe(false)
  f.auth.member = false
  filter.deliver(today, frame(13))
  expect(await mesh.publish(frame(14))).toBe(false)
  expect(f.received).toEqual([frame(12)])
  expect(f.sent).toHaveLength(1)
})

test('sign-out, opt-out, lost approval, superseded node and expiry stop all callbacks', async () => {
  for (const event of ['session', 'consent', 'grant', 'account', 'replace', 'expiry', 'close']) {
    const f = fixture()
    const detach = f.bind()!
    const mesh = (await f.openWakuMesh(f.scope))!
    if (event === 'expiry') f.time.advance(3_600_000)
    else if (event === 'replace') f.bind()
    else if (event === 'account') {
      f.state.guest = true
      for (const notify of f.changes) notify()
    } else if (event === 'close') mesh.close()
    else if (event === 'session' || event === 'consent' || event === 'grant') f[event].abort()
    expect(f.filters[0].signal.aborted).toBe(true)
    f.filters[0].deliver(today, frame(1))
    expect(await mesh.publish(frame(1))).toBe(false)
    expect(f.received).toHaveLength(0)
    expect(f.sent).toHaveLength(0)
    detach()
    if (event === 'replace') expect(f.wakuMeshAvailable(f.account)).toBe(true)
    else expect(f.time.pending).toBe(0)
  }
})

test('filter setup and Lightpush fail closed, failed sends are retryable within the account budget', async () => {
  const f = fixture()
  const open = f.node.filter
  f.node.filter = async () => {
    throw new Error('unavailable')
  }
  f.bind()
  expect(await f.openWakuMesh(f.scope)).toBeNull()
  f.node.filter = open
  const mesh = (await f.openWakuMesh(f.scope))!
  const other = (await f.openWakuMesh(f.scope))!
  const push = f.node.lightpush
  f.node.lightpush = async () => false
  expect(await mesh.publish(frame(1))).toBe(false)
  f.node.lightpush = push
  for (let i = 1; i <= 59; i++) expect(await mesh.publish(frame(i))).toBe(true)
  expect(await other.publish(frame(60))).toBe(false)
  f.time.advance(60_000)
  expect(await other.publish(frame(60))).toBe(true)
})

test('a slow filter finishing after scope cancellation cannot publish or deliver', async () => {
  const f = fixture()
  const open = f.node.filter
  let finish = () => {}
  f.node.filter = async (...args) => {
    await open(...args)
    return new Promise<boolean>(resolve => {
      finish = () => resolve(true)
    })
  }
  f.bind()
  const pending = f.openWakuMesh(f.scope)
  await flush()
  f.consent.abort()
  finish()
  expect(await pending).toBeNull()
  f.filters[0].deliver(today, frame(1))
  expect(f.received).toHaveLength(0)
})

test('the topic of the authenticated reader carries the original frame between two opted-in scopes', async () => {
  const a = fixture()
  const b = fixture()
  const relay = wakuAccounts()
  const accepts = (bytes: Uint8Array) => {
    if (!bytes[47]) return undefined
    const topic = bytes[1] === 1 ? today : yesterday
    bytes.fill(0)
    return topic
  }
  const publish = a.node.lightpush
  a.node.lightpush = async (topic, bytes, signal) => {
    b.filters[0].deliver(topic, bytes)
    return publish(topic, bytes, signal)
  }
  relay.bindWakuNode(a.account, { ...a.node, cluster: 0 })
  relay.bindWakuNode(b.account, { ...b.node, cluster: 0 })
  const fromRadio = (await relay.openWakuMesh({ ...a.scope, accepts }))!
  const toRoom = (await relay.openWakuMesh({ ...b.scope, accepts }))!
  expect(await fromRadio.publish(frame(8))).toBe(true)
  expect(b.received).toEqual([frame(8)])
  expect(await toRoom.publish(frame(8))).toBe(false)
  expect(b.sent).toHaveLength(0)
  b.consent.abort()
  await fromRadio.publish(frame(9))
  expect(b.received).toEqual([frame(8)])
})

test('a stale authorization and a UTC day change retire filters and cancel outstanding pushes', async () => {
  for (const rollover of [true, false]) {
    const f = fixture()
    f.time.set(f.time.now() + 86_400_000 - 1000)
    f.node.lightpush = () => new Promise(() => {})
    f.bindWakuNode(f.account, { ...f.node, expiresAt: f.time.now() + 60_000 })
    const mesh = (await f.openWakuMesh(f.scope))!
    const result = mesh.publish(frame(1))
    if (rollover) f.time.advance(1000)
    else {
      f.auth.approved = false
      expect(f.wakuMeshAvailable(f.account)).toBe(false)
    }
    expect(f.filters[0].signal.aborted).toBe(true)
    expect(await result).toBe(false)
  }
})
