import { getBasePath } from '../basePath'
import type { Invoke } from './desktop'

// The sound of a screen share captured by the desktop app, for webviews that cannot capture it
// themselves: on Windows everything the computer plays except this app, on Linux with PipeWire
// one application that is playing. The shell sends 16-bit stereo chunks at 48 kHz, which a
// worklet plays into a track the call sends.

export interface AudioOffer {
  // Everything the computer plays except this app.
  system: boolean
  // The applications playing sound now; null where the computer cannot capture one alone.
  apps: readonly { id: string; label: string }[] | null
}

export interface ShareAudio {
  // What the computer can capture, as the last `probe` found it.
  offer(): AudioOffer
  probe(): Promise<AudioOffer>
  // The sound of `app` (null: the computer's) as a track, and its end; null when it does not
  // start.
  start(app: string | null): Promise<{ track: MediaStreamTrack; stop: () => void } | null>
}

const NONE: AudioOffer = { system: false, apps: null }
export const noShareAudio: ShareAudio = {
  offer: () => NONE,
  probe: async () => NONE,
  start: async () => null,
}

const RATE = 48_000

export const desktopShareAudio = (invoke: Invoke): ShareAudio => {
  let known = NONE
  let probing: Promise<AudioOffer> | null = null
  const probe = () =>
    (probing ??= invoke<AudioOffer>('share_audio_offer')
      .then(offer => ({ system: offer.system === true, apps: offer.apps ?? null }))
      .catch(() => NONE)
      .then(offer => (known = offer))
      .finally(() => {
        probing = null
      }))
  return {
    offer: () => known,
    probe,
    start: async app => {
      if (
        !(app ? known.apps?.some(a => a.id === app) : known.system) ||
        typeof AudioWorkletNode !== 'function'
      )
        return null
      let context: AudioContext | undefined
      try {
        const ctx = new AudioContext({ sampleRate: RATE, latencyHint: 'interactive' })
        context = ctx
        await ctx.audioWorklet.addModule(`${getBasePath()}/worklets/pcm_feed.js`)
        if (ctx.state !== 'running') await ctx.resume()
        const node = new AudioWorkletNode(ctx, 'rchat-pcm-feed', {
          numberOfInputs: 0,
          numberOfOutputs: 1,
          outputChannelCount: [2],
        })
        const out = ctx.createMediaStreamDestination()
        node.connect(out)
        const { Channel } = await import('@tauri-apps/api/core')
        const frames = new Channel<ArrayBuffer>()
        frames.onmessage = chunk => {
          if (chunk instanceof ArrayBuffer) node.port.postMessage(chunk, [chunk])
        }
        const id = await invoke<number>('share_audio_start', { app, frames })
        const track = out.stream.getAudioTracks()[0]
        let stopped = false
        const stop = () => {
          if (stopped) return
          stopped = true
          frames.onmessage = () => {}
          void invoke('share_audio_stop', { id }).catch(() => undefined)
          node.port.postMessage('stop')
          node.disconnect()
          track.stop()
          void ctx.close().catch(() => undefined)
        }
        track.addEventListener('ended', stop, { once: true })
        return { track, stop }
      } catch {
        void context?.close().catch(() => undefined)
        return null
      }
    },
  }
}
