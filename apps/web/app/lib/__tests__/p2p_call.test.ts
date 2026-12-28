import { VoiceDevices } from '../voice_devices'
import { decode, encode } from '../api/protobuf'
import { RAW_MIC } from '../mic'
import { flush } from './helpers/test_clock'
import type { MediaSources } from '../media_watch'
import { createTestMedia } from './test_media'
import { afterEach, beforeEach, describe, expect, test } from 'bun:test'

const { createFileManager } = createTestMedia()

let ids = 0

class FakeTrack extends EventTarget {
  id = `t${++ids}`
  enabled = true
  contentHint = ''
  stopped = false
  onended: (() => void) | null = null
  constructor(public kind: 'audio' | 'video') {
    super()
  }
  stop() {
    this.stopped = true
  }
  // A captured video reads as a tab, whose audio is always shared.
  getSettings() {
    return this.kind === 'video' ? { displaySurface: 'browser' } : {}
  }
  clone() {
    return new FakeTrack(this.kind)
  }
}

class FakeStream {
  private tracks: FakeTrack[]
  constructor(tracks: FakeTrack[] = []) {
    this.tracks = [...tracks]
  }
  getTracks() {
    return [...this.tracks]
  }
  getAudioTracks() {
    return this.tracks.filter(t => t.kind === 'audio')
  }
  getVideoTracks() {
    return this.tracks.filter(t => t.kind === 'video')
  }
  addTrack(t: FakeTrack) {
    if (!this.tracks.includes(t)) this.tracks.push(t)
  }
  removeTrack(t: FakeTrack) {
    this.tracks = this.tracks.filter(x => x !== t)
  }
}

const slot = (kind: 'audio' | 'video', track: FakeTrack | null) => ({
  sender: {
    track,
    async replaceTrack(next: FakeTrack | null) {
      this.track = next
    },
  },
  receiver: { track: new FakeTrack(kind) },
})

type Handler = (arg?: unknown) => void

function control() {
  const on = new Map<string, Handler>()
  const sent: {
    type: string
    on: boolean
    share: boolean
    screen?: boolean
    muted?: boolean
    sources?: MediaSources
  }[] = []
  return {
    open: true,
    sent,
    closed: false,
    on(event: string, cb: Handler) {
      on.set(event, cb)
    },
    emit(event: string, arg?: unknown) {
      on.get(event)?.(arg)
    },
    send(msg: (typeof sent)[number]) {
      sent.push(msg)
    },
    close() {
      this.closed = true
    },
  }
}

interface Internals {
  local: FakeStream | null
  placeholder: FakeTrack | null
  screenPlaceholder: FakeTrack | null
  silence: FakeTrack | null
  cameraTrack: FakeTrack | null
  screen: { video: FakeTrack; audio: FakeTrack | null } | null
  media: unknown
  detector: unknown
  ensurePeer: () => unknown
  attachControl: (conn: unknown) => void
}

const quiet = { onSpeak: () => {}, watch: () => {}, unwatch: () => {}, clear: () => {} }

const g = globalThis as Record<string, unknown>
const saved = {
  MediaStream: g.MediaStream,
  navigator: g.navigator,
  document: g.document,
  AudioContext: g.AudioContext,
}

let display: () => Promise<FakeStream>
let camera: () => Promise<FakeStream>

beforeEach(() => {
  ids = 0
  g.MediaStream = FakeStream
  display = async () => new FakeStream([new FakeTrack('video'), new FakeTrack('audio')])
  camera = async () => new FakeStream([new FakeTrack('video')])
  g.navigator = {
    mediaDevices: {
      getDisplayMedia: () => display(),
      getUserMedia: (c: { audio?: boolean }) =>
        c.audio ? Promise.resolve(new FakeStream([new FakeTrack('audio')])) : camera(),
    },
  }
})

afterEach(() => {
  Object.assign(g, saved)
})

