import type { Cancel } from './clock'
import type { Mic, MicSource } from './mic'
import { gateMic, type MicGateView } from './mic_gate'
import type { MediaChoices } from './negotiation'
import { mediaError } from './rules'
import { captureCamera } from './screen'
import type { ActiveInputs, VoiceDevices } from './voice_devices'

interface LiveCall {
  stream: MediaStream
  choices: MediaChoices
  camera: () => MediaStreamTrack | null
  useCamera: (track: MediaStreamTrack) => void
  useMic: (track: MediaStreamTrack) => void
}

export async function pickCamera(
  choices: MediaChoices,
  devices: VoiceDevices | undefined,
  use: (track: MediaStreamTrack) => void | false | Promise<void>,
  replacement?: string
) {
  devices?.survey.refresh()
  const id = replacement ?? devices?.current('videoinput') ?? ''
  let installed = false
  try {
    await choices.pickCamera(
      () => captureCamera(id ? { deviceId: { exact: id } } : { facingMode: 'user' }),
      async track => {
        if ((await use(track)) === false) {
          track.stop()
          return
        }
        if (track.readyState === 'ended') return
        installed = true
        devices?.problem('videoinput', undefined)
      },
      replacement !== undefined
    )
    return installed
  } finally {
    devices?.survey.refresh()
  }
}

// The call owns its raw or processed microphone separately from the stream it publishes.
// Only explicit device choices can open another input, never a list refresh.
export class CallInputs implements ActiveInputs {
  readonly devices: VoiceDevices | undefined
  private lifetime = new AbortController()
  private active: LiveCall | null = null
  private off: Cancel | null = null
  private mic: Mic | null = null
  private offGate: Cancel | null = null
  private copy: MediaStreamTrack | null = null
  private initialId = ''

  constructor(
    private source: MicSource,
    private gate: MicGateView,
    private muted: boolean
  ) {
    this.devices = source.devices?.()
  }

  private applyGate = () => {
    gateMic(this.active?.stream.getAudioTracks()[0], this.muted, this.gate)
    gateMic(this.copy ?? undefined, this.muted, this.gate)
  }

  setMuted(muted: boolean) {
    this.muted = muted
    this.applyGate()
  }

  // The relay gets its own copy, subject to exactly the same gate as the mesh.
  relayMic() {
    const track = this.active?.stream.getAudioTracks()[0]
    if (!track) return null
    this.releaseRelay()
    this.copy = track.clone()
    this.applyGate()
    return this.copy
  }

  releaseRelay() {
    this.copy?.stop()
    this.copy = null
  }

  async open(purpose: string) {
    const { signal } = this.lifetime
    for (;;) {
      this.initialId = this.devices?.current('audioinput') ?? ''
      const changed = () => this.initialId !== (this.devices?.current('audioinput') ?? '')
      let mic: Mic
      try {
        mic = await this.source.capture(this.initialId, signal)
      } catch (error) {
        signal.throwIfAborted()
        if (changed()) continue
        throw mediaError(error, 'microphone', purpose, this.initialId !== '')
      }
      if (signal.aborted || changed()) {
        mic.stop()
        signal.throwIfAborted()
        continue
      }
      const track = mic.stream.getAudioTracks()[0]
      if (!track || track.readyState === 'ended' || mic.input?.readyState === 'ended') {
        mic.stop()
        throw new Error('No microphone found')
      }
      gateMic(track, this.muted, this.gate)
      this.mic = mic
      return mic.stream
    }
  }

  private lost = () => {
    this.devices?.problem('audioinput', 'Microphone disconnected. Choose a microphone or retry.')
    this.devices?.survey.refresh()
  }

  attach(call: LiveCall) {
    this.active = call
    this.applyGate()
    this.offGate = this.gate.subscribe(this.applyGate)
    this.off = this.devices?.attach(this) ?? null
    this.mic?.input?.addEventListener?.('ended', this.lost)
    if (this.mic?.input?.readyState === 'ended') this.lost()
    const selected = this.devices?.current('audioinput')
    if (selected !== undefined && selected !== this.initialId)
      void this.devices?.choose('audioinput', selected)
  }

  async change(kind: 'audioinput' | 'videoinput', id: string, signal: AbortSignal) {
    const call = this.active
    if (!call || signal.aborted) return false
    if (kind === 'videoinput') {
      const { choices } = call
      const cancel = () => choices.camera.cancel()
      cancel()
      choices.preview.reset()
      const previous = call.camera()
      if (!previous) return true
      signal.addEventListener('abort', cancel, { once: true })
      try {
        return await pickCamera(
          choices,
          this.devices,
          track => {
            if (call.camera() !== previous || signal.aborted || this.active !== call) return false
            call.useCamera(track)
          },
          id
        )
      } finally {
        signal.removeEventListener('abort', cancel)
      }
    }
    const next = await this.source.capture(id, signal)
    const track = next.stream.getAudioTracks()[0]
    if (this.active !== call || signal.aborted) {
      next.stop()
      return false
    }
    if (!track || track.readyState === 'ended' || next.input?.readyState === 'ended') {
      next.stop()
      throw new Error('No microphone found')
    }
    const previous = this.mic
    previous?.input?.removeEventListener?.('ended', this.lost)
    gateMic(track, this.muted, this.gate)
    this.releaseRelay()
    const old = call.stream.getAudioTracks()[0]
    if (old) call.stream.removeTrack(old)
    call.stream.addTrack(track)
    this.mic = next
    next.input?.addEventListener?.('ended', this.lost)
    previous?.stop()
    call.useMic(track)
    return true
  }

  close() {
    this.lifetime.abort()
    this.active = null
    this.offGate?.()
    this.offGate = null
    this.releaseRelay()
    this.off?.()
    this.off = null
    this.mic?.input?.removeEventListener?.('ended', this.lost)
    this.mic?.stop()
    this.mic = null
  }
}
