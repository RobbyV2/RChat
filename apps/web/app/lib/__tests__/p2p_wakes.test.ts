import { expect, test } from 'bun:test'
import { generateKeyPairSync } from 'node:crypto'
import vectors from '../../../../../assets/peer_wake_vectors.json'
import { publicPeerWake } from '../api/public'
import { b64u, randomBytes } from '../p2p/canonical'
import type { P2pStore } from '../p2p/db'
import { keyId, newKeyPair, signTagged, verifyTagged } from '../p2p/keys'
import type { P2pNode } from '../p2p/node'
import {
  PeerWakeRoutes,
  readPeerRoute,
  type WakeRequests,
  type PeerRoute,
} from '../p2p/wake_routes'
import { Secret } from '../secret'
import { markWakeRemoval, retryWakeRemoval, saveWakeReceipt } from '../p2p/wake_receipts'
import { ApiError } from '../api'
import { newPushDevice, savePushDevice } from '../push_device'
import { own } from './helpers/fixture'
import { memoryStorage } from './fixtures'
import type { Session } from '../p2p/session'
import type { InstanceInfo } from '../types'
import { testClock } from './helpers/test_clock'
import { testAccount } from './test_account'
import { P } from '../p2p/acl/rules'
import { Hub, ManualClock } from './p2p_net'
import { general, joinWithCode, makeMember, pump, type Member } from './p2p_server_net'

const home = 'https://home.example'
const relay = 'https://other.example'
const keys = () => {
  const pair = newKeyPair()
  return { pair, ik: keyId(pair.pk) }
}

function advertised(peer: ReturnType<typeof keys>, now: number, changes: Partial<PeerRoute> = {}) {
  const body = {
    v: 1 as const,
    ik: peer.ik,
    site: 'recipient-site',
    origin: relay,
    target: b64u(randomBytes(32)),
    until: now + 600,
    ...changes,
  }
  return { ...body, proof: signTagged(peer.pair.sk, 'rchat-push-route1\0', body) }
}

test('a peer route is signed by the intended recipient, names one origin, and expires', () => {
  const self = keys(),
    other = keys(),
    now = 1000
  const ok = advertised(other, now)
  expect(readPeerRoute(ok, other.ik, home, now)).toEqual(ok)
  expect(readPeerRoute(ok, self.ik, home, now)).toBeNull()
  for (const changed of [
    { origin: 'https://third.example' },
    { site: 'new-site' },
    { api_path: '/custom-api' },
    { target: b64u(randomBytes(32)) },
    { until: now + 2700 },
  ])
    expect(readPeerRoute({ ...ok, ...changed }, other.ik, home, now)).toBeNull()
  for (const origin of [
    'https://third.example/path',
    'https://127.0.0.1',
    'https://user@third.example',
    'http://public.example',
  ])
    expect(readPeerRoute(advertised(other, now, { origin }), other.ik, home, now)).toBeNull()
  const customized = advertised(other, now, { api_path: '/intranet/site-api' })
  expect(readPeerRoute(customized, other.ik, home, now)).toEqual(customized)
  for (const path of [
    '//external.example',
    '/panel/../api',
    '/api?key=value',
    '/api#page',
    '/api/',
  ]) {
    expect(
      readPeerRoute(advertised(other, now, { api_path: path }), other.ik, home, now)
    ).toBeNull()
  }
  expect(readPeerRoute(ok, other.ik, home, ok.until)).toBeNull()
  expect(
    readPeerRoute(advertised(other, now, { until: now + 30 * 86400 }), other.ik, home, now)
  ).toBeNull()
})

