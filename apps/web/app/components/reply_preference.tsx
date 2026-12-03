'use client'

import { Choice } from './friends'
import { Stack } from './layout'
import {
  REPLY_CHOICES,
  REPLY_CHOICE_NOTES,
  choiceOf,
  preferenceOf,
  type ReplyPreference,
} from '../lib/reply_preference'

// How an account or a P2P identity asks to be answered; `undefined` until it is known.
export function ReplyPreferenceChoice({
  value,
  onChange,
}: {
  value: ReplyPreference | null | undefined
  onChange: (asked: ReplyPreference | null) => void
}) {
  const choice = value === undefined ? undefined : choiceOf(value)
  return (
    <Stack gap="sm">
      <Choice
        label="When people reply to me"
        value={choice}
        options={REPLY_CHOICES}
        onChange={c => onChange(preferenceOf(c))}
      />
      <p className="text-xs text-on-surface-variant">{REPLY_CHOICE_NOTES[choice ?? 'none']}</p>
    </Stack>
  )
}