// A call in progress: all four slots negotiated, in the P2P order.
function call() {
  const m = createFileManager()
  m.cameraPreview.prompt.subscribe(prompt => prompt?.finish(true))
  const x = m as unknown as Internals
  x.detector = { ...quiet }
  x.ensurePeer = () => null
  const mic = new FakeTrack('audio')
  x.local = new FakeStream([mic])
  x.placeholder = new FakeTrack('video')
  x.screenPlaceholder = new FakeTrack('video')
  x.silence = new FakeTrack('audio')
  const slots = [
    slot('audio', mic),
    slot('audio', x.silence),
    slot('video', x.placeholder),
    slot('video', x.screenPlaceholder),
  ]
  x.media = { peerConnection: { getTransceivers: () => slots }, close() {} }
  const conn = control()
  x.attachControl(conn)
  const sending = () => ({
    screenAudio: slots[1].sender.track,
    cam: slots[2].sender.track,
    screen: slots[3].sender.track,
  })
  return { m, x, conn, sending }
}

const settle = () => flush()

describe('p2p mute state', () => {
  test('direct controls switch to Protobuf for the lifetime of the negotiated connection', async () => {
    const { m, x, conn, sending } = call()
    const last = () => {
      const bytes: unknown = conn.sent.at(-1)
      if (!(bytes instanceof Uint8Array)) throw new Error('Expected a Protobuf control')
      return decode(bytes) as { type: string; sources?: MediaSources }
    }
    expect(conn.sent[0]).toMatchObject({ type: 'cam', protobuf: 1 })
    const sources = { camera: 'a'.repeat(16), screen: 'b'.repeat(16) }
    const cam = { type: 'cam', on: true, share: false, screen: false, muted: false, sources }
    conn.emit('data', { ...cam, protobuf: 1 })
    m.setMuted(true)
    expect(last()).toMatchObject({ type: 'cam', muted: true })
    m.watchControl('camera')?.set(true)
    expect(last()).toEqual({ type: 'watch', watch: { camera: sources.camera, screen: null } })

    const media = x.media as { peerConnection: { connectionState: string } }
    media.peerConnection.connectionState = 'connected'
    conn.emit('data', encode({ ...cam, screen: true, share: true, muted: true }).buffer)
    await settle()
    expect(m.remoteMuted).toBe(true)
    expect(last()).toEqual({ type: 'preview', share: sources.screen })

    await m.toggleCamera()
    const watch = last().sources
    conn.emit('data', encode({ type: 'watch', watch }))
    await settle()
    expect(sending().cam).toBe(x.cameraTrack)
    conn.emit('data', cam)
    conn.emit('data', new Uint8Array([0xff]))
    conn.emit('data', encode({ type: 'cam', muted: false }))
    expect(m.remoteMuted).toBe(true)
    const next = control()
    x.attachControl(next)
    expect(next.sent[0]).toMatchObject({ type: 'cam', protobuf: 1 })
    m.endMedia()
  })

  test("muting is announced to the peer, and the peer's mute is shown until the call ends", () => {
    const { m, conn } = call()
    m.setMuted(true)
    expect(conn.sent.at(-1)?.muted).toBe(true)
    m.setMuted(false)
    expect(conn.sent.at(-1)?.muted).toBe(false)
    conn.emit('data', { type: 'cam', on: false, share: false, screen: false, muted: true })
    expect(m.remoteMuted).toBe(true)
    conn.emit('data', { type: 'cam', on: false, share: false, screen: false })
    expect(m.remoteMuted).toBe(false)
    conn.emit('data', { type: 'cam', on: false, share: false, screen: false, muted: true })
    conn.emit('close')
    expect(m.remoteMuted).toBe(false)
  })
})