test('a local commit wakes the enrolled devices of an accepted peer even when a sibling is connected', async () => {
  const clock = testClock(1700000000000),
    now = Math.floor(clock.now() / 1000)
  const account = testAccount('web-account', home),
    author = keys(),
    friend = keys(),
    online = keys(),
    stranger = keys()
  const info = {
    id: 'home',
    public_url: home,
    features: {},
  } as unknown as InstanceInfo
  account.store.setState({
    token: Secret.of('private-session'),
    instance: info,
    settings: { ...account.store.getState().settings, p2p: true },
  })
  const names = new Set([friend.ik, online.ik]),
    cached = new Map([
      [friend.ik, advertised(friend, now)],
      [online.ik, advertised(online, now, { api_path: '/workspace/api' })],
    ])
  const n = {
    ik: author.ik,
    author: () => ({ ik: author.pair }),
    readySessions: (ik: string) => (ik === online.ik ? [{}] : []),
  } as unknown as P2pNode
  const db = {
    meta: async (slot: string) => [...cached].find(([identity]) => slot.endsWith(identity))?.[1],
  } as unknown as P2pStore
  const calls: Parameters<WakeRequests['nudge']>[] = []
  const w = new PeerWakeRoutes(account, n, db, () => names, {
    enroll: async () => {
      throw Error('sender has not opted in to receiving')
    },
    forget: async () => {},
    nudge: async (...args) => {
      calls.push(args)
    },
  })
  await Promise.all([w.notify([online.ik, stranger.ik, friend.ik]), w.notify([friend.ik])])
  expect(calls.length).toBe(2)
  expect(calls.map(([, req]) => req.target).sort()).toEqual(
    [...cached.values()].map(route => route.target).sort()
  )
  const [origin, request, signal, apiPath] = calls.find(call => call[3] === '/workspace/api')!,
    { proof, ...body } = request
  expect(origin).toBe(relay)
  expect(Object.keys(body).sort()).toEqual(['nonce', 'sender', 'site', 'target', 'ts'])
  expect(verifyTagged(author.ik, 'rchat-push-wake1\0', { v: 1, ...body }, proof)).toBe(true)
  const extra = {
    ...request,
    text: 'private chat',
    room: 'private room',
    account: 'private account',
  }
  await publicPeerWake(origin, extra, signal, apiPath).send(async (url, init) => {
    expect(url).toBe(relay + '/workspace/api/v1/push/peer_wake')
    expect(init?.credentials).toBe('omit')
    expect(init?.referrerPolicy).toBe('no-referrer')
    expect(init?.redirect).toBe('error')
    expect(JSON.parse(String(init?.body))).toEqual(request)
    return new Response(null, { status: 202 })
  })
  await clock.pass(16000)
  names.delete(friend.ik)
  await w.notify([friend.ik])
  expect(calls.length).toBe(2)
  w.dispose()
})

test('only an opted-in account device signs its own acceptance and advertises it to current peers', async () => {
  const descriptor = Object.getOwnPropertyDescriptor(globalThis, 'window')
  own(descriptor, old => {
    if (old) Object.defineProperty(globalThis, 'window', old)
    else Reflect.deleteProperty(globalThis, 'window')
  })
  Object.defineProperty(globalThis, 'window', {
    configurable: true,
    value: Object.assign(new EventTarget(), {
      location: new URL(home),
      localStorage: memoryStorage,
    }),
  })
  const clock = testClock(1700000000000),
    account = testAccount('device-wake', home)
  const mine = keys(),
    peer = keys(),
    removed = keys(),
    members = new Set([peer.ik, removed.ik])
  const info = {
    id: 'own-site',
    public_url: home,
    api_url: 'https://api.own-site.example/hosted/api/',
    features: { peer_wakes: true },
  } as unknown as InstanceInfo
  account.store.setState({
    token: Secret.of('receiver-session'),
    instance: info,
    settings: { ...account.store.getState().settings, p2p: true },
  })
  const ads: unknown[] = []
  const session = {
    remote: { ik: peer.ik },
    send: async (message: unknown) => {
      ads.push(message)
    },
  } as unknown as Session
  const n = {
    ik: mine.ik,
    moved: false,
    onChange: () => () => {},
    author: () => ({ ik: mine.pair }),
    readySessions: (ik: string) => (ik === peer.ik ? [session] : []),
  } as unknown as P2pNode
  const site = 'own-site',
    target = b64u(randomBytes(32)),
    certs: Parameters<WakeRequests['enroll']>[1][] = [],
    forgotten: string[] = []
  const w = own(
    new PeerWakeRoutes(account, n, {} as P2pStore, () => members, {
      enroll: async (device, body) => {
        certs.push(body)
        const { proof, ...signed } = body
        expect(
          verifyTagged(mine.ik, 'rchat-push-accept1\0', { v: 1, device, ...signed }, proof)
        ).toBe(true)
        return { site, target }
      },
      forget: async (_device, t) => {
        forgotten.push(t)
      },
      nudge: async () => {},
    }),
    value => value.dispose()
  )
  w.start()
  await clock.pass(250)
  expect(certs.length).toBe(0)
  const device = { ...newPushDevice(), enabled: true }
  savePushDevice(home, 'device-wake', device)
  await clock.pass(250)
  expect(certs[0].senders).toEqual([...members].sort())
  const sent = ads[0] as { t: string; route: PeerRoute }
  expect(sent.t).toBe('peer_wake_route')
  expect(sent.route.origin).toBe('https://api.own-site.example')
  expect(sent.route.api_path).toBe('/hosted/api')
  expect(readPeerRoute(sent.route, mine.ik, home, Math.floor(clock.now() / 1000))?.target).toBe(
    target
  )
  expect(JSON.stringify(sent).includes('device-wake')).toBe(false)
  members.delete(removed.ik)
  // Busy presence events cannot keep an old contact on the server's roster indefinitely.
  for (let tick = 0; tick < 5; tick++) {
    w.refresh()
    await clock.pass(40)
  }
  expect(certs[1].senders).toEqual([peer.ik])
  expect(certs[1].ts > certs[0].ts).toBe(true)
  // Generate real Ed25519 public keys quickly with the platform implementation.
  while (members.size < 4098) {
    const { publicKey } = generateKeyPairSync('ed25519')
    members.add(b64u(publicKey.export({ type: 'spki', format: 'der' }).subarray(-32)))
  }
  w.refresh()
  await clock.pass(250)
  expect(certs[2].senders.length).toBe(4096)
  expect(certs[2].append_to).toBeUndefined()
  expect(certs[3].append_to).toBe(certs[2].ts)
  expect([...certs[2].senders, ...certs[3].senders]).toEqual([...members].sort())
  account.store.getState().setNotifyKind('p2p_wakes', false)
  await clock.pass(250)
  expect(forgotten).toEqual([target])
})

