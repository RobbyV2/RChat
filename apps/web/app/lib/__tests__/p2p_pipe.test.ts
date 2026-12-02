import { describe, expect, test } from 'bun:test'
import Peer from 'peerjs'
import { createTestMedia } from './test_media'
import { FakeRelay } from './bridge_relay'
import { waitUntil } from './helpers/test_clock'
import { BridgeLink, type BridgeConfig } from '../p2p/bridge/link'
import { TransportError, type Transport } from '../p2p/node'
import { PipeDialer, pipeAsk, pipeQuery, withPipes, type AskedTransport } from '../p2p/pipe'
import { realClock, type Pipe } from '../p2p/session'
import { PIPE_ASK, PeerTransport } from '../p2p/transport'

const LIMITS = { dialMs: 2_000, lowMark: 1024 }

const linked = async (on = true) => {
  const relay = new FakeRelay()
  relay.config = { on, servers_max: 5 }
  const configs: BridgeConfig[] = []
  const link: BridgeLink = new BridgeLink({
    open: relay.open,
    clock: realClock,
    dialMs: 500,
    retryMs: 10,
    onConfig: c => {
      configs.push(c)
      link.serve(c.on)
    },
    onJoin: async () => ({ ok: false, why: 'refused' }),
    onReplied: () => {},
    onLeave: () => {},
    onUp: () => link.hello('ik', 'rcp-bridge'),
  })
  link.start()
  await waitUntil(() => relay.hello !== null && configs.length > 0, 'linked', 5_000)
  return { relay, link, configs }
}

const collect = (pipe: Pipe) => {
  const got: number[][] = []
  pipe.onData(d => got.push([...d]))
  return got
}

describe('pipes to the bridge', () => {
  test('a request for a pipe is read strictly and anything else is none', () => {
    expect(pipeAsk({ n: 4 })).toEqual({ n: 4 })
    expect(pipeAsk({ n: 4, kind: 'bulk', later: true })).toEqual({ n: 4, kind: 'bulk' })
    expect(pipeAsk({ n: 4, kind: 'video' })).toEqual({ n: 4 })
    for (const bad of [null, 'x', {}, { n: '4' }, { n: -1 }, { n: 1.5 }])
      expect(pipeAsk(bad)).toBeNull()
    expect(pipeQuery({ id: 'rcp-a', to: 'rcp-b', kind: 'bulk', answer: 3 })).toBe(
      'id=rcp-a&to=rcp-b&kind=bulk&answer=3'
    )
  })

  test('a member dials the bridge and frames cross both ways', async () => {
    const { relay, link } = await linked()
    const incoming: Pipe[] = []
    await link.transport().listen(
      'rcp-bridge',
      p => incoming.push(p),
      () => {}
    )
    const dialer = new PipeDialer(relay.pipe, LIMITS)
    const mine = await dialer.dial('rcp-ann', 'rcp-bridge', 'bulk')
    await waitUntil(() => incoming.length === 1, 'the bridge hears the pipe', 5_000)
    const theirs = incoming[0]
    expect([theirs.remote, theirs.kind, mine.remote, mine.kind]).toEqual([
      'rcp-ann',
      'bulk',
      'rcp-bridge',
      'bulk',
    ])
    const [up, down] = [collect(theirs), collect(mine)]
    mine.send(new Uint8Array([1, 2, 3]))
    theirs.send(new Uint8Array([9]))
    await waitUntil(() => up.length === 1 && down.length === 1, 'frames', 5_000)
    expect([up, down]).toEqual([[[1, 2, 3]], [[9]]])
    await mine.drain?.()
    let closed = false
    theirs.onClose(() => {
      closed = true
    })
    mine.close()
    await waitUntil(() => closed, 'the bridge hears the close', 5_000)
    expect(() => mine.send(new Uint8Array([1]))).toThrow()
    link.stop()
  })

  test('a peer that is no bridge is not reached through a pipe', async () => {
    const { relay, link } = await linked()
    const dialer = new PipeDialer(relay.pipe, LIMITS)
    const failed = await dialer.dial('rcp-ann', 'rcp-someone').catch((e: unknown) => e)
    expect(failed instanceof TransportError).toBe(true)
    expect((failed as TransportError).kind).toBe('peer-unavailable')
    link.stop()
  })

  test('the bridge reaches a member that answers its request, and nobody else', async () => {
    const { relay, link } = await linked()
    const dials: string[] = []
    const inner: Transport = {
      listen: async () => ({ close: () => {} }),
      dial: async (_from, to) => {
        dials.push(to)
        throw new TransportError('peer-unavailable')
      },
    }
    const heard: Pipe[] = []
    await relay.member(inner).listen(
      'rcp-ann',
      p => heard.push(p),
      () => {}
    )
    const out = await link.transport().dial('rcp-bridge', 'rcp-ann')
    await waitUntil(() => heard.length === 1, 'the member answered', 5_000)
    expect([out.remote, heard[0].remote]).toEqual(['rcp-ann', 'rcp-bridge'])
    const got = collect(heard[0])
    out.send(new Uint8Array([7]))
    await waitUntil(() => got.length === 1, 'a frame', 5_000)

    const absent = await link
      .transport()
      .dial('rcp-bridge', 'rcp-nobody')
      .catch((e: unknown) => e)
    expect((absent as TransportError).kind).toBe('peer-unavailable')

    await relay
      .member(inner)
      .dial('rcp-ann', 'rcp-other')
      .catch(() => {})
    expect(dials).toEqual(['rcp-other'])
    link.stop()
  })

  test('a request from a peer that is not the instance’s bridge opens nothing', async () => {
    const opened: string[] = []
    let ask: ((src: string, payload: unknown) => void) | null = null
    const inner: AskedTransport = {
      listen: async () => ({ close: () => {} }),
      dial: async () => {
        throw new TransportError('peer-unavailable')
      },
      onPipeAsk: fn => {
        ask = fn
      },
    }
    const dialer = new PipeDialer(query => {
      opened.push(query)
      throw new Error('no socket')
    }, LIMITS)
    const t = withPipes(inner, dialer, () => new Set(['rcp-bridge']))
    await t.listen(
      'rcp-ann',
      () => {},
      () => {}
    )
    const send = ask as unknown as (src: string, payload: unknown) => void
    send('rcp-mallory', { n: 1 })
    send('rcp-bridge', { kind: 'bulk' })
    send('rcp-bridge', 'open up')
    expect(opened).toEqual([])
    send('rcp-bridge', { n: 2, kind: 'bulk' })
    expect(opened).toEqual(['id=rcp-ann&to=rcp-bridge&kind=bulk&answer=2'])
  })

  test('while the instance has the bridge off no pipe opens either way', async () => {
    const { relay, link } = await linked(false)
    const incoming: Pipe[] = []
    await link.transport().listen(
      'rcp-bridge',
      p => incoming.push(p),
      () => {}
    )
    const mine = await new PipeDialer(relay.pipe, LIMITS).dial('rcp-ann', 'rcp-bridge')
    let closed = false
    mine.onClose(() => {
      closed = true
    })
    await waitUntil(() => closed, 'the pipe is closed again', 5_000)
    expect(incoming).toEqual([])
    const out = await link
      .transport()
      .dial('rcp-bridge', 'rcp-ann')
      .catch((e: unknown) => e)
    expect((out as TransportError).kind).toBe('network')
    link.stop()
  })

  test('the link comes back after it drops, and its pipes end with it', async () => {
    const { relay, link } = await linked()
    const incoming: Pipe[] = []
    await link.transport().listen(
      'rcp-bridge',
      p => incoming.push(p),
      () => {}
    )
    await new PipeDialer(relay.pipe, LIMITS).dial('rcp-ann', 'rcp-bridge')
    await waitUntil(() => incoming.length === 1, 'a pipe', 5_000)
    let closed = false
    incoming[0].onClose(() => {
      closed = true
    })
    relay.hello = null
    ;(relay as unknown as { link: { drop: () => void } }).link.drop()
    await waitUntil(() => closed && relay.hello !== null, 'linked again', 5_000)
    link.stop()
  })
})

