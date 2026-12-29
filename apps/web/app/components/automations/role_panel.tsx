'use client'

import { useId } from 'react'
import { Plus } from 'lucide-react'
import { panelChoice, replaced, type Rec } from '../../lib/automation_builder'
import { Button, CheckRow, RadioRow, Select, TextField } from '../controls'
import { Row, Stack, Surface } from '../layout'
import { Masked } from '../ui'
import type { Picks } from './fields'
import { OrderControls } from './order_controls'

export function RadioOptions({
  label,
  value,
  choices,
  disabled,
  change,
}: {
  label: string
  value: string
  choices: readonly (readonly [string, string])[]
  disabled: boolean
  change: (v: string) => void
}) {
  const name = useId()
  return (
    <Stack gap="xs" role="radiogroup" aria-label={label}>
      <p className="text-sm font-medium">{label}</p>
      <Row gap="none" wrap>
        {choices.map(([id, caption]) => (
          <RadioRow
            key={id}
            label={caption}
            place="w-fit"
            name={name}
            checked={id === value}
            onChange={() => change(id)}
            disabled={disabled}
          />
        ))}
      </Row>
    </Stack>
  )
}

export function PanelRoles({
  picks,
  entries,
  change,
}: {
  picks: Picks
  entries: Rec[]
  change: (items: Rec[]) => void
}) {
  const { disabled, roles } = picks
  const selected = new Set(entries.map(e => String(e.role)))
  const next = roles.find(r => !selected.has(r.id))
  return (
    <Stack gap="sm" data-panel-roles>
      <Row gap="sm" wrap>
        <p className="grow text-sm font-medium">Roles</p>
        <Button
          icon={Plus}
          disabled={disabled || !next || entries.length >= 25}
          onClick={() => {
            if (next) change([...entries, panelChoice({}, roles, next.id, picks.wireId)])
          }}
        >
          Add role
        </Button>
      </Row>
      {!roles.length && (
        <p className="text-sm text-on-surface-variant">
          Create a server role to add it to the panel.
        </p>
      )}
      {entries.map((entry, i) => {
        const id = entry.role ? String(entry.role) : ''
        const role = roles.find(r => r.id === id)
        const related = picks.bundled?.get(id)
        const set = (patch: Rec) => change(replaced(entries, i, { ...entry, ...patch }))
        return (
          <Surface key={id || i} gap="sm" pad="sm" radius="lg" tone="lowest" border>
            <Row gap="sm" wrap align="end">
              <Select
                label="Role"
                maxWidth={48}
                value={id}
                disabled={disabled}
                onChange={e => set(panelChoice(entry, roles, e.target.value, picks.wireId))}
              >
                {!role && (
                  <option disabled value={id}>
                    {id ? 'A role that is gone' : 'Pick a role'}
                  </option>
                )}
                {roles.map(r => (
                  <option value={r.id} key={r.id} disabled={id !== r.id && selected.has(r.id)}>
                    {r.name}
                  </option>
                ))}
              </Select>
              <OrderControls
                kind="role"
                entries={entries}
                index={i}
                disabled={disabled}
                change={change}
              />
            </Row>
            <Row gap="sm" wrap align="end">
              <TextField
                label="Label"
                maxWidth={48}
                maxLength={80}
                value={typeof entry.label === 'string' ? entry.label : ''}
                disabled={disabled}
                onChange={e => set({ label: e.target.value })}
              />
              <TextField
                label="Emoji"
                maxWidth={28}
                maxLength={64}
                value={typeof entry.emoji === 'string' ? entry.emoji : ''}
                disabled={disabled}
                onChange={e => set({ emoji: e.target.value || null })}
              />
            </Row>
            <CheckRow
              label="May give permissions"
              checked={entry.may_give === true}
              disabled={disabled || !role}
              onChange={may_give => set({ may_give })}
            />
            {(role?.privileged || entry.may_give === true) && (
              <p role="status" className="text-sm text-on-surface-variant">
                {entry.may_give === true
                  ? 'Anyone allowed to pick this role can get its permissions, including permissions added later.'
                  : 'This role has permissions beyond Mention everyone. Choose another role or allow this panel to give those permissions.'}
              </p>
            )}
            {role &&
              related &&
              [...related].map(name => (
                <p key={name} className="text-sm text-on-surface-variant">
                  Picking @<Masked text={role.name} /> here cannot grant @<Masked text={name} />. A
                  staff member must assign the first role to trigger that grant.
                </p>
              ))}
          </Surface>
        )
      })}
    </Stack>
  )
}
