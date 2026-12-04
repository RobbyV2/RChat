import { getBasePath } from '../basePath'
import type { Invoke } from './desktop'

// The sound of a screen share captured by the desktop app, for webviews that cannot capture it
// themselves: on Windows everything the computer plays except this app. The shell sends 16-bit
// stereo chunks at 48 kHz, which a worklet plays into a track the call sends.

export interface ShareAudio {
  // Whether the computer's sound can come with a share; known once `probe` resolved.
  system(): boolean
  probe(): Promise<boolean>
  // The sound as a track, and its end; null when it does not start.
  start(): Promise<{ track: MediaStreamTrack; stop: () => void } | null>
}

export const noShareAudio: ShareAudio = {
  system: () => false,
  probe: async () => false,
  start: async () => null,
}

const RATE = 48_000

export const desktopShareAudio = (invoke: Invoke): ShareAudio => {
  let known: boolean | null = null
  let probing: Promise<boolean> | null = null
  const probe = () =>
    (probing ??= invoke<{ system: boolean }>('share_audio_offer')
      .then(offer => offer.system === true)
      .catch(() => false)
      .then(system => (known = system)))
  return {
    system: () => known === true,
    probe,
    start: async () => {
      if (!(await probe()) || typeof AudioWorkletNode !== 'function') return null
      const context = new AudioContext({ sampleRate: RATE, latencyHint: 'interactive' })
      try {
        await context.audioWorklet.addModule(`${getBasePath()}/worklets/pcm_feed.js`)
        if (context.state !== 'running') await context.resume()
        const node = new AudioWorkletNode(context, 'rchat-pcm-feed', {
          numberOfInputs: 0,
          numberOfOutputs: 1,
          outputChannelCount: [2],
        })
        const out = context.createMediaStreamDestination()
        node.connect(out)
        const { Channel } = await import('@tauri-apps/api/core')
        const frames = new Channel<ArrayBuffer>()
        frames.onmessage = chunk => {
          if (chunk instanceof ArrayBuffer) node.port.postMessage(chunk, [chunk])
        }
        const id = await invoke<number>('share_audio_start', { frames })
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
          void context.close()
        }
        track.addEventListener('ended', stop, { once: true })
        return { track, stop }
      } catch {
        void context.close()
        return null
      }
    },
  }
}