describe('p2p screen share', () => {
  test('direct calls drop the selected media and ignore further announcements', async () => {
    const { m, x, conn, sending } = call()
    await m.toggleCamera()
    await m.toggleShare()
    conn.emit('data', { type: 'cam', on: true, screen: true })
    conn.emit('data', { type: 'watch', watch: conn.sent.filter(s => s.sources).at(-1)?.sources })
    const first = x.cameraTrack
    const capture = x.screen
    m.setMediaChoices({ cameraAllowed: false, screenAllowed: true })
    await settle()
    expect(first?.stopped).toBe(true)
    expect(m.remoteCamOn).toBe(false)
    expect(m.remote?.getVideoTracks()).toHaveLength(0)
    expect(m.remoteScreenOn).toBe(true)
    expect(sending().screen).toBe(capture?.video ?? null)
    m.setMediaChoices({ cameraAllowed: true, screenAllowed: false })
    conn.emit('data', { type: 'cam', on: true, screen: true })
    expect(m.remoteCamOn).toBe(true)
    expect(m.remoteScreenOn).toBe(false)
    expect(m.remoteScreen?.getTracks() ?? []).toHaveLength(0)
    expect(capture?.video.stopped && capture.audio?.stopped).toBe(true)
    expect(m.camOn).toBe(false)
    expect(m.remote?.getAudioTracks()).toHaveLength(1)
  })

  test('a receiver identifies the camera slot before playing it with screens disabled', () => {
    const { m, conn } = call()
    m.setMediaChoices({ cameraAllowed: true, screenAllowed: false })
    expect(m.remote?.getVideoTracks()).toHaveLength(0)
    conn.emit('data', { type: 'cam', on: true, share: true })
    expect(m.remote?.getVideoTracks()).toHaveLength(0)
    conn.emit('data', { type: 'cam', on: true, screen: false })
    expect(m.remote?.getVideoTracks()).toHaveLength(0)
    m.watchControl('camera')?.set(true)
    expect(m.remote?.getVideoTracks()).toHaveLength(1)
    expect(m.remoteCamOn).toBe(true)
  })

  test('each source opens one picker while the other source stays available', async () => {
    const { m } = call()
    const cameras: ((stream: FakeStream) => void)[] = []
    const screens: ((stream: FakeStream) => void)[] = []
    camera = () => new Promise(resolve => cameras.push(resolve))
    display = () => new Promise(resolve => screens.push(resolve))
    const pending = [m.toggleCamera(), m.toggleCamera(), m.toggleShare(), m.toggleShare()]
    expect([cameras.length, screens.length]).toEqual([1, 1])
    const cam = new FakeTrack('video')
    const screen = new FakeTrack('video')
    const audio = new FakeTrack('audio')
    cameras[0](new FakeStream([cam]))
    screens[0](new FakeStream([screen, audio]))
    await Promise.all(pending)
    m.setMediaChoices({ cameraAllowed: false, screenAllowed: false })
    expect([cam.stopped, screen.stopped, audio.stopped]).toEqual([true, true, true])
  })

  test('a screen picked after the switch closes and reopens is stopped', async () => {
    const { m } = call()
    let picked: (stream: FakeStream) => void = () => {}
    display = () =>
      new Promise(resolve => {
        picked = resolve
      })
    const pending = m.toggleShare()
    m.setMediaChoices({ cameraAllowed: true, screenAllowed: false })
    m.setMediaChoices({ cameraAllowed: true, screenAllowed: true })
    const late = new FakeTrack('video')
    picked(new FakeStream([late]))
    await pending
    expect(late.stopped).toBe(true)
    expect(m.shareOn).toBe(false)
  })

  test('a viewer chooses each capture and stopping a stream also drops its audio', async () => {
    const { m, x, conn, sending } = call()
    await m.toggleCamera()
    await m.toggleShare()
    const offer = conn.sent.at(-1)!
    expect(offer).toMatchObject({ type: 'cam', on: true, screen: true, share: true, muted: false })
    const offered = offer.sources!
    expect(sending()).toEqual({ screenAudio: null, cam: null, screen: null })
    conn.emit('data', { type: 'watch', watch: { ...offered, camera: null } })
    await settle()
    expect(sending().screen).toBe(x.screen?.video ?? null)
    expect(sending().screenAudio).toBe(x.screen?.audio ?? null)
    expect(sending().cam).toBeNull()
    conn.emit('data', { type: 'watch', watch: { ...offered, screen: null } })
    await settle()
    expect(sending().cam).toBe(x.cameraTrack)
    expect(sending().screenAudio).toBeNull()
    expect(sending().screen).toBeNull()
    await m.toggleShare()
    await m.toggleShare()
    conn.emit('data', { type: 'watch', watch: offered })
    await settle()
    expect(sending().screen).toBeNull()
    expect(sending().screenAudio).toBeNull()
    conn.emit('close')
    await settle()
    expect(sending().cam).toBeNull()
  })

  test('an older direct caller receives neither capture when it sends only its own media status', async () => {
    const { m, conn, sending } = call()
    await m.toggleShare()
    conn.emit('data', { type: 'cam', on: false, share: false })
    expect(sending()).toEqual({ screenAudio: null, cam: null, screen: null })
    m.setMediaChoices({ cameraAllowed: false, screenAllowed: true })
    m.setMediaChoices({ cameraAllowed: true, screenAllowed: true })
    await m.toggleCamera()
    expect(sending()).toEqual({ screenAudio: null, cam: null, screen: null })
    expect(conn.sent.at(-1)).toMatchObject({ on: true, screen: true })
  })

  test('a current peer never gets the screen on the camera slot', async () => {
    const { m, conn, sending } = call()
    conn.emit('data', { type: 'cam', on: false, share: false, screen: false })
    await m.toggleShare()
    await settle()
    expect(sending().cam).toBeNull()
    expect(m.remoteShareId).toBe(null)
    conn.emit('data', { type: 'cam', on: true, share: true, screen: true })
    expect(m.remoteCamOn).toBe(true)
    expect(m.remoteScreenOn).toBe(true)
    expect(typeof m.remoteShareId).toBe('string')
  })

  test('a screen picked after the call ended is stopped, not added to the next call', async () => {
    const { m, x } = call()
    let resolve: (s: FakeStream) => void = () => {}
    display = () => new Promise(r => (resolve = r))
    const pending = m.toggleShare()
    m.endMedia()
    x.local = new FakeStream([new FakeTrack('audio')])
    const late = new FakeTrack('video')
    resolve(new FakeStream([late]))
    await pending
    expect(late.stopped).toBe(true)
    expect(m.shareOn).toBe(false)
    expect(x.screen).toBe(null)
  })

  test('a camera picked after the call ended is stopped, not added to the next call', async () => {
    const { m, x } = call()
    let resolve: (s: FakeStream) => void = () => {}
    camera = () => new Promise(r => (resolve = r))
    const pending = m.toggleCamera()
    m.endMedia()
    x.local = new FakeStream([new FakeTrack('audio')])
    const late = new FakeTrack('video')
    resolve(new FakeStream([late]))
    await pending
    expect(late.stopped).toBe(true)
    expect(m.camOn).toBe(false)
    expect(x.cameraTrack).toBe(null)
  })

  test('ending the call stops every track and forgets the peer', async () => {
    const { m, x, conn } = call()
    await m.toggleShare()
    await m.toggleCamera()
    conn.emit('data', { type: 'cam', on: true, share: true, screen: true })
    const tracks = [
      ...(x.local?.getTracks() ?? []),
      x.placeholder,
      x.screenPlaceholder,
      x.silence,
      x.cameraTrack,
      x.screen?.video,
      x.screen?.audio,
    ]
    m.endMedia()
    expect(tracks.every(t => t?.stopped)).toBe(true)
    expect(conn.closed).toBe(true)
    expect([m.shareOn, m.camOn, m.remoteCamOn, m.remoteScreenOn]).toEqual([
      false,
      false,
      false,
      false,
    ])
    expect([m.shareId, m.remoteShareId, m.screenView, m.camView, m.local]).toEqual([
      null,
      null,
      null,
      null,
      null,
    ])
  })
})

