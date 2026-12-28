import { expect, test } from 'bun:test'
import { CaptionPhrases } from '../../../public/worklets/live_captions.js'
import { LiveAudio, type CaptionSource } from '../transcription/live'
import { setLevel } from '../voice_volume'
import { drain } from './fixtures'
import { own } from './helpers/fixture'
import { ManualTime } from './helpers/test_clock'

test('the worklet skips silence and clicks, ends phrases on pauses and bounds continuous speech', () => {
  const phrases = new CaptionPhrases()
  const output: Float32Array[] = []
  const feed = (blocks: number, amplitude: number) => {
    const block = new Float32Array(128).fill(amplitude)
    for (let i = 0; i < blocks; i++) {
      const result = phrases.block(block)
      if (result) output.push(result)
    }
  }
  feed(600, 0)
  feed(1, 0.8)
  feed(100, 0)
  expect(output).toEqual([])
  feed(80, 0.1)
  feed(59, 0)
  expect(output).toEqual([])
  feed(1, 0)
  expect(output).toHaveLength(1)
  expect(output[0].filter(n => n > 0)).toHaveLength(80 * 128)
  expect(output[0][0]).toBe(0)
  feed(1000, 0.2)
  expect(output.slice(1).map(chunk => chunk.length)).toEqual([64_000, 64_000])
})

function setup(ready: Promise<void> = Promise.resolve()) {
  const time = new ManualTime()
  const nodes: Node[] = []
  const contexts: Context[] = []
  const jobs: { id: number; signal: AbortSignal; finish: (text: string) => void }[] = []
  const lines: string[] = []
  const errors: string[] = []
  const track = Object.assign(new EventTarget(), {
    kind: 'audio',
    readyState: 'live',
    muted: false,
    enabled: true,
    stop: () => {
      throw new Error('Playback owns this track')
    },
  })
  const stream = Object.assign(new EventTarget(), { getAudioTracks: () => [track] })
  const player = Object.assign(new EventTarget(), {
    srcObject: stream,
    muted: false,
    volume: 1,
    paused: false,
    readyState: 4,
  })
  class Node {
    constructor(_context: Context, name: string, options: AudioWorkletNodeOptions) {
      expect(name).toBe('rchat-live-captions')
      expect(options).toMatchObject({
        numberOfOutputs: 0,
        channelCount: 1,
        channelCountMode: 'explicit',
      })
      nodes.push(this)
    }
    disconnected = false
    port = {
      onmessage: null as ((message: { data: Float32Array }) => void) | null,
      postMessage: () => {},
      close: () => {},
    }
    phrase(id: number) {
      this.port.onmessage?.({ data: new Float32Array([id]) })
    }
    disconnect() {
      this.disconnected = true
    }
  }
  class Context {
    state = 'running'
    sampleRate: number
    connected = 0
    constructor(options: AudioContextOptions) {
      this.sampleRate = options.sampleRate!
      contexts.push(this)
    }
    audioWorklet = { addModule: () => ready }
    createMediaStreamSource(input: { tracks: unknown[] }) {
      expect(input.tracks).toEqual([track])
      return {
        connect: () => this.connected++,
        disconnect: () => this.connected--,
      }
    }
    async close() {
      this.state = 'closed'
    }
  }
  const globals = globalThis as unknown as Record<string, unknown>
  for (const [key, value] of Object.entries({
    AudioContext: Context,
    AudioWorkletNode: Node,
    MediaStream: class {
      constructor(readonly tracks: unknown[]) {}
    },
  })) {
    const before = own(Object.getOwnPropertyDescriptor(globals, key), property => {
      if (property) Object.defineProperty(globals, key, property)
      else delete globals[key]
    })
    Object.defineProperty(globals, key, { ...before, configurable: true, value })
  }
  let allowed = true
  const audio = own(
    new LiveAudio({
      time,
      allowed: () => allowed,
      transcribe: (samples, signal) =>
        new Promise<string>(finish => {
          jobs.push({ id: samples[0], signal, finish })
        }),
      show: (who, text) => lines.push(who + ' ' + text),
      failed: message => errors.push(message),
    }),
    audio => audio.close()
  )
  const listen = (setting: string | null = null, routed = () => true) =>
    audio.listen({
      who: 'Robin',
      stream,
      player,
      track,
      setting,
      routed,
    } as unknown as CaptionSource)
  const permit = (on: boolean) => {
    allowed = on
    audio.refresh()
  }
  return { time, audio, listen, permit, player, track, nodes, contexts, jobs, lines, errors }
}

