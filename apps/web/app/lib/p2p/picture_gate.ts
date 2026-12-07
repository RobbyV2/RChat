import { AVATAR_IMAGES } from '../avatar_images'
import { gifFrames, imageSize, safeType } from '../sniff'
import { PIC_LIMITS, picFiles, type P2pPic } from './pictures'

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

const has = (pic: P2pPic | null, h: string) => picFiles(pic).some(f => f.h === h)

interface Share {
  local?: StoredPictureScope
  relay?: RelayScope
  pic: P2pPic
}

function* shares(f: PictureFacts, ik: string, h: string, invitePreview = true): Generator<Share> {
  if (!f.me || ik === f.me) return
  if (f.own && has(f.own, h) && f.contacts.some(c => c.ik === ik))
    yield { local: 'identity', relay: `peer:${f.me}`, pic: f.own }
  for (const room of f.rooms) {
    const joined = room.members.some(m => m.ik === ik)
    const icon = room.about
    if (
      icon &&
      has(icon, h) &&
      (joined ||
        (invitePreview && room.invitees?.includes(ik) && (icon.s.h === h || icon.a?.h === h)))
    )
      yield { local: `about:${room.id}`, relay: `room:${room.id}:about`, pic: icon }
    if (!joined) continue
    const own = room.identity ? f.own : room.mine
    if (own && has(own, h))
      yield {
        local: room.identity ? 'identity' : `profile:${room.id}`,
        relay: `room:${room.id}:${f.me}`,
        pic: own,
      }
    for (const m of room.members)
      if (m.pic && has(m.pic, h))
        yield { local: `peer:${m.ik}`, relay: `room:${room.id}:${m.ik}`, pic: m.pic }
  }
}

function matchesFile(pic: P2pPic, h: string, bytes: Uint8Array) {
  const type = safeType(bytes)
  if (type === 'image/gif') {
    if (pic.a?.h !== h || pic.a.size !== bytes.length || bytes.length > PIC_LIMITS.animated)
      return false
    const gif = gifFrames(bytes)
    return (
      !!gif &&
      gif.w === 128 &&
      gif.h === 128 &&
      gif.frames > 0 &&
      gif.frames <= AVATAR_IMAGES.p2p_animation.frames
    )
  }
  if (type !== 'image/jpeg' && type !== 'image/png') return false
  const size = imageSize(bytes)
  if (!size || size.w !== size.h || bytes.length > PIC_LIMITS.still) return false
  const file = size.w === 128 ? pic.s : size.w === 512 ? pic.l : null
  return file?.h === h && file.size === bytes.length
}

// A receipt belongs to the room and the profile that introduced the bytes. It can travel
// with a verified whole picture from a joined member, never with an ordinary attachment.
export const pictureGate = (
  facts: () => PictureFacts,
  stored: (h: string) => Promise<readonly string[]>
): PictureGate => ({
  async entitled(ik, h) {
    const candidates = Array.from(shares(facts(), ik, h))
    if (!candidates.length) return false
    const scopes = await stored(h)
    return candidates.some(
      ({ local, relay }) => (local && scopes.includes(local)) || (relay && scopes.includes(relay))
    )
  },
  offers(ik, h, stored) {
    return [
      ...new Set(
        Array.from(shares(facts(), ik, h)).flatMap(({ local, relay }) =>
          relay && (stored.includes(relay) || (local && stored.includes(local))) ? [relay] : []
        )
      ),
    ].slice(0, 16)
  },
  received(ik, h, bytes, offers) {
    const f = facts()
    const direct = f.contacts.find(c => c.ik === ik)?.pic
    const identity = `peer:${ik}`
    const received =
      direct && offers.includes(identity) && matchesFile(direct, h, bytes) ? [identity] : []
    const invited = (f.invites ?? []).flatMap(i => {
      const relay = `room:${i.room}:about`
      return i.from === ik &&
        i.pic &&
        offers.includes(relay) &&
        (i.pic.s.h === h || i.pic.a?.h === h) &&
        matchesFile(i.pic, h, bytes)
        ? [relay]
        : []
    })
    return received.concat(
      invited,
      Array.from(shares(f, ik, h, false)).flatMap(({ relay, pic }) =>
        relay && relay.startsWith('room:') && offers.includes(relay) && matchesFile(pic, h, bytes)
          ? [relay]
          : []
      )
    )
  },
  holders(h) {
    const f = facts()
    const out = new Set<string>()
    for (const c of f.contacts) if (has(c.pic, h)) out.add(c.ik)
    for (const i of f.invites ?? []) if (i.pic?.s.h === h || i.pic?.a?.h === h) out.add(i.from)
    for (const room of f.rooms)
      if (has(room.about, h) || room.members.some(m => has(m.pic, h)))
        for (const m of room.members) out.add(m.ik)
    if (f.me) out.delete(f.me)
    return [...out]
  },
})