describe('p2p call setup', () => {
  test('a direct call switches its gated microphone and camera on the negotiated senders', async () => {
    g.AudioContext = undefined
    g.document = {
      createElement: () => ({
        getContext: () => ({ fillRect() {} }),
        captureStream: () => new FakeStream([new FakeTrack('video')]),
      }),
    }
    const devices = new VoiceDevices(null)
    const m = createFileManager({ ...RAW_MIC, devices: () => devices })
    const x = m as unknown as Internals
    x.detector = { ...quiet }
    x.ensurePeer = () => null
    await m.startMedia(true)
    const before = x.local!.getAudioTracks()[0]
    const audio = slot('audio', before)
    const slots = [audio, slot('audio', x.silence), slot('video', null), slot('video', null)]
    x.media = { peerConnection: { getTransceivers: () => slots }, close() {} }
    const conn = control()
    x.attachControl(conn)
    m.cameraPreview.prompt.subscribe(prompt => prompt?.finish(true))
    await m.toggleCamera()
    conn.emit('data', { type: 'watch', watch: conn.sent.filter(s => s.sources).at(-1)?.sources })
    await settle()
    const first = x.cameraTrack
    await devices.choose('audioinput', 'usb')
    await devices.choose('videoinput', 'usb-camera')
    await settle()
    expect(before.stopped).toBe(true)
    expect(audio.sender.track).toBe(x.local!.getAudioTracks()[0])
    expect(audio.sender.track?.enabled).toBe(false)
    expect(first?.stopped).toBe(true)
    expect(slots[2].sender.track).toBe(x.cameraTrack)
    m.endMedia()
    expect(audio.sender.track?.stopped).toBe(true)
  })

  test('a missing video placeholder leaves an audio-only call usable', async () => {
    g.document = { createElement: () => ({ getContext: () => null }) }
    const m = createFileManager()
    const x = m as unknown as Internals
    x.ensurePeer = () => null
    await m.startMedia()
    expect(x.placeholder).toBeNull()
    expect(x.local?.getAudioTracks()).toHaveLength(1)
    expect(x.silence?.enabled).toBe(false)
    expect(
      await m.toggleCamera().then(
        () => true,
        () => false
      )
    ).toBe(false)
    expect(
      await m.toggleShare().then(
        () => true,
        () => false
      )
    ).toBe(false)
    m.endMedia()
  })

  test('a failed peer setup releases every capture and leaves no active microphone', async () => {
    const track = new FakeTrack('audio')
    const video = new FakeTrack('video')
    g.navigator = { mediaDevices: { getUserMedia: async () => new FakeStream([track]) } }
    g.document = {
      createElement: () => ({
        getContext: () => null,
        captureStream: () => new FakeStream([video]),
      }),
    }
    const m = createFileManager()
    const x = m as unknown as Internals
    x.detector = { ...quiet }
    x.ensurePeer = () => {
      throw new Error('no peer')
    }
    expect(
      await m.startMedia().then(
        () => true,
        () => false
      )
    ).toBe(false)
    expect(track.stopped && video.stopped).toBe(true)
    expect(x.local).toBeNull()
    expect(x.silence).toBeNull()
  })

  test('a missing selected microphone suggests recovery without using another device', async () => {
    const devices = new VoiceDevices(null)
    await devices.choose('audioinput', 'missing')
    let asked = 0
    g.navigator = {
      mediaDevices: {
        getUserMedia: async () => {
          asked++
          throw new DOMException('Not connected', 'OverconstrainedError')
        },
      },
    }
    const m = createFileManager({ ...RAW_MIC, devices: () => devices })
    const error = await m.startMedia().then(
      () => '',
      (e: Error) => e.message
    )
    expect(error).toContain('choose another in Settings')
    expect(asked).toBe(1)
    expect(devices.current('audioinput')).toBe('missing')
  })

  test('without an AudioContext the screen audio slot gets a silent track', async () => {
    g.AudioContext = class {
      constructor() {
        throw new Error('no audio')
      }
    }
    g.document = {
      createElement: () => ({
        getContext: () => ({ fillRect() {} }),
        captureStream: () => new FakeStream([new FakeTrack('video')]),
      }),
    }
    const m = createFileManager()
    const x = m as unknown as Internals
    x.detector = { ...quiet }
    x.ensurePeer = () => null
    await m.startMedia()
    const mic = x.local?.getAudioTracks()[0]
    expect(x.silence === null || x.silence === mic).toBe(false)
    expect(x.silence?.kind).toBe('audio')
    expect(x.silence?.enabled).toBe(false)
    const sent = (m as unknown as { callStream: () => FakeStream }).callStream()
    expect(sent.getTracks().map(t => t.kind)).toEqual(['audio', 'audio', 'video', 'video'])
    m.endMedia()
    expect(x.silence).toBe(null)
  })
})

