import { expect, test } from 'bun:test'
import { VoiceOutput } from '../voice_output'
import { own } from './helpers/fixture'

function playback() {
  const counts = { opened: 0, closed: 0, sources: 0, gains: 0, stopped: 0 }
  const track = {
    stop() {
      throw new Error('Playback only borrows remote tracks')
    },
  } as MediaStreamTrack
  let fail = false
  class Context {
    state = 'running'
    constructor() {
      counts.opened++
    }
    createMediaStreamSource(stream: MediaStream) {
      expect(stream.getTracks()).toEqual([track])
      counts.sources++
      return { connect() {}, disconnect: () => counts.sources-- }
    }
    createGain() {
      counts.gains++
      return { gain: { value: 1 }, connect() {}, disconnect: () => counts.gains-- }
    }
    createMediaStreamDestination() {
      if (fail) throw new Error('Output unavailable')
      return { stream: { getTracks: () => [{ stop: () => counts.stopped++ }] } }
    }
    async close() {
      counts.closed++
      this.state = 'closed'
    }
  }
  const globals = globalThis as unknown as Record<string, unknown>
  for (const [key, value] of Object.entries({
    AudioContext: Context,
    MediaStream: class {
      constructor(private tracks: MediaStreamTrack[]) {}
      getTracks() {
        return this.tracks
      }
    },
  })) {
    const before = own(Object.getOwnPropertyDescriptor(globals, key), property => {
      if (property) Object.defineProperty(globals, key, property)
      else delete globals[key]
    })
    Object.defineProperty(globals, key, { ...before, configurable: true, value })
  }
  const output = own(new VoiceOutput(), output => output.close())
  return {
    counts,
    output,
    adjust: () => output.adjust(track, 150),
    fail: () => (fail = true),
  }
}

test('adjusted call streams share an audio context only while in use', () => {
  const { counts, output, adjust } = playback()
  const first = adjust()
  const second = adjust()
  first.close()
  first.close()
  expect(counts).toEqual({ opened: 1, closed: 0, sources: 1, gains: 1, stopped: 1 })
  second.close()
  expect(counts).toEqual({ opened: 1, closed: 1, sources: 0, gains: 0, stopped: 2 })
  const resumed = adjust()
  second.close()
  expect(counts).toEqual({ opened: 2, closed: 1, sources: 1, gains: 1, stopped: 2 })
  output.close()
  expect(counts).toEqual({ opened: 2, closed: 2, sources: 0, gains: 0, stopped: 3 })
  resumed.close()
  expect(counts).toEqual({ opened: 2, closed: 2, sources: 0, gains: 0, stopped: 3 })
})

test('a failed volume adjustment releases partial nodes without interrupting another speaker', () => {
  const { counts, adjust, fail } = playback()
  const first = adjust()
  fail()
  expect(adjust).toThrow('Output unavailable')
  expect(counts).toEqual({ opened: 1, closed: 0, sources: 1, gains: 1, stopped: 0 })
  first.close()
  expect(adjust).toThrow('Output unavailable')
  expect(counts).toEqual({ opened: 2, closed: 2, sources: 0, gains: 0, stopped: 1 })
})
