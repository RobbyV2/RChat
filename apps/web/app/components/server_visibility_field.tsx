'use client'
import { useState } from 'react'
import { notAName } from '../lib/names'
import { MEMBERS_VISIBLE_LABEL } from '../lib/profile_choice'
import { SettingSwitch } from './settings_fields'
import { FieldError } from './ui'

// "Members can be seen by people outside this server": on or off, for a server on an instance
// and for a P2P server. `set` writes the choice and gives what went wrong, or null.
export function ServerVisibilityField({
  visible,
  hint,
  set,
  disabled = false,
}: {
  visible: boolean
  hint: string
  set: (next: boolean) => Promise<string | null>
  disabled?: boolean
}) {
  const [error, setError] = useState<string | null>(null)
  const [busy, setBusy] = useState(false)
  const flip = (next: boolean) => {
    if (busy || next === visible) return
    setBusy(true)
    void set(next)
      .then(setError, (err: unknown) => setError(err instanceof Error ? err.message : String(err)))
      .finally(() => setBusy(false))
  }
  return (
    <div data-members-visible>
      <div>
        <SettingSwitch
          label={MEMBERS_VISIBLE_LABEL}
          hint={notAName(hint)}
          value={visible}
          onChange={flip}
          disabled={busy || disabled}
        />
      </div>
      <FieldError message={error} />
    </div>
  )
}
