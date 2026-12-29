'use client'

import { Copy, Globe } from 'lucide-react'
import { useState } from 'react'
import type { FedProfile } from '../lib/api/gen'
import { ask, ops } from '../lib/asks'
import { useAccount, useStore } from '../lib/client/react'
import { copyText } from '../lib/clipboard'
import { supportsLookup } from '../lib/fed/lookup'
import type { Load } from '../lib/load'
import { instanceAddress, labelWith, personCalled } from '../lib/names'
import { asAccount } from '../lib/people'
import { letterBlock } from '../lib/policy'
import { accountUsername, isHomeHost, parseQualified } from '../lib/qualified'
import { Button, LinkButton } from './controls'
import { FedPicture } from './fed_picture'
import { HostNotice, useHostStatus } from './host_chip'
import { FirstLine, Row, Stack, Surface } from './layout'
import { Loaded, useAccountRequest } from './loaded'
import { Name, useNameLabel, useNameLabels } from './name'
import { RemoteReport } from './reports/remote'
import { Dialog } from './ui'
import { UserAvatar } from './user_avatar'

// Only hosted Letters have a recipient-scoped remote profile. The host status
// lookup is shared with the address chip and never carries the person's name.
export function LetterAddress({ address, author }: { address: string; author?: boolean }) {
  const account = useAccount()
  const home = useStore(s => s.instance?.host || s.instanceHost || account.conn.host)
  const enabled = useStore(
    s => !!s.me && !s.guest && supportsLookup(s, 'profiles') && !letterBlock(s, true, false)
  )
  const { name, host } = parseQualified(address)
  const status = useHostStatus(host)
  const [opened, setOpened] = useState<{ address: string; session: AbortSignal } | null>(null)
  const session = account.lifetime.sessionMark()
  const open = opened?.address === address && opened.session === session
  const username = accountUsername(name)
  const person = personCalled(address)
  const say = useNameLabels()
  const look = author ? 'text-sm font-semibold wrap-anywhere' : 'wrap-anywhere'
  return (
    <>
      {enabled &&
      username &&
      host &&
      !isHomeHost(host, home) &&
      status?.services.profiles &&
      status.reachable ? (
        <>
          <LinkButton
            tone={author ? 'strong' : 'inherit'}
            size={author ? 'sm' : undefined}
            title="View remote profile"
            label={say.line(
              'View remote profile',
              () => labelWith`View remote profile for ${say(person)}`
            )}
            aria-haspopup="dialog"
            aria-expanded={open}
            onClick={() => setOpened({ address, session })}
          >
            {author && <Globe size={14} aria-hidden className="shrink-0 text-on-surface-variant" />}
            <Name of={person} dir="ltr" place="min-w-0" look="wrap-anywhere" />
          </LinkButton>
          {open && (
            <Dialog compact title="Remote profile" onClose={() => setOpened(null)}>
              <RemoteProfileCard host={host} username={username} />
            </Dialog>
          )}
        </>
      ) : (
        <Name of={person} dir="ltr" look={look} />
      )}
      <HostNotice status={status} context="chip" />
    </>
  )
}

type Target = { host: string; username: string }

function RemoteProfileIdentity({ host, username, profile }: Target & { profile: FedProfile }) {
  if (profile.username !== username) return null
  const address = username + '@' + host
  const person = asAccount(
    {
      username: address,
      display_name: profile.display_name,
      avatar_kind: 'identicon',
      avatar_color: profile.identicon_bg,
      avatar_image: null,
    },
    'contact'
  )
  return (
    <Row as="header" gap="md" wrap place="min-w-0">
      <span className="shrink-0">
        <FedPicture picture={profile.avatar ? { host, username } : null} size={56} profile={person}>
          <UserAvatar person={person} size={56} />
        </FedPicture>
      </span>
      <Stack gap="xs" place="min-w-0 max-w-full grow basis-36">
        <Name
          as="h3"
          of={personCalled(profile.display_name || username, address)}
          dir="auto"
          look="text-xl font-semibold wrap-anywhere"
        />
        <Row gap="xs" align="start" text="sm" ink="muted" place="min-w-0">
          <FirstLine>
            <Globe size={16} aria-hidden />
          </FirstLine>
          <p className="min-w-0 wrap-anywhere">
            Hosted by <Name dir="ltr" of={instanceAddress(host)} />
          </p>
        </Row>
      </Stack>
    </Row>
  )
}

export function RemoteProfileCard({ host, username }: Target) {
  const load = useAccountRequest(
    signal => ask.call(ops.fed_profile, { path: { host, username }, signal }),
    [host, username]
  )
  return <RemoteProfileContent host={host} username={username} load={load} />
}

// The address and report subject come from the Letter, including while a
// profile is loading or unavailable. Only a matching response supplies the picture and display name.
export function RemoteProfileContent({
  host,
  username,
  load,
}: Target & { load: Load<FedProfile> }) {
  const account = useAccount()
  const session = account.lifetime.sessionMark()
  const address = username + '@' + host
  const person = personCalled(address)
  const shown = useNameLabel(person)
  const canCopy = useStore(s => !!s.me && !s.guest && !s.streamer) && shown === address
  const reports = useStore(s => !!s.me && !s.guest && s.settings.instance_reports)
  return (
    <Stack as="section" aria-label="Remote account" gap="lg" place="min-w-0">
      <Loaded load={load} what="this profile">
        {profile => <RemoteProfileIdentity host={host} username={username} profile={profile} />}
      </Loaded>
      <Surface tone="base" radius="lg" pad="md" gap="2xs" place="min-w-0">
        <span className="text-xs font-medium text-on-surface-variant">Letter address</span>
        <Name of={person} dir="ltr" look="font-mono text-sm select-text wrap-anywhere" />
      </Surface>
      <Stack gap="xs" place="min-w-0">
        <Row as="footer" gap="sm" wrap place="min-w-0">
          {canCopy && (
            <Button
              icon={Copy}
              size="md"
              variant="tonal"
              place="max-w-full"
              onClick={() => {
                if (
                  account.mode === 'shown' &&
                  !account.store.getState().streamer &&
                  !session.aborted &&
                  session === account.lifetime.sessionMark()
                )
                  void copyText(address, 'Address copied', account)
              }}
            >
              Copy address
            </Button>
          )}
          <RemoteReport username={username} host={host} />
        </Row>
        {reports && (
          <p className="text-sm wrap-anywhere text-on-surface-variant">
            Your instance’s moderators receive reports about this profile.
          </p>
        )}
      </Stack>
    </Stack>
  )
}
