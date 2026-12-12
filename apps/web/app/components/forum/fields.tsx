'use client'

import { type ForumTag } from '../../lib/forum/rules'
import { useMask } from '../../lib/store'
import { Button } from '../controls'
import { Row, Stack } from '../layout'
import { fieldCls } from '../ui'

export const labelOf = (value: string) =>
  value ? value[0].toUpperCase() + value.slice(1).replaceAll('_', ' ') : 'Any'

export function Pick<T extends string>({
  label,
  choices,
  value,
  onChange,
  name = labelOf,
}: {
  label: string
  choices: readonly T[]
  value: T
  onChange(value: T): void
  name?: (value: T) => string
}) {
  return (
    <Stack as="label" gap="xs" text="sm">
      {label}
      <select
        className={fieldCls}
        value={value}
        onChange={event => {
          const next = choices.find(c => c === event.target.value)
          if (next !== undefined) onChange(next)
        }}
      >
        {choices.map(c => (
          <option key={c} value={c}>
            {name(c)}
          </option>
        ))}
      </select>
    </Stack>
  )
}

export function Tags({
  options,
  values,
  onChange,
  limit,
  restricted = false,
}: {
  options: readonly ForumTag[]
  values: readonly string[]
  onChange(ids: string[]): void
  limit?: number
  restricted?: boolean
}) {
  const mask = useMask()
  return (
    <Row gap="xs" wrap role="group" aria-label="Tags">
      {options.map(tag => {
        const picked = values.includes(tag.id)
        if (!picked && restricted && tag.mod) return null
        return (
          <Button
            key={tag.id}
            variant={picked ? 'tonal' : 'text'}
            aria-pressed={picked}
            disabled={!!(restricted && tag.mod) || (!picked && !!limit && values.length >= limit)}
            onClick={() =>
              onChange(picked ? values.filter(id => id !== tag.id) : [...values, tag.id])
            }
          >
            {tag.emoji} {mask(tag.name)}
          </Button>
        )
      })}
      {values
        .filter(id => !options.some(t => t.id === id))
        .map(id => (
          <Button key={id} onClick={() => onChange(values.filter(x => x !== id))}>
            Remove old tag
          </Button>
        ))}
    </Row>
  )
}
