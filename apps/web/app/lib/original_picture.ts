import { missing } from './api_errors'
import { avatarAnimatedUrlOf, avatarUrlOf, blobOf } from './asks'
import { ANIMATION_TYPE, AVATAR_IMAGES, hasAnimation } from './avatar_images'
import { picturesShown } from './avatar_setting'
import type { AccountSession } from './client/session'
import { generatedAvatar, generatedBanner } from './generated_picture'
import { identityPerson, shownUser } from './people'
import type { P2pApp } from './p2p/app/runtime'
import { parsePic, type P2pPic } from './p2p/pictures'
import { memberState, serverIconImage } from './selectors'
import { lookOf, roomLookOf } from './server_profile'
import type { UserRef } from './types'

// The person or server the viewer opened. A room may show a different picture for a member.
export type PictureSubject =
  | { kind: 'user'; user: UserRef; server: string | null; linked?: boolean }
  | { kind: 'remote'; user: UserRef; blob: Blob | null }
  | { kind: 'banner'; seed: string; background: string; room?: string }
  | { kind: 'server'; server: string }
  | { kind: 'peer'; ik: string; room?: string }
  | { kind: 'room'; room: string }

export interface OriginalPicture {
  key: string
  animated: boolean
  read(): Promise<Blob>
}

const unavailable = () => new Error('This picture is unavailable')

const checked = (blob: Blob | null, animated: boolean) => {
  if (
    blob &&
    (animated ? blob.type === ANIMATION_TYPE : AVATAR_IMAGES.types.some(t => t === blob.type))
  )
    return blob
  throw unavailable()
}

// A site may keep just the smaller animation. A refusal or a network error for the large one
// is still a refusal or an error. Only a missing size is retried.
export function hostedPicture(
  account: AccountSession,
  id: string,
  animations: boolean,
  server?: string
): OriginalPicture {
  const animated = animations && hasAnimation(id)
  return {
    key: [id, animated].join('/'),
    animated,
    async read() {
      if (!animated)
        return checked(await blobOf(account, avatarUrlOf(account, id, 512), server), false)
      let blob: Blob
      try {
        blob = await blobOf(account, avatarAnimatedUrlOf(account, id, 512), server)
      } catch (error) {
        if (!missing(error)) throw error
        blob = await blobOf(account, avatarAnimatedUrlOf(account, id, 128), server)
      }
      return checked(blob, true)
    },
  }
}

function peerPicture(
  peer: P2pApp,
  pic: P2pPic | null | undefined,
  animations: boolean
): OriginalPicture | null {
  if (!pic) return null
  const animation = animations ? pic.a : undefined
  const file = animation ?? pic.l
  return {
    key: file.h,
    animated: !!animation,
    async read() {
      return checked(await peer.p2pFiles.readPicture(file), !!animation)
    },
  }
}

// Resolve again on each action and after its file arrives. No picture fetch is needed to build
// the menu, and an action cannot follow an old picture into another identity or server.
export function originalPicture(
  account: AccountSession,
  peer: P2pApp | null,
  subject: PictureSubject,
  includeBuiltIn = false
): OriginalPicture | null {
  const s = account.store.getState()
  const uploads = picturesShown({
    mode: s.avatarMode,
    streamer: s.streamer,
    served: s.settings.profile_pictures,
  })
  if (s.streamer || (!uploads && !includeBuiltIn)) return null
  const animations = s.settings.animated_profile_pictures
  if (subject.kind === 'server') {
    if (!uploads) return null
    const id = subject.server === 'rchat' ? null : serverIconImage(s, subject.server)
    return id ? hostedPicture(account, id, animations, subject.server) : null
  }
  if (subject.kind === 'banner' && !subject.room) {
    if (s.blocked[subject.seed]) return null
    return generatedBanner(subject.seed, subject.background)
  }
  if (subject.kind === 'remote') {
    const { user, blob } = subject
    if (s.blocked[user.username] || !s.me || s.guest) return null
    // Use only the bytes already checked and served by the Letter recipient's own host.
    if (uploads && blob)
      return {
        key: user.username,
        animated: blob.type === ANIMATION_TYPE,
        read: async () => blob,
      }
    return includeBuiltIn ? generatedAvatar(user, s.avatarMode, s.theme) : null
  }
  if (subject.kind === 'user') {
    const { server, user } = subject
    if (s.blocked[user.username]) return null
    const card = s.profile?.user
    const member = server ? memberState(s, server, user.username) : null
    // A public link shows only what its own request returned. A signed-in account or
    // another open profile with the same username must never supply a different picture.
    const ref = subject.linked
      ? user
      : s.me?.username === user.username
        ? s.me
        : (member ?? (card?.username === user.username ? card : user))
    const placed = shownUser(ref, server ? lookOf(s, { server }, user.username) : null)
    if (uploads && placed.avatar_image)
      return hostedPicture(account, placed.avatar_image, animations, server ?? undefined)
    return includeBuiltIn ? generatedAvatar(placed, s.avatarMode, s.theme) : null
  }
  if (!peer || !s.settings.p2p || s.guest || account.identities.viewed() !== peer) return null
  const p = peer.useP2p.getState()
  if (subject.kind === 'room')
    return uploads ? peerPicture(peer, p.servers[subject.room]?.about.pic, animations) : null
  const ik = subject.kind === 'banner' ? subject.seed : subject.ik
  const contact = p.contacts.find(c => c.ik === ik)
  if (contact?.state === 'blocked') return null
  const member = subject.room ? p.servers[subject.room]?.members.find(m => m.ik === ik) : null
  if (subject.room && !member) return null
  if (subject.kind === 'banner')
    return member?.bn?.toLowerCase() === subject.background
      ? generatedBanner(ik, subject.background)
      : null
  const look = roomLookOf(member ?? undefined)
  const pic =
    look?.avatar_pic !== undefined ? look.avatar_pic : p.ik === ik ? p.pic : parsePic(contact?.pic)
  if (uploads && pic) return peerPicture(peer, pic, animations)
  if (!includeBuiltIn || (!member && !contact && p.ik !== ik)) return null
  return generatedAvatar(
    shownUser(identityPerson(ik, 'contact'), look),
    s.avatarMode,
    s.theme,
    true
  )
}
