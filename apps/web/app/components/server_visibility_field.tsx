'use client'
import { notAName } from '../lib/names'
import { MEMBERS_VISIBLE_LABEL } from '../lib/profile_choice'
import { SettingSwitch } from './settings_fields'
import { FieldError } from './ui'
import { useAction } from './loaded'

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
  const { busy, error, fail: setError, run: runAction } = useAction()
  const flip = (next: boolean) => {
    if (busy || next === visible) return
    void runAction(() => set(next).then(setError), {
      keep: true,
      text: (err: unknown) => (err instanceof Error ? err.message : String(err)),
    })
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