describe('the request for a pipe on signaling', () => {
  test('a client that knows it hands it over and leaves offers alone', () => {
    const t = new PeerTransport({}, undefined, undefined, createTestMedia())
    const asks: [string, unknown][] = []
    t.onPipeAsk((src, payload) => asks.push([src, payload]))
    const passed: unknown[] = []
    const peer = { destroyed: false, _handleMessage: (m: unknown) => void passed.push(m) }
    expect((t as unknown as { hookOffers: (p: unknown) => boolean }).hookOffers(peer)).toBe(true)
    peer._handleMessage({ type: PIPE_ASK, src: 'rcp-bridge', payload: { n: 1 } })
    peer._handleMessage({ type: 'CANDIDATE', src: 'rcp-x', payload: { connectionId: 'c' } })
    expect(asks).toEqual([['rcp-bridge', { n: 1 }]])
    expect(passed).toEqual([{ type: 'CANDIDATE', src: 'rcp-x', payload: { connectionId: 'c' } }])
  })

  test('PeerJS itself ignores the message: no connection, nothing stored, no error', () => {
    const calls: string[] = []
    const client = {
      getConnection: () => {
        calls.push('lookup')
        return null
      },
      _storeMessage: () => void calls.push('stored'),
      emitError: () => void calls.push('error'),
      emit: () => void calls.push('emit'),
      _abort: () => void calls.push('abort'),
    }
    const handle = (Peer.prototype as unknown as { _handleMessage: (m: unknown) => void })
      ._handleMessage
    for (const msg of [
      { type: PIPE_ASK, src: 'rcp-bridge', payload: { n: 1, kind: 'bulk' } },
      { type: PIPE_ASK, src: 'rcp-bridge' },
    ])
      expect(() => handle.call(client, msg)).not.toThrow()
    expect(calls.filter(c => c !== 'lookup')).toEqual([])
  })
})
