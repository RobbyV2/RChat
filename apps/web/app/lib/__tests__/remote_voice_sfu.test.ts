import { expect, test } from 'bun:test'
import { HolderSfu } from '../remote/voice_sfu'
import { drain } from './fixtures'
import { own } from './helpers/fixture'
import { testClock } from './helpers/test_clock'
import { testAccount } from './test_account'

const room = { host: 'holder.example', server: 'club', channel: 12 }
const target = { channelId: room.channel }
const ready = { type: 'voice_sfu', ready: true, channel_id: room.channel, server: room.server }
const offer = 'v=0\r\na=candidate:1 1 udp 1 192.0.2.2 4000 typ relay raddr 0.0.0.0 rport 0\r\n'

function fixture(sdp = offer) {
  const clock = testClock()
  const account = testAccount('alice')
  account.store.setState(s => ({ settings: { ...s.settings, sfu: true } }))
  const selected: RTCConfiguration = {
    iceTransportPolicy: 'relay',
    iceServers: [{ urls: 'turn:my.example', username: 'ice-name', credential: 'never-relay-this' }],
  }
  const peers: Connection[] = []
  class Connection {
    connectionState = 'connected'
    signalingState = 'stable'
    localDescription = { sdp }
    remote: string[] = []
    constructor(public config: RTCConfiguration) {
      peers.push(this)
    }
    addTransceiver() {
      return { sender: { replaceTrack: async () => {} }, receiver: { track: {} }, mid: '1' }
    }
    getReceivers() {
      return []
    }
    async createOffer() {
      return { type: 'offer', sdp }
    }
    async setLocalDescription() {}
    async setRemoteDescription(description: { sdp: string }) {
      this.remote.push(description.sdp)
    }
    close() {
      this.connectionState = 'closed'
    }
  }
  const globals = globalThis as { RTCPeerConnection?: unknown }
  own(globals.RTCPeerConnection, value => {
    globals.RTCPeerConnection = value
  })
  globals.RTCPeerConnection = Connection
  const sent: Record<string, unknown>[] = []
  const roster: string[] = []
  let current = true
  let changes = 0
  let ended = 0
  const plan = own(
    new HolderSfu(
      account,
      room,
      () => current,
      () => selected,
      frame => sent.push(frame),
      () => {
        changes++
      }
    ),
    p => p.reset()
  )
  const events = {
    track: () => {},
    gone: () => {},
    ended: () => {
      ended++
    },
    peer: (user: string) => {
      roster.push(user)
    },
  }
  const open = () => {
    const link = plan.open(target, events)
    const mic = { kind: 'audio', stop: () => {} } as MediaStreamTrack
    const joined = link.join(mic)
    return { link, joined }
  }
  const receive = (link: unknown, frame: Record<string, unknown>) =>
    plan.heard({ type: 'voice_sfu', channel_id: 12, server: 'club', link, frame })
  return {
    clock,
    account,
    selected,
    peers,
    sent,
    plan,
    open,
    receive,
    roster,
    detach: () => {
      current = false
    },
    changes: () => changes,
    ended: () => ended,
  }
}

test('the holder advertises media only on a joined channel, subject to the home switch', () => {
  const { plan, changes, account, detach } = fixture()
  expect(plan.offered(target)).toBe(false)
  plan.heard({ ...ready, channel_id: 13 })
  plan.heard({ ...ready, server: 'elsewhere' })
  expect(changes()).toBe(0)
  plan.heard(ready)
  expect(changes()).toBe(1)
  expect(plan.offered(target)).toBe(true)
  expect(plan.offered({ channelId: 13 })).toBe(false)
  expect(plan.offered({ dmId: 12 })).toBe(false)
  account.store.setState(s => ({ settings: { ...s.settings, sfu: false } }))
  expect(plan.offered(target)).toBe(false)
  account.store.setState(s => ({ settings: { ...s.settings, sfu: true } }))
  detach()
  expect(plan.offered(target)).toBe(false)
})

test('SfuClient joins and renegotiates through only the seat stream with local relay ICE', async () => {
  const { plan, open, receive, sent, peers, selected, clock, ended, roster } = fixture()
  plan.heard(ready)
  const { link, joined } = open()
  await drain()
  expect(peers[0].config.iceTransportPolicy).toBe('relay')
  expect(peers[0].config.iceServers).toBe(selected.iceServers)
  const id = sent[0].link
  expect(typeof id).toBe('string')
  expect(sent[0]).toEqual({
    type: 'voice_sfu',
    channel_id: 12,
    link: id,
    frame: { type: 'join', sdp: offer },
  })
  receive('old-link', { type: 'joined', sid: 4, sdp: 'wrong' })
  receive(id, { type: 'joined', sid: 7, sdp: 'holder answer', subscriptions: true })
  await joined
  expect(peers[0].remote).toEqual(['holder answer'])
  expect(sent.at(-1)).toMatchObject({
    link: id,
    frame: { type: 'offer', sdp: offer, bindings: [] },
  })
  receive(id, { type: 'answer', sdp: 'updated' })
  receive(id, { type: 'peer', user: 'bob', sid: 3, subscriptions: true })
  await drain()
  expect(roster).toEqual(['bob'])
  expect(peers[0].remote).toEqual(['holder answer', 'updated'])
  link.show({ cameras: new Map([['bob', 'm']]), screens: new Set() })
  expect(sent.at(-1)).toMatchObject({
    link: id,
    frame: { type: 'layers', want: [{ sid: 3, q: 'm' }] },
  })
  clock.advance(15_000)
  expect(sent.at(-1)).toMatchObject({ link: id, frame: { type: 'keep' } })
  expect(JSON.stringify(sent)).not.toContain('never-relay-this')
  expect(JSON.stringify(sent)).not.toContain('token')
  link.leave()
  expect(sent.at(-1)).toMatchObject({ link: id, frame: { type: 'leave' } })
  expect(ended()).toBe(0)
  expect(peers[0].connectionState).toBe('closed')
  const count = sent.length
  clock.advance(60_000)
  expect(sent).toHaveLength(count)
  const next = open()
  await drain()
  const replacement = sent.at(-1)?.link
  expect(replacement).not.toBe(id)
  receive(id, { type: 'left' })
  receive(replacement, { type: 'joined', sid: 8, sdp: 'new answer' })
  await next.joined
  expect(peers[1].connectionState).toBe('connected')
  receive(replacement, { type: 'left' })
  expect(ended()).toBe(1)
  expect(peers[1].connectionState).toBe('closed')
})

test('relay-only SFU offers containing a device address or oversized SDP never leave the client', async () => {
  for (const description of [
    offer.replace('typ relay', 'typ host'),
    offer.replace('raddr 0.0.0.0', 'raddr 192.168.0.2'),
    offer + 'c=IN IP4 192.168.0.2\r\n',
    'o=- 1 1 IN IP4 192.168.0.2\r\n' + offer,
    'z'.repeat(65_536),
  ]) {
    const { plan, open, sent, peers } = fixture(description)
    plan.heard(ready)
    await expect(open().joined).rejects.toThrow()
    expect(sent).toHaveLength(0)
    expect(peers[0].connectionState).toBe('closed')
  }
})
