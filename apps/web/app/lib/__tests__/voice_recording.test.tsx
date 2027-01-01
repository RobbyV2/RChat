import { afterEach, expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { VoiceRecorder } from '../../components/voice_note/recorder'
import { ManualTime } from '../clock'
import { endpointsFrom } from '../instances'
import { matchesMedia } from '../profile_posts/photo'
import {
  RECORD_SECONDS,
  recordingFile,
  recordVoice,
  type RecordingStep,
} from '../voice_note/record'
import { recordingScope } from '../voice_note/record_scope'
import { me } from './fixtures'
import { testAccount } from './test_account'

const when = Date.UTC(2026, 1, 3, 4, 5, 6)
const opus = 'audio/webm;codecs=opus'
const aac = 'audio/mp4;codecs=mp4a.40.2'
const hex = (s: string) => Buffer.from(s.replaceAll(' ', ''), 'hex')

// A live segment, two open-ended clusters, one 20 ms Opus packet in each.
const webm = Buffer.concat([
  hex('1a45dfa3 87 4282 84 7765626d'),
  hex('18538067 01ffffffffffffff'),
  hex('1549a966 87 2ad7b1 83 0f4240'),
  hex('1654ae6b ab ae a9 d7 81 01 83 81 02 86 86 415f4f505553'),
  hex('63a2 93 4f70757348656164 0101000080bb0000000000 e1 83 9f8101'),
  hex('1f43b675 ff e78100 a387 81000080 f8fffe'),
  hex('1f43b675 ff e78114 a387 81000080 f8fffe'),
])

function words(...values: number[]) {
  const result = Buffer.alloc(4 * values.length)
  values.forEach((v, i) => result.writeUInt32BE(v, 4 * i))
  return result
}

function box(type: string, ...values: Buffer[]) {
  const contents = Buffer.concat([Buffer.from(type), ...values])
  return Buffer.concat([words(contents.length + 4), contents])
}

function fragmented(initial?: 'stco' | 'co64') {
  const ftyp = box('ftyp', Buffer.from('isom'), words(0))
  const ticks = initial ? 2560 : 0
  const clock = words(0, 0, 0, 48000, ticks, 0)
  const mvhd = box('mvhd', clock, Buffer.alloc(76))
  const tkhd = box('tkhd', words(3, 0, 0, 1, 0, ticks), Buffer.alloc(60))
  const hdlr = box('hdlr', words(0, 0), Buffer.from('soun'), Buffer.alloc(12))
  const esds = box('esds', words(0), hex('031900010004114015000000000000000000000005021190060102'))
  const mp4a = box('mp4a', words(0, 1, 0, 0, 0x20010, 0, 48000 * 65536), esds)
  const tables = [box('stsd', words(0, 1), mp4a)]
  const prefix = [ftyp]
  if (initial) {
    // Two chunks separated by padding. The second contains two samples.
    const start = ftyp.length + 8
    const wide = initial === 'co64'
    const n = wide ? 4 : 3
    const opening = hex('000102030405060708090a0b')
    prefix.push(box('mdat', opening.subarray(0, n), hex('ffff'), opening.subarray(n)))
    tables.push(
      box('stts', words(0, 2, 1, 512, 2, 1024)),
      box('stsc', words(0, 2, 1, 1, 1, 2, 2, 1)),
      box('stsz', wide ? words(0, 4, 3) : words(0, 0, 3, 3, 4, 5)),
      box(
        initial,
        words(0, 2),
        wide ? words(0, start, 0, start + n + 2) : words(start, start + n + 2)
      )
    )
  }
  const stbl = box('stbl', ...tables)
  const dinf = box('dinf', box('dref', words(0, 1), box('url ', words(1))))
  const mdia = box('mdia', box('mdhd', clock), hdlr, box('minf', dinf, stbl))
  const mvex = box('mvex', box('trex', words(0, 1, 1, 1024, 0, 0)))
  const movie = box('moov', mvhd, box('trak', tkhd, mdia), mvex)
  const tfhd = box('tfhd', words(0x20010, 1, 4))
  const fragment = (offset: number) =>
    box('moof', box('traf', tfhd, box('trun', words(1, 2, offset))))
  const data = box('mdat', words(1, 2))
  return Buffer.concat([
    ...prefix,
    movie,
    fragment(fragment(0).length + 8),
    data,
    fragment(fragment(0).length + 8),
    data,
  ])
}

const file = (data: Buffer, mime: string, max = 8192) =>
  recordingFile([new Blob([new Uint8Array(data)], { type: mime })], mime, when, max)

test('a live Opus recording gets an exact MIME, stable UTC name and packet duration', async () => {
  const result = await file(webm, opus)
  expect(result.name).toBe('voice-20260203-040506.webm')
  expect(result.type).toBe('audio/webm')
  const bytes = Buffer.from(await result.arrayBuffer())
  expect(matchesMedia(bytes, result.type)).toBe(true)
  expect(bytes.readDoubleBE(bytes.indexOf(hex('448988')) + 3)).toBe(40)
  expect(await (await file(bytes, '')).arrayBuffer()).toEqual(await result.arrayBuffer())
})

test('Firefox zero-duration WebM preserves the SeekHead and every offset when finalized', async () => {
  for (const width of [8, 4]) {
    const header = Buffer.concat([
      webm.subarray(0, webm.indexOf(hex('1549a966'))),
      hex('114d9b74 0100000000000000'),
      hex('1549a966 01000000000000'),
      Buffer.from([10 + width]),
      hex('2ad7b1 83 0f4240 4489'),
      Buffer.from([0x80 + width]),
    ])
    const raw = Buffer.concat([
      header,
      Buffer.alloc(width),
      webm.subarray(webm.indexOf(hex('1654ae6b'))),
    ])
    const result = await file(raw, opus, raw.length)
    const expected = Buffer.from(raw)
    if (width === 8) expected.writeDoubleBE(40, header.length)
    else expected.writeFloatBE(40, header.length)
    expect(Buffer.from(await result.arrayBuffer())).toEqual(expected)
    for (const invalid of [NaN, Infinity, -1, 86_400_001_000]) {
      if (width === 8) raw.writeDoubleBE(invalid, header.length)
      else raw.writeFloatBE(invalid, header.length)
      await expect(file(raw, opus)).rejects.toThrow()
    }
  }
})

test('fragmented AAC becomes a self-contained audio-only MP4 with real sample tables', async () => {
  const result = await file(fragmented(), aac)
  expect(result.name).toBe('voice-20260203-040506.m4a')
  expect(result.type).toBe('audio/mp4')
  const bytes = Buffer.from(await result.arrayBuffer())
  expect(matchesMedia(bytes, result.type)).toBe(true)
  expect(bytes.includes('moof')).toBe(false)
  expect(bytes.includes('mvex')).toBe(false)
  const value = (type: string, at: number) => bytes.readUInt32BE(bytes.indexOf(type) + 4 + at)
  expect(value('mvhd', 16)).toBe(4096)
  expect(value('tkhd', 20)).toBe(4096)
  expect(value('mdhd', 16)).toBe(4096)
  expect(value('stsz', 8)).toBe(4)
  expect(value('stts', 12)).toBe(1024)
  const offset = value('stco', 8)
  expect(offset).toBe(bytes.indexOf('mdat') + 4)
  expect(bytes.subarray(offset, offset + 16)).toEqual(words(1, 2, 1, 2))
  expect(await (await file(bytes, aac)).arrayBuffer()).toEqual(await result.arrayBuffer())
  bytes.writeUInt32BE(0, bytes.indexOf('stts') + 16)
  await expect(file(bytes, aac)).rejects.toThrow()
})

test('AAC keeps every opening sample and its timing before the first fragment', async () => {
  for (const offsets of ['stco', 'co64'] as const) {
    const raw = fragmented(offsets)
    const result = await file(raw, aac)
    const bytes = Buffer.from(await result.arrayBuffer())
    const value = (type: string, at: number) => bytes.readUInt32BE(bytes.indexOf(type) + 4 + at)
    expect(value('mdhd', 16)).toBe(2560 + 4096)
    expect(value('stsz', 8)).toBe(7)
    expect(value('stsc', 12)).toBe(7)
    expect(value('stts', 4)).toBe(2)
    expect(value('stts', 12)).toBe(512)
    expect(value('stts', 16)).toBe(6)
    expect(value('stts', 20)).toBe(1024)
    const start = value('stco', 8)
    expect(bytes.subarray(start, start + 28)).toEqual(
      Buffer.concat([hex('000102030405060708090a0b'), words(1, 2, 1, 2)])
    )
    expect(await (await file(bytes, aac)).arrayBuffer()).toEqual(await result.arrayBuffer())
  }
})

test('a short AAC recording can finish before the first fragment', async () => {
  const raw = fragmented('stco')
  const result = await file(raw.subarray(0, raw.indexOf('moof') - 4), aac)
  const bytes = Buffer.from(await result.arrayBuffer())
  expect(bytes.includes('mvex')).toBe(false)
  expect(bytes.readUInt32BE(bytes.indexOf('mdhd') + 20)).toBe(2560)
  const start = bytes.indexOf('mdat') + 4
  expect(bytes.subarray(start, start + 12)).toEqual(hex('000102030405060708090a0b'))
})

test('invalid opening chunks fail the entire recording', async () => {
  for (const [type, at, value] of [
    ['stco', 8, 0], // outside mdat
    ['stco', 12, 25], // overlapping chunks
    ['stsc', 12, 2], // more samples than stsz
    ['stts', 8, 0], // missing time
    ['stsz', 20, 6], // crosses mdat boundary
    ['mdhd', 16, 512], // inconsistent clock
  ] as const) {
    const raw = fragmented('stco')
    raw.writeUInt32BE(value, raw.indexOf(type) + 4 + at)
    await expect(file(raw, aac)).rejects.toThrow('read this recording')
  }
  const missing = fragmented('stco')
  missing.write('free', missing.indexOf('mdat'))
  await expect(file(missing, aac)).rejects.toThrow('read this recording')
  const noRun = fragmented('stco')
  noRun.write('free', noRun.indexOf('trun'))
  await expect(file(noRun, aac)).rejects.toThrow('read this recording')
})

test('empty, mismatched, malformed, truncated and oversized recordings cannot attach', async () => {
  const mp4 = fragmented()
  const badOffset = Buffer.from(mp4)
  badOffset.writeUInt32BE(0, badOffset.indexOf('trun') + 12)
  const wrongTrack = Buffer.from(webm)
  wrongTrack[wrongTrack.indexOf(hex('838102')) + 2] = 1
  const noChannels = Buffer.from(webm)
  noChannels[noChannels.indexOf(hex('9f8101')) + 2] = 0
  for (const data of [wrongTrack, noChannels, webm.subarray(0, -1), webm.subarray(0, 12), mp4])
    await expect(file(data, opus)).rejects.toThrow()
  for (const data of [badOffset, mp4.subarray(0, -1), mp4.subarray(0, 16), webm])
    await expect(file(data, aac)).rejects.toThrow()
  await expect(file(Buffer.alloc(0), opus)).rejects.toThrow('No audio')
  await expect(file(webm, opus, webm.length)).rejects.toThrow('shorter')
})

const globals = globalThis as unknown as Record<string, unknown>
const saved = { MediaRecorder: globals.MediaRecorder, navigator: globals.navigator }
afterEach(() => void Object.assign(globals, saved))

function setup(defaultType = '') {
  const time = new ManualTime(when)
  const controller = new AbortController()
  const requests: unknown[] = []
  const steps: RecordingStep[] = []
  let releases = 0
  const track = Object.assign(new EventTarget(), { kind: 'audio', stop: () => releases++ })
  const stream = { getTracks: () => [track] }
  let answer = () => Promise.resolve(stream)
  const mediaDevices = {
    getUserMedia: (request: unknown) => {
      requests.push(request)
      return answer()
    },
  }
  globals.navigator = { mediaDevices }
  const recorders: Recorder[] = []
  let failAt = ''
  class Recorder {
    static isTypeSupported = (mime: string): boolean => mime === opus
    static starts = 0
    mimeType: string
    state = 'inactive'
    onstart?: () => void
    ondataavailable?: (event: { data: Blob }) => void
    onstop?: () => void
    onerror?: () => void
    constructor(_: unknown, options?: MediaRecorderOptions) {
      if (failAt === 'constructor') throw new Error('No encoder')
      recorders.push(this)
      this.mimeType = options?.mimeType ?? defaultType
    }
    start() {
      if (failAt === 'start') throw new Error()
      Recorder.starts++
      this.state = 'recording'
    }
    stop() {
      if (failAt === 'stop') throw new Error()
      this.state = 'inactive'
    }
    chunk(data: Buffer, type = this.mimeType) {
      this.ondataavailable?.({ data: new Blob([new Uint8Array(data)], { type }) })
    }
  }
  globals.MediaRecorder = Recorder
  const begin = (maxBytes = 8192) =>
    recordVoice({
      device: 'usb',
      signal: controller.signal,
      maxBytes,
      time,
      update: step => steps.push(step),
    })
  const stop = () => {
    if (steps[0]?.kind === 'recording') steps[0].stop()
    else throw new Error('Recording did not start')
  }
  return {
    begin,
    time,
    stop,
    recorder: () => recorders[0],
    Recorder,
    steps,
    track,
    requests,
    controller,
    releases: () => releases,
    fail: (at: string) => {
      failAt = at
    },
    permission: (wait: Promise<void>) => {
      answer = () => wait.then(() => stream)
    },
  }
}

test('rendering the accessible microphone or an alternate menu item never captures audio', () => {
  const f = setup()
  const onRecorded = () => {
    throw new Error('unexpected attachment')
  }
  const html = renderToStaticMarkup(<VoiceRecorder onRecorded={onRecorded} />)
  expect(html).toContain('aria-label="Record voice message"')
  expect(html).toContain('aria-haspopup="dialog"')
  expect(html).not.toContain('<audio')
  expect(renderToStaticMarkup(<VoiceRecorder maxBytes={0} onRecorded={onRecorded} />)).toContain(
    'disabled'
  )
  const menu = renderToStaticMarkup(
    <VoiceRecorder onRecorded={onRecorded} trigger={() => <button>Start</button>} />
  )
  expect(menu).toBe('<button>Start</button>')
  expect(f.requests).toHaveLength(0)
})

test('stop releases the selected microphone immediately and waits for the final chunk', async () => {
  const f = setup()
  const result = f.begin()
  await f.time.flush()
  expect(f.requests).toEqual([{ audio: { deviceId: { exact: 'usb' } } }])
  expect(f.recorder().mimeType).toBe(opus)
  f.recorder().chunk(webm.subarray(0, 64))
  f.stop()
  f.stop()
  expect(f.releases()).toBe(1)
  expect(f.steps.map(s => s.kind)).toEqual(['recording', 'finishing'])
  f.recorder().chunk(webm.subarray(64))
  f.recorder().onstop?.()
  expect((await result).type).toBe('audio/webm')
  expect(f.time.pending).toBe(0)
  expect(f.releases()).toBe(1)
})

test('abandoning a permission prompt releases a late stream without starting the recorder', async () => {
  const f = setup()
  const wait = Promise.withResolvers<void>()
  f.permission(wait.promise)
  const result = f.begin()
  f.controller.abort()
  wait.resolve()
  await expect(result).rejects.toThrow()
  expect(f.steps).toHaveLength(0)
  expect(f.releases()).toBe(1)
})

test('hiding the tab cancels capture but keeps a stopped take scoped to its account', () => {
  const account = testAccount('alice')
  const page = Object.assign(new EventTarget(), { hidden: false })
  const active = recordingScope(account, page)
  page.dispatchEvent(new Event('visibilitychange'))
  expect(active.valid()).toBe(true)
  page.hidden = true
  page.dispatchEvent(new Event('visibilitychange'))
  expect(active.signal.aborted).toBe(true)

  page.hidden = false
  const stopped = recordingScope(account, page)
  stopped.finishCapture()
  page.hidden = true
  page.dispatchEvent(new Event('visibilitychange'))
  expect(stopped.valid()).toBe(true)
  account.lifetime.endSession()
  expect(stopped.signal.aborted).toBe(true)
})

test('recordings expire on session, account, channel or instance changes even in a reused composer', () => {
  const account = testAccount('alice')
  const set = account.store.setState
  set({ view: { kind: 'dm', dmId: 1 } })
  const dm = recordingScope(account)
  set({ view: { kind: 'dm', dmId: 1 } })
  expect(dm.valid()).toBe(true)
  set({ view: { kind: 'channel', server: 'example', channelId: 1 } })
  expect(dm.signal.aborted).toBe(true)
  set({ view: { kind: 'dm', dmId: 1 } })
  expect(dm.valid()).toBe(false)
  const first = recordingScope(account)
  set({ me: me('bob') })
  expect(first.signal.aborted).toBe(true)
  const second = recordingScope(account)
  account.lifetime.endSession()
  expect(second.signal.aborted).toBe(true)
  const third = recordingScope(account)
  account.conn.retarget(endpointsFrom('https://other.test', null), null, false)
  expect(third.valid()).toBe(false)
  set({ view: { kind: 'dm', dmId: 1 } })
  expect(third.signal.aborted).toBe(true)
})

test('unsupported or denied microphone access never starts recording', async () => {
  const f = setup()
  globals.MediaRecorder = undefined
  await expect(f.begin()).rejects.toThrow('unavailable')
  expect(f.requests).toHaveLength(0)
  globals.MediaRecorder = f.Recorder
  f.permission(Promise.reject(new DOMException('Denied', 'NotAllowedError')))
  await expect(f.begin()).rejects.toThrow('Allow microphone')
  expect(f.steps).toHaveLength(0)
})

test('an unsupported default recording type releases the microphone as soon as it is known', async () => {
  const ogg = 'audio/ogg;codecs=opus'
  for (const at of ['constructor', 'start', 'chunk']) {
    const f = setup(at === 'constructor' ? ogg : '')
    f.Recorder.isTypeSupported = () => false
    const result = f.begin().catch(error => error)
    await f.time.flush()
    const recorder = f.recorder()
    if (at === 'start') {
      recorder.mimeType = ogg
      recorder.onstart?.()
    }
    if (at === 'chunk') recorder.chunk(Buffer.from('OggS'), ogg)
    expect(f.Recorder.starts).toBe(at === 'constructor' ? 0 : 1)
    expect(recorder.state).toBe('inactive')
    expect(f.releases()).toBe(1)
    expect(f.time.pending).toBe(0)
    expect(recorder.onstart ?? null).toBeNull()
    expect(recorder.ondataavailable ?? null).toBeNull()
    expect((await result).message).toContain('unavailable')
  }
})

test('constructor, start, stop, timeout, permission loss, overflow and cancellation all release capture', async () => {
  for (const at of [
    'constructor',
    'start',
    'stop',
    'timeout',
    'ended',
    'error',
    'large',
    'cancel',
    'pending',
  ]) {
    const f = setup()
    f.fail(at)
    const result = f.begin().catch(error => error)
    await f.time.flush()
    if (['stop', 'timeout', 'pending'].includes(at)) f.stop()
    if (at === 'timeout') f.time.advance(5000)
    if (at === 'ended') f.track.dispatchEvent(new Event('ended'))
    if (at === 'error') f.recorder().onerror?.()
    if (at === 'large') f.recorder().chunk(Buffer.alloc(8193))
    if (at === 'cancel' || at === 'pending') f.controller.abort()
    expect((await result) instanceof Error).toBe(true)
    expect(f.releases()).toBe(1)
    expect(f.time.pending).toBe(0)
    expect(f.recorder()?.ondataavailable ?? null).toBeNull()
  }
})

test('an AAC-only or default recorder stops at the time limit with a valid local preview', async () => {
  for (const type of [aac, '']) {
    const f = setup()
    f.Recorder.isTypeSupported = mime => mime === type
    const result = f.begin()
    await f.time.flush()
    expect(f.recorder().mimeType).toBe(type)
    f.time.advance(RECORD_SECONDS * 1000)
    expect(f.releases()).toBe(1)
    f.recorder().chunk(fragmented())
    f.recorder().onstop?.()
    expect((await result).type).toBe('audio/mp4')
    expect(f.time.pending).toBe(0)
  }
})
