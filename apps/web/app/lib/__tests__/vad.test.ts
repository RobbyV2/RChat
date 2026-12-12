import { afterEach, describe, expect, test } from 'bun:test'
import { SpeakingDetector, SPEAKING_HOLD_MS, SPEAKING_SAMPLE_MS } from '../vad'
import { testClock } from './helpers/test_clock'

const globals = globalThis as unknown as Record<string, unknown>
const before = {
  Audio: globals.Audio,
  AudioContext: globals.AudioContext,
  MediaStream: globals.MediaStream,
}
afterEach(() => {
  Object.assign(globals, before)
})

function meter() {
  const clock = testClock()
  const changes: [string, boolean][] = []
  const detector = new SpeakingDetector()
  detector.onSpeak = (id, speaking) => changes.push([id, speaking])
  const counts = { reads: 0, captures: 0, released: 0, closed: 0 }
  let sample = 0.04
  globals.MediaStream = class {
    constructor(private tracks: unknown[]) {}
    getAudioTracks() {
      return this.tracks
    }
  }
  globals.AudioContext = class {
    state = 'running'
    createAnalyser() {
      return {
        getFloatTimeDomainData(buffer: Float32Array) {
          counts.reads++
          buffer.fill(sample)
        },
      }
    }
    createMediaStreamSource() {
      counts.captures++
      return {
        connect() {},
        disconnect() {
          counts.released++
        },
      }
    }
    async close() {
      counts.closed++
    }
  }
  globals.Audio = class {
    async play() {}
    pause() {}
  }
  const watch = (id: string) => {
    const track = { enabled: true, muted: false, readyState: 'live' }
    const stream = new MediaStream([track as MediaStreamTrack])
    detector.watch(id, stream)
    return { track, stream }
  }
  return {
    detector,
    clock,
    changes,
    counts,
    watch,
    silence: () => {
      sample = 0
    },
  }
}

describe('speaking indicators', () => {
  test('a room shares one sampling schedule, ignores unchanged tracks and releases ended ones', () => {
    const { clock, counts, watch, detector } = meter()
    const room = Array.from({ length: 100 }, (_, i) => watch(String(i)))
    for (const [i, { stream }] of room.entries()) detector.watch(String(i), stream)
    expect(clock.pending).toBe(1)
    expect(counts.captures).toBe(100)
    room[0].track.enabled = false
    room[1].track.muted = true
    room[2].track.readyState = 'ended'
    clock.advance(SPEAKING_SAMPLE_MS)
    expect(counts.reads).toBe(97)
    expect(counts.released).toBe(1)
    detector.clear()
    expect(counts.released).toBe(100)
    expect(counts.closed).toBe(1)
    expect(clock.pending).toBe(0)
  })

  test('speech holds across a short pause but stops on mute, replacement or loss', () => {
    const { clock, changes, watch, silence, detector } = meter()
    const { track } = watch('jo')
    clock.advance(SPEAKING_SAMPLE_MS)
    track.enabled = false
    clock.advance(SPEAKING_SAMPLE_MS)
    track.enabled = true
    clock.advance(SPEAKING_SAMPLE_MS)
    watch('jo')
    expect(changes.map(([, speaking]) => speaking)).toEqual([true, false, true, false])
    clock.advance(SPEAKING_SAMPLE_MS)
    silence()
    clock.advance(SPEAKING_HOLD_MS - 1)
    expect(changes.at(-1)).toEqual(['jo', true])
    clock.advance(1)
    expect(changes.at(-1)).toEqual(['jo', false])
    detector.watch('jo', new MediaStream([]))
    expect(clock.pending).toBe(0)
    detector.dispose()
  })

  test('an unavailable analyser never breaks a call', () => {
    const { watch, detector, clock } = meter()
    globals.AudioContext = undefined
    watch('jo')
    globals.AudioContext = class {
      constructor() {
        throw new Error('not available')
      }
    }
    watch('jo')
    expect(clock.pending).toBe(0)
    detector.dispose()
  })
})
