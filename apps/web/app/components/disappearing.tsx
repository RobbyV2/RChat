'use client'
import { useId, useState } from 'react'
import { Check, Timer, TimerOff } from 'lucide-react'
import type { Message } from '../lib/api/gen'
import {
  MISMATCH_TEXT,
  MESSAGE_TIMER_OPTIONS,
  TIMER_RULE,
  TIMER_CHOICES,
  hostedTimerKey,
  leftText,
  messageExpiry,
  p2pTimerKey,
  timerFor,
  timerLabel,
} from '../lib/disappearing'
import { notAName } from '../lib/label'
import { P2pDm, type Place } from '../lib/place/place'
import { useCountdown } from '../lib/countdown'
import { validTimerSetting, type TimerSetting } from '../lib/message_timer'
import { useStore } from '../lib/client/react'
import { sealedTimerOf } from '../lib/slices/e2ee'
import { IconButton, ListRow } from './controls'
import { Row, Stack } from './layout'
import { Dialog, FieldError, smallFieldCls } from './ui'

// One control for both moderation surfaces. Zero removes just this rule.
export function MessageTimerField({
  current,
  scope,
  locked = null,
  save,
}: {
  current: number
  scope: 'channel' | 'role'
  locked?: string | null
  save: (seconds: TimerSetting) => Promise<string | null>
}) {
  const id = useId()
  const [saving, setSaving] = useState<TimerSetting | null>(null)
  const [error, setError] = useState<string | null>(null)
  const busy = saving !== null
  const apply = async (seconds: number) => {
    if (locked || busy || seconds === current || !validTimerSetting(seconds)) return
    setSaving(seconds)
    setError(null)
    try {
      setError(await save(seconds))
    } catch {
      setError('Could not save the message timer. Choose the duration again to retry.')
    } finally {
      setSaving(null)
    }
  }
  return (
    <Stack gap="2xs" data-message-timer={scope}>
      <Row gap="sm" wrap>
        <label htmlFor={id} className="text-sm">
          {scope === 'role' ? 'Messages sent by members of this role' : 'Messages in this channel'}
        </label>
        <select
          id={id}
          className={smallFieldCls}
          disabled={locked !== null || busy}
          value={saving ?? current}
          onChange={e => void apply(Number(e.target.value))}
          aria-busy={busy}
          aria-describedby={locked || error ? id + '-note' : undefined}
        >
          {MESSAGE_TIMER_OPTIONS.map(c => (
            <option key={c.value} value={c.value}>
              {c.label}
            </option>
          ))}
        </select>
        {busy && (
          <span role="status" className="text-xs text-on-surface-variant">
            Saving…
          </span>
        )}
      </Row>
      {locked ? (
        <p
          id={id + '-note'}
          className={scope === 'role' ? 'sr-only' : 'text-xs text-on-surface-variant'}
        >
          {locked}
        </p>
      ) : (
        <FieldError id={id + '-note'} message={error} />
      )}
    </Stack>
  )
}

export function MessageTimerHelp() {
  return (
    <Stack gap="2xs" text="xs" ink="muted">
      <strong className="text-sm font-medium text-on-surface">Disappearing messages</strong>
      <p>{TIMER_RULE} Edits and timer changes leave existing deadlines in place.</p>
      <p>Reports, saved copies and copies on older apps can remain.</p>
    </Stack>
  )
}

export function MessageTimerNote({
  timer,
  threadEnds,
}: {
  timer?: number | null
  threadEnds?: number | null
}) {
  if (!timer && !threadEnds) return null
  return (
    <Row gap="xs" text="xs" ink="muted" role="status" data-post-timer={timer ?? 0}>
      <Timer size={14} aria-hidden className="shrink-0" />
      <span>
        {timer
          ? `Your messages disappear after ${timerLabel(timer)}${threadEnds ? ' or when the thread ends, whichever comes first' : ''}.`
          : 'Your replies disappear when this thread ends.'}
      </span>
    </Row>
  )
}

// The key the open DM's timer is kept under, for the composer of `place`.
const useTimerKey = (place: Place | null) =>
  useStore(s =>
    place instanceof P2pDm
      ? p2pTimerKey(place.room)
      : s.view?.kind === 'dm'
        ? hostedTimerKey(s.view.dmId)
        : null
  )

// The composer's timer in a DM: how long the next messages stay. Pressing it picks another. On
// a phone it shows only while a timer is set; the DM's menu sets one there.
export function DmTimerButton({ place }: { place: Place | null }) {
  const key = useTimerKey(place)
  const timer = useStore(s => (key === null ? 0 : timerFor(s.dmTimers, key)))
  const [open, setOpen] = useState(false)
  if (key === null) return null
  return (
    <>
      <IconButton
        icon={timer ? Timer : TimerOff}
        label={notAName(`Disappearing messages: ${timerLabel(timer)}`)}
        tone={timer ? 'primary' : 'plain'}
        place={timer ? undefined : 'hidden md:inline-flex'}
        data-dm-timer={timer}
        onClick={() => setOpen(true)}
      />
      {open && <DmTimerDialog timerKey={key} onClose={() => setOpen(false)} />}
    </>
  )
}

// Picks how long new messages in one DM stay before they disappear for everyone.
export function DmTimerDialog({ timerKey, onClose }: { timerKey: string; onClose: () => void }) {
  const timer = useStore(s => timerFor(s.dmTimers, timerKey))
  const setTimer = useStore(s => s.setDmTimer)
  return (
    <Dialog title="Disappearing messages" onClose={onClose} compact>
      <Stack gap="sm" data-dm-timer-dialog>
        <p className="text-sm text-on-surface-variant">
          New messages you send here disappear for everyone after this time.
        </p>
        <Stack gap="none">
          {TIMER_CHOICES.map(c => (
            <ListRow
              key={c.value}
              label={c.label}
              pressed={c.value === timer}
              data-timer-choice={c.value}
              trailing={c.value === timer ? <Check size={18} aria-hidden /> : undefined}
              onClick={() => {
                setTimer(timerKey, c.value)
                onClose()
              }}
            />
          ))}
        </Stack>
      </Stack>
    </Dialog>
  )
}

// A message's timer: when it goes, and a note when what it carries disagrees.
export function DisappearMark({ m }: { m: Message }) {
  if (m.expires_at == null && !m.e2ee) return null
  return <MessageTimer m={m} />
}

function MessageTimer({ m }: { m: Message }) {
  const received = useStore(s => s.receivedAt(m.id))
  const signed = useStore(s => (m.e2ee ? sealedTimerOf(s, m) : undefined))
  if (m.expires_at == null && !m.e2ee?.timer && !signed) return null
  const e = messageExpiry(m, received ?? m.created_at, signed)
  if (!e) return null
  return <DeadlineMark at={e.at} mismatch={e.mismatch} />
}

export function DeadlineMark({ at, mismatch = false }: { at: number; mismatch?: boolean }) {
  const remaining = useCountdown(at * 1000, 60_000)
  const left = remaining ? leftText(remaining / 1000) : 'Expired'
  return (
    <Row
      as="span"
      gap="3xs"
      align="center"
      role="img"
      title={left}
      aria-label={mismatch ? `${left}. ${MISMATCH_TEXT}` : left}
      data-disappears={at}
      ink="muted"
    >
      <Timer size={12} aria-hidden />
      {mismatch && <span className="text-2xs text-error">{MISMATCH_TEXT}</span>}
    </Row>
  )
}
