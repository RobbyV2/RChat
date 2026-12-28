import { getBasePath } from '../basePath'
import type { Time } from '../clock'
import { decodeLevel, readLevel } from '../voice_volume'

export interface CaptionSource {
  who: string
  stream: MediaStream
  track: MediaStreamTrack
  player: HTMLAudioElement
  setting: string | null
  routed: () => boolean
}

interface Listener {
  time: Time
  allowed: (source: CaptionSource) => boolean
  transcribe: (samples: Float32Array, signal: AbortSignal) => Promise<string>
  show: (who: string, text: string) => void
  failed: (message: string) => void
}

interface Phrase {
  samples: Float32Array
  who: string
  signal: AbortSignal
  current: () => boolean
}

const RATE = 16_000
const UNAVAILABLE = 'Couldn’t read call audio for captions. Try turning captions on again.'
const PLAYBACK = ['playing', 'pause', 'emptied', 'volumechange', 'waiting', 'ended', 'error']
const TRACK = ['mute', 'unmute', 'ended']

// Borrow only the existing remote playback track. No new microphone, output
// route or cloned tracks. A new audible interval gets a new abort signal, even
// if the same person and track return after a mute.
export class LiveAudio {
  private context?: AudioContext
  private ready?: Promise<AudioContext>
  private listeners = new Map<() => void, () => void>()
  private pending: Phrase[] = []
  private running = false
  private closed = false

  constructor(private listener: Listener) {}

  private async open() {
    const context = (this.context = new AudioContext({ sampleRate: RATE }))
    if (context.sampleRate !== RATE) throw new Error(UNAVAILABLE)
    await Promise.all([
      context.audioWorklet.addModule(`${getBasePath()}/worklets/live_captions.js`),
      context.state === 'running' ? undefined : context.resume(),
    ])
    return context
  }

  private async connect(source: CaptionSource, signal: AbortSignal, current: () => boolean) {
    const cancel = this.listener.time.after(12_000, () => this.fail(UNAVAILABLE))
    signal.addEventListener('abort', cancel, { once: true })
    try {
      const context = await (this.ready ??= this.open())
      if (!current()) return
      const input = context.createMediaStreamSource(new MediaStream([source.track]))
      const node = new AudioWorkletNode(context, 'rchat-live-captions', {
        channelCount: 1,
        channelCountMode: 'explicit',
        numberOfOutputs: 0,
      })
      signal.addEventListener(
        'abort',
        () => {
          input.disconnect()
          node.port.onmessage = null
          node.onprocessorerror = null
          node.port.postMessage('stop')
          node.port.close()
          node.disconnect()
        },
        { once: true }
      )
      node.onprocessorerror = () => this.fail(UNAVAILABLE)
      node.port.onmessage = ({ data }: MessageEvent<Float32Array>) => {
        node.port.postMessage('ready')
        if (!current() || !data.length || data.length > RATE * 4) return
        // One recognition in flight and at most two recent phrases across
        // the entire call, however many speakers or however slow the model.
        if (this.pending.length === 2) this.pending.shift()
        this.pending.push({ who: source.who, samples: data, signal, current })
        void this.read()
      }
      input.connect(node)
    } catch {
      if (current()) this.fail(UNAVAILABLE)
    } finally {
      signal.removeEventListener('abort', cancel)
      cancel()
    }
  }

  private async read() {
    if (this.running) return
    this.running = true
    while (this.pending.length) {
      const phrase = this.pending.shift()!
      if (!phrase.current()) continue
      const cancel = this.listener.time.after(30_000, () => this.fail('Live captions timed out.'))
      phrase.signal.addEventListener('abort', cancel, { once: true })
      try {
        const text = await this.listener.transcribe(phrase.samples, phrase.signal)
        if (phrase.current() && text.trim())
          this.listener.show(phrase.who, text.trim().slice(0, 500))
      } catch (error) {
        if (phrase.current() && !(error instanceof DOMException && error.name === 'AbortError'))
          this.fail('Couldn’t transcribe call audio. Check transcription settings.')
      } finally {
        phrase.signal.removeEventListener('abort', cancel)
        cancel()
      }
    }
    this.running = false
  }

  listen(source: CaptionSource) {
    if (this.closed) return () => {}
    const { player, track, stream, setting } = source
    let interval: AbortController | null = null
    const audible = () =>
      !this.closed &&
      !player.paused &&
      !player.muted &&
      player.volume > 0 &&
      !!player.srcObject &&
      !player.ended &&
      !player.error &&
      player.readyState >= 3 &&
      source.routed() &&
      track.kind === 'audio' &&
      track.readyState === 'live' &&
      track.enabled &&
      !track.muted &&
      stream.getAudioTracks()[0] === track &&
      this.listener.allowed(source)
    const stop = () => {
      if (!interval) return
      interval.abort()
      interval = null
      this.pending = this.pending.filter(phrase => !phrase.signal.aborted)
    }
    const update = () => {
      if (!audible()) return stop()
      if (interval) return
      interval = new AbortController()
      const { signal } = interval
      void this.connect(source, signal, () => {
        if (signal.aborted || !audible()) return false
        // Also check a level change that React hasn't rendered yet.
        const level = decodeLevel(readLevel(setting))
        return !level.muted && level.volume > 0
      })
    }
    for (const event of PLAYBACK) player.addEventListener(event, update)
    for (const event of TRACK) track.addEventListener(event, update)
    stream.addEventListener('removetrack', update)
    const off = () => {
      this.listeners.delete(update)
      for (const event of PLAYBACK) player.removeEventListener(event, update)
      for (const event of TRACK) track.removeEventListener(event, update)
      stream.removeEventListener('removetrack', update)
      stop()
    }
    this.listeners.set(update, off)
    update()
    return off
  }

  refresh = () => {
    for (const update of this.listeners.keys()) update()
  }

  private fail(message: string) {
    if (this.closed) return
    this.close()
    this.listener.failed(message)
  }

  close = () => {
    this.closed = true
    for (const off of this.listeners.values()) off()
    const context = this.context
    if (context && context.state !== 'closed') void context.close().catch(() => {})
    this.context = undefined
    this.pending = []
  }
}
