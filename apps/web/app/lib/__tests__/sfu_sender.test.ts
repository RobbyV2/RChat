import { describe, expect, test } from 'bun:test'
import { JOIN_TIMEOUT_MS, SfuClient, sfuLink, type SocketLike } from '../sfu/client'
import type { P2pFrameKeys } from '../sfu/p2p_keys'
import { RelaySender, SEND_TIMEOUT_MS } from '../sfu/sender'
import { drain } from './fixtures'
import { testClock } from './helpers/test_clock'

function capture(kind = 'video') {
  const track = {
    kind,
    stopped: false,
    stop() {
      track.stopped = true
    },
  }
  return track as unknown as MediaStreamTrack & { stopped: boolean }
}

function relay() {
  const sent: (MediaStreamTrack | null)[] = []
  const finished: { ok(): void; fail(): void }[] = []
  let failures = 0
  const sender = new RelaySender(
    {
      replaceTrack: (track: MediaStreamTrack | null) => {
        sent.push(track)
        return new Promise<void>((ok, fail) => finished.push({ ok, fail }))
      },
    } as RTCRtpSender,
    () => failures++
  )
  return { sender, sent, finished, failures: () => failures }
}

describe('media server senders', () => {
  test('a change revokes the old copy synchronously and skips superseded copies', async () => {
    const { sender, sent, finished, failures } = relay()
    const a = capture()
    const b = capture()
    const c = capture()
    const tuned: MediaStreamTrack[] = []
    const first = sender.replace(a, async () => {
      tuned.push(a)
    })
    await drain()
    const second = sender.replace(b)
    expect(a.stopped).toBe(true)
    const last = sender.replace(c, async () => {
      tuned.push(c)
    })
    expect(b.stopped).toBe(true)
    expect(sent).toEqual([a])
    finished[0].ok()
    await drain()
    expect(sent).toEqual([a, c])
    finished[1].ok()
    await Promise.all([first, second, last])
    expect(tuned).toEqual([c])
    const off = sender.replace(null)
    expect(c.stopped).toBe(true)
    await drain()
    expect(sent.at(-1)).toBeNull()
    finished[2].ok()
    await off
    expect(failures()).toBe(0)
  })

  test('leaving releases a pending replacement without waiting for the browser', async () => {
    const clock = testClock()
    const { sender, finished, failures } = relay()
    const track = capture('audio')
    const publishing = sender.replace(track)
    await drain()
    sender.close()
    await publishing
    expect(track.stopped).toBe(true)
    expect(clock.pending).toBe(0)
    finished[0].fail()
    await drain()
    expect(failures()).toBe(0)
  })

  test('a rejected switch ends the new copy and reports the failed relay', async () => {
    const { sender, finished, failures } = relay()
    const track = capture()
    const result = sender.replace(track).then(
      () => true,
      () => false
    )
    await drain()
    finished[0].fail()
    expect(await result).toBe(false)
    expect(track.stopped).toBe(true)
    expect(failures()).toBe(1)
  })

  test('a stalled sender releases queued captures and cannot publish them later', async () => {
    const clock = testClock()
    const { sender, sent, finished, failures } = relay()
    const a = capture()
    const b = capture()
    const first = sender.replace(a).catch(() => {})
    await drain()
    const next = sender.replace(b)
    clock.advance(SEND_TIMEOUT_MS)
    await Promise.all([first, next])
    expect(a.stopped && b.stopped).toBe(true)
    expect(failures()).toBe(1)
    finished[0].ok()
    await drain()
    expect(sent).toEqual([a])
  })
})

const target = { kind: 'voice', channel_id: 1 } as const

function connection() {
  const closed: string[] = []
  const socket: SocketLike = {
    send: () => {},
    close: () => closed.push('socket'),
    onopen: null,
    onmessage: null,
    onclose: null,
  }
  const client = new SfuClient({
    peer: () =>
      ({
        addTransceiver: () => ({ sender: {}, receiver: { track: {} } }),
        getReceivers: () => [],
        close: () => closed.push('peer'),
      }) as unknown as RTCPeerConnection,
    socket: () => socket,
  })
  const events = { track: () => {}, gone: () => {}, ended: () => closed.push('link') }
  return { client, closed, socket, events }
}

test('a relay that never answers releases the connection and the microphone', async () => {
  const clock = testClock()
  const { client, closed, socket, events } = connection()
  const mic = capture('audio')
  const result = sfuLink(client, target, events)
    .join(mic)
    .then(
      () => true,
      () => false
    )
  clock.advance(JOIN_TIMEOUT_MS)
  expect(await result).toBe(false)
  expect(closed).toEqual(['peer', 'socket', 'link'])
  expect(mic.stopped).toBe(true)
  expect(socket.onopen).toBeNull()
  expect(clock.pending).toBe(0)
})

test('a late set of P2P keys cannot reopen a relay after leave', async () => {
  const { client, closed, socket, events } = connection()
  let release!: () => void
  const seal = {
    take: () =>
      new Promise<[]>(resolve => {
        release = () => resolve([])
      }),
  } as unknown as P2pFrameKeys
  const link = sfuLink(client, { kind: 'p2p', rid: 'room' }, events, { seal })
  const mic = capture('audio')
  const result = link.join(mic).then(
    () => true,
    () => false
  )
  link.leave()
  release()
  expect(await result).toBe(false)
  expect(mic.stopped).toBe(true)
  expect(socket.onopen).toBeNull()
  expect(closed).toEqual([])
})