test('a blocked, muted, quiet or disconnected player supplies no captions', async () => {
  const { listen, player, contexts, nodes, track, permit } = setup()
  player.paused = true
  listen()
  player.paused = false
  player.muted = true
  player.dispatchEvent(new Event('playing'))
  player.muted = false
  player.volume = 0
  player.dispatchEvent(new Event('volumechange'))
  track.muted = true
  player.volume = 1
  player.dispatchEvent(new Event('volumechange'))
  permit(false)
  track.muted = false
  track.dispatchEvent(new Event('unmute'))
  expect(contexts).toHaveLength(0)
  permit(true)
  await drain()
  expect(contexts[0].sampleRate).toBe(16_000)
  expect(nodes).toHaveLength(1)
  player.paused = true
  player.dispatchEvent(new Event('pause'))
  expect(nodes[0].disconnected).toBe(true)
  player.paused = false
  player.dispatchEvent(new Event('playing'))
  await drain()
  expect(nodes).toHaveLength(2)
  track.readyState = 'ended'
  track.dispatchEvent(new Event('ended'))
  expect(contexts[0].connected).toBe(0)
})

test('a slow recognizer gets one job at a time and only the two most recent waiting phrases', async () => {
  const { listen, nodes, jobs, lines, audio, contexts, time } = setup()
  listen()
  await drain()
  for (let i = 1; i <= 8; i++) nodes[0].phrase(i)
  expect(jobs.map(job => job.id)).toEqual([1])
  jobs[0].finish('  first  ')
  await drain()
  jobs[1].finish(' ')
  await drain()
  expect(jobs.map(job => job.id)).toEqual([1, 7, 8])
  expect(lines).toEqual(['Robin first'])
  audio.close()
  expect(jobs[2].signal.aborted).toBe(true)
  expect(time.pending).toBe(0)
  expect(contexts[0].connected).toBe(0)
  expect(contexts[0].state).toBe('closed')
  jobs[2].finish('late')
  await drain()
  expect(lines).toEqual(['Robin first'])
})

test('a suspended or replaced output route does not grant access to the incoming track', async () => {
  const { listen, audio, nodes, jobs, contexts } = setup()
  let ready = false
  listen(null, () => ready)
  expect(contexts).toHaveLength(0)
  ready = true
  audio.refresh()
  await drain()
  nodes[0].phrase(1)
  ready = false
  nodes[0].phrase(2)
  audio.refresh()
  expect(jobs).toHaveLength(1)
  expect(jobs[0].signal.aborted).toBe(true)
  expect(contexts[0].connected).toBe(0)
})

test('muting cancels recognition, drops queued audio and ignores late results even after unmute', async () => {
  const { listen, permit, nodes, jobs, lines, time } = setup()
  listen()
  await drain()
  nodes[0].phrase(1)
  nodes[0].phrase(2)
  permit(false)
  expect(jobs[0].signal.aborted).toBe(true)
  expect(time.pending).toBe(0)
  permit(true)
  await drain()
  nodes[0].phrase(3)
  nodes[1].phrase(4)
  jobs[0].finish('stale')
  await drain()
  expect(jobs.map(job => job.id)).toEqual([1, 4])
  jobs[1].finish('new')
  await drain()
  expect(lines).toEqual(['Robin new'])
})

test('local volume changes are checked again before a queued phrase can leave the device', async () => {
  const { listen, nodes, jobs, lines } = setup()
  const key = own('test-caption-level', key => {
    setLevel(key, { volume: 100 })
  })
  listen(key)
  await drain()
  nodes[0].phrase(1)
  nodes[0].phrase(2)
  setLevel(key, { volume: 0 })
  jobs[0].finish('stale')
  await drain()
  expect(lines).toEqual([])
  expect(jobs).toHaveLength(1)
})

test('leaving during worklet startup cannot connect a late source', async () => {
  let finish!: () => void
  const { listen, contexts, audio, nodes, time } = setup(
    new Promise(resolve => {
      finish = resolve
    })
  )
  listen()
  audio.close()
  finish()
  await drain()
  expect(contexts[0].state).toBe('closed')
  expect(nodes).toHaveLength(0)
  expect(time.pending).toBe(0)
})

test('a stalled recognition times out once and stops all further capture', async () => {
  const { listen, nodes, jobs, errors, time, contexts } = setup()
  listen()
  await drain()
  nodes[0].phrase(1)
  time.advance(30_000)
  expect(jobs[0].signal.aborted).toBe(true)
  expect(errors).toEqual(['Live captions timed out.'])
  expect(contexts[0].state).toBe('closed')
  nodes[0].phrase(2)
  expect(jobs).toHaveLength(1)
})
