import type { VoiceDevices } from './voice_devices'

interface Playback {
  resume?(): Promise<void>
  playing?(): void
  failed?(error: unknown): void
  detached?(): void
  replace?(): void
}

// A player only gets a source after the selected output is ready. A late play()
// result from an old route cannot block or resume the new one.
export function playVoice(
  devices: VoiceDevices,
  player: HTMLAudioElement,
  stream: MediaStream,
  events: Playback = {}
) {
  let attempt = 0
  const detach = () => {
    attempt++
    player.pause()
    player.srcObject = null
    events.detached?.()
  }
  const play = async () => {
    const mine = ++attempt
    try {
      player.srcObject = stream
      await Promise.all([events.resume?.(), player.play()])
      if (mine === attempt) events.playing?.()
    } catch (error) {
      // A synchronous play() failure can occur before the caller owns its cleanup.
      queueMicrotask(() => {
        if (mine === attempt) events.failed?.(error)
      })
    }
  }
  const off = devices.connect(
    player,
    ready => {
      if (ready) void play()
      else detach()
    },
    {
      failed: () => events.failed?.(new Error('Audio output unavailable')),
      replace: events.replace,
    }
  )
  return () => {
    off()
    detach()
  }
}

// A call shares one audio context for adjusted streams. Unity playback uses the
// original track, including on platforms where the browser controls its output.
export class VoiceOutput {
  private context: AudioContext | null = null
  private routes = new Set<() => void>()

  adjust(track: MediaStreamTrack, initial: number) {
    const context = (this.context ??= new AudioContext())
    let source: MediaStreamAudioSourceNode | undefined
    let gain: GainNode | undefined
    let output: MediaStreamAudioDestinationNode | undefined
    const close = () => {
      if (!this.routes.delete(close)) return
      source?.disconnect()
      gain?.disconnect()
      for (const generated of output?.stream.getTracks() ?? []) generated.stop()
      if (!this.routes.size) {
        this.context = null
        if (context.state !== 'closed') void context.close().catch(() => {})
      }
    }
    this.routes.add(close)
    try {
      source = context.createMediaStreamSource(new MediaStream([track]))
      gain = context.createGain()
      output = context.createMediaStreamDestination()
      gain.gain.value = initial / 100
      source.connect(gain)
      gain.connect(output)
    } catch (error) {
      close()
      throw error
    }
    return {
      stream: output.stream,
      level: (percent: number) => {
        gain?.gain.setTargetAtTime(percent / 100, context.currentTime, 0.01)
      },
      close,
    }
  }

  get suspended() {
    return this.context !== null && this.context.state !== 'running'
  }

  async resume() {
    if (this.suspended) await this.context?.resume()
  }

  close() {
    for (const close of this.routes) close()
  }
}
