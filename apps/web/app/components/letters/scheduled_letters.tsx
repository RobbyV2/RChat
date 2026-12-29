'use client'

import { useState, useSyncExternalStore } from 'react'
import { ArrowLeft, CalendarClock, Pencil, RefreshCw, Trash2 } from 'lucide-react'
import type { DraftView } from '../../lib/api/gen'
import { useClock, useAccount } from '../../lib/client/react'
import { deviceQueue, type QueuedLetter } from '../../lib/letters/device_queue'
import type { StorageLike } from '../../lib/letters/drafts'
import type { LettersService } from '../../lib/letters/remote'
import { whenText } from '../../lib/scheduled'
import { Button, IconButton } from '../controls'
import { Row, Stack, Surface } from '../layout'
import { Loaded, useAction, useSource } from '../loaded'
import { FieldError, Masked } from '../ui'
import { LetterComposer } from './letter_composer'
import { PickTimeDialog } from '../scheduled'

interface ScheduledProps {
  list: NonNullable<LettersService['scheduled']>
  edit?: LettersService['schedule']
  remove?: LettersService['cancelScheduled']
  account: string
  home: string
  storage: StorageLike
  close: () => void
}

const localStatus: Record<QueuedLetter['status'], string> = {
  waiting: 'Waiting in this tab',
  offline: 'Waiting for a connection',
  sending: 'Sending…',
  sent: 'Accepted for delivery',
  failed:
    'Delivery could not be confirmed. Check Sent and your recipient settings before trying again.',
  expired: 'Missed the delivery window. Compose a new letter to retry.',
}
export function DeviceLetters({ peer }: { peer?: string }) {
  const account = useAccount()
  const queue = deviceQueue(account, peer)
  const rows = useSyncExternalStore(queue.subscribe, queue.get, queue.get)
  const [editing, setEditing] = useState<string | null>(null)
  const subject = rows.find(
    r =>
      r.id === editing && r.kind !== 'sealed' && (r.status === 'waiting' || r.status === 'offline')
  )
  if (!rows.length) return null
  return (
    <Stack gap="sm">
      <h3 className="font-medium">On this device</h3>
      {subject && (
        <PickTimeDialog
          key={subject.id}
          title="Reschedule letter"
          confirm="Reschedule"
          previous={subject.at}
          verb="Sends"
          note="Keep this tab open and signed in until delivery."
          onPick={async at => {
            if (!queue.reschedule(subject.id, at)) return 'This delivery can no longer be changed.'
            setEditing(null)
            return null
          }}
          onClose={() => setEditing(null)}
        />
      )}
      {rows.map(row => (
        <Surface pad="sm" gap="xs" key={row.id}>
          <strong className="text-sm wrap-anywhere">
            <Masked text={row.subject || 'No subject'} />
          </strong>
          <span className="text-xs text-on-surface-variant">
            {whenText(row.at, account.time.now())} · {localStatus[row.status]}
          </span>
          {row.status !== 'sending' && (
            <Row gap="xs" wrap>
              {row.kind !== 'sealed' && (row.status === 'waiting' || row.status === 'offline') && (
                <Button icon={Pencil} onClick={() => setEditing(row.id)}>
                  Reschedule
                </Button>
              )}
              <Button onClick={() => queue.remove(row.id)}>
                {row.status === 'waiting' || row.status === 'offline'
                  ? 'Cancel scheduled send'
                  : 'Dismiss'}
              </Button>
            </Row>
          )}
        </Surface>
      ))}
      <p className="text-xs text-on-surface-variant">
        Keep this tab open and signed in until delivery.
      </p>
      {!peer && <h3 className="font-medium">On the instance</h3>}
    </Stack>
  )
}

