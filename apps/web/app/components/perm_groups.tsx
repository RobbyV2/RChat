'use client'

import { SwitchRow, TextField } from './controls'
import { useState } from 'react'
import { groupItems, matchItems, type PermItem } from '../lib/perm_source'
import { hasBit } from '../lib/perms'
import { Inset, Stack } from './layout'
import { notAName } from '../lib/names'

// A role's or @everyone's permissions in groups, with a search: one switch each. `blockOf(next)`
// says why the permissions may not become `next` (one switch turned), or null.
export function PermGroups({
  items,
  value,
  onChange,
  blockOf,
  locked,
}: {
  items: PermItem[]
  value: bigint
  onChange: (next: bigint) => void
  blockOf?: (next: bigint) => string | null
  locked?: string | null
}) {
  const [q, setQ] = useState('')
  const groups = groupItems(matchItems(items, q))
  return (
    <Stack data-perm-groups gap="sm">
      {items.length > 8 && (
        <TextField
          type="search"
          value={q}
          onChange={e => setQ(e.target.value)}
          placeholder="Search permissions"
          label="Search permissions"
          labelShown={false}
        />
      )}
      {groups.map(g => (
        <Stack key={g.group} gap="3xs">
          <Inset
            as="p"
            pad="md"
            inset="sides"
            text="xs"
            ink="muted"
            look="font-medium tracking-wide uppercase"
          >
            {g.group}
          </Inset>
          {g.items.map(item => {
            const on = hasBit(value, item.bit)
            const next = value ^ item.bit
            const block = locked ?? blockOf?.(next) ?? null
            return (
              <SwitchRow
                key={item.name}
                checked={on}
                label={notAName(item.label)}
                hint={item.hint === undefined ? undefined : notAName(item.hint)}
                title={notAName(block ?? item.hint ?? item.label)}
                disabled={!!block}
                data-perm={item.name}
                onClick={() => onChange(next)}
              />
            )
          })}
        </Stack>
      ))}
      {groups.length === 0 && (
        <p className="text-xs text-on-surface-variant">No matching permissions.</p>
      )}
    </Stack>
  )
}
