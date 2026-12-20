import { AVATAR_IMAGES } from '../avatar_images'
import { gifFrames, imageSize, safeType } from '../sniff'
import { core, answer, type PictureGateCore } from './core_load'
import { PIC_LIMITS, type P2pPic } from './pictures'

export type PictureScope = 'identity' | `profile:${string}` | `about:${string}`
export const authoredPictureScope = (s: string): s is PictureScope =>
  s === 'identity' || s.startsWith('profile:') || s.startsWith('about:')
type RelayScope = `room:${string}:${string}` | `peer:${string}`
export type StoredPictureScope = PictureScope | RelayScope

export interface PictureGate {
  entitled: (ik: string, h: string) => Promise<boolean>
  holders: (h: string) => string[]
  offers: (ik: string, h: string, stored: readonly string[]) => string[]
  received: (ik: string, h: string, bytes: Uint8Array, offers: readonly string[]) => string[]
}

export interface PictureFacts {
  me: string | null
  own: P2pPic | null
  contacts: readonly { ik: string; pic: P2pPic | null }[]
  invites?: readonly { room: string; from: string; pic: P2pPic | null }[]
  rooms: readonly {
    id: string
    mine: P2pPic | null
    identity: boolean
    about: P2pPic | null
    invitees?: readonly string[]
    members: readonly { ik: string; pic: P2pPic | null }[]
  }[]
}

// Media headers stay in the browser. The core checks the size, the exact file
// named by this variant, membership and the sender's receipt.
function variant(bytes: Uint8Array) {
  const type = safeType(bytes)
  if (type === 'image/gif') {
    if (bytes.length > PIC_LIMITS.animated) return null
    const gif = gifFrames(bytes)
    if (
      !gif ||
      gif.w !== 128 ||
      gif.h !== 128 ||
      gif.frames < 1 ||
      gif.frames > AVATAR_IMAGES.p2p_animation.frames
    )
      return null
    return { pixels: gif.w, animated: true }
  }
  if (type !== 'image/jpeg' && type !== 'image/png') return null
  const size = imageSize(bytes)
  return size && size.w === size.h ? { pixels: size.w, animated: false } : null
}

export const pictureGate = (
  facts: () => PictureFacts,
  stored: (h: string) => Promise<readonly string[]>
): PictureGate => {
  let last: PictureFacts | undefined
  let gate: PictureGateCore | undefined
  const current = () => {
    const snapshot = facts()
    if (gate && last === snapshot) return gate
    // Only the immutable snapshots from pictureFactsReader can be reused.
    // Other hosts can supply live facts whose arrays change in place.
    const next = new (core().PictureGate)(JSON.stringify(snapshot))
    gate?.free()
    gate = next
    last = Object.isFrozen(snapshot) ? snapshot : undefined
    return next
  }
  const offers = (ik: string, h: string, scopes: readonly string[]) =>
    answer<string[]>(current().offers(ik, h, JSON.stringify(scopes)))
  return {
    async entitled(ik, h) {
      if (!current().candidate(ik, h)) return false
      const scopes = await stored(h)
      // Membership or an invitation may have changed while reading storage.
      return offers(ik, h, scopes).length > 0
    },
    offers,
    received(ik, h, bytes, scopes) {
      const file = variant(bytes)
      if (!file) return []
      return answer<string[]>(
        current().received(ik, h, file.pixels, file.animated, bytes.length, JSON.stringify(scopes))
      )
    },
    holders: h => answer<string[]>(current().holders(h)),
  }
}
