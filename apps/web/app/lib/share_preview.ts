import type { Cancel } from './clock'
import { time } from './platform/time'

// A still picture of a screen share for someone in the call who is not watching it. On their
// request the sharer puts the share on their screen slot for a moment, small and slow, on the
// path a watched share takes (sealed where the call is); the receiver keeps one frame of it as
// a picture and asks again now and then. A share's audio never goes with it.

export const PREVIEW = {
  // How long the sharer sends for one picture.
  burstMs: 3000,
  // The least time between two pictures for one person.
  gapMs: 20_000,
  // How often someone who is not watching asks again, and how far that moves at random.
  everyMs: 240_000,
  jitterMs: 60_000,
  // The picture as sent: at most this tall, this many frames and bits a second.
  height: 180,
  fps: 5,
  bitrate: 150_000,
  // The longest side of the picture kept, and how long a receiver waits for a frame of it.
  side: 640,
  waitMs: 6000,
  // When no frame came, a receiver asks again this long after the sharer's gap, this often at
  // most; while its side of the connection is not up yet it looks again this often.
  retryMs: 2000,
  tries: 3,
} as const

const SHARE_ID = /^[0-9a-f]{16}$/

// The share a preview request names, or null when it names none.
export const previewAsked = (value: unknown): string | null =>
  typeof value === 'string' && SHARE_ID.test(value) ? value : null

// What a preview sends on a screen sender, for a capture `height` tall.
export const previewBudget = (height: number | undefined) => ({
  bitrate: PREVIEW.bitrate,
  fps: PREVIEW.fps,
  degradation: 'maintain-framerate' as const,
  scale: Math.max(1, (height ?? PREVIEW.height) / PREVIEW.height),
})

// One person's previews of our share: whether one is being sent now, and when the next may.
export class PreviewTurn {
  private stop: Cancel | null = null
  private last = -Infinity

  get sending(): boolean {
    return this.stop !== null
  }

  // Starts a preview unless one runs or the last one is too recent; `ended` runs when its time
  // is up.
  start(ended: () => void): boolean {
    const now = time().now()
    if (this.stop !== null || now - this.last < PREVIEW.gapMs) return false
    this.last = now
    this.stop = time().after(PREVIEW.burstMs, () => {
      this.stop = null
      ended()
    })
    return true
  }

  end() {
    this.stop?.()
    this.stop = null
  }

  // Ends a running preview and lets the next one start at once: the person started or stopped
  // watching, which costs the sharer more than a picture does.
  reset() {
    this.end()
    this.last = -Infinity
  }
}

// Frames the receiver has decoded so far; null when it does not say.
const decoded = async (receiver: RTCRtpReceiver): Promise<number | null> => {
  try {
    const report = await receiver.getStats()
    for (const stat of report.values()) {
      const s = stat as { type?: string; framesDecoded?: unknown }
      if (s.type === 'inbound-rtp' && typeof s.framesDecoded === 'number') return s.framesDecoded
    }
  } catch {
    // The connection went away.
  }
  return null
}

// A frame the receiver decodes after `asked` ran, as a JPEG picture; null when none arrives in
// time. A frame from before the request is never taken: a track shows its last frame to whatever
// starts playing it, and that one may be of an earlier share.
export async function grabFrame(receiver: RTCRtpReceiver, asked: () => void): Promise<Blob | null> {
  const before = typeof document === 'undefined' ? null : await decoded(receiver)
  asked()
  if (before === null) return null
  const video = document.createElement('video')
  video.muted = true
  video.playsInline = true
  // The slot's own track stays off while its share is not watched; a copy of it plays here.
  const track = receiver.track.clone()
  track.enabled = true
  video.srcObject = new MediaStream([track])
  return new Promise(resolve => {
    let poll: Cancel | null = null
    let settled = false
    let looking = false
    const finish = (picture: Blob | null) => {
      if (settled) return
      settled = true
      giveUp()
      poll?.()
      video.pause()
      video.srcObject = null
      track.stop()
      resolve(picture)
    }
    const giveUp = time().after(PREVIEW.waitMs, () => finish(null))
    const take = async () => {
      if (settled || looking) return
      looking = true
      const now = await decoded(receiver)
      looking = false
      // The second new frame: by then the first one has reached the video.
      if (settled || now === null || now < before + 2) return
      const { videoWidth: width, videoHeight: height } = video
      if (!width || !height || video.readyState < 2) return
      const scale = Math.min(1, PREVIEW.side / Math.max(width, height))
      const canvas = document.createElement('canvas')
      canvas.width = Math.max(1, Math.round(width * scale))
      canvas.height = Math.max(1, Math.round(height * scale))
      const pen = canvas.getContext('2d')
      if (!pen) return finish(null)
      pen.drawImage(video, 0, 0, canvas.width, canvas.height)
      canvas.toBlob(finish, 'image/jpeg', 0.7)
    }
    poll = time().every(200, () => void take())
    void video.play().catch(() => {})
  })
}

export interface PreviewDeps {
  // Asks the sharer for a picture of the share.
  ask: (share: string) => void
  // The receiver of the sharer's screen slot, once the connection is up.
  receiver: () => RTCRtpReceiver | null
  // A picture was kept or dropped.
  changed: () => void
  // Keeps a frame that comes after `asked` ran (the browser's way, unless given).
  grab?: (receiver: RTCRtpReceiver, asked: () => void) => Promise<Blob | null>
  random?: () => number
}

// The picture one receiver keeps of one person's share while not watching it.
export class PreviewPicture {
  private share: string | null = null
  private url: string | null = null
  private next: Cancel | null = null

  // The picture of `share`, when one was kept.
  of(share: string | null): string | null {
    return share !== null && share === this.share ? this.url : null
  }

  // Follows `share` with pictures: asks for one now and again later. Null stops and drops the
  // picture kept.
  follow(share: string | null, deps: PreviewDeps) {
    if (share === this.share) return
    this.drop()
    this.share = share
    if (share !== null) this.ask(share, deps)
    else deps.changed()
  }

  private ask(share: string, deps: PreviewDeps, tries = 0) {
    const again = (ms: number, tries: number) => {
      this.next?.()
      this.next = time().after(ms, () => {
        if (this.share === share) this.ask(share, deps, tries)
      })
    }
    const receiver = deps.receiver()
    if (!receiver) return again(PREVIEW.retryMs, tries)
    again(PREVIEW.everyMs + Math.round((deps.random ?? Math.random)() * PREVIEW.jitterMs), 0)
    void (deps.grab ?? grabFrame)(receiver, () => deps.ask(share)).then(picture => {
      if (this.share !== share) return
      if (!picture) {
        if (tries < PREVIEW.tries) again(PREVIEW.gapMs + PREVIEW.retryMs, tries + 1)
        return
      }
      if (this.url) URL.revokeObjectURL(this.url)
      this.url = URL.createObjectURL(picture)
      deps.changed()
    })
  }

  private drop() {
    this.next?.()
    this.next = null
    if (this.url) URL.revokeObjectURL(this.url)
    this.url = null
    this.share = null
  }

  clear() {
    this.drop()
  }
}
