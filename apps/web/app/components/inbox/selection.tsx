'use client'

import { useMemo, useState } from 'react'
import { Archive, CheckCheck, FolderInput, Inbox, Star, StarOff, X } from 'lucide-react'
import { useAccount } from '../../lib/client/react'
import type { InboxEntry } from '../../lib/inbox'
import type { InboxLoads } from '../../lib/inbox_list'
import type { Letter } from '../../lib/inbox/mailbox'
import type { Folder, Mark } from '../../lib/inbox/prefs'
import { LIMITS } from '../../lib/inbox/program'
import { Button, IconButton } from '../controls'
import { Row, Surface } from '../layout'
import { MovePicker } from './filters'
import { Hint, SaveError } from './shared'

export interface Selection {
  keys: ReadonlySet<string>
  toggle(entry: InboxEntry): void
}

export function useSelection(shown: Letter[]) {
  const [picked, set] = useState<ReadonlySet<string> | null>(null)
  const close = () => set(null)
  // Never include arrivals, rows outside the filter, expired previews or hidden channels
  // just because they share a tab with a previous selection.
  const available = useMemo(() => shown.filter(l => l.facts !== null), [shown])
  const letters = picked ? available.filter(l => picked.has(l.entry.key)) : []
  const keys = new Set(letters.map(l => l.entry.key))
  const toggle = (entry: InboxEntry) => {
    const next = new Set(keys)
    if (!next.delete(entry.key) && next.size < LIMITS.selection) next.add(entry.key)
    set(next)
  }
  const first = available.slice(0, LIMITS.selection)
  const all = first.length > 0 && first.every(l => keys.has(l.entry.key))
  return {
    close,
    begin: () => set(new Set<string>()),
    active: picked ? { keys, toggle } : undefined,
    letters,
    available: available.length,
    all,
    selectShown: () => set(new Set(all ? [] : first.map(l => l.entry.key))),
  }
}

export function SelectionBar({
  selection,
  inbox,
  marking,
  custom,
  error,
}: {
  selection: ReturnType<typeof useSelection>
  inbox: InboxLoads
  marking: boolean
  custom: Folder[]
  error: boolean
}) {
  const { mailbox } = useAccount()
  const [moving, setMoving] = useState(false)
  const { close, letters, available, all, selectShown } = selection
  const count = letters.length
  const entries = letters.map(l => l.entry)
  const archive = !count || letters.some(l => l.folder !== 'archive')
  const star = !count || letters.some(l => !l.star)
  const apply = (update: Partial<Omit<Mark, 'key'>>) => {
    if (mailbox.mark(entries, update)) close()
  }
  return (
    <Surface gap="2xs" pad="md" inset="bar" tone="high" radius="none">
      <Row gap="xs" justify="between" wrap>
        <Button autoFocus disabled={!available} onClick={selectShown}>
          {all
            ? 'Deselect all'
            : available > LIMITS.selection
              ? 'Select first ' + LIMITS.selection
              : 'Select shown'}
        </Button>
        <span role="status" className="text-sm font-medium">
          {count} selected
        </span>
        <IconButton label="End selection" icon={X} onClick={close} />
      </Row>
      <Row gap="xs" wrap role="group" aria-label="Selected notifications">
        <IconButton
          label="Mark selected as read"
          icon={CheckCheck}
          disabled={marking || !entries.some(e => e.unread)}
          onClick={() => {
            inbox.readShown(entries)
            close()
          }}
        />
        <IconButton
          label={star ? 'Star selected' : 'Remove selected stars'}
          icon={star ? Star : StarOff}
          disabled={!count}
          onClick={() => apply({ star })}
        />
        <IconButton
          label={archive ? 'Archive selected' : 'Return selected to inbox'}
          icon={archive ? Archive : Inbox}
          disabled={!count}
          onClick={() => apply({ folder: archive ? 'archive' : 'inbox' })}
        />
        <Button
          icon={FolderInput}
          aria-haspopup="dialog"
          disabled={!count}
          onClick={() => setMoving(true)}
        >
          Move
        </Button>
      </Row>
      {available > LIMITS.selection && (
        <Hint>Select up to {LIMITS.selection} notifications at a time.</Hint>
      )}
      {error && <SaveError />}
      {moving && count > 0 && (
        <MovePicker
          letters={letters}
          custom={custom}
          close={() => setMoving(false)}
          moved={close}
        />
      )}
    </Surface>
  )
}
