import { X } from 'lucide-react'
import { profileServers, type AccessProfile } from '../../lib/admin/access'
import { serverCalled } from '../../lib/names'
import { IconButton } from '../controls'
import { Name, NameSelect } from '../name'
import { Row, Stack } from '../layout'
import { listOf } from '../../lib/admin_servers'
import { useControl } from './config_state'
import { ServerSearch } from './accounts'

export function ProfilePick({
  profiles,
  value,
  change,
  disabled = false,
  showJoins = false,
}: {
  profiles: AccessProfile[]
  value: number | null
  change: (id: number | null) => void
  disabled?: boolean
  showJoins?: boolean
}) {
  const defaults = listOf(useControl('default_servers')?.value)
  const { joins: visible } = profileServers(profiles, value, defaults)
  return (
    <Stack gap="xs">
      <Stack as="label" gap="xs" text="sm">
        Access profile
        <NameSelect
          value={value ?? ''}
          disabled={disabled}
          onChange={e => change(e.target.value ? Number(e.target.value) : null)}
        >
          <option value="">Default</option>
          {profiles
            .filter(p => !p.is_default && (!p.archived || p.id === value))
            .map(p => (
              <option key={p.id} value={p.id} disabled={p.archived}>
                {p.name}
                {p.archived ? ' (archived)' : ''}
              </option>
            ))}
        </NameSelect>
      </Stack>
      {showJoins && visible.length > 0 && (
        <p className="text-sm wrap-anywhere text-on-surface-variant">
          Joins automatically · <Name of={serverCalled(visible.join(', '))} />
        </p>
      )}
    </Stack>
  )
}

export function AccessServers({
  allowed,
  label,
  servers,
  change,
  limit,
  disabled,
}: {
  allowed?: string[] | null
  label: string
  servers: string[]
  change: (servers: string[]) => void
  limit: number
  disabled: boolean
}) {
  return (
    <Stack gap="xs">
      <p className="text-sm font-medium">
        {label} ({servers.length}/{limit})
      </p>
      {servers.map(key => (
        <Row key={key} gap="sm">
          <Name of={serverCalled(key)} look="truncate flex-1 text-sm" />
          <IconButton
            disabled={disabled}
            icon={X}
            label="Remove server"
            onClick={() => change(servers.filter(s => s !== key))}
          />
        </Row>
      ))}
      <ServerSearch
        allowed={allowed}
        taken={servers}
        disabled={disabled || servers.length >= limit}
        onPick={s => change([...servers, s.name])}
      />
    </Stack>
  )
}
