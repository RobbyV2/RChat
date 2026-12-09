'use client'

import { X } from 'lucide-react'
import type { Label } from '../lib/names'
import { IconButton } from './controls'
import { Surface } from './layout'
import { Masked } from './ui'

// The dot of a role's color; the outline color where it has none.
export function ColorDot({ color }: { color: string | null | undefined }) {
  return (
    <span
      aria-hidden
      style={{ background: color || 'var(--color-outline)' }}
      className="h-2.5 w-2.5 shrink-0 rounded-full"
    />
  )
}

// A role someone holds, on a hosted profile card or a P2P member's: its color and name, with a
// remove button where the reader may take it. `own`: the name is the reader's own text.
export function RoleChip({
  name,
  color,
  own,
  remove,
  as = 'span',
  data,
}: {
  name: string
  color: string | null | undefined
  own: boolean
  remove?: { label: Label; run: () => void } | null
  as?: 'span' | 'li'
  data?: Record<`data-${string}`, string>
}) {
  return (
    <Surface
      {...data}
      as={as}
      row
      pad="sm"
      inset="chip"
      gap="xs"
      tone="highest"
      radius="full"
      text="xs"
      look="font-medium"
      place="inline-flex max-w-full min-w-0"
    >
      <ColorDot color={color} />
      <span className="truncate">
        <Masked text={name} own={own} />
      </span>
      {remove && (
        <IconButton
          icon={X}
          label={remove.label}
          tone="danger"
          size="xs"
          onClick={e => {
            e.stopPropagation()
            remove.run()
          }}
        />
      )}
    </Surface>
  )
}