test('erasing a stopped identity retries its own device withdrawal across a reload and an offline site', async () => {
  const clock = testClock(1_700_000_000_000)
  const username = 'retired-profile'
  const account = testAccount(username, home)
  const device = newPushDevice().id
  const first = b64u(randomBytes(32))
  const other = b64u(randomBytes(32))
  const until = Math.floor(clock.now() / 1000) + 100
  saveWakeReceipt(home, username, 'work', device, first, until)
  saveWakeReceipt(home, username, 'main', device, other, until)
  saveWakeReceipt(relay, username, 'work', device, other, until)
  saveWakeReceipt(home, 'another-account', 'work', device, other, until)
  expect(markWakeRemoval(account, username, 'work').size).toBe(1)
  const forgotten: string[] = []
  const offline = async (_id: string, target: string) => {
    forgotten.push(target)
    throw new Error('Site offline')
  }
  await retryWakeRemoval(account, username, offline)
  expect(forgotten).toEqual([first])
  const reloaded = testAccount(username, home)
  const forget = async (id: string, target: string) => {
    expect(id).toBe(device)
    forgotten.push(target)
    throw new ApiError('Route already removed', 404)
  }
  await retryWakeRemoval(reloaded, username, forget)
  await retryWakeRemoval(reloaded, username, forget)
  await retryWakeRemoval(testAccount(username, relay), username, forget)
  await retryWakeRemoval(testAccount('another-account', home), 'another-account', forget)
  expect(forgotten).toEqual([first, first])
  expect(markWakeRemoval(reloaded, username, 'main').size).toBe(1)
  await clock.pass(101000)
  await retryWakeRemoval(reloaded, username, forget)
  expect(forgotten).toEqual([first, first])
})

test('removing the identity during its first enrollment withdraws the accepted address after the node closes', async () => {
  const clock = testClock(1_700_000_000_000)
  const username = 'removing-enrollment'
  const account = testAccount(username, home)
  const owner = keys()
  const site = 'owned-site'
  const target = b64u(randomBytes(32))
  const device = { ...newPushDevice(), enabled: true }
  savePushDevice(home, username, device)
  account.store.setState({
    token: Secret.of('signed-in'),
    instance: {
      id: site,
      public_url: home,
      features: { peer_wakes: true },
    } as unknown as InstanceInfo,
    settings: { ...account.store.getState().settings, p2p: true },
  })
  let started = false
  const pending = Promise.withResolvers<{ site: string; target: string }>()
  const retired: string[] = []
  const node = {
    ik: owner.ik,
    author: () => ({ ik: owner.pair }),
    onChange: () => () => {},
    readySessions: () => [],
  } as unknown as P2pNode
  const wakes = new PeerWakeRoutes(
    account,
    node,
    {} as P2pStore,
    () => [],
    {
      enroll: async () => {
        started = true
        return pending.promise
      },
      forget: async (id, target) => {
        expect(id).toBe(device.id)
        retired.push(target)
      },
      nudge: async () => {},
    },
    'new'
  )
  wakes.start()
  await clock.pass(250)
  expect(started).toBe(true)
  const removed = wakes.withdraw(true)
  wakes.dispose()
  pending.resolve({ site, target })
  await removed
  expect(retired).toEqual([target])
  expect(markWakeRemoval(account, username, 'new').size).toBe(0)
})

