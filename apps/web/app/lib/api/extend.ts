// Client-only fields of API types: what P2P rooms add to the shapes the hosted API sends. The
// generated types extend these, so the wire fields come only from the server's document.
import type { FwdPlace } from '../p2p/content'
import type { P2pPic } from '../p2p/pictures'
import type { SenderPreview } from '../p2p/sender_previews'

export interface UserRefExtra {
  // The picture of a P2P identity, as P2P files.
  avatar_pic?: P2pPic | null
}

export interface MemberLookExtra {
  // The member's picture in a P2P room as P2P files (their room picture, else the one of their
  // identity).
  avatar_pic?: P2pPic | null
}

export interface ForwardRefExtra {
  // What a P2P copy says of where it's from.
  p2p?: FwdPlace
}

export interface ReasonExtra {
  // What an app's limit refusal counts: how much is used of how much, and who set the cap.
  used?: string
  cap?: string
  who?: 'operator' | 'owner' | 'author'
  // The app that refused, and its own words.
  app?: string
  text?: string
}

export interface MessageExtra {
  // The link previews the sender of a P2P message put into it.
  sender_previews?: SenderPreview[]
  // The automation a runner posted a P2P message for, when this device believes it.
  automation?: { name: string } | null
}

export interface MessageFollowExtra {
  p2p?: { room: string; ch: string; original: string; deliveredBy: string; follow: string }
}
