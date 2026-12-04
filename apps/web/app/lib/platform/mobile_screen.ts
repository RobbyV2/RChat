import { fromBase64 } from '../bytes'
import type { Invoke } from './desktop'

// The phone's screen as a share, where the webview has no screen capture of its own (Android):
// the app mirrors the screen and sends JPEG pictures, which a canvas turns into the video track
// the call sends.

export interface PhoneScreen {
  available(): boolean
  // The screen as a track under `height` lines and `fps` frames a second, and its end; null when
  // the person said no.
  capture(
    height: number,
    fps: number
  ): Promise<{ track: MediaStreamTrack; stop: () => void } | null>
}

export const noPhoneScreen: PhoneScreen = {
  available: () => false,
  capture: async () => null,
}

interface Frame {
  jpeg?: string
  ended?: boolean
}

// The bytes of a picture the app sent; null for text that is not base64.
const picture = (jpeg: string): Uint8Array<ArrayBuffer> | null => {
  try {
    return fromBase64(jpeg)
  } catch {
    return null
  }
}

export const androidScreen = (invoke: Invoke): PhoneScreen => ({
  available: () => typeof HTMLCanvasElement !== 'undefined',
  capture: async (height, fps) => {
    const canvas = document.createElement('canvas')
    const pen = canvas.getContext('2d')
    if (!pen || typeof canvas.captureStream !== 'function') return null
    const { Channel } = await import('@tauri-apps/api/core')
    const frames = new Channel<Frame>()
    const track = canvas.captureStream(fps).getVideoTracks()[0]
    let ended = false
    let drawing = false
    // The system ended the projection: the share ends as a closed picker's would.
    const end = () => {
      if (ended) return
      ended = true
      frames.onmessage = () => {}
      track.stop()
      track.dispatchEvent(new Event('ended'))
    }
    frames.onmessage = frame => {
      if (frame.ended) return end()
      if (!frame.jpeg || drawing || ended) return
      const bytes = picture(frame.jpeg)
      if (!bytes) return
      drawing = true
      void createImageBitmap(new Blob([bytes], { type: 'image/jpeg' }))
        .then(image => {
          if (canvas.width !== image.width) canvas.width = image.width
          if (canvas.height !== image.height) canvas.height = image.height
          pen.drawImage(image, 0, 0)
          image.close()
        })
        .catch(() => undefined)
        .finally(() => {
          drawing = false
        })
    }
    const started = await invoke<boolean>('screen_start', { frames, height, fps }).catch(
      () => false
    )
    if (!started) {
      ended = true
      track.stop()
      return null
    }
    return {
      track,
      stop: () => {
        if (ended) return
        ended = true
        frames.onmessage = () => {}
        track.stop()
        void invoke('screen_stop').catch(() => undefined)
      },
    }
  },
})
