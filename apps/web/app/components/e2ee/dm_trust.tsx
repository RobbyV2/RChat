'use client'
import { useEffect } from 'react'
import type { DmSummary } from '../../lib/api/gen'
import { useClock, useStore } from '../../lib/client/react'
import { causeText, recentChange, trustOf } from '../../lib/e2ee/trust'
import { personName } from '../../lib/names'
import { asAccount } from '../../lib/people'
import { accountMark } from '../../lib/trust_marks'
import { bannerLook } from '../../lib/controls'
import { LinkButton } from '../controls'
import { Row } from '../layout'
import { Name } from '../name'
import { TrustShield } from '../trust_mark'

const dateOf = (ms: number) =>
  new Intl.DateTimeFormat(undefined, { dateStyle: 'medium' }).format(ms)

// The mark by a name: verified, or a verified key that changed.
export function AccountTrustMark({ username, size = 14 }: { username: string; size?: number }) {
  const mark = useStore(s => accountMark(trustOf(s.e2ee.trust, username)))
  return mark ? <TrustShield kind={mark} size={size} /> : null
}

// In a DM with an encryption group: the warning that the other person's verified key changed,
// or, for 30 days, that their key changed and why.
export function DmTrustBanner({ dm }: { dm: DmSummary }) {
  const other = dm.other
  const encrypted = useStore(s => s.e2ee.dms[dm.id] !== undefined)
  const record = useStore(s => s.e2ee.trust[other.username])
  const state = useStore(s => trustOf(s.e2ee.trust, other.username))
  const loadPeer = useStore(s => s.e2eePeer)
  const downgraded = useStore(s => !!s.e2ee.downgraded[dm.id])
  const open = useStore(s => s.e2eeDialog)
  const now = useClock().now()
  useEffect(() => {
    if (encrypted && !dm.is_self) void loadPeer(other.username).catch(() => {})
  }, [encrypted, dm.is_self, loadPeer, other.username])
  if (downgraded)
    return (
      <div
        role="alert"
        data-e2ee-downgrade
        className={`${bannerLook} bg-error-container text-on-error-container`}
      >
        <span className="min-w-0">
          Encryption status of this conversation can&apos;t be verified. Don&apos;t send anything
          sensitive.
        </span>
      </div>
    )
  if (!encrypted || dm.is_self || !record) return null
  const name = <Name of={personName(asAccount(other, 'dm'))} />
  const verify = (
    <LinkButton
      onClick={() => open({ kind: 'verify', user: other, tab: 'emoji' })}
      tone="inherit"
      underlined
    >
      Verify
    </LinkButton>
  )
  if (state === 'changed')
    return (
      <div
        role="alert"
        data-e2ee-key-changed
        className={`${bannerLook} bg-error-container text-on-error-container`}
      >
        <Row gap="md" lineGap="2xs" wrap justify="center">
          <span className="min-w-0">
            {name}&apos;s encryption key changed. Verify again before sending sensitive messages.
          </span>
          {verify}
        </Row>
      </div>
    )
  if (!recentChange(record, now) || !record.changed_at) return null
  const cause = causeText(record.cause)
  return (
    <div
      role="status"
      data-e2ee-key-notice
      className={`${bannerLook} bg-secondary-container text-on-secondary-container`}
    >
      <Row gap="md" lineGap="2xs" wrap justify="center">
        <span className="min-w-0">
          {name}&apos;s encryption key changed on {dateOf(record.changed_at)}.
          {cause ? ` ${cause}.` : ''}
        </span>
        {verify}
      </Row>
    </div>
  )
}
