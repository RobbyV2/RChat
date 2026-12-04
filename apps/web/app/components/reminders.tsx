'use client'

import { useEffect, useState } from 'react'
import { AlarmClock } from 'lucide-react'
import {
  heldOf,
  heldReminderLines,
  toastOn,
  hostedReminderPage,
  type ReminderLine,
} from '../lib/actions/reminders'
import { useAccount } from '../lib/client/react'
import type { AccountSession } from '../lib/client/session'
import { notifications } from '../lib/platform'
import { runHeld } from '../lib/reminders'
import { whenText } from '../lib/scheduled'
import { errorText, useStore } from '../lib/store'
import { Button } from './controls'
import { Row, Stack, Surface } from './layout'
import { Loaded, More, usePages } from './loaded'

// A system notification for a reminder while the app is in the background, as the account's
// notification choices allow; streamer mode leaves out the note.
const alertDesktop = (acct: AccountSession, title: string, note: string, tag: string) => {
  const s = acct.store.getState()
  const system = notifications()
  if (!s.notifyPrefs.desktop || system.permission() !== 'granted') return
  if (typeof document === 'undefined') return
  if (document.visibilityState === 'visible' && document.hasFocus()) return
  system.show({ title, body: s.streamer ? '' : note, tag, onClick: () => {} })
}

// Fires the reminders this device holds for the signed-in account while the app runs, and says
// which came due while it was closed.
export function HeldReminderRunner() {
  const acct = useAccount()
  const me = useStore(s => s.me?.username ?? null)
  useEffect(() => {
    if (!me) return
    return runHeld(heldOf(acct), acct.time, (r, missed) => {
      const title = missed ? 'Missed reminder' : 'Reminder'
      toastOn(acct)(r.note ? `${title}: ${r.note}` : title)
      alertDesktop(acct, title, r.note, `reminder:${r.id}`)
    })
  }, [acct, me])
  return null
}

function ReminderRow({ line, onChanged }: { line: ReminderLine; onChanged: () => void }) {
  const acct = useAccount()
  const [busy, setBusy] = useState(false)
  const act = (go: () => Promise<unknown>) => {
    setBusy(true)
    go()
      .then(onChanged, (e: unknown) => acct.store.getState().showToast(errorText(e)))
      .finally(() => setBusy(false))
  }
  return (
    <Surface as="li" tone="plain" radius="md" pad="sm" data-reminder-row>
      <Row gap="sm" wrap>
        <AlarmClock size={16} aria-hidden className="shrink-0 text-on-surface-variant" />
        <Stack gap="none" place="min-w-0 flex-1">
          <span className="text-sm break-words text-on-surface">{line.note || 'Reminder'}</span>
          <span className="text-xs text-on-surface-variant">
            {line.delivered ? 'Came ' : 'Due '}
            {whenText(line.dueAt, acct.time.now())}
          </span>
        </Stack>
        <Button busy={busy} onClick={() => act(line.snooze)}>
          Snooze
        </Button>
        <Button busy={busy} onClick={() => act(line.done)}>
          Done
        </Button>
      </Row>
    </Surface>
  )
}

// The account's reminders: the ones this device holds, then the instance's, soonest first, with
// Snooze (an hour) and Done.
export function RemindersList() {
  const acct = useAccount()
  const [rev, setRev] = useState(0)
  const changed = () => setRev(n => n + 1)
  const [load] = usePages(
    cursor => hostedReminderPage(acct, cursor),
    r => r.key,
    [acct, rev],
    { showEmpty: false }
  )
  const held = heldReminderLines(acct)
  return (
    <Stack gap="sm" data-reminders>
      {held.length > 0 && (
        <Stack gap="2xs" as="ul" aria-label="Reminders on this device">
          {held.map(line => (
            <ReminderRow key={line.key} line={line} onChanged={changed} />
          ))}
        </Stack>
      )}
      <Loaded
        load={load}
        what="reminders"
        empty={
          held.length ? null : (
            <p className="text-sm text-on-surface-variant">
              No reminders. Use Remind me on a message.
            </p>
          )
        }
      >
        {pages => (
          <Stack gap="sm">
            {pages.items.length === 0 && held.length === 0 && (
              <p className="text-sm text-on-surface-variant">
                No reminders. Use Remind me on a message.
              </p>
            )}
            <Stack gap="2xs" as="ul" aria-label="Reminders">
              {pages.items.map(line => (
                <ReminderRow key={line.key} line={line} onChanged={changed} />
              ))}
            </Stack>
            <More pages={pages} label="Load more" />
          </Stack>
        )}
      </Loaded>
    </Stack>
  )
}