test('client verification reads the shared enrollment, route and wake examples', () => {
  expect(
    verifyTagged(
      vectors.enrollment.body.ik,
      'rchat-push-accept1\0',
      vectors.enrollment.body,
      vectors.enrollment.proof
    )
  ).toBe(true)
  expect(
    readPeerRoute(
      { ...vectors.route.body, proof: vectors.route.proof },
      vectors.route.body.ik,
      home,
      1790000000
    )?.site
  ).toBe(vectors.route.body.site)
  expect(
    verifyTagged(
      vectors.wake.body.sender,
      'rchat-push-wake1\0',
      vectors.wake.body,
      vectors.wake.proof
    )
  ).toBe(true)
})

test('a room without advertised devices uses one indexed lookup and skips membership scans', async () => {
  const account = testAccount('empty-room', home)
  account.store.setState({ settings: { ...account.store.getState().settings, p2p: true } })
  let lookups = 0
  let scanned = 0
  const store = {
    db: {
      getAllKeys: async (name: string, range: IDBKeyRange) => {
        lookups++
        expect(name).toBe('meta')
        expect(range.includes('peer_wake_route:device')).toBe(true)
        expect(range.includes('other')).toBe(false)
        return []
      },
    },
  } as unknown as P2pStore
  const wakes = new PeerWakeRoutes(
    account,
    {} as P2pNode,
    store,
    () => {
      scanned++
      return []
    },
    {} as WakeRequests
  )
  await wakes.notifyRoom(() => {
    scanned++
    return []
  })
  expect(lookups).toBe(1)
  expect(scanned).toBe(0)
  wakes.dispose()
})
test('committed P2P DMs and channel posts wake only their eligible peers', async () => {
  const clock = new ManualClock()
  const net = new Hub()
  const direct: string[] = []
  const roomWakes: string[][] = []
  const alice: Member = await makeMember(net, 'Alice', clock, {
    dms: { onOwnMessage: peer => direct.push(peer) },
    servers: { onOwnMessage: (room, ch) => roomWakes.push(alice.servers.wakePeers(room, ch)) },
  })
  const bob = await makeMember(net, 'Bob', clock)
  await alice.node.addContact(await bob.node.myCard())
  await pump(clock, () => bob.node.contact(alice.node.ik)?.state === 'incoming', 'contact request')
  await bob.node.accept(alice.node.ik)
  await pump(clock, () => alice.node.contact(bob.node.ik)?.state === 'mutual', 'contact acceptance')
  const conversation = await alice.dms.open(bob.node.ik)
  const writer = await alice.dms.room(conversation.id)
  const sent = await alice.dms.send(writer, { body: 'One message' })
  await alice.dms.edit(writer, sent, 'One edit')
  expect(direct).toEqual([bob.node.ik])
  const room = await alice.servers.create('Room')
  await joinWithCode(clock, alice, room, bob)
  const open = general(alice, room)
  expect(alice.servers.wakePeers(room, open, new Set())).toEqual([])
  expect(alice.servers.wakePeers(room, open, new Set([bob.node.ik]))).toEqual([bob.node.ik])
  const closed = await alice.servers.addChannel(room, 'Private', { restrictView: true })
  const post = await alice.servers.messages.send(room, { ch: open, body: 'General message' })
  await alice.servers.messages.edit(room, post, 'General edit')
  await alice.servers.messages.send(room, { ch: closed, body: 'Private message' })
  await alice.servers.setOverwrite(room, closed, 'u:' + bob.node.ik, P.ViewChannel, 0)
  await alice.servers.messages.send(room, { ch: closed, body: 'Allowed message' })
  expect(roomWakes).toEqual([[bob.node.ik], [], [bob.node.ik]])
}, 30_000)

test('removing a saved profile calls its signed-in wake endpoint even when its node is stopped', async () => {
  const username = 'removed-without-node'
  const account = testAccount(username, home)
  const target = b64u(randomBytes(32))
  const device = newPushDevice().id
  const until = Math.floor(account.time.now() / 1000) + 180
  saveWakeReceipt(home, username, 'archives', device, target, until)
  account.store.setState({ token: Secret.of('removal-session') })
  let request: unknown
  const completed = Promise.withResolvers<void>()
  account.api.call = (async (op: { method: string }, args: { path?: object }) => {
    request = [op.method, args.path]
    completed.resolve()
    return { ok: true }
  }) as typeof account.api.call
  account.identities.dataRemoved(username, 'archives')
  await completed.promise
  expect(request).toEqual(['DELETE', { device, target }])
})
