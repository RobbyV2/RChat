// Local CC0 marimba and soft vibraphone recordings from Versilian Studios' VCSL.
// https://github.com/sgossner/VCSL/tree/7f9e4b50cf48d03092cbcb8091c77bc67cd81409/Idiophones
// Struck Idiophones → Marimba (Outrigger, med, G2/C4/G4/B4) and
// Vibraphone → Soft Mallets (v1, C3/G3/B3/D4/A4/C5).
// The mic switches use the talk strikes at 75% speed. Deafen and playback use
// short cuts of the first strikes of ended and leave. No peer media enters this player.
import type { Cancel } from './clock'
import { time } from './platform/time'
import type { VoiceDevices } from './voice_devices'

const controls = ['mute', 'unmute', 'deafen', 'undeafen', 'playback-off', 'playback-on'] as const
export type ControlCue = (typeof controls)[number]
export type CallCue = 'join' | 'leave' | 'arrival' | 'departure' | 'ended' | ControlCue
export type CallSample = CallCue | 'incoming' | 'talk-on' | 'talk-off'

const short = new Set<CallSample>(['talk-on', 'talk-off', ...controls])

// Keep the route through rapid changes (e.g. a short press before the speaker
// choice resolves). An earlier request can never play over a later one.
export class CallPlayer {
  private audio: HTMLAudioElement | null = null
  private disconnect?: Cancel
  private deadline?: Cancel
  private ready = false
  private request = 0

  constructor(private devices: VoiceDevices) {}

  volume(percent: number) {
    if (percent === 0) return this.close()
    if (this.audio) this.audio.volume = percent / 100
  }

  play(sample: CallSample, volume: number, repeat = false) {
    if (!volume || typeof Audio === 'undefined') return this.close()
    this.stop()
    try {
      const audio = (this.audio ??= new Audio())
      audio.onended = this.close
      audio.onerror = this.close
      audio.loop = repeat
      this.volume(volume)
      audio.src = '/sounds/call/' + sample + '.mp3'
      if (!repeat) {
        // A hidden tab or a slow output switch must not queue stale feedback.
        this.deadline = time().after(short.has(sample) ? 250 : 500, this.close)
        audio.onplaying = () => {
          this.deadline?.()
          this.deadline = undefined
        }
      }
      if (typeof window !== 'undefined') window.addEventListener('pagehide', this.close)
      if (this.disconnect) {
        this.start()
      } else {
        this.disconnect = this.devices.connect(
          audio,
          ready => {
            this.ready = ready
            if (ready) return this.start()
            this.request++
            audio.pause()
            // A half-played cue must not resume when a missing headset returns.
            if (!audio.loop && !this.deadline) this.close()
          },
          { failed: this.close, replace: this.close }
        )
        if (!this.audio) this.close()
      }
    } catch {
      this.close()
    }
  }

  private start = async () => {
    const audio = this.audio
    const request = ++this.request
    if (!audio || !this.ready) return
    this.unlisten()
    try {
      await audio.play()
    } catch (error) {
      if (request !== this.request || !this.ready) return
      // WebKit and fresh tabs can require a user gesture. Only retry a call
      // that is still ringing, never an old join or push-to-talk sound.
      if (
        audio.loop &&
        error instanceof Error &&
        error.name === 'NotAllowedError' &&
        typeof window !== 'undefined'
      ) {
        window.addEventListener('click', this.start)
        window.addEventListener('keydown', this.start)
      } else this.close()
    }
  }

  private unlisten() {
    if (typeof window === 'undefined') return
    window.removeEventListener('click', this.start)
    window.removeEventListener('keydown', this.start)
  }

  private stop() {
    this.request++
    this.unlisten()
    this.deadline?.()
    this.deadline = undefined
    this.audio?.pause()
  }

  close = () => {
    this.stop()
    if (typeof window !== 'undefined') window.removeEventListener('pagehide', this.close)
    if (this.audio) {
      this.audio.onended = this.audio.onerror = this.audio.onplaying = null
      this.audio.removeAttribute('src')
      this.audio = null
    }
    this.disconnect?.()
    this.disconnect = undefined
    this.ready = false
  }
}
