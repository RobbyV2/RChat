'use client'
import { useEffect, useState } from 'react'
import { Check, Timer, TimerOff } from 'lucide-react'
import type { Message } from '../lib/api/gen'
import {
  MISMATCH_TEXT,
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
import { useClock, useStore } from '../lib/client/react'
import { sealedTimerOf } from '../lib/slices/e2ee'
import { IconButton, ListRow } from './controls'
import { Row, Stack } from './layout'
import { Dialog } from './ui'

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
        tight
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
  const clock = useClock()
  const received = useStore(s => s.receivedAt(m.id))
  const signed = useStore(s => (m.e2ee ? sealedTimerOf(s, m) : undefined))
  const sweep = useStore(s => s.sweepExpired)
  const timed = !!m.expires_at || !!m.e2ee?.timer
  useEffect(() => {
    if (timed && m.dm_id !== null) sweep()
  }, [timed, m.dm_id, m.id, sweep])
  if (!timed) return null
  const e = messageExpiry(m, received ?? m.created_at, signed)
  if (!e) return null
  const left = leftText(e.at - Math.floor(clock.now() / 1000))
  return (
    <Row
      as="span"
      gap="3xs"
      align="center"
      role="img"
      title={left}
      aria-label={left}
      data-disappears={e.at}
      ink="muted"
    >
      <Timer size={12} aria-hidden />
      {e.mismatch && <span className="text-2xs text-error">{MISMATCH_TEXT}</span>}
    </Row>
  )
}
