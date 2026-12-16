import { afterEach, describe, expect, test } from 'bun:test'
import { noStreaming, type Streaming } from '../platform/streaming'
import { setNativeAudio, setPhoneScreen, setStreaming } from '../platform'
import { noPhoneScreen } from '../platform/mobile_screen'
import { noShareAudio } from '../platform/share_audio'
import { previewBudget } from '../share_preview'
import {
  canShareAudio,
  canShareScreen,
  captureScreen as capture,
  PLAIN_SHARE,
  stopScreen,
  retuneCapture,
  shareAudio,
  tuneScreen,
  type ScreenCapture,
} from '../screen'
import {
  DEFAULT_SHARE_CAPS,
  DEFAULT_SHARE_OPTIONS,
  shareTarget,
  type ShareTarget,
} from '../screen_options'

const TEXT = PLAIN_SHARE.target()
const SMOOTH = shareTarget({ ...DEFAULT_SHARE_OPTIONS, preset: 'smooth' }, DEFAULT_SHARE_CAPS)
const captureScreen = (target: ShareTarget = TEXT, audio = true) => capture(target, audio)

interface Params {
  encodings: { maxBitrate?: number; maxFramerate?: number; scaleResolutionDownBy?: number }[]
  degradationPreference?: string
}

function sender(opts: { encodings?: number; preset?: boolean; rejectDegradation?: boolean } = {}) {
  const enc = opts.preset ? { maxBitrate: TEXT.bitrate, maxFramerate: TEXT.fps } : {}
  let params: Params = {
    encodings: Array.from({ length: opts.encodings ?? 1 }, () => ({ ...enc })),
  }
  let sets = 0
  return {
    get params() {
      return params
    },
    get sets() {
      return sets
    },
    getParameters: () => structuredClone(params),
    async setParameters(next: Params) {
      if (opts.rejectDegradation && next.degradationPreference !== params.degradationPreference)
        throw new Error('degradationPreference not supported')
      sets++
      params = structuredClone(next)
    },
  }
}

describe('tuneScreen', () => {
  test('caps bitrate and frame rate and keeps resolution', async () => {
    const s = sender()
    await tuneScreen(s as unknown as RTCRtpSender, TEXT)
    expect(s.params.encodings[0]).toEqual({ maxBitrate: 4_500_000, maxFramerate: 30 })
    expect(s.params.degradationPreference).toBe('maintain-resolution')
  })

  test('a browser that rejects the degradation preference gets the caps', async () => {
    const s = sender({ rejectDegradation: true })
    await tuneScreen(s as unknown as RTCRtpSender, TEXT)
    expect(s.params.encodings[0].maxBitrate).toBe(TEXT.bitrate)
    expect(s.params.degradationPreference).toBeUndefined()
  })

  test('caps set up front get the degradation preference, once', async () => {
    const s = sender({ preset: true })
    await tuneScreen(s as unknown as RTCRtpSender, TEXT)
    expect(s.params.degradationPreference).toBe('maintain-resolution')
    const after = s.sets
    expect(after).toBe(1)
    await tuneScreen(s as unknown as RTCRtpSender, TEXT)
    expect(s.sets).toBe(after)
  })

  test('a sender that is not negotiated yet is left alone', async () => {
    const s = sender({ encodings: 0 })
    await tuneScreen(s as unknown as RTCRtpSender, TEXT)
    expect(s.sets).toBe(0)
  })

  test('a preview picture is sent small and slow, and the share after it at its own size again', async () => {
    const s = sender({ preset: true })
    await tuneScreen(s as unknown as RTCRtpSender, previewBudget(1080))
    expect(s.params.encodings[0]).toEqual({
      maxBitrate: 150_000,
      maxFramerate: 5,
      scaleResolutionDownBy: 6,
    })
    await tuneScreen(s as unknown as RTCRtpSender, TEXT)
    expect(s.params.encodings[0]).toEqual({
      maxBitrate: 4_500_000,
      maxFramerate: 30,
      scaleResolutionDownBy: 1,
    })
    expect(s.params.degradationPreference).toBe('maintain-resolution')
  })

  test('a browser without setParameters is left alone', async () => {
    await tuneScreen({} as RTCRtpSender, TEXT)
  })

  test('a smooth share keeps its frame rate, and a changed budget is set again', async () => {
    const s = sender({ preset: true })
    await tuneScreen(s as unknown as RTCRtpSender, SMOOTH)
    expect(s.params.encodings[0]).toEqual({ maxBitrate: 6_000_000, maxFramerate: 60 })
    expect(s.params.degradationPreference).toBe('maintain-framerate')
  })
})

