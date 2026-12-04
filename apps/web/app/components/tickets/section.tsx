'use client'

import { useState } from 'react'
import { featureAt, isUnsupported } from '../../lib/place/feature'
import type { HostedServer, P2pRoom } from '../../lib/place/place'
import { useLive } from '../../lib/place/react'
import { settings } from '../../lib/place/settings'
import {
  tickets,
  ticketNumber,
  type TicketLine,
  type TicketStatus,
  type TicketsAt,
} from '../../lib/place/tickets'
import { time } from '../../lib/platform/time'
import { whenText } from '../../lib/scheduled'
import { ListRow } from '../controls'
import { Stack } from '../layout'
import { Loaded, More, usePages, useRefreshWhen } from '../loaded'
import { Name } from '../name'
import { Chips } from '../ui'

const STATUSES = [
  { value: 'open', label: 'Open' },
  { value: 'closed', label: 'Closed' },
] as const

function TicketRow({ t, onOpen }: { t: TicketLine; onOpen: () => void }) {
  return (
    <li data-ticket-row={t.number}>
      <ListRow
        label={`Ticket ${ticketNumber(t.number)}`}
        description={
          <>
            {t.opener && (
              <>
                Opened by <Name of={t.opener} />{' '}
              </>
            )}
            {whenText(t.openedAt * 1000, time().now())}.{' '}
            {t.claimedBy ? (
              <>
                Claimed by <Name of={t.claimedBy} />.
              </>
            ) : (
              t.status === 'open' && 'Unclaimed.'
            )}
            {t.closeReason && ` ${t.closeReason}`}
          </>
        }
        chevron
        onClick={onOpen}
      />
    </li>
  )
}

function TicketList({ at, close }: { at: TicketsAt; close: () => void }) {
  const [status, setStatus] = useState<TicketStatus>('open')
  const changed = useLive(at.changed)
  const [load, source] = usePages(
    cursor => at.list(status, cursor),
    t => t.channel,
    [at, status]
  )
  useRefreshWhen(source, changed)
  return (
    <Stack gap="lg" data-tickets-section>
      <Chips label="Show" value={status} options={STATUSES} onChange={setStatus} />
      <Loaded
        load={load}
        what="tickets"
        empty={status === 'open' ? 'No open tickets.' : 'No closed tickets.'}
      >
        {pages => (
          <Stack gap="sm">
            <Stack gap="2xs" as="ul">
              {pages.items.map(t => (
                <TicketRow
                  key={t.channel}
                  t={t}
                  onOpen={() => {
                    close()
                    at.open(t.channel)
                  }}
                />
              ))}
            </Stack>
            <More pages={pages} label="Load more" />
          </Stack>
        )}
      </Loaded>
    </Stack>
  )
}

// The tickets of a server or a room whose channels the viewer can view.
export function TicketsSection({ place }: { place: HostedServer | P2pRoom }) {
  const at = featureAt(tickets, place)
  const page = featureAt(settings, place)
  if (isUnsupported(at)) return <p className="text-sm text-on-surface-variant">{at.line}</p>
  return <TicketList at={at} close={() => (isUnsupported(page) ? undefined : page.close())} />
}
