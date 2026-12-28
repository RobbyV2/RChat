'use client'

import { Check, Copy } from 'lucide-react'
import { copyText } from '../lib/clipboard'
import { accountLabel, personCalled } from '../lib/names'
import type { ShownPerson } from '../lib/people'
import { formatQualified } from '../lib/qualified'
import { useMask } from '../lib/store'
import type { Member, UserRef } from '../lib/types'
import { useCopied } from '../lib/use_copied'
import { IconButton } from './controls'
import { Covered } from './covered'
import { HostChip } from './host_chip'
import { InstanceChip } from './instance_badge'
import { Inset, Lift, Row, Stack, Surface } from './layout'
import { Name } from './name'
import { PictureMenu } from './picture_menu'
import { ProfileBanner } from './profile_banner'
import { CloseButton, Masked, SheetGrip } from './ui'
import { UserAvatar } from './user_avatar'
import { ActorLabel, type useViewActor } from './view_actor'

export function Badge({ tone, children }: { tone: 'primary' | 'tertiary'; children: string }) {
  const cls =
    tone === 'primary'
      ? 'bg-primary-container text-on-primary-container'
      : 'bg-tertiary-container text-on-tertiary-container'
  return (
    <Inset
      as="span"
      pad="xs"
      inset="chip"
      look={`rounded-md text-3xs font-medium ${cls}`}
      place="shrink-0"
    >
      {children}
    </Inset>
  )
}

// Keep the literal handle available for checking the account behind a server name.
// Name still covers it in streamer mode.
export function ProfileHandle({
  user,
  remote,
}: {
  user: Pick<UserRef, 'username'>
  remote: string | null
}) {
  return (
    <Name
      as="p"
      of={accountLabel(remote ? formatQualified(user.username, remote) : user.username)}
      before="@"
      dir="ltr"
      look="select-text wrap-anywhere text-sm text-on-surface-variant"
    />
  )
}

interface Identity {
  titleId: string
  user: UserRef
  placed: ShownPerson
  server: string | null
  member: Pick<Member, 'is_creator' | 'is_admin' | 'online'> | null
  named: boolean
  self: boolean
  banner: string
  available?: boolean
  remote: string | null
  actor: ReturnType<typeof useViewActor>
  full: boolean
  sheet: boolean
  close: () => void
}

export function ProfileHero({
  titleId,
  user,
  placed,
  server,
  member,
  named,
  self,
  banner,
  available = true,
  remote,
  actor,
  full,
  sheet,
  close,
}: Identity) {
  const [copied, flash] = useCopied()
  return (
    <Stack as="header" gap="none" data-profile-identity={full ? 'full' : 'compact'}>
      <ProfileBanner
        background={banner}
        size={full ? 'xl' : 'lg'}
        rounded={full}
        profile={placed.username}
        available={available}
      >
        {sheet && !full && <SheetGrip overBanner />}
      </ProfileBanner>
      <Inset pad={full ? 'md' : 'lg'} inset="sides" gap="xs">
        <Row gap="sm" align="start" wrap>
          <Lift by={full ? '3xl' : '2xl'}>
            <Surface as="span" pad="2xs" tone="high" radius="full" place="shrink-0">
              <PictureMenu subject={{ kind: 'user', user, server }} available={available}>
                <UserAvatar person={placed} size={full ? 96 : 76} animate covered={self} />
              </PictureMenu>
            </Surface>
          </Lift>
          <Inset pad="xs" inset="ends" place="min-w-0 grow basis-36">
            <Row gap="xs" wrap>
              {member && (
                <Row as="span" gap="xs" text="sm" ink="muted" look="wrap-anywhere">
                  <span
                    aria-hidden
                    className={`size-2 shrink-0 rounded-full ${member.online ? 'bg-status-green' : 'bg-outline'}`}
                  />
                  {member.online ? 'Online' : 'Offline'}
                </Row>
              )}
              <Row gap="xs" place="ml-auto" wrap>
                <IconButton
                  label={copied ? 'Copied' : 'Copy User ID'}
                  icon={copied ? Check : Copy}
                  tone={copied ? 'primary' : 'plain'}
                  size="lg"
                  onClick={() => void copyText(user.username).then(flash)}
                />
                <span className="sr-only" role="status">
                  {copied ? 'User ID copied' : ''}
                </span>
                {!full && <CloseButton onClick={close} />}
              </Row>
            </Row>
          </Inset>
        </Row>
        <Stack gap="2xs">
          <Row gap="sm" wrap>
            <Name
              id={titleId}
              as={full ? 'h3' : 'h2'}
              dir="auto"
              of={personCalled(placed.display_name, null, self)}
              place="min-w-0 max-w-full"
              look={
                full
                  ? 'text-2xl font-semibold wrap-anywhere text-on-surface'
                  : 'text-xl font-semibold wrap-anywhere text-on-surface'
              }
            />
            {member?.is_creator && <Badge tone="tertiary">Creator</Badge>}
            {member?.is_admin && <Badge tone="primary">Admin</Badge>}
          </Row>
          {named && placed.display_name !== user.display_name && (
            <Name
              as="p"
              data-account-name
              of={personCalled(user.display_name, null, self)}
              look="wrap-anywhere text-sm text-on-surface"
            />
          )}
          <ProfileHandle
            user={user}
            remote={remote ?? (actor ? new URL(actor.row.origin).host : null)}
          />
          {(actor || remote) && (
            <Row gap="xs" wrap>
              <ActorLabel actor={actor} seen />
              {remote && <InstanceChip host={remote} />}
              {remote && <HostChip host={remote} />}
            </Row>
          )}
        </Stack>
      </Inset>
    </Stack>
  )
}

export function ProfileBio({ bio, full, self }: { bio: string; full: boolean; self: boolean }) {
  const mask = useMask(self)
  // Only the full text has interactive reveal controls. A clamped teaser
  // must never leave hidden buttons in the keyboard order.
  return (
    <Covered as="p" what="about" look="text-sm wrap-anywhere text-on-surface">
      {full ? (
        <span className="whitespace-break-spaces">
          <Masked text={bio} own={self} />
        </span>
      ) : (
        <span className="line-clamp-3">{mask(bio)}</span>
      )}
    </Covered>
  )
}
