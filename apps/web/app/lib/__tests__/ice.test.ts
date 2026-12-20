import { flush } from './helpers/test_clock'
import { afterAll, beforeAll, describe, expect, test } from 'bun:test'
import { readdirSync } from 'node:fs'
import { readFile } from 'node:fs/promises'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'
import ts from '@typescript/typescript6'
import {
  IceCache,
  RETRY_MS,
  cleanServers,
  helpersValue,
  iceOffer,
  iceValue,
  parseHelpers,
  parseIce,
  probeAddress,
  relayOnly,
  type IceSource,
  type Timers,
} from '../ice'
import type { IceServers, InstanceIce } from '../types'

type Source = { f: string; src: string }

const usesRtcConstructor = ({ f, src }: Source) => {
  const constructor = /\bRTCPeerConnection\b/
  if (!constructor.test(src)) return false
  const { outputText } = ts.transpileModule(src, {
    fileName: f,
    compilerOptions: { removeComments: true, jsx: ts.JsxEmit.Preserve },
  })
  return constructor.test(outputText)
}

const readSources = async () => {
  const root = fileURLToPath(new URL('../..', import.meta.url))
  const files: string[] = []
  const walk = (dir: string) => {
    for (const entry of readdirSync(dir, { withFileTypes: true })) {
      const path = join(dir, entry.name)
      if (entry.isDirectory()) {
        if (entry.name !== '__tests__') walk(path)
      } else if (/\.(ts|tsx)$/.test(entry.name)) files.push(path)
    }
  }
  walk(root)
  const sources: Source[] = []
  for (let i = 0; i < files.length; i += 32) {
    const batch = files.slice(i, i + 32)
    sources.push(
      ...(await Promise.all(batch.map(async f => ({ f, src: await readFile(f, 'utf8') }))))
    )
  }
  return sources
}

