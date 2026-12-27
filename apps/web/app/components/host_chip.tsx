'use client'

import { useAccount, useStore } from '../lib/client/react'
import { hostConnection } from '../lib/fed/connections'
import { chipFor, type ChipContext, type HostStatus } from '../lib/fed/status'
import { instanceAddress } from '../lib/names'
import { useWatch } from '../lib/place/react'
import { Row } from './layout'
import { Name } from './name'

export function useHostStatus(host: string | null) {
  const account = useAccount()
  const mark = account.lifetime.sessionMark()
  const home = useStore(s => s.instance?.host || s.instanceHost || account.conn.host)
  const active = useStore(s => !!s.me || s.guest)
  return useWatch(
    () => hostConnection(account, active ? host : null, home),
    [account, mark, host, home, active]
  )
}

// Reasons and operator notices belong only on the administration page.
export function HostNotice({
  status,
  context,
}: {
  status: HostStatus | null
  context: ChipContext
}) {
  const streamer = useStore(s => s.streamer)
  const chip = chipFor(status, context)
  if (!status || !chip.dot || !chip.title) return null
  const title = streamer ? "That host can't be reached from here right now." : chip.title
  const dot = (
    <span
      role="img"
      aria-hidden={context === 'letters' || undefined}
      title={title}
      aria-label={title}
      className="inline-block size-2 shrink-0 rounded-full bg-status-yellow align-middle"
    />
  )
  if (!chip.line) return dot
  return (
    <Row as="span" gap="xs" text="xs" ink="muted" role="status" data-fed-notice={context}>
      {dot}
      <span className="min-w-0 wrap-anywhere">
        {context === 'letters' && (
          <>
            <Name of={instanceAddress(status.host)} /> can&apos;t be reached from here right
            now.{' '}
          </>
        )}
        {chip.line}
      </span>
    </Row>
  )
}

export function HostChip({
  host,
  context = 'chip',
}: {
  host: string | null
  context?: ChipContext
}) {
  const status = useHostStatus(host)
  return <HostNotice status={status} context={context} />
}
