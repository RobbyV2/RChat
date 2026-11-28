'use client'

import type { ReactNode } from 'react'
import { isHosted, type HostedServer, type P2pRoom } from '../lib/place/place'
import { BanList } from './ban_list'
import { RolesSection } from './roles_section'
import { ChannelsSection } from './channels_section'
import { ModerationLogSection } from './moderation_log'
import { DepartureSection } from './departure_section'
import { FeaturesSection } from './features_section'
import { InviteList } from './invite_dialog'
import { JoinModeField } from './join_mode_field'
import { Stack } from './layout'
import { P2pHistory } from './p2p/p2p_history'
import { HostedAccess, HostedInviteLinks } from './server_access'
import { SystemMessagesSection } from './system_messages'

export type SettingsPlace = HostedServer | P2pRoom

// Who joins and how: the join mode, then what the place adds of its own (a hosted server's
// passwords, public reading, member privacy and guests; a P2P server's history for new members).
function AccessSection({ place }: { place: SettingsPlace }) {
  return (
    <Stack gap="xl" data-access-section>
      <JoinModeField place={place} />
      {isHosted(place) ? <HostedAccess server={place.server} /> : <P2pHistory room={place.room} />}
    </Stack>
  )
}

// The invites of a place, and on a hosted server its standing link or code.
function InvitesSection({ place }: { place: SettingsPlace }) {
  return (
    <Stack gap="xl" data-invites-section>
      {isHosted(place) && <HostedInviteLinks server={place.server} />}
      <InviteList place={place} />
    </Stack>
  )
}

// The section bodies both settings pages draw the same way, by section id. A section added to
// both sides' section lists adds its body here.
const SHARED: Record<string, (place: SettingsPlace) => ReactNode> = {
  invites: place => <InvitesSection place={place} />,
  access: place => <AccessSection place={place} />,
  roles: place => <RolesSection place={place} />,
  channels: place => <ChannelsSection place={place} />,
  audit: place => <ModerationLogSection place={place} />,
  modlog: place => <ModerationLogSection place={place} />,
  bans: place => <BanList place={place} />,
  messages: place => <SystemMessagesSection place={place} />,
  system: place => <SystemMessagesSection place={place} />,
  features: place => <FeaturesSection place={place} />,
  delete: place => <DepartureSection place={place} />,
  leave: place => <DepartureSection place={place} />,
}

// The shared body of section `id` in `place`; undefined for a section each side draws itself.
export const sharedSection = (place: SettingsPlace, id: string): ReactNode | undefined =>
  SHARED[id]?.(place)