export function ScheduledLetters({
  list,
  edit,
  remove,
  close,
  account,
  home,
  storage,
}: ScheduledProps) {
  const [load, source] = useSource(list, [list], { empty: rows => !rows.length, everyMs: 60_000 })
  const [editing, setEditing] = useState<DraftView | null>(null)
  const [notice, setNotice] = useState('')
  if (editing && edit) {
    return (
      <LetterComposer
        account={account}
        home={home}
        storage={storage}
        draftId={'scheduled:' + editing.id}
        reschedule={editing.send_at == null ? null : editing.send_at * 1000}
        initial={{ ...editing, parent: editing.parent ?? undefined }}
        onSchedule={async (draft, at) => {
          await edit(draft, at, editing)
          setNotice('Scheduled letter updated.')
        }}
        onClose={() => {
          setEditing(null)
          source.refresh()
        }}
      />
    )
  }
  return (
    <Stack gap="none" place="min-h-0 min-w-0 flex-1" data-letter-scroll="">
      <Surface tone="plain" radius="none" pad="sm" inset="bar" gap="2xs">
        <Row gap="xs" justify="between" wrap>
          <Button icon={ArrowLeft} onClick={close}>
            Back to letters
          </Button>
          <IconButton
            icon={RefreshCw}
            size="sm"
            label="Refresh scheduled letters"
            onClick={() => source.refresh()}
          />
        </Row>
        <h2 className="font-semibold">Scheduled letters</h2>
        {notice && (
          <p role="status" className="text-sm text-primary">
            {notice}
          </p>
        )}
      </Surface>
      <Surface tone="plain" pad="sm" gap="sm" place="min-h-0 flex-1 overflow-y-auto">
        <DeviceLetters />
        <Loaded
          load={load}
          what="scheduled letters"
          empty="No scheduled letters. Choose Send later in a new letter or reply."
        >
          {rows =>
            rows.map(row => (
              <ScheduledLetter
                key={row.id + ':' + row.updated_at}
                row={row}
                edit={
                  edit &&
                  (() => {
                    setNotice('')
                    setEditing(row)
                  })
                }
                remove={
                  remove &&
                  (async () => {
                    await remove(row)
                    source.change(rows =>
                      rows.filter(item => item.id !== row.id || item.updated_at !== row.updated_at)
                    )
                    source.refresh()
                    setNotice(
                      row.send_at == null ? 'Unsent letter deleted.' : 'Scheduled letter canceled.'
                    )
                  })
                }
              />
            ))
          }
        </Loaded>
      </Surface>
    </Stack>
  )
}

export function ScheduledLetter({
  row,
  edit,
  remove,
}: {
  row: DraftView
  edit?: () => void
  remove?: () => Promise<void>
}) {
  const now = useClock().now()
  const [confirm, setConfirm] = useState(false)
  const { busy, error, run } = useAction()
  const unsent = row.send_at == null
  return (
    <Surface gap="xs" pad="md" radius="lg">
      <Row gap="xs">
        <CalendarClock size={16} aria-hidden className="shrink-0" />
        <span className="truncate font-medium">
          <Masked text={row.subject || '(No subject)'} />
        </span>
      </Row>
      <span className="truncate text-sm">
        {row.parent ? 'Reply to ' : 'To '}
        <Masked text={[...row.to, ...row.cc].join(', ') || 'Blind copies only'} />
      </span>
      <span className="text-xs text-on-surface-variant">
        {row.send_at == null
          ? 'Not sent. Check the recipients and choose a new time.'
          : row.send_at * 1000 <= now
            ? 'Waiting for delivery'
            : 'Sends ' + whenText(row.send_at * 1000, now)}
      </span>
      <FieldError message={error} />
      <Row gap="xs" wrap look="empty:hidden">
        {confirm && remove ? (
          <>
            <Button disabled={busy} onClick={() => setConfirm(false)}>
              Keep letter
            </Button>
            <Button variant="danger" busy={busy} onClick={() => void run(remove)}>
              Delete permanently
            </Button>
          </>
        ) : (
          <>
            {edit && (
              <Button icon={Pencil} variant="tonal" onClick={edit}>
                Edit and reschedule
              </Button>
            )}
            {remove && (
              <Button icon={Trash2} onClick={() => setConfirm(true)}>
                {unsent ? 'Delete' : 'Cancel send'}
              </Button>
            )}
          </>
        )}
      </Row>
    </Surface>
  )
}