class Track extends EventTarget {
  contentHint = ''
  stopped = false
  constraints: Record<string, unknown> = {}
  constructor(
    public kind: 'audio' | 'video',
    private base: Record<string, unknown> = {},
    private applies = false
  ) {
    super()
  }
  stop() {
    this.stopped = true
  }
  getSettings() {
    return { ...this.base, ...(this.applies ? this.constraints : {}) }
  }
  async applyConstraints(c: Record<string, unknown>) {
    this.constraints = c
  }
}

const media = (tracks: Track[]) => ({
  getTracks: () => tracks,
  getVideoTracks: () => tracks.filter(t => t.kind === 'video'),
  getAudioTracks: () => tracks.filter(t => t.kind === 'audio'),
})

describe('captureScreen', () => {
  const g = globalThis as { navigator?: unknown }
  const real = g.navigator
  afterEach(() => {
    g.navigator = real
  })
  const asked: unknown[] = []
  const display = (answer: (opts: unknown) => unknown, supported: Record<string, boolean> = {}) => {
    asked.length = 0
    g.navigator = {
      mediaDevices: {
        getSupportedConstraints: () => supported,
        getDisplayMedia: async (opts: unknown) => {
          asked.push(opts)
          return answer(opts)
        },
      },
    }
  }

  test('the device works for a share until it is stopped or ends, guarding whole screens', async () => {
    const holds: { screen: boolean; ended: number }[] = []
    const fake: Streaming = {
      hold: screen => {
        const hold = { screen, ended: 0 }
        holds.push(hold)
        return () => void hold.ended++
      },
    }
    setStreaming(fake)
    try {
      display(() => media([new Track('video', { displaySurface: 'monitor' })]))
      const screen = await captureScreen()
      expect(holds).toEqual([{ screen: true, ended: 0 }])
      if (!screen) throw new Error('no capture')
      stopScreen(screen)
      expect(holds[0].ended).toBe(1)
      const video = new Track('video', { displaySurface: 'window' })
      display(() => media([video]))
      const win = await captureScreen()
      expect(holds[1]).toEqual({ screen: false, ended: 0 })
      video.dispatchEvent(new Event('ended'))
      video.dispatchEvent(new Event('ended'))
      expect(holds[1].ended).toBe(1)
      display(() => {
        throw Object.assign(new Error('closed'), { name: 'NotAllowedError' })
      })
      expect(await captureScreen()).toBe(null)
      expect(holds).toHaveLength(2)
      expect(win?.video === (video as unknown)).toBe(true)
    } finally {
      setStreaming(noStreaming)
    }
  })

  test("the desktop app's own sound capture takes the place of the webview's", async () => {
    const sound = new Track('audio')
    let stopped = 0
    let starts = 0
    setNativeAudio({
      offer: () => ({ system: true, apps: null }),
      probe: async () => ({ system: true, apps: null }),
      start: async () => {
        starts++
        return {
          track: sound as unknown as MediaStreamTrack,
          stop: () => void stopped++,
        }
      },
    })
    try {
      display(() => media([new Track('video', { displaySurface: 'monitor' })]))
      const got = await capture(TEXT, true)
      expect((asked[0] as { audio: unknown }).audio).toBe(false)
      expect((asked[0] as { systemAudio: unknown }).systemAudio).toBe('exclude')
      expect(got?.audio === (sound as unknown)).toBe(true)
      expect(got?.audioNote).toBe(false)
      expect(sound.contentHint).toBe('music')
      if (!got) throw new Error('no capture')
      stopScreen(got)
      expect(stopped).toBe(1)
      display(() => media([new Track('video', { displaySurface: 'monitor' })]))
      expect((await capture(TEXT, false))?.audio).toBe(null)
      expect(starts).toBe(1)
      setNativeAudio({
        offer: () => ({ system: true, apps: null }),
        probe: async () => ({ system: true, apps: null }),
        start: async () => null,
      })
      display(() => media([new Track('video', { displaySurface: 'monitor' })]))
      const without = await capture(TEXT, true)
      expect(without?.audio).toBe(null)
      expect(without?.audioNote).toBe(true)
    } finally {
      setNativeAudio(noShareAudio)
    }
  })

  test('a screen closed while its application audio starts releases the late capture', async () => {
    const video = Object.assign(new Track('video'), { readyState: 'live' })
    let stopped = false
    const offer = { system: true, apps: null }
    setNativeAudio({
      offer: () => offer,
      probe: async () => offer,
      start: async () => {
        video.readyState = 'ended'
        return {
          track: new Track('audio') as unknown as MediaStreamTrack,
          stop: () => {
            stopped = true
          },
        }
      },
    })
    try {
      display(() => media([video]))
      expect(await capture(TEXT, true)).toBeNull()
      expect(stopped).toBe(true)
    } finally {
      setNativeAudio(noShareAudio)
    }
  })

  test('shares only the chosen application when the desktop lists audio streams', async () => {
    const offer = { system: false, apps: [{ id: '9:13', label: 'Player' }] }
    const starts: (string | null)[] = []
    setNativeAudio({
      offer: () => offer,
      probe: async () => offer,
      start: async id => {
        starts.push(id)
        return null
      },
    })
    try {
      display(() => media([new Track('video', { displaySurface: 'window' })]))
      expect((await capture(TEXT, true))?.audioNote).toBe(false)
      expect(starts).toEqual([])
      expect((asked[0] as { audio: unknown }).audio).toBe(false)
      expect((await capture(TEXT, true, { kind: 'window', audioApp: '9:13' }))?.audioNote).toBe(
        true
      )
      expect(starts).toEqual(['9:13'])
    } finally {
      setNativeAudio(noShareAudio)
    }
  })

  test("a phone without screen capture in its webview shares the app's mirror of the screen", async () => {
    g.navigator = { mediaDevices: {} }
    expect(canShareScreen()).toBe(false)
    const mirror = new Track('video')
    const asks: [number, number][] = []
    let stopped = 0
    let answer = true
    setPhoneScreen({
      available: () => true,
      capture: async (height, fps) => {
        asks.push([height, fps])
        return answer
          ? { track: mirror as unknown as MediaStreamTrack, stop: () => void stopped++ }
          : null
      },
    })
    try {
      expect(canShareScreen()).toBe(true)
      expect(canShareAudio()).toBe(false)
      const got = await capture(SMOOTH, true)
      expect(asks).toEqual([[1440, 60]])
      expect(got?.video === (mirror as unknown)).toBe(true)
      expect(got?.audio).toBe(null)
      expect(got?.audioNote).toBe(false)
      expect(mirror.contentHint).toBe('motion')
      mirror.dispatchEvent(new Event('ended'))
      expect(stopped).toBe(1)
      answer = false
      expect(await capture(TEXT, false)).toBe(null)
    } finally {
      setPhoneScreen(noPhoneScreen)
    }
  })

  test('a window share asks the picker for windows first, a screen share for screens', async () => {
    display(() => media([new Track('video', { displaySurface: 'window' })]))
    await capture(TEXT, true, { kind: 'window' })
    expect((asked[0] as { displaySurface?: string }).displaySurface).toBe('window')
    display(() => media([new Track('video', { displaySurface: 'monitor' })]))
    await capture(TEXT, true)
    expect((asked[0] as { displaySurface?: string }).displaySurface).toBe('monitor')
  })

  test('a capture device shares its picture alone, under the share target', async () => {
    const asks: { video: MediaTrackConstraints & { deviceId?: unknown }; audio: boolean }[] = []
    const camera = new Track('video')
    const sound = new Track('audio')
    g.navigator = {
      mediaDevices: {
        getUserMedia: async (c: (typeof asks)[number]) => {
          asks.push(c)
          return media([camera, sound])
        },
      },
    }
    const got = await capture(SMOOTH, true, { kind: 'device', id: 'card' })
    expect(asks[0].audio).toBe(false)
    expect(asks[0].video.deviceId).toEqual({ exact: 'card' })
    expect(asks[0].video.frameRate).toEqual({ ideal: 60, max: 60 })
    expect(got?.video === (camera as unknown)).toBe(true)
    expect(got?.audio).toBe(null)
    expect(sound.stopped).toBe(true)
    expect(camera.contentHint).toBe('motion')
    await capture(SMOOTH, true, { kind: 'device', id: null })
    expect(asks[1].video.deviceId).toBeUndefined()
    g.navigator = {
      mediaDevices: {
        getUserMedia: async () => {
          throw Object.assign(new Error('denied'), { name: 'NotAllowedError' })
        },
      },
    }
    const failed = await capture(SMOOTH, true, { kind: 'device', id: 'card' }).then(
      () => null,
      (e: unknown) => (e as Error).message
    )
    expect(failed).toBe('Allow camera access to share a capture device')
  })

  test('asks for audio without our own playback, and tags the tracks', async () => {
    const video = new Track('video', { displaySurface: 'browser' })
    const audio = new Track('audio')
    display(() => media([video, audio]))
    const got = await captureScreen()
    expect(asked[0]).toEqual({
      video: { width: { max: 1920 }, height: { max: 1080 }, frameRate: { ideal: 30, max: 30 } },
      audio: { restrictOwnAudio: true, suppressLocalAudioPlayback: false },
      systemAudio: 'include',
      displaySurface: 'monitor',
      selfBrowserSurface: 'exclude',
      surfaceSwitching: 'include',
      monitorTypeSurfaces: 'include',
    })
    expect(got?.video === (video as unknown)).toBe(true)
    expect(got?.audio === (audio as unknown)).toBe(true)
    expect(video.contentHint).toBe('text')
    expect(audio.contentHint).toBe('music')
  })

  test('a browser that rejects the richer options gets a plain request', async () => {
    const video = new Track('video')
    display(opts => {
      if (asked.length === 1) throw new TypeError('unknown option')
      expect(opts).toEqual({ video: true })
      return media([video])
    })
    const got = await captureScreen()
    expect(asked).toHaveLength(2)
    expect(got?.video === (video as unknown)).toBe(true)
    expect(got?.audio).toBe(null)
  })

  test('a closed picker resolves to null, other errors throw', async () => {
    for (const name of ['NotAllowedError', 'AbortError']) {
      display(() => {
        throw Object.assign(new Error('closed'), { name })
      })
      expect(await captureScreen()).toBe(null)
      expect(asked).toHaveLength(1)
    }
    display(() => {
      throw Object.assign(new Error('busy'), { name: 'NotReadableError' })
    })
    const failed = await captureScreen().then(
      () => null,
      (e: unknown) => (e as Error).message
    )
    expect(failed).toBe('busy')
  })

  test('whole-screen audio that may carry our own playback is not sent', async () => {
    const video = new Track('video', { displaySurface: 'monitor' })
    const audio = new Track('audio', { restrictOwnAudio: false })
    display(() => media([video, audio]))
    const got = await captureScreen()
    expect(got?.video === (video as unknown)).toBe(true)
    expect(got?.audio).toBe(null)
    expect(audio.stopped).toBe(true)
    expect(audio.constraints).toEqual({ restrictOwnAudio: true })
    expect(got?.audioNote).toBe(true)
  })

  test('window audio is held to the same rule, tab audio is always kept', async () => {
    const win = new Track('audio', { restrictOwnAudio: false })
    display(() => media([new Track('video', { displaySurface: 'window' }), win]))
    const shared = await captureScreen()
    expect(shared?.audio).toBe(null)
    expect(shared?.audioNote).toBe(true)
    const tab = new Track('audio', { restrictOwnAudio: false })
    display(() => media([new Track('video', { displaySurface: 'browser' }), tab]))
    const got = await captureScreen()
    expect(got?.audio === (tab as unknown)).toBe(true)
    expect(got?.audioNote).toBe(false)
    expect(tab.stopped).toBe(false)
  })

  test('a whole screen without audio gets the note only where we would drop it', async () => {
    display(() => media([new Track('video', { displaySurface: 'monitor' })]))
    expect((await captureScreen())?.audioNote).toBe(true)
    display(() => media([new Track('video', { displaySurface: 'monitor' })]), {
      restrictOwnAudio: true,
    })
    expect((await captureScreen())?.audioNote).toBe(false)
    display(() => media([new Track('video', { displaySurface: 'browser' })]))
    expect((await captureScreen())?.audioNote).toBe(false)
  })

  test('whole-screen audio is kept where the browser leaves our playback out', async () => {
    for (const [base, applies] of [
      [{ restrictOwnAudio: true }, false],
      [{ restrictOwnAudio: false }, true],
    ] as const) {
      const audio = new Track('audio', base, applies)
      display(() => media([new Track('video', { displaySurface: 'monitor' }), audio]))
      const got = await captureScreen()
      expect(got?.audio === (audio as unknown)).toBe(true)
      expect(audio.stopped).toBe(false)
      expect(got?.audioNote).toBe(false)
    }
  })

  test('a share without audio asks for none and gives no note', async () => {
    const video = new Track('video', { displaySurface: 'monitor' })
    const audio = new Track('audio', { restrictOwnAudio: false })
    display(() => media([video, audio]))
    const got = await captureScreen(SMOOTH, false)
    const { video: limits, audio: wanted, systemAudio } = asked[0] as Record<string, unknown>
    expect(limits).toEqual({
      width: { max: 2560 },
      height: { max: 1440 },
      frameRate: { ideal: 60, max: 60 },
    })
    expect({ wanted, systemAudio }).toEqual({ wanted: false, systemAudio: 'exclude' })
    expect(got?.audio).toBe(null)
    expect(audio.stopped).toBe(true)
    expect(got?.audioNote).toBe(false)
    expect(video.contentHint).toBe('motion')
  })

  test('a running capture takes a new hint and picture limits', async () => {
    const video = new Track('video')
    await retuneCapture(
      { video, audio: null, audioNote: false, release: () => {} } as unknown as ScreenCapture,
      SMOOTH
    )
    expect(video.contentHint).toBe('motion')
    expect(video.constraints).toEqual({
      width: { max: 2560 },
      height: { max: 1440 },
      frameRate: { ideal: 60, max: 60 },
    })
  })

  test('share audio is offered only where the browser names the display audio constraints', () => {
    display(() => media([]))
    expect(canShareAudio()).toBe(false)
    display(() => media([]), { suppressLocalAudioPlayback: true })
    expect(canShareAudio()).toBe(true)
    display(() => media([]), { restrictOwnAudio: true })
    expect(canShareAudio()).toBe(true)
    g.navigator = { mediaDevices: { getSupportedConstraints: () => ({ restrictOwnAudio: true }) } }
    expect(canShareAudio()).toBe(false)
  })

  test('a capture without video is stopped and dropped', async () => {
    const audio = new Track('audio')
    display(() => media([audio]))
    expect(await captureScreen()).toBe(null)
    expect(audio.stopped).toBe(true)
  })
})

describe('shareAudio', () => {
  const facts = { surface: 'monitor', audio: true, restricted: false, canRestrict: true }

  test('whole-screen or window audio is dropped, with the note, unless restricted', () => {
    for (const surface of ['monitor', 'window', undefined]) {
      expect(shareAudio({ ...facts, surface })).toEqual({ keep: false, note: true })
      expect(shareAudio({ ...facts, surface, restricted: true })).toEqual({
        keep: true,
        note: false,
      })
    }
  })

  test('tab audio is kept without the note, restricted or not', () => {
    for (const restricted of [false, true])
      for (const canRestrict of [false, true])
        expect(shareAudio({ ...facts, surface: 'browser', restricted, canRestrict })).toEqual({
          keep: true,
          note: false,
        })
  })

  test('no audio gets the note only for a whole screen the browser could not restrict', () => {
    const none = { ...facts, audio: false }
    expect(shareAudio({ ...none, canRestrict: false })).toEqual({ keep: false, note: true })
    expect(shareAudio(none)).toEqual({ keep: false, note: false })
    for (const surface of ['browser', 'window'])
      expect(shareAudio({ ...none, surface, canRestrict: false })).toEqual({
        keep: false,
        note: false,
      })
  })
})
