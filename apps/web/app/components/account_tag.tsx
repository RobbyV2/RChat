'use client'

import { useMemo } from 'react'
import { AccountProvider, useAccount, useLiveSessions } from '../lib/client/react'
import { P2pProvider } from '../lib/client/p2p_react'
import { switcherSession } from '../lib/client/switch_actor'
import { savedConnection } from '../lib/instances'
import { useAvatarView } from '../lib/avatar_view'
import { picturesShown } from '../lib/avatar_setting'
import { accountLabel, instanceName } from '../lib/names'
import { badgeLabelLook } from '../lib/controls'
import { Name, useNameLabel } from './name'
import { identityPerson, pictured } from '../lib/people'
import type { ActorTagRow } from '../lib/client/view_actor'
import { UserAvatar } from './user_avatar'
import { KeyAvatar } from './p2p/p2p_badge'
import { Row } from './layout'

// The tag colors of globals.css (`--color-tag-1` to `-6`), one per instance by its origin.
export const TAG_CLASSES = ['bg-tag-1', 'bg-tag-2', 'bg-tag-3', 'bg-tag-4', 'bg-tag-5', 'bg-tag-6']
export function tagClass(origin: string) {
  let hash = 0
  for (const c of origin) hash = (Math.imul(hash, 31) + c.charCodeAt(0)) >>> 0
  return TAG_CLASSES[hash % TAG_CLASSES.length]
}
export function InstanceTag({ origin, name }: { origin: string; name: string }) {
  return (
    <span
      aria-hidden="true"
      className={`inline-flex size-5 shrink-0 items-center justify-center rounded-md text-xs leading-none font-bold text-on-tag ${tagClass(origin)}`}
    >
      <span className={badgeLabelLook}>
        <Name of={instanceName([...name][0]?.toUpperCase() ?? '')} />
      </span>
    </span>
  )
}
export function ActorAvatar({ row, size = 32 }: { row: ActorTagRow; size?: number }) {
  const active = useAccount()
  useLiveSessions()
  const session = switcherSession(row)
  const shown = picturesShown(useAvatarView())
  const source = useMemo(() => session ?? savedConnection(row.origin), [session, row.origin])
  return (
    <span
      aria-hidden="true"
      className={
        'inline-flex shrink-0 rounded-full ' +
        (row.local ? 'outline-2 outline-offset-1 outline-dashed outline-tertiary' : '')
      }
    >
      {row.local ? (
        <AccountProvider session={session ?? active}>
          <P2pProvider identity={shown ? (session?.identities.get(row.local) ?? null) : null}>
            <KeyAvatar person={identityPerson(row.ik ?? row.local, 'own')} size={size} covered />
          </P2pProvider>
        </AccountProvider>
      ) : (
        <UserAvatar
          source={source}
          person={pictured(row.username ?? 'Guest', row.avatar, 'own')}
          size={size}
          covered
        />
      )}
    </span>
  )
}
export function AccountTag({
  row,
  name,
  compactOnPhone = false,
}: {
  row: ActorTagRow
  name: string
  compactOnPhone?: boolean
}) {
  const title = useNameLabel(
    accountLabel(
      (row.local ? row.display + ' · P2P · ' : '') +
        (row.username ?? 'Guest') +
        '@' +
        new URL(row.origin).host +
        ' · ' +
        name
    ),
    'Account'
  )
  return (
    <span title={title} className="inline-flex min-w-0 text-xs">
      <Row as="span" gap="xs">
        <ActorAvatar row={row} size={16} />
        <Name
          of={accountLabel(
            row.local ? row.display + ' · P2P · ' + row.username : (row.username ?? 'Guest')
          )}
          look={compactOnPhone ? 'max-md:sr-only truncate' : 'truncate'}
        />
        {compactOnPhone ? (
          <span className="hidden md:inline-flex">
            <InstanceTag origin={row.origin} name={name} />
          </span>
        ) : (
          <InstanceTag origin={row.origin} name={name} />
        )}
      </Row>
    </span>
  )
}
