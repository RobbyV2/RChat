import { expect, test } from 'bun:test'
import { ManualTime } from '../clock'
import {
  readTyping,
  remoteEvent,
  reopenRemote,
  sendRemote,
  watchRemote,
  watchRemotePresence,
} from '../remote/stream'

function fixture() {
  const time = new ManualTime()
  let session = new AbortController()
  const sent: unknown[][] = []
  const ws = {
    sendRemote(host: string, channel: number, msg: Record<string, unknown>) {
      sent.push([host, channel, msg])
      return true
    },
  }
  return {
    owner: { conn: { ws }, lifetime: { sessionMark: () => session.signal }, time },
    time,
    ws,
    sent,
    logout() {
      session.abort()
      session = new AbortController()
    },
  }
}

const host = 'holder.example'
test('remote readers share one heartbeat and release the final subscription', () => {
  const { owner, time, sent } = fixture()
  const changed = () => {}
  const first = watchRemote(owner, host, 11, changed)
  const second = watchRemote(owner, host, 11, changed)
  sendRemote(owner, host, 11, { type: 'typing', scope: 'c11' })
  time.advance(30_000)
  first()
  time.advance(30_000)
  second()
  second()
  time.advance(120_000)
  expect(sent.map(row => row[2])).toEqual([
    { type: 'subscribe' },
    { type: 'typing', scope: 'c11' },
    { type: 'keep' },
    { type: 'keep' },
    { type: 'close' },
  ])
  expect(() => sendRemote(owner, host, 11, { type: 'voice_leave' })).toThrow()
})

test('an epoch reset is host scoped and only channel events reach a single listener', () => {
  const { owner, ws, logout } = fixture()
  const heard: unknown[] = []
  for (const [peer, id] of [
    [host, 3],
    [host, 5],
    ['other.example', 3],
  ] as const)
    watchRemote(owner, peer, id, ev => heard.push([peer, id, ev]))
  remoteEvent(ws, host, 0, { type: 'rtc_signal' })
  remoteEvent(fixture().ws, host, 3, { type: 'changed' })
  remoteEvent(ws, host, 3, { type: 'changed' })
  remoteEvent(ws, host, 0, { type: 'resync' })
  logout()
  remoteEvent(ws, host, 3, { type: 'changed' })
  expect(heard).toEqual([
    [host, 3, { type: 'changed' }],
    [host, 3, { type: 'resync' }],
    [host, 5, { type: 'resync' }],
  ])
})

test('reconnect resubscribes each live link once and never revives the prior account', () => {
  const { owner, ws, sent, logout, time } = fixture()
  const heard: unknown[] = []
  const stop = watchRemote(owner, host, 3, ev => heard.push(ev))
  reopenRemote(ws)
  expect(heard).toEqual([{ type: 'resync' }])
  logout()
  const done = watchRemote(owner, host, 3, () => {})
  stop()
  time.advance(30_000)
  done()
  reopenRemote(ws)
  expect(sent.map(row => row[2])).toEqual([
    { type: 'subscribe' },
    { type: 'subscribe' },
    { type: 'close' },
    { type: 'subscribe' },
    { type: 'keep' },
    { type: 'close' },
  ])
})

test('a logout during remote delivery stops the current dispatch and any further subscriptions', () => {
  for (const reconnect of [false, true]) {
    const { owner, ws, sent, logout } = fixture()
    const heard: number[] = []
    watchRemote(owner, host, 3, logout)
    watchRemote(owner, host, 3, () => heard.push(3))
    watchRemote(owner, host, 5, () => heard.push(5))
    sent.length = 0
    if (reconnect) reopenRemote(ws)
    else remoteEvent(ws, host, 0, { type: 'resync' })
    expect(heard).toEqual([])
    expect(sent).toEqual([
      ...(reconnect ? [[host, 3, { type: 'subscribe' }]] : []),
      [host, 3, { type: 'close' }],
      [host, 5, { type: 'close' }],
    ])
  }
})

test('typing events stay in the channel and never expose another thread or direct message', () => {
  const event = {
    type: 'typing',
    server: 'club',
    channel_id: 5,
    scope: 'c5',
    dm_id: null,
    username: 'alice',
    display_name: 'Alice',
    until: 5,
  }
  expect(readTyping(event, 5)?.type).toBe('typing')
  expect(readTyping({ ...event, dm_id: 9 }, 5)).toBeNull()
  expect(readTyping({ ...event, scope: 't5' }, 5)).toBeNull()
  expect(readTyping(event, 9)).toBeNull()
})

test('server presence expires and does not disclose names, unrelated channels or private scopes', () => {
  const { owner, time, ws, logout } = fixture()
  const heard: (number | null)[] = []
  const stop = watchRemotePresence(owner, host, 7, 'club', count => heard.push(count))
  const sample = { type: 'presence', server: 'club', channel_id: 7, online_count: 5 }
  for (const raw of [
    { ...sample, server: 'other' },
    { ...sample, online_count: -1 },
    { ...sample, online_count: 257 },
    { ...sample, online_count: 1.2 },
    { ...sample, users: ['alice'] },
    { ...sample, channel_id: 6 },
  ])
    remoteEvent(ws, host, 7, raw)
  remoteEvent(ws, 'elsewhere.example', 7, sample)
  expect(heard).toEqual([])
  remoteEvent(ws, host, 7, sample)
  time.advance(50_000)
  remoteEvent(ws, host, 7, { ...sample, online_count: 0 })
  time.advance(25_000)
  expect(heard).toEqual([5, 0])
  time.advance(45_000)
  expect(heard).toEqual([5, 0, null])
  remoteEvent(ws, host, 7, sample)
  remoteEvent(ws, host, 0, { type: 'resync' })
  remoteEvent(ws, host, 7, sample)
  logout()
  time.advance(90_000)
  stop()
  expect(heard).toEqual([5, 0, null, 5, null, 5])
})
