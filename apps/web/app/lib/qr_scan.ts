import type { Cancel } from './clock'
import { scanner } from './platform'
import { time } from './platform/time'

const FRAME_MS = 250
const MAX_SIDE = 1024

function pixels(ctx: CanvasRenderingContext2D, source: CanvasImageSource, w: number, h: number) {
  const scale = Math.min(1, MAX_SIDE / Math.max(w, h))
  const width = Math.max(1, Math.round(w * scale))
  const height = Math.max(1, Math.round(h * scale))
  if (ctx.canvas.width !== width) ctx.canvas.width = width
  if (ctx.canvas.height !== height) ctx.canvas.height = height
  ctx.drawImage(source, 0, 0, width, height)
  return ctx.getImageData(0, 0, width, height)
}

export async function scanPicture(file: File, signal: AbortSignal) {
  const bmp = await createImageBitmap(file)
  try {
    if (signal.aborted) return null
    const ctx = document.createElement('canvas').getContext('2d')
    return ctx ? scanner().decode(pixels(ctx, bmp, bmp.width, bmp.height)) : null
  } finally {
    bmp.close()
  }
}

const stopTracks = (stream: MediaStream) => stream.getTracks().forEach(t => t.stop())

export function scanCamera(
  video: HTMLVideoElement,
  done: (code: string | null) => void,
  devices: Pick<MediaDevices, 'getUserMedia'> = navigator.mediaDevices
) {
  let active = true
  let timer: Cancel | undefined
  let stream: MediaStream | undefined
  const stop = () => {
    if (!active) return
    active = false
    timer?.()
    if (stream) {
      for (const track of stream.getTracks()) track.removeEventListener('ended', ended)
      video.pause()
      video.srcObject = null
      stopTracks(stream)
    }
  }
  const finish = (code: string | null) => {
    if (!active) return
    stop()
    done(code)
  }
  const ended = () => finish(null)
  const start = async () => {
    const media = await devices.getUserMedia({
      video: { facingMode: 'environment' },
      audio: false,
    })
    if (!active) return stopTracks(media)
    stream = media
    for (const track of media.getTracks()) {
      if (track.readyState === 'ended') return ended()
      track.addEventListener('ended', ended)
    }
    video.srcObject = media
    await video.play()
    if (!active) return
    const ctx = video.ownerDocument
      .createElement('canvas')
      .getContext('2d', { willReadFrequently: true })
    if (!ctx) return finish(null)
    let busy = false
    timer = time().every(FRAME_MS, async () => {
      const { videoWidth, videoHeight } = video
      if (busy || video.readyState < 2 || !videoWidth || !videoHeight) return
      busy = true
      let code
      try {
        code = await scanner().decode(pixels(ctx, video, videoWidth, videoHeight))
      } catch {
        return finish(null)
      } finally {
        busy = false
      }
      if (code) finish(code)
    })
  }
  void start().catch(() => finish(null))
  return stop
}
