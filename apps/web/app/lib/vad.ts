import type { Cancel } from './clock'
import { time } from './platform/time'

const THRESHOLD = 0.02
const SAMPLES = 512
// Metering a room should cost the same on a 60 Hz and a 144 Hz display.
export const SPEAKING_SAMPLE_MS = 40
export const SPEAKING_HOLD_MS = 200

interface Watched {
  track: MediaStreamTrack
  source: MediaStreamAudioSourceNode
  analyser: AnalyserNode
  sink: HTMLAudioElement
  speaking: boolean
  until: number
}

export class SpeakingDetector {
  private ctx: AudioContext | null = null
  private watched = new Map<string, Watched>()
  private samples = new Float32Array(SAMPLES)
  private stop: Cancel | null = null
  onSpeak: (id: string, speaking: boolean) => void = () => {}

  watch(id: string, stream: MediaStream) {
    const track = stream.getAudioTracks()[0]
    if (track && this.watched.get(id)?.track === track && track.readyState !== 'ended') return
    this.unwatch(id)
    if (!track || track.readyState === 'ended' || typeof AudioContext !== 'function') return
    let source: MediaStreamAudioSourceNode | undefined
    let sink: HTMLAudioElement | undefined
    try {
      const ctx = (this.ctx ??= new AudioContext())
      if (ctx.state === 'suspended') void ctx.resume().catch(() => {})
      const tapped = new MediaStream([track])
      source = ctx.createMediaStreamSource(tapped)
      const analyser = ctx.createAnalyser()
      analyser.fftSize = SAMPLES
      source.connect(analyser)
      // Keep remote audio flowing into the analyser on browsers that need a player.
      sink = new Audio()
      sink.muted = true
      sink.srcObject = tapped
      void sink.play().catch(() => {})
      this.watched.set(id, { track, source, analyser, sink, speaking: false, until: 0 })
      this.stop ??= time().every(SPEAKING_SAMPLE_MS, this.sample)
    } catch {
      // An optional indicator must never fail a join or a microphone switch.
      source?.disconnect()
      if (sink) sink.srcObject = null
    }
  }

  unwatch(id: string) {
    const w = this.watched.get(id)
    if (!w) return
    this.release(w)
    this.watched.delete(id)
    if (!this.watched.size) this.stopSampling()
    if (w.speaking) this.onSpeak(id, false)
  }

  clear() {
    this.stopSampling()
    for (const w of this.watched.values()) this.release(w)
    this.watched.clear()
    const ctx = this.ctx
    this.ctx = null
    if (ctx && ctx.state !== 'closed') void ctx.close().catch(() => {})
  }

  dispose() {
    this.clear()
  }

  private release(w: Watched) {
    w.source.disconnect()
    w.sink.pause()
    w.sink.srcObject = null
  }

  private stopSampling() {
    this.stop?.()
    this.stop = null
  }

  private loud(analyser: AnalyserNode) {
    analyser.getFloatTimeDomainData(this.samples)
    const limit = THRESHOLD * THRESHOLD * SAMPLES
    let energy = 0
    for (let i = 0; i < SAMPLES; i++) {
      const v = this.samples[i]
      energy += v * v
      if (energy > limit) return true
    }
    return false
  }

  private sample = () => {
    const now = time().elapsed()
    for (const [id, w] of this.watched) {
      if (w.track.readyState === 'ended') {
        this.unwatch(id)
        continue
      }
      if (!w.track.enabled || w.track.muted || this.ctx?.state !== 'running') w.until = 0
      else {
        try {
          if (this.loud(w.analyser)) w.until = now + SPEAKING_HOLD_MS
        } catch {
          this.unwatch(id)
          continue
        }
      }
      const speaking = w.until > now
      if (speaking === w.speaking) continue
      w.speaking = speaking
      this.onSpeak(id, speaking)
    }
  }
}
