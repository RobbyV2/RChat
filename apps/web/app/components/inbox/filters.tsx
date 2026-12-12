'use client'

import { useId, useMemo, useState } from 'react'
import { Archive, Check, Folder, Inbox, Mail, ShieldAlert, Star } from 'lucide-react'
import { KIND_FILTERS, type InboxEntry } from '../../lib/inbox'
import { clearFilter, inBox, isPeer, placeKey, type Box, type Filter, type Letter } from '../../lib/inbox/mailbox'
import { folderName, ORDERS, type Folder as Destination, type Order } from '../../lib/inbox/prefs'
import { LIMITS, validFolder } from '../../lib/inbox/program'
import { useAccount } from '../../lib/client/react'
import { roomName, serverCalled } from '../../lib/names'
import { Badge, Button, ListRow, RadioRow } from '../controls'
import { Row, Stack } from '../layout'
import { Name } from '../name'
import { Chips, fieldCls } from '../ui'
import { Hint, Identity, InboxDialog, LocalText, SaveError } from './shared'

export const boxTitle = (box: Box) => box === 'all' ? 'All folders' : box === 'starred' ? 'Starred' : folderName(box)
export const boxIcon = (box: Box) => {
  switch (box) {
    case 'all': return Mail
    case 'inbox': return Inbox
    case 'starred': return Star
    case 'spam': return ShieldAlert
    case 'archive': return Archive
    default: return Folder
  }
}
export const hasFilters = (f: Filter) => !!(f.place || f.kind || f.source)

export function FolderPicker({ custom, letters, selected, pick, close }: {
  custom: Destination[]
  letters: Letter[]
  selected: Box
  pick(box: Box): void
  close(): void
}) {
  const options: Box[] = ['inbox', 'starred', ...custom, 'archive', 'spam', 'all']
  return (
    <InboxDialog title="Folders" close={close}>
      <Stack gap="2xs">
        {options.map(box => (
          <ListRow
            key={box}
            icon={boxIcon(box)}
            label={<LocalText>{boxTitle(box)}</LocalText>}
            pressed={box === selected}
            trailing={<Badge tone={box === selected ? 'primary' : 'neutral'}>{letters.filter(l => inBox(l, box)).length}</Badge>}
            onClick={() => { pick(box); close() }}
          />
        ))}
      </Stack>
      <Hint>Counts include loaded notifications on this tab. Filing a notification keeps its read status.</Hint>
    </InboxDialog>
  )
}

export function MovePicker({ custom, letter, close }: {
  custom: Destination[]
  letter: Letter
  close(): void
}) {
  const [name, setName] = useState('')
  const [error, setError] = useState(false)
  const { mailbox } = useAccount()
  const move = (folder: Destination | null) => {
    if (mailbox.mark(letter.entry, { folder })) close()
    else setError(true)
  }
  const options: Destination[] = ['inbox', ...custom, 'archive', 'spam']
  return (
    <InboxDialog title="Move to folder" close={close}>
      <Stack gap="2xs">
        {options.map(folder => (
          <ListRow
            key={folder}
            label={<LocalText>{folderName(folder)}</LocalText>}
            icon={boxIcon(folder)}
            current={folder === letter.folder}
            trailing={folder === letter.folder && <Check size={16} aria-hidden />}
            onClick={() => move(folder)}
          />
        ))}
        {letter.manual && <ListRow label="Use rule destination" onClick={() => move(null)} />}
      </Stack>
      <Stack as="form" gap="sm" onSubmit={e => {
        e.preventDefault()
        if (validFolder(name.trim())) move(`folder:${name.trim()}`)
      }}>
        <Stack as="label" gap="xs">
          <span className="text-sm font-medium">New folder</span>
          <input className={fieldCls} value={name} maxLength={LIMITS.folder} autoComplete="off"
            onChange={e => setName(e.target.value)} />
        </Stack>
        <Button variant="filled" type="submit" disabled={!validFolder(name.trim())}>Create and move</Button>
      </Stack>
      {error && <SaveError />}
    </InboxDialog>
  )
}

export function FilterPicker({ filter, sort, entries, apply, close }: {
  filter: Filter
  sort: Order
  entries: InboxEntry[]
  apply(filter: Filter, sort: Order): void
  close(): void
}) {
  const [draft, setDraft] = useState(filter)
  const [order, setOrder] = useState(sort)
  const patch = (p: Partial<Filter>) => setDraft(d => ({ ...d, ...p }))
  const id = useId()
  const { inbox } = useAccount()
  const places = useMemo(() => {
    const map = new Map<string, InboxEntry>()
    for (const e of entries) {
      if (e.where.kind !== 'channel' || inbox.adapterOf(e.adapter)?.canPreview?.(e) === false) continue
      if (draft.source && (isPeer(e) ? 'peer' : 'hosted') !== draft.source) continue
      map.set(placeKey(e), e)
    }
    return [...map]
  }, [entries, inbox, draft.source])
  return (
    <InboxDialog title="Filter and sort" close={close} wide>
      <Stack gap="xs">
        <h3 className="text-sm font-medium">Sort by</h3>
        <Chips<Order> label="Sort by" value={order} onChange={setOrder}
          options={(Object.keys(ORDERS) as Order[]).map(value => ({ value, label: ORDERS[value] }))} />
      </Stack>
      <Stack gap="xs">
        <h3 className="text-sm font-medium">Notification type</h3>
        <Chips label="Filter by kind" value={draft.kind ?? 'all'}
          options={KIND_FILTERS.map(k => ({ label: k.label, value: k.value ?? 'all' as const }))}
          onChange={v => patch({ kind: v === 'all' ? null : v })} />
      </Stack>
      <Stack gap="xs">
        <h3 className="text-sm font-medium">Source</h3>
        <Chips<'all' | 'hosted' | 'peer'> label="Source" value={draft.source ?? 'all'}
          options={[{ value: 'all', label: 'Both' }, { value: 'hosted', label: 'Hosted' }, { value: 'peer', label: 'P2P' }]}
          onChange={v => patch({ source: v === 'all' ? null : v, place: null })} />
      </Stack>
      <Stack as="fieldset" gap="2xs">
        <legend className="text-sm font-medium">Place</legend>
        <RadioRow name={id} label="Everywhere" checked={!draft.place} onChange={() => patch({ place: null })} />
        <RadioRow name={id} label="Direct messages" checked={draft.place === 'dm'}
          onChange={() => patch({ place: 'dm' })} />
        {places.map(([key, entry]) => {
          if (entry.where.kind !== 'channel') return null
          const identity = inbox.adapterOf(entry.adapter)?.identityLabel?.()
          return (
            <RadioRow key={key} name={id} checked={draft.place === key} onChange={() => patch({ place: key })}
              label={<Name of={identity ? roomName(entry.where.serverName) : serverCalled(entry.where.serverName)} />}
              line={identity && <>P2P · <Identity peer label={identity} /></>} />
          )
        })}
      </Stack>
      <Hint>Search, filters and sorting use notifications loaded on this device.</Hint>
      <Row gap="sm" justify="between">
        <Button onClick={() => { setDraft({ ...clearFilter(), search: draft.search }); setOrder('recent') }}>Reset</Button>
        <Button variant="filled" onClick={() => { apply(draft, order); close() }}>Apply</Button>
      </Row>
    </InboxDialog>
  )
}
