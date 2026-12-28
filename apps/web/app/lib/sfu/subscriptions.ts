import { isRecord } from '../bytes'
import type { FrameSource } from './keys'

export interface Subscription {
  sid: number
  track: string
  source: FrameSource
}

// A listener can request 256 videos. Each screen may carry sound, and
// the server keeps receivers ready for up to eight recent speakers.
export const LAYERS_MAX = 256
export const TRACKS_MAX = 2 * LAYERS_MAX + 8

export function subscriptions(raw: unknown): Subscription[] | null {
  if (!Array.isArray(raw) || raw.length > TRACKS_MAX) return null
  const result: Subscription[] = []
  const seen = new Set<string>()
  for (const v of raw) {
    if (
      !isRecord(v) ||
      typeof v.sid !== 'number' ||
      !Number.isSafeInteger(v.sid) ||
      v.sid <= 0 ||
      typeof v.track !== 'string' ||
      !v.track.length ||
      v.track.length > 16 ||
      (v.source !== 'audio' &&
        v.source !== 'camera' &&
        v.source !== 'screen' &&
        v.source !== 'screen_audio')
    )
      return null
    const key = `${v.sid}/${v.track}`
    if (seen.has(key)) return null
    seen.add(key)
    result.push({ sid: v.sid, track: v.track, source: v.source })
  }
  return result
}

type Receiving = { publication: Subscription; transceiver: RTCRtpTransceiver; release?: () => void }

// A receiver belongs to one publisher for its lifetime. WebRTC can recycle a stopped SDP
// slot for a new receiver, with its own track, SSRC and publisher-scoped frame transform.
export class Receivers {
  private active = new Map<string, Receiving>()
  private publishers = new WeakMap<RTCRtpReceiver, Subscription>()
  private wanted: Subscription[] = []

  select(tracks: Subscription[]) {
    this.wanted = tracks
  }

  close() {
    for (const r of this.active.values()) r.release?.()
    this.active.clear()
  }

  publisher(receiver: RTCRtpReceiver) {
    return this.publishers.get(receiver)
  }

  async offer(
    pc: RTCPeerConnection,
    retired: (p: Subscription, track: MediaStreamTrack) => void,
    protect: (p: Subscription, receiver: RTCRtpReceiver) => (() => void) | undefined,
    addedSender = false
  ) {
    if (pc.signalingState !== 'stable') return null
    const wanted = new Map(this.wanted.map(p => [`${p.sid}/${p.track}`, p]))
    let changed = addedSender
    for (const [key, { publication, transceiver, release }] of this.active) {
      if (wanted.get(key)?.source === publication.source) continue
      retired(publication, transceiver.receiver.track)
      release?.()
      transceiver.stop()
      this.active.delete(key)
      changed = true
    }
    for (const [key, publication] of wanted) {
      if (this.active.has(key)) continue
      const kind =
        publication.source === 'audio' || publication.source === 'screen_audio' ? 'audio' : 'video'
      const transceiver = pc.addTransceiver(kind, { direction: 'recvonly' })
      const release = protect(publication, transceiver.receiver)
      this.active.set(key, { publication, transceiver, release })
      this.publishers.set(transceiver.receiver, publication)
      changed = true
    }
    if (!changed) return null
    await pc.setLocalDescription(await pc.createOffer())
    const sdp = pc.localDescription?.sdp
    if (!sdp) throw new Error('No offer')
    const bindings = [...this.active.values()].map(({ publication, transceiver }) => ({
      sid: publication.sid,
      track: publication.track,
      mid: transceiver.mid,
    }))
    return { type: 'offer' as const, sdp, bindings }
  }
}
