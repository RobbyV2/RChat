'use client'

import type { ReactNode } from 'react'
import { KeyRound, Ticket } from 'lucide-react'
import { isHosted, type HostedServer, type P2pRoom } from '../lib/place/place'
import { useLive } from '../lib/place/react'
import { featureAt, isUnsupported } from '../lib/place/feature'
import { joining } from '../lib/place/joining'
import { copyText } from '../lib/clipboard'
import { Button, ListRow, TextField } from './controls'
import { useSettingsLink } from './settings_page'
import { BanList } from './ban_list'
import { RolesSection } from './roles_section'
import { ChannelsSection } from './channels_section'
import { ModerationLogSection } from './moderation_log'
import { DepartureSection } from './departure_section'
import { FeaturesSection } from './features_section'
import { HistoryChoice } from './history_choice'
import { OutgoingSection, WebhooksSection } from './webhooks_dialog'
import { InviteList } from './invite_dialog'
import { JoinModeField } from './join_mode_field'
import { Stack } from './layout'
import { HostedAccess, HostedInviteLinks } from './server_access'
import { SystemMessagesSection } from './system_messages'
import { FileExpirySection } from './upload_expiry'
import { OnboardingSection } from './onboarding_settings'
import { AutomationsSection } from './automations/section'
import { TicketsSection } from './tickets/section'
import { ServerPreviewEditor } from './server_browser/editor'

export type SettingsPlace = HostedServer | P2pRoom

// Who joins and how: the join mode, what new members read of earlier messages, then what a
// hosted server adds of its own (passwords, public reading, member privacy and guests).
function AccessSection({ place }: { place: SettingsPlace }) {
  const invites = useSettingsLink('invites')
  return (
    <Stack as="section" aria-label="Joining and access" gap="xl" data-access-section>
      <JoinModeField place={place} />
      <HistoryChoice place={place} />
      {isHosted(place) && <HostedAccess server={place.server} />}
      {invites && (
        <ListRow
          icon={Ticket}
          label="Invites"
          description="Review links and invitations."
          chevron
          wrap
          onClick={invites}
        />
      )}
    </Stack>
  )
}

function RoomServerLink({ place }: { place: P2pRoom }) {
  const cap = featureAt(joining, place)
  if (isUnsupported(cap)) return null
  return <RoomLink place={place} state={cap} />
}

function RoomLink({
  place,
  state,
}: {
  place: P2pRoom
  state: import('../lib/place/joining').Joining
}) {
  const view = useLive(state.state)
  if (!view.ready) return null
  return (
    <Stack gap="sm">
      {view.link ? (
        <>
          <TextField label="Server link" readOnly value={view.link} />
          <Button
            place="self-start"
            onClick={() => {
              if (view.link) void copyText(view.link, 'Copied', place.account)
            }}
          >
            Copy link
          </Button>
        </>
      ) : (
        <p className="text-sm text-on-surface-variant">
          {view.mode === 'invite'
            ? 'This room is invite only. People can join with a code or an invitation from a contact.'
            : view.mode === 'closed'
              ? 'This room is closed to new members. Invite codes will not work.'
              : 'No server link is available right now.'}
        </p>
      )}
      <p className="text-xs text-on-surface-variant">Custom codes need a hosted server.</p>
    </Stack>
  )
}

// The invites of a place, and on a hosted server its standing link or code.
function InvitesSection({ place }: { place: SettingsPlace }) {
  const access = useSettingsLink('access')
  return (
    <Stack as="section" aria-label="Invitation links and codes" gap="xl" data-invites-section>
      {isHosted(place) ? (
        <HostedInviteLinks server={place.server} />
      ) : (
        <RoomServerLink place={place} />
      )}
      <InviteList place={place} />
      {access && (
        <ListRow
          icon={KeyRound}
          label="Access"
          description="Check who can join and what new members can read."
          chevron
          wrap
          onClick={access}
        />
      )}
    </Stack>
  )
}

// The section bodies both settings pages draw the same way, by section id. A section added to
// both sides' section lists adds its body here.
const SHARED: Record<string, (place: SettingsPlace) => ReactNode> = {
  preview: () => <ServerPreviewEditor />,
  invites: place => <InvitesSection place={place} />,
  access: place => <AccessSection place={place} />,
  onboarding: place => <OnboardingSection place={place} />,
  automations: place => <AutomationsSection place={place} />,
  tickets: place => <TicketsSection place={place} />,
  roles: place => <RolesSection place={place} />,
  channels: place => <ChannelsSection place={place} />,
  audit: place => <ModerationLogSection place={place} />,
  modlog: place => <ModerationLogSection place={place} />,
  bans: place => <BanList place={place} />,
  messages: place => <SystemMessagesSection place={place} />,
  system: place => <SystemMessagesSection place={place} />,
  features: place => <FeaturesSection place={place} />,
  uploads: place => <FileExpirySection place={place} />,
  files: place => <FileExpirySection place={place} />,
  webhooks: place => (
    <Stack gap="2xl">
      <WebhooksSection place={place} />
      <OutgoingSection place={place} />
    </Stack>
  ),
  delete: place => <DepartureSection place={place} />,
  leave: place => <DepartureSection place={place} />,
}

// The shared body of section `id` in `place`; undefined for a section each side draws itself.
export const sharedSection = (place: SettingsPlace, id: string): ReactNode | undefined =>
  SHARED[id]?.(place)
