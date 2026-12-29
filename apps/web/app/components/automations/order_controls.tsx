import { ArrowDown, ArrowUp, Trash2 } from 'lucide-react'
import { moved, removed, type Rec } from '../../lib/automation_builder'
import { IconButton } from '../controls'
import { Row } from '../layout'

// Move the buttons together below the entry when space runs out. Even that
// line can wrap in a nested card at large text sizes.
export function OrderControls({
  kind,
  entries,
  index,
  disabled,
  change,
}: {
  kind: 'action' | 'role'
  entries: Rec[]
  index: number
  disabled: boolean
  change: (items: Rec[]) => void
}) {
  return (
    <Row gap="3xs" wrap justify="end" place="ml-auto">
      <IconButton
        icon={ArrowUp}
        label={kind === 'role' ? 'Move role up' : 'Move up'}
        disabled={disabled || index === 0}
        onClick={() => change(moved(entries, index, -1))}
      />
      <IconButton
        icon={ArrowDown}
        label={kind === 'role' ? 'Move role down' : 'Move down'}
        disabled={disabled || index === entries.length - 1}
        onClick={() => change(moved(entries, index, 1))}
      />
      <IconButton
        icon={Trash2}
        label={kind === 'role' ? 'Remove role' : 'Remove action'}
        disabled={disabled}
        onClick={() => change(removed(entries, index))}
      />
    </Row>
  )
}
