'use client'

import { KeyAvatar } from './p2p/key_avatar'
import { UserAvatar } from './user_avatar'

// Someone's picture where the place decides who people are: a key's picture in a P2P place
// (`peer`), an account's elsewhere.
type Shown = Parameters<typeof KeyAvatar>[0]['person'] & Parameters<typeof UserAvatar>[0]['person']

export function FaceAvatar({ peer, person, size }: { peer: boolean; person: Shown; size: number }) {
  return peer ? (
    <KeyAvatar person={person} size={size} />
  ) : (
    <UserAvatar person={person} size={size} />
  )
}