describe('ICE config', () => {
  let files: Source[] = []
  beforeAll(async () => {
    files = await readSources()
  })
  afterAll(() => {
    files = []
  })

  test('nothing is configured until the instance advertises servers', () => {
    const { cache } = setup(null, [])
    expect(cache.config()).toEqual({ iceServers: [] })
    expect(cache.config()).not.toBe(cache.config())
  })

  test('no ICE server URL is written anywhere but ice.ts', () => {
    const hard = files.filter(
      ({ f, src }) => !f.endsWith('/ice.ts') && /['"`](?:stun|stuns|turn|turns):/.test(src)
    )
    expect(hard.map(h => h.f)).toEqual([])
  })

  test('the connection check distinguishes a type annotation from a captured constructor', () => {
    const f = 'media.ts'
    expect(
      usesRtcConstructor({ f, src: 'export const close = (pc: RTCPeerConnection) => pc.close()' })
    ).toBe(false)
    expect(
      usesRtcConstructor({
        f,
        src: 'const C = window.RTCPeerConnection; export const open = () => new C()',
      })
    ).toBe(true)
  })

  test('every peer connection uses the instance ICE config', () => {
    expect(files.length > 20).toBe(true)
    const rel = (f: string) => f.slice(f.lastIndexOf('/') + 1)
    const outside = files.filter(
      file => !/\/(rtc|ice)\.ts$/.test(file.f) && usesRtcConstructor(file)
    )
    expect(outside.map(o => rel(o.f))).toEqual([])
    const peerjs = files.filter(({ src }) => /from\s+['"]peerjs['"]/.test(src))
    // P2P files and calls (p2p.ts) and P2P messaging (p2p/transport.ts), each with its own Peer,
    // made by the one opener (api/peer.ts).
    expect(peerjs.map(o => rel(o.f)).sort()).toEqual(['p2p.ts', 'peer.ts', 'transport.ts'])
    const made = files.filter(({ src }) => /\bnew\s+Peer(Class)?\s*\(/.test(src))
    expect(made.map(o => o.f.slice(o.f.lastIndexOf('/lib/')))).toEqual(['/lib/api/peer.ts'])
    const rtc = files.find(({ f }) => f.endsWith('/lib/rtc.ts'))
    const connections = [...(rtc?.src ?? '').matchAll(/new RTCPeerConnection\((.*)\)/g)]
    expect(connections.map(match => match[1])).toEqual(['this.ice(user)'])
    for (const name of ['/lib/p2p.ts', '/p2p/transport.ts']) {
      const file = files.find(({ f }) => f.endsWith(name))
      const peers = [...(file?.src ?? '').matchAll(/\bopenPeer\s*\(([^;]*?)\)\s*(?:\n|;|$)/g)]
      expect(peers.length > 0).toBe(true)
      // P2P peers get the instance config plus the user's own relays (relays.ts builds it on ice),
      // relayed candidates only when offers can't be checked (transport.ts answerConfig).
      const config =
        name === '/lib/p2p.ts'
          ? /\bconfig\s*:\s*this\.relays\.autoConfig\(\s*\)/
          : /\bconfig\s*:\s*answerConfig\([^)]*\)/
      expect(peers.filter(m => !config.test(m[1]))).toEqual([])
    }
    const transport = files.find(({ f }) => f.endsWith('/p2p/transport.ts'))?.src ?? ''
    expect(/answerConfig = [^]*?const config = book\.autoConfig\(local\)/.test(transport)).toBe(
      true
    )
    expect(transport).toContain('this.book.resolve(AUTO, this.local)')
    expect(transport).toContain('answerConfig(hooked, this.owner.relays, this.local)')
    const relays = files.find(({ f }) => f.endsWith('/relays.ts'))
    expect(/cache\.instanceServers\(\)/.test(relays?.src ?? '')).toBe(true)
  })

  test('calls with P2P contacts use the call plan from relays.ts, through the one seam', () => {
    const app = files
      .filter(({ f }) => f.includes('/p2p/app/'))
      .map(({ src }) => src)
      .join('\n')
    const calls = files.find(({ f }) => f.endsWith('/p2p/calls.ts'))?.src ?? ''
    const voice = files.find(({ f }) => f.endsWith('/p2p/voice.ts'))?.src ?? ''
    const rtc = files.find(({ f }) => f.endsWith('/lib/rtc.ts'))?.src ?? ''
    // rtc.ts builds every connection: the instance config, or the one its owner passes for
    // that peer.
    expect(/new RTCPeerConnection\(this\.ice\(user\)\)/.test(rtc)).toBe(true)
    // The P2P media manager passes the plan of the voice channel it is in (a guest's leg
    // through our relay only), else the call's; relays.ts resolved both (relay only, manual
    // relays). Without either there is no path.
    expect(
      /ice:\s*user\s*=>\s*state\.servers\?\.voice\.current\(\)\s*\?\s*guestIdOf\(user\) !== null\s*\?\s*guestLeg\(state\.servers\.voice\.config\(\)\)\s*:\s*state\.servers\.voice\.config\(\)\s*:\s*\(state\.calls\?\.config\(\)/.test(
        app
      )
    ).toBe(true)
    expect(/plan:\s*choice\s*=>\s*account\.relays\.check\(/.test(app)).toBe(true)
    expect(/consent:\s*hosts\s*=>\s*account\.relays\.consent\(hosts\)/.test(app)).toBe(true)
    expect(/const relayBook = account\.relays/.test(app)).toBe(true)
    expect(/const plan = await relayBook\.check\(/.test(app)).toBe(true)
    expect(
      /voice\.consent\s*=\s*\(hosts, ik\)\s*=>\s*account\.relays\.consent\(hosts, ik\)/.test(app)
    ).toBe(true)
    expect(/iceTransportPolicy:\s*'relay'/.test(calls)).toBe(true)
    expect(/iceTransportPolicy:\s*'relay'/.test(voice)).toBe(true)
  })
})

const timers = () => {
  const pending: { fn: () => void; ms: number; id: number }[] = []
  let next = 1
  const t: Timers = {
    set: (fn, ms) => {
      const id = next++
      pending.push({ fn, ms, id })
      return id
    },
    clear: id => {
      const at = pending.findIndex(p => p.id === id)
      if (at >= 0) pending.splice(at, 1)
    },
  }
  return { t, pending }
}

const setup = (info: InstanceIce | null, responses: (IceServers | Error)[], now = 1_000_000) => {
  const calls = { fetch: 0 }
  const src: IceSource = {
    info: () => info,
    fetch: async () => {
      calls.fetch++
      const r = responses.shift()
      if (!r || r instanceof Error) throw r ?? new Error('no response')
      return r
    },
    now: () => now,
  }
  const clock = timers()
  return { cache: new IceCache(src, clock.t), calls, pending: clock.pending }
}

const turnEntry = {
  urls: ['turn:relay.example.com:3478?transport=udp'],
  username: '1003600:abcd',
  credential: 'pw',
}

describe('IceCache', () => {
  test('with everything off there are no servers and nothing is fetched', async () => {
    const { cache, calls, pending } = setup({ stun: [], turn: false, relay: false }, [])
    expect(await cache.setSignedIn(true)).toEqual({ iceServers: [] })
    expect(calls.fetch).toBe(0)
    expect(pending).toEqual([])
    const old = setup(null, [])
    expect(await old.cache.setSignedIn(true)).toEqual({ iceServers: [] })
  })

  test('public STUN comes from discovery without a request', async () => {
    const stun = ['stun:stun.example.org:3478', 'stun:chat.example.com:3478']
    const { cache, calls } = setup({ stun, turn: false, relay: true }, [])
    expect((await cache.setSignedIn(false)).iceServers).toEqual([{ urls: stun }])
    expect(calls.fetch).toBe(0)
  })

  test('signed-in users fetch TURN credentials; guests stay on STUN', async () => {
    const info = { stun: ['stun:chat.example.com:3478'], turn: true, relay: true }
    const servers = [
      { urls: ['stun:chat.example.com:3478'], credential: null, username: null },
      turnEntry,
    ]
    const guest = setup(info, [])
    expect((await guest.cache.setSignedIn(false)).iceServers).toEqual([
      { urls: ['stun:chat.example.com:3478'] },
    ])
    expect(guest.calls.fetch).toBe(0)
    const user = setup(info, [{ ice_servers: servers, expires_at: 1_000 + 3600 }])
    expect((await user.cache.setSignedIn(true)).iceServers).toEqual([
      { urls: ['stun:chat.example.com:3478'] },
      turnEntry,
    ])
    expect(user.calls.fetch).toBe(1)
  })

  test('credentials refresh at 80% of their lifetime and retry after errors', async () => {
    const info = { stun: [], turn: true, relay: true }
    const first = { ice_servers: [turnEntry], expires_at: 1_000 + 3600 }
    const second = {
      ice_servers: [{ ...turnEntry, username: '1007200:abcd' }],
      expires_at: 1_000 + 7200,
    }
    const { cache, calls, pending } = setup(info, [first, new Error('offline'), second])
    let changes = 0
    cache.onChange(() => changes++)
    await cache.setSignedIn(true)
    expect(pending.map(p => p.ms)).toEqual([3600 * 1000 * 0.8])
    const tick = async () => {
      const job = pending.shift()
      job?.fn()
      await flush()
    }
    await tick()
    expect(calls.fetch).toBe(2)
    expect(pending.map(p => p.ms)).toEqual([RETRY_MS])
    expect(cache.servers()[0]?.username).toBe('1003600:abcd')
    await tick()
    expect(calls.fetch).toBe(3)
    expect(cache.servers()[0]?.username).toBe('1007200:abcd')
    expect(pending.length).toBe(1)
    expect(changes).toBe(3)
    cache.stop()
    expect(pending).toEqual([])
  })

  test('turning connection helpers off empties the config', async () => {
    const { cache } = setup({ stun: ['stun:s.example.org:3478'], turn: false, relay: false }, [])
    await cache.refresh()
    cache.setHelpers(false)
    expect(cache.config()).toEqual({ iceServers: [] })
    cache.setHelpers(true)
    expect(cache.config().iceServers?.length).toBe(1)
    cache.policy = 'relay'
    expect(cache.config().iceTransportPolicy).toBe('relay')
  })

  test('relay only forces relayed candidates while the instance has a relay and helpers are on', async () => {
    const info = { stun: ['stun:r.example.org:3478'], turn: true, relay: true }
    const { cache } = setup(info, [{ ice_servers: [turnEntry], expires_at: 1003600 }])
    expect(cache.config().iceTransportPolicy).toBeUndefined()
    let changes = 0
    cache.onChange(() => (changes += 1))
    cache.setRelay(true)
    expect([changes, cache.relayActive()]).toEqual([1, true])
    expect(cache.config()).toEqual({ iceServers: [], iceTransportPolicy: 'relay' })
    await cache.setSignedIn(true)
    expect(cache.config()).toEqual({ iceServers: [turnEntry], iceTransportPolicy: 'relay' })
    cache.setHelpers(false)
    expect(cache.config()).toEqual({ iceServers: [] })
    cache.setHelpers(true)
    cache.setRelay(false)
    expect(cache.config().iceTransportPolicy).toBeUndefined()
    expect(relayOnly({ stun: [], turn: false, relay: false }, true, true)).toBe(false)
    expect(relayOnly(info, false, true)).toBe(false)
    expect(relayOnly(null, true, true)).toBe(false)
    expect(relayOnly(info, true, true)).toBe(true)
    const none = setup({ stun: ['stun:s.example.org:3478'], turn: false, relay: false }, [])
    none.cache.setRelay(true)
    expect(none.cache.config().iceTransportPolicy).toBeUndefined()
  })

  test('a slow answer from before a sign-out is ignored', async () => {
    let release: (v: IceServers) => void = () => {}
    const src: IceSource = {
      info: () => ({ stun: [], turn: true, relay: true }),
      fetch: () => new Promise(r => (release = r)),
      now: () => 0,
    }
    const cache = new IceCache(src, timers().t)
    const slow = cache.setSignedIn(true)
    await cache.setSignedIn(false)
    release({ ice_servers: [turnEntry], expires_at: 3600 })
    await slow
    expect(cache.servers()).toEqual([])
  })

  test('server entries are checked before use', () => {
    expect(
      cleanServers([
        { urls: 'stun:a.example:3478' },
        { urls: ['https://evil.example', 'turn:b.example:3478'], username: 'u', credential: 'c' },
        { urls: ['javascript:alert(1)'] },
        null,
        'stun:x',
        { urls: [42] },
      ])
    ).toEqual([
      { urls: ['stun:a.example:3478'] },
      { urls: ['turn:b.example:3478'], username: 'u', credential: 'c' },
    ])
    expect(cleanServers(null)).toEqual([])
  })

  test('the helpers setting is versioned and defaults to on', () => {
    expect(parseHelpers(null)).toBe(true)
    expect(parseHelpers('nope')).toBe(true)
    expect(parseHelpers('{"v":2,"on":false}')).toBe(true)
    expect(parseHelpers(helpersValue(false))).toBe(false)
    expect(parseHelpers(helpersValue(true))).toBe(true)
    expect(parseIce(null)).toEqual({ on: true, relay: false })
    expect(parseIce('{"v":1,"on":false}')).toEqual({ on: false, relay: false })
    expect(parseIce('{"v":1,"on":true,"relay":"yes"}')).toEqual({ on: true, relay: false })
    expect(parseIce(iceValue({ on: true, relay: true }))).toEqual({ on: true, relay: true })
    expect(parseIce(iceValue({ on: false, relay: true }))).toEqual({ on: false, relay: true })
  })

  test('the offer line names what the instance runs', () => {
    expect(iceOffer({ stun: [], turn: false, relay: false })).toEqual([])
    expect(iceOffer({ stun: ['stun:a', 'stun:b', 'stun:c'], turn: false, relay: false })).toEqual([
      'Public STUN (3 servers)',
    ])
    expect(iceOffer({ stun: ['stun:a', 'stun:r'], turn: true, relay: true })).toEqual([
      'Public STUN (1 server)',
      'Instance relay',
    ])
    expect(iceOffer({ stun: [], turn: true, relay: false })).toEqual(['Relay servers'])
  })
})

// A browser (or an extension, like uBlock Origin's WebRTC setting on Firefox for Android) that
// offers no address at all can't be reached by contacts that do the same.
type Cand = { candidate: string } | null

class FakePc {
  static made: FakePc[] = []
  onicecandidate: ((e: { candidate: Cand }) => void) | null = null
  closed = false
  constructor(
    readonly config: RTCConfiguration,
    private gathered: Cand[] | null
  ) {
    FakePc.made.push(this)
  }
  createDataChannel() {}
  async createOffer() {
    return { type: 'offer' as const, sdp: 'v=0' }
  }
  async setLocalDescription() {
    for (const c of this.gathered ?? []) {
      await Promise.resolve()
      this.onicecandidate?.({ candidate: c })
    }
  }
  close() {
    this.closed = true
  }
}

const pcWith = (gathered: Cand[] | null) => (config: RTCConfiguration) =>
  new FakePc(config, gathered) as unknown as RTCPeerConnection

describe('the address check', () => {
  const host = { candidate: 'candidate:1 1 udp 2122252543 7c1d.local 52256 typ host' }
  const srflx = { candidate: 'candidate:2 1 udp 1686052607 203.0.113.7 40000 typ srflx' }
  const config = { iceServers: [{ urls: ['stun:stun.example:3478'] }] }

  test('any candidate means the browser offers an address', async () => {
    FakePc.made = []
    expect(await probeAddress(config, 1000, pcWith([host, null]))).toBe('shown')
    expect(await probeAddress(config, 1000, pcWith([srflx, null]))).toBe('shown')
    expect(FakePc.made.every(pc => pc.closed)).toBe(true)
    expect(FakePc.made[0].config).toEqual(config)
  })

  test('none before gathering ends, or by the deadline, means it hides it', async () => {
    expect(await probeAddress(config, 1000, pcWith([{ candidate: '' }, null]))).toBe('hidden')
    expect(await probeAddress(config, 1000, pcWith([null]))).toBe('hidden')
    expect(await probeAddress(config, 30, pcWith(null))).toBe('hidden')
  })

  test("a browser without WebRTC can't tell", async () => {
    expect(
      await probeAddress(config, 1000, () => {
        throw new Error('no WebRTC')
      })
    ).toBe('unknown')
  })
})