describe('p2p call acceptance', () => {
  type Conn = ReturnType<typeof incoming>
  function incoming(peer: string, call?: string) {
    const on = new Map<string, Handler>()
    return {
      peer,
      metadata: call === undefined ? undefined : { call },
      open: true,
      answered: false,
      closed: false,
      on(event: string, cb: Handler) {
        on.set(event, cb)
      },
      emit(event: string, arg?: unknown) {
        on.get(event)?.(arg)
      },
      answer() {
        this.answered = true
      },
      send() {},
      close() {
        this.closed = true
        this.emit('close')
      },
    }
  }
  interface Gate {
    incomingMedia: (c: Conn) => void
    incomingControl: (c: Conn) => void
    media: unknown
    control: unknown
    local: FakeStream | null
    detector: unknown
    ensurePeer: () => unknown
  }
  const inCall = () => {
    const m = createFileManager()
    const x = m as unknown as Gate
    x.detector = { ...quiet }
    x.ensurePeer = () => null
    x.local = new FakeStream([new FakeTrack('audio')])
    return { m, x }
  }
  const answered = (c: Conn) => [c.answered, c.closed]

  test('nothing is answered without a call the user accepted and the server bound', () => {
    const { m, x } = inCall()
    const early = incoming('caller', 'c1')
    x.incomingMedia(early)
    expect(answered(early)).toEqual([false, true])
    m.endMedia()
    const idle = incoming('caller', 'c1')
    x.incomingMedia(idle)
    expect(answered(idle)).toEqual([false, true])
  })

  test('only the bound caller with the call id gets an answer, and only once', () => {
    const { m, x } = inCall()
    m.expectCall()
    const attacker = incoming('mallory', 'c1')
    const caller = incoming('caller', 'c1')
    x.incomingMedia(attacker)
    x.incomingMedia(caller)
    expect([answered(attacker), answered(caller)]).toEqual([
      [false, false],
      [false, false],
    ])
    expect(m.bind({ callId: 'c1', peer: 'caller', dial: false })).toBe(true)
    expect(m.bind({ callId: 'c1', peer: 'caller', dial: false })).toBe(false)
    expect([answered(attacker), answered(caller)]).toEqual([
      [false, true],
      [true, false],
    ])
    for (const c of [
      incoming('mallory', 'c1'),
      incoming('caller', 'c2'),
      incoming('caller'),
      incoming('caller', 'c1'),
    ]) {
      x.incomingMedia(c)
      expect(answered(c)).toEqual([false, true])
    }
    expect(x.media).toBe(caller)
  })

  test('the control channel comes only from the caller, and a second one is refused', () => {
    const { m, x } = inCall()
    m.bind({ callId: 'c1', peer: 'caller', dial: false })
    const spoof = incoming('mallory', 'c1')
    x.incomingControl(spoof)
    spoof.emit('data', { type: 'cam', on: true, share: true, screen: true, muted: true })
    expect([spoof.closed, m.remoteCamOn, m.remoteMuted]).toEqual([true, false, false])
    const control = incoming('caller', 'c1')
    x.incomingControl(control)
    expect(x.control).toBe(control)
    const again = incoming('caller', 'c1')
    x.incomingControl(again)
    expect([again.closed, x.control]).toEqual([true, control])
    control.emit('data', { type: 'cam', on: true, share: false, screen: false, muted: true })
    expect([m.remoteCamOn, m.remoteMuted]).toEqual([true, true])
  })

  test('the caller answers nothing and dials the bound tab with the call id', () => {
    const { m, x } = inCall()
    const dialed: unknown[] = []
    x.ensurePeer = () => ({
      call: (peer: string, _stream: unknown, opts: unknown) => {
        dialed.push(['call', peer, opts])
        return incoming(peer)
      },
      connect: (peer: string, opts: unknown) => {
        dialed.push(['connect', peer, opts])
        return incoming(peer)
      },
    })
    m.dial()
    expect(dialed).toEqual([])
    m.bind({ callId: 'c9', peer: 'callee-tab', dial: true })
    const knock = incoming('callee-tab', 'c9')
    x.incomingMedia(knock)
    expect(answered(knock)).toEqual([false, true])
    m.dial()
    m.dial()
    expect(dialed).toEqual([
      ['call', 'callee-tab', { metadata: { call: 'c9' } }],
      ['connect', 'callee-tab', { label: 'call', reliable: true, metadata: { call: 'c9' } }],
    ])
  })

  test('a flood from one peer id cannot push out the real caller', () => {
    const { m, x } = inCall()
    const timers = globalThis as unknown as { setTimeout: typeof setTimeout }
    const real = timers.setTimeout
    timers.setTimeout = (() => 0) as unknown as typeof setTimeout
    try {
      m.expectCall()
    } finally {
      timers.setTimeout = real
    }
    const flood = [1, 2, 3, 4, 5].map(() => incoming('attacker', 'c1'))
    for (const c of flood) x.incomingMedia(c)
    const caller = incoming('caller', 'c1')
    x.incomingMedia(caller)
    expect(flood.map(c => c.closed)).toEqual([true, true, true, true, false])
    expect(caller.closed).toBe(false)
    m.bind({ callId: 'c1', peer: 'caller', dial: false })
    expect(answered(caller)).toEqual([true, false])
    expect(flood[4].closed).toBe(true)
  })

  test('held connections are dropped when no binding comes, and ending the call forgets it', async () => {
    const { m, x } = inCall()
    const timers = globalThis as unknown as { setTimeout: typeof setTimeout }
    const real = timers.setTimeout
    let fire: () => void = () => {}
    timers.setTimeout = ((fn: () => void) => {
      fire = fn
      return 0
    }) as unknown as typeof setTimeout
    try {
      m.expectCall()
    } finally {
      timers.setTimeout = real
    }
    const held = [incoming('a', 'c1'), incoming('b', 'c1'), incoming('c', 'c1')]
    for (const c of held) x.incomingMedia(c)
    expect(held.map(c => c.closed)).toEqual([true, false, false])
    fire()
    expect(held.map(c => c.closed)).toEqual([true, true, true])
    m.bind({ callId: 'c1', peer: 'caller', dial: false })
    m.endMedia()
    x.local = new FakeStream([new FakeTrack('audio')])
    const late = incoming('caller', 'c1')
    x.incomingMedia(late)
    expect(answered(late)).toEqual([false, true])
  })
})
