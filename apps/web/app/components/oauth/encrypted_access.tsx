'use client'

import { useMemo } from 'react'
import { useShallow } from 'zustand/react/shallow'
import { useStore } from '../../lib/client/react'
import { applicationChoicesOf } from '../../lib/e2ee/applications'
import { deviceLine, ENCRYPTED_NOTES, FINISH_ELSEWHERE } from '../../lib/identity/consent'
import type { ApplicationChoices } from '../../lib/identity/encrypted_access'
import { handleName } from '../../lib/names'
import { Button, CheckRow } from '../controls'
import { Stack, Surface } from '../layout'
import { Name } from '../name'

export function useApplicationChoices(enabled: boolean) {
  const inputs = useStore(
    useShallow(s => (enabled ? { dms: s.dms, e2ee: s.e2ee, instance: s.instance } : null))
  )
  return useMemo(() => inputs && applicationChoicesOf(inputs), [inputs])
}

export function EncryptedAccessPicker({
  choices,
  selected,
  change,
  send,
  editing = false,
}: {
  choices: ApplicationChoices | null
  selected: readonly string[]
  change(value: string[]): void
  send: boolean
  editing?: boolean
}) {
  if (!choices?.available)
    return (
      <Stack gap="xs" text="sm" role="status">
        <strong>{FINISH_ELSEWHERE}</strong>
        <p>
          Open Connected applications on an approved device within 24 hours. The application can’t
          read encrypted messages until you choose the chats there.
        </p>
      </Stack>
    )
  const full = !editing && choices.count >= choices.limit
  const missing = selected.some(id => !choices.chats.some(chat => chat.group_id === id))
  return (
    <Surface as="section" tone="low" radius="md" pad="md" gap="sm" text="sm">
      <strong>Encrypted chats</strong>
      <p>
        {send
          ? 'The application can read new messages and send messages as you in the chats you choose.'
          : 'The application can read new messages in the chats you choose.'}{' '}
        {ENCRYPTED_NOTES[0]}
      </p>
      {!editing && <p role="status">{deviceLine(choices.count, choices.limit)}</p>}
      {!full && (
        <Stack as="fieldset" gap="xs">
          <legend className="font-medium">Choose direct messages</legend>
          {choices.chats.length === 0 && <p>No encrypted direct messages are available.</p>}
          {choices.chats.map(({ group_id, peer }) => (
            <CheckRow
              key={group_id}
              label={<Name of={handleName(peer)} />}
              checked={selected.includes(group_id)}
              onChange={on =>
                change(on ? [...selected, group_id] : selected.filter(id => id !== group_id))
              }
            />
          ))}
          {missing && (
            <p role="alert">
              Some previously selected chats are unavailable. Clear the selection and choose the
              chats to keep before saving.
            </p>
          )}
          {selected.length > 0 && (
            <Button size="sm" place="self-start" onClick={() => change([])}>
              Clear selection
            </Button>
          )}
        </Stack>
      )}
      {editing && selected.length === 0 ? (
        <p role="alert">
          Removing all chats revokes this application’s encryption device. It can keep messages it
          already copied.
        </p>
      ) : (
        !full && (
          <p className="text-on-surface-variant">
            Chats may have to wait for members to update RChat. Older versions can show the
            application as an unapproved device.
          </p>
        )
      )}
    </Surface>
  )
}
