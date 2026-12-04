'use client'

import { useState } from 'react'
import { MoreHorizontal } from 'lucide-react'
import { enterKey } from '../../lib/keys'
import { featureAt, isUnsupported } from '../../lib/place/feature'
import { useLive, usePlaceOnScreen } from '../../lib/place/react'
import { ticketNumber, tickets, type TicketHere, type TicketsAt } from '../../lib/place/tickets'
import { time } from '../../lib/platform/time'
import { whenText } from '../../lib/scheduled'
import { errorText } from '../../lib/store'
import { Button, IconButton, ListRow } from '../controls'
import { Inset, Row, Stack, Surface } from '../layout'
import { Loaded, useRefreshWhen, useSource } from '../loaded'
import { Name } from '../name'
import { Dialog, FieldError, Sheet, fieldCls } from '../ui'

type Asking = 'close' | 'add' | 'remove'

interface Act {
  label: 'Claim' | 'Add someone' | 'Remove someone' | 'Close' | 'Reopen'
  run: () => void
}

const ASKS: Record<Asking, { title: string; field: string; confirm: string; optional: boolean }> = {
  close: { title: 'Close ticket', field: 'Reason', confirm: 'Close ticket', optional: true },
  add: { title: 'Add someone', field: 'Name', confirm: 'Add', optional: false },
  remove: { title: 'Remove someone', field: 'Name', confirm: 'Remove', optional: false },
}

function AskDialog({
  asking,
  onDone,
  onClose,
}: {
  asking: Asking
  onDone: (text: string) => void
  onClose: () => void
}) {
  const a = ASKS[asking]
  const [text, setText] = useState('')
  const ready = a.optional || !!text.trim()
  const go = () => {
    if (!ready) return
    onClose()
    onDone(text)
  }
  return (
    <Dialog title={a.title} onClose={onClose}>
      <Stack gap="xl">
        <input
          autoFocus
          value={text}
          maxLength={200}
          onChange={e => setText(e.target.value)}
          onKeyDown={e => {
            if (enterKey(e)) go()
          }}
          placeholder={a.optional ? `${a.field} (optional)` : a.field}
          aria-label={a.field}
          className={`${fieldCls} w-full`}
        />
        <Row gap="sm" justify="end">
          <Button size="md" onClick={onClose}>
            Cancel
          </Button>
          <Button variant="filled" size="md" onClick={go} disabled={!ready}>
            {a.confirm}
          </Button>
        </Row>
      </Stack>
    </Dialog>
  )
}

const actsOf = (at: TicketsAt, here: TicketHere, ask: (a: Asking) => void, run: Run): Act[] => {
  const { ticket: t, staff, close } = here
  const open = t.status === 'open'
  const acts: Act[] = []
  const claim = at.claim
  if (staff && open && claim && !t.claimedBy)
    acts.push({ label: 'Claim', run: () => run(() => claim(t.channel)) })
  if (staff && open) {
    acts.push({ label: 'Add someone', run: () => ask('add') })
    acts.push({ label: 'Remove someone', run: () => ask('remove') })
  }
  if (close && open) acts.push({ label: 'Close', run: () => ask('close') })
  if (staff && !open) acts.push({ label: 'Reopen', run: () => run(() => at.reopen(t.channel)) })
  return acts
}

type Run = (go: () => Promise<unknown>) => void

// The ticket's line and what the viewer may do to it.
export function TicketControls({
  at,
  here,
  refresh,
}: {
  at: TicketsAt
  here: TicketHere
  refresh: () => void
}) {
  const [asking, setAsking] = useState<Asking | null>(null)
  const [menu, setMenu] = useState(false)
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const t = here.ticket
  const run: Run = go => {
    setBusy(true)
    setError(null)
    go()
      .then(refresh)
      .catch((e: unknown) => setError(errorText(e)))
      .finally(() => setBusy(false))
  }
  const acts = actsOf(at, here, setAsking, run)
  const answer = (text: string) => {
    if (asking === 'close') run(() => at.close(t.channel, text))
    else if (asking === 'add') run(() => at.add(t.channel, text))
    else if (asking === 'remove') run(() => at.remove(t.channel, text))
  }
  return (
    <Surface pad="sm" inset="bar" tone="plain" radius="none" border="bottom" data-ticket-bar>
      <Stack gap="2xs">
        <Row gap="sm" text="sm">
          <span className="shrink-0 font-medium">
            {t.status === 'open' ? 'Ticket' : 'Closed ticket'} {ticketNumber(t.number)}
          </span>
          <span className="min-w-0 text-on-surface-variant max-sm:hidden">
            {t.opener && (
              <>
                Opened by <Name of={t.opener} />{' '}
              </>
            )}
            {whenText(t.openedAt * 1000, time().now())}
            {t.claimedBy && (
              <>
                . Claimed by <Name of={t.claimedBy} />
              </>
            )}
          </span>
          {acts.length > 0 && (
            <Row gap="2xs" place="ml-auto shrink-0 max-sm:hidden">
              {acts.map(a => (
                <Button key={a.label} busy={busy} onClick={a.run}>
                  {a.label}
                </Button>
              ))}
            </Row>
          )}
          {acts.length > 0 && (
            <IconButton
              icon={MoreHorizontal}
              label="Ticket actions"
              aria-haspopup="dialog"
              onClick={() => setMenu(true)}
              tone="inherit"
              place="ml-auto sm:hidden"
            />
          )}
        </Row>
        <FieldError message={error} />
      </Stack>
      {menu && (
        <Sheet aria-label="Ticket actions" onClose={() => setMenu(false)}>
          <Inset pad="sm" inset="bar">
            <Stack gap="none">
              {acts.map(a => (
                <ListRow
                  key={a.label}
                  label={a.label}
                  disabled={busy}
                  onClick={() => {
                    setMenu(false)
                    a.run()
                  }}
                />
              ))}
            </Stack>
          </Inset>
        </Sheet>
      )}
      {asking && <AskDialog asking={asking} onDone={answer} onClose={() => setAsking(null)} />}
    </Surface>
  )
}

function Loads({ at, channel }: { at: TicketsAt; channel: string }) {
  const changed = useLive(at.changed)
  const [load, source] = useSource(() => at.here(channel), [at, channel])
  useRefreshWhen(source, changed)
  return (
    <Loaded load={load} skeleton={null} empty={null} what="the ticket">
      {here =>
        here ? <TicketControls at={at} here={here} refresh={() => source.refresh()} /> : null
      }
    </Loaded>
  )
}

// The ticket controls of a private channel that is a ticket's, under the channel's header.
export function TicketBar({ channel, restricted }: { channel: string; restricted: boolean }) {
  const place = usePlaceOnScreen()
  if (!restricted || !place || (place.kind !== 'hostedServer' && place.kind !== 'p2pRoom'))
    return null
  const at = featureAt(tickets, place)
  if (isUnsupported(at)) return null
  return <Loads key={channel} at={at} channel={channel} />
}
