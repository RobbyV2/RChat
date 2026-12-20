import { consentOrder, serversLock } from '../../lib/identity/consent'
import { AlertTriangle } from 'lucide-react'
import { catalog } from '../../lib/identity/rules'
import { Covered } from '../covered'
import { CheckRow } from '../controls'
import { Stack, Surface, Row } from '../layout'

export function ScopePicker({
  available,
  selected,
  isAdmin = false,
  optional,
  change,
  picks,
}: {
  available: readonly string[]
  selected: readonly string[]
  picks?: readonly string[]
  isAdmin?: boolean
  optional?: (scope: string) => boolean
  change: (scope: string, on: boolean) => void
}) {
  const lock = serversLock(selected)
  return (
    <Stack gap="md">
      {consentOrder(available, isAdmin).map(group => (
        <Surface
          as="fieldset"
          key={group.group}
          gap="xs"
          tone={picks && group.group === 'Strongest' ? 'error' : 'plain'}
          radius="md"
          pad={picks && group.group === 'Strongest' ? 'md' : 'none'}
        >
          <legend className="text-sm font-medium">
            {picks && group.group === 'Strongest' ? (
              <Row as="span" gap="xs" look="font-bold">
                <AlertTriangle aria-hidden size={16} />
                Strongest permissions
              </Row>
            ) : (
              group.group
            )}
          </legend>
          {group.lines.map(d => {
            const needed = d.scope === 'servers' && lock.locked
            const line = needed ? (
              'Required for ' + lock.neededBy.join(', ')
            ) : picks?.length && catalog().perServer.includes(d.scope) ? (
              <Covered what="place">In {picks.join(', ')}</Covered>
            ) : undefined
            if (picks && optional && !optional(d.scope)) {
              return (
                <Stack key={d.scope} gap="xs">
                  <p className={d.strong ? 'font-bold text-error' : 'text-sm'}>{d.line}</p>
                  {line && <p className="text-sm text-on-surface-variant">{line}</p>}
                </Stack>
              )
            }
            return (
              <CheckRow
                key={d.scope}
                checked={selected.includes(d.scope)}
                disabled={needed || (optional !== undefined && !optional(d.scope))}
                onChange={on => change(d.scope, on)}
                label={picks && d.strong ? <strong>{d.line}</strong> : d.line}
                line={line}
              />
            )
          })}
        </Surface>
      ))}
    </Stack>
  )
}
