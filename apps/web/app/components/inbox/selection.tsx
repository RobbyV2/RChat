'use client'

import { useState } from 'react'
import { Archive, CheckCheck, FolderInput, Inbox, Star, StarOff, Trash2, X } from 'lucide-react'
import { useAccount } from '../../lib/client/react'
import type { InboxLoads } from '../../lib/inbox_list'
import type { Letter } from '../../lib/inbox/mailbox'
import { folderName, type Folder, type Mark } from '../../lib/inbox/prefs'
import { LIMITS } from '../../lib/inbox/program'
import { useRowSelection } from '../../lib/row_selection'
import { Button, IconButton } from '../controls'
import { Row, Surface } from '../layout'
import { useMailRows, type MailOperations } from '../mail_rows'
import { MovePicker } from './filters'
import { Hint, LocalText, SaveError } from './shared'

export function useSelection(
  shown: Letter[],
  inbox: InboxLoads,
  enabled: boolean,
  custom: Folder[],
  scope: string,
  marking: boolean
) {
  const { mailbox } = useAccount()
  const [moving, setMoving] = useState<{ scope: string; ids: readonly string[] } | null>(null)
  const available = new Map<string, Letter>()
  if (enabled)
    for (const letter of shown) {
      const { entry, facts } = letter
      const source = inbox.adapterOf(entry.adapter)
      if (facts && source?.canList?.(entry) !== false && source?.canPreview?.(entry) === true)
        available.set(entry.key, letter)
    }
  const picker = useRowSelection([...available.keys()], LIMITS.selection, scope)
  const current = (ids: readonly string[]) =>
    ids.map(id => available.get(id)).filter(l => l !== undefined)
  const targets: Folder[] = ['inbox', 'archive', ...custom, 'spam', 'trash']
  function operations(ids: readonly string[]): MailOperations {
    const letters = current(ids)
    if (!letters.length) return { commands: {}, folders: [] }
    const entries = letters.map(l => l.entry)
    const apply = (change: Partial<Omit<Mark, 'key'>>) => {
      if (mailbox.mark(entries, change)) picker.close()
    }
    const star = letters.some(l => !l.star)
    const canMove = (folder: Folder) => letters.some(l => l.folder !== folder)
    const file = (folder: Folder) => () => apply({ folder })
    return {
      commands: {
        read:
          !marking && entries.some(e => e.unread)
            ? () => {
                inbox.readShown(entries)
                picker.close()
              }
            : undefined,
        [star ? 'star' : 'unstar']: () => apply({ star }),
        archive:
          canMove('archive') && !letters.every(l => l.folder === 'trash')
            ? file('archive')
            : undefined,
        restore: canMove('inbox') ? file('inbox') : undefined,
        move: () => setMoving({ scope, ids }),
        spam: canMove('spam') ? file('spam') : undefined,
        trash: canMove('trash') ? file('trash') : undefined,
      },
      folders: targets
        .filter(canMove)
        .map(id => ({ id, label: <LocalText>{folderName(id)}</LocalText>, drop: file(id) })),
    }
  }
  const tools = useMailRows(picker, operations, 'notification', scope)
  const toMove = moving && moving.scope === scope ? current(moving.ids) : []
  // An expired row or a different account must also retire the dialog.
  if (moving && (moving.scope !== scope || toMove.length !== moving.ids.length)) setMoving(null)
  const closeMove = () => setMoving(null)
  return {
    picker,
    tools: enabled ? tools : undefined,
    active: enabled && picker.picking,
    close: picker.close,
    begin: picker.begin,
    available: available.size,
    dialog:
      moving && toMove.length && toMove.length === moving.ids.length ? (
        <MovePicker
          letters={toMove}
          custom={custom}
          close={closeMove}
          moved={() => {
            closeMove()
            picker.close()
          }}
        />
      ) : null,
  }
}

export function SelectionBar({
  selection,
  error,
}: {
  selection: ReturnType<typeof useSelection>
  error: boolean
}) {
  const { close, picker, tools, available } = selection
  if (!selection.active || !tools) return null
  const count = picker.keys.size
  const { commands } = tools.selected
  return (
    <Surface gap="2xs" pad="sm" inset="bar" tone="high" radius="none" place="shrink-0">
      <Row gap="xs" justify="between" wrap>
        <Button autoFocus={!count} disabled={!available} onClick={picker.selectShown}>
          {picker.all
            ? 'Deselect all'
            : available > picker.limit
              ? 'Select first ' + picker.limit
              : 'Select shown'}
        </Button>
        <span role="status" className="text-sm font-medium">
          {count} selected
        </span>
        <IconButton label="End selection" icon={X} onClick={close} />
      </Row>
      <Row gap="2xs" wrap role="group" aria-label="Selected notifications">
        <IconButton
          label="Mark selected as read"
          icon={CheckCheck}
          disabled={!commands.read}
          onClick={commands.read}
        />
        <IconButton
          label={commands.unstar ? 'Remove selected stars' : 'Star selected'}
          icon={commands.unstar ? StarOff : Star}
          disabled={!count}
          onClick={commands.star ?? commands.unstar}
        />
        <IconButton
          label={commands.archive || !count ? 'Archive selected' : 'Return selected to inbox'}
          icon={commands.archive || !count ? Archive : Inbox}
          disabled={!count}
          onClick={commands.archive ?? commands.restore}
        />
        {(!count || commands.trash) && (
          <IconButton
            label="Move selected to trash"
            icon={Trash2}
            disabled={!count}
            onClick={commands.trash}
          />
        )}
        <IconButton
          label="Move selected to folder"
          icon={FolderInput}
          aria-haspopup="dialog"
          disabled={!count}
          onClick={commands.move}
        />
      </Row>
      {available > picker.limit && (
        <Hint>Select up to {picker.limit} notifications at a time.</Hint>
      )}
      {error && <SaveError />}
    </Surface>
  )
}
