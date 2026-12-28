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
import { accountNoticeTag } from '../lib/client/tab_lock'
import { openAccountNotice } from '../lib/client/notice_owner'
import type { AccountSession } from '../lib/client/session'
import { notifications } from '../lib/platform'
import { inForeground } from '../lib/platform/notifications'
import { runHeld } from '../lib/reminders'
import { whenText } from '../lib/scheduled'
import { errorText, useStore } from '../lib/store'
import { Button } from './controls'
import { Row, Stack, Surface } from './layout'
import { EmptyState, PanelRows } from './layout/panel_list'
import { Loaded, More, Refreshed, useAccountWork, useAction, usePages } from './loaded'

// A system notification for a reminder while the app is in the background, as the account's
// notification choices allow; streamer mode leaves out the note.
const alertDesktop = (acct: AccountSession, title: string, note: string, tag: string) => {
  const s = acct.store.getState()
  const system = notifications()
  if (system.reminder || !s.notifyPrefs.desktop || system.permission() !== 'granted') return
  if (inForeground()) return
  system.show({
    title,
    body: s.streamer ? '' : note,
    tag: accountNoticeTag(acct, tag),
    signal: acct.lifetime.sessionMark(),
    onClick: acct.lifetime.inSession(() => {
      void openAccountNotice(acct, () => acct.store.getState().setInboxOpen(true))
    }),
  })
}

// Fires the reminders this device holds for the signed-in account while the app runs, and says
// which came due while it was closed.
export function HeldReminderRunner() {
  const acct = useAccount()
  const me = useStore(s => s.me?.username ?? null)
  const enabled = useStore(s => s.notifyPrefs.desktop)
  useEffect(() => {
    if (!me || !notifications().reminder) return
    const sync = () =>
      void heldOf(acct)
        .sync(acct.time.now())
        .catch((e: unknown) => acct.store.getState().showToast(errorText(e)))
    sync()
    return notifications().onPermissionChange(sync)
  }, [acct, me, enabled])
  useEffect(() => {
    if (!me) return
    return runHeld(
      heldOf(acct),
      acct.time,
      (r, missed) => {
        const title = missed ? 'Missed reminder' : 'Reminder'
        toastOn(acct)(r.note ? `${title}: ${r.note}` : title)
        alertDesktop(acct, title, r.note, `reminder:${r.id}`)
      },
      e => acct.store.getState().showToast(errorText(e))
    ).stop
  }, [acct, me])
  return null
}

function ReminderRow({ line, onChanged }: { line: ReminderLine; onChanged: () => void }) {
  const acct = useAccount()
  const { busy, run: runAction } = useAction()
  const act = (go: () => Promise<unknown>) =>
    void runAction(() =>
      go().then(onChanged, (e: unknown) => acct.store.getState().showToast(errorText(e)))
    )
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
  const [device] = useAccountWork(heldReminderLines, [rev])
  const changed = () => setRev(n => n + 1)
  const [load] = usePages(
    cursor => hostedReminderPage(acct, cursor),
    r => r.key,
    [acct, rev],
    { showEmpty: false }
  )
  return (
    <Stack gap="sm" data-reminders>
      <Refreshed load={device} known={[]} what="reminders on this device">
        {(held, notice) => (
          <>
            {notice}
            {held.length > 0 && (
              <PanelRows label="Reminders on this device">
                {held.map(line => (
                  <ReminderRow key={line.key} line={line} onChanged={changed} />
                ))}
              </PanelRows>
            )}
            <Loaded load={load} what="reminders" empty={null}>
              {pages => (
                <Stack gap="sm">
                  {pages.items.length === 0 && !held.length && !notice && (
                    <EmptyState icon={AlarmClock}>
                      No reminders. Use Remind me on a message.
                    </EmptyState>
                  )}
                  {pages.items.length > 0 && (
                    <PanelRows label="Reminders">
                      {pages.items.map(line => (
                        <ReminderRow key={line.key} line={line} onChanged={changed} />
                      ))}
                    </PanelRows>
                  )}
                  <More pages={pages} label="Load more" />
                </Stack>
              )}
            </Loaded>
          </>
        )}
      </Refreshed>
    </Stack>
  )
}
