// What someone who is not a member holds in a server or a room, under the rule the server uses.
import { hasBit, loaded, sharedRules } from './perms'
import { ChannelPermBit, type ServerDetail, type SiteSettings } from './types'

export interface VisitorSite {
  guests: boolean
  chat: boolean
  voice: boolean
}

export interface PlaceOptIn {
  read: boolean
  chat: boolean
  voice: boolean
}

type GuestSwitches = Pick<
  SiteSettings,
  'guests_enabled' | 'guest_chat_enabled' | 'guest_voice_enabled'
>

export const visitorSite = (s: GuestSwitches): VisitorSite => ({
  guests: s.guests_enabled,
  chat: s.guest_chat_enabled === true,
  voice: s.guest_voice_enabled === true,
})

// The most a visitor holds in a place. Nothing until the shared rules are loaded.
export function visitorCaps(site: VisitorSite, place: PlaceOptIn, signedIn: boolean): bigint {
  if (!loaded()) return 0n
  const flags =
    (site.guests ? 1 : 0) |
    (site.chat ? 2 : 0) |
    (site.voice ? 4 : 0) |
    (place.read ? 8 : 0) |
    (place.chat ? 16 : 0) |
    (place.voice ? 32 : 0) |
    (signedIn ? 64 : 0)
  return BigInt(sharedRules().perms_visitor_caps(flags))
}

// Whether a guest posts in a text channel of a server they read.
export function guestCanPost(
  settings: SiteSettings,
  detail: ServerDetail | undefined,
  channel: number | null
) {
  const room = detail?.channels.find(c => c.id === channel)
  if (!detail || room?.kind !== 'text') return false
  const caps = visitorCaps(
    visitorSite(settings),
    { read: true, chat: detail.guest_chat === true, voice: detail.guest_voice },
    false
  )
  return (
    hasBit(caps, ChannelPermBit.SendMessages) &&
    (room.my_perms == null
      ? !room.restrict_send && !room.restrict_view && !detail.read_only?.includes(room.id)
      : hasBit(room.my_perms, ChannelPermBit.SendMessages))
  )
}
