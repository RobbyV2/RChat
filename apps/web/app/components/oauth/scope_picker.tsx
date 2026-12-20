import { consentOrder, serversLock } from '../../lib/identity/consent'
import { CheckRow } from '../controls'
import { Stack } from '../layout'

export function ScopePicker({
  available,
  selected,
  isAdmin = false,
  optional,
  change,
}: {
  available: readonly string[]
  selected: readonly string[]
  isAdmin?: boolean
  optional?: (scope: string) => boolean
  change: (scope: string, on: boolean) => void
}) {
  const lock = serversLock(selected)
  return (
    <Stack gap="md">
      {consentOrder(available, isAdmin).map(group => (
        <Stack as="fieldset" key={group.group} gap="xs">
          <legend className="text-sm font-medium">{group.group}</legend>
          {group.lines.map(d => {
            const needed = d.scope === 'servers' && lock.locked
            return (
              <CheckRow
                key={d.scope}
                checked={selected.includes(d.scope)}
                disabled={needed || (optional !== undefined && !optional(d.scope))}
                onChange={on => change(d.scope, on)}
                label={d.line}
                line={needed ? 'Required for ' + lock.neededBy.join(', ') : undefined}
              />
            )
          })}
        </Stack>
      ))}
    </Stack>
  )
}
