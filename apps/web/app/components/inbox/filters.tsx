'use client'

import { useId, useMemo, useState } from 'react'
import {
  Archive,
  Check,
  Folder,
  Inbox,
  ListFilter,
  Mail,
  ShieldAlert,
  Star,
  Trash2,
} from 'lucide-react'
import { KIND_FILTERS, type InboxEntry } from '../../lib/inbox'
import {
  clearFilter,
  inBox,
  isPeer,
  placeKey,
  senderKey,
  type Box,
  type Filter,
  type Letter,
} from '../../lib/inbox/mailbox'
import { folderName, ORDERS, type Folder as Destination, type Order } from '../../lib/inbox/prefs'
import { LIMITS, validFolder } from '../../lib/inbox/program'
import { useAccount, useStore } from '../../lib/client/react'
import { supportsFollows } from '../../lib/follows'
import { roomName, serverCalled } from '../../lib/names'
import { Badge, Button, ListRow, RadioRow } from '../controls'
import { Row, Stack } from '../layout'
import { Name, NameInput } from '../name'
import { Chips, fieldCls } from '../ui'
import { Hint, Identity, InboxDialog, LocalText, SaveError, Sender, SenderOption } from './shared'

export const boxTitle = (box: Box) =>
  box === 'all' ? 'All folders' : box === 'starred' ? 'Starred' : folderName(box)
export const boxIcon = (box: Box) => {
  switch (box) {
    case 'all':
      return Mail
    case 'inbox':
      return Inbox
    case 'starred':
      return Star
    case 'spam':
      return ShieldAlert
    case 'trash':
      return Trash2
    case 'archive':
      return Archive
    default:
      return Folder
  }
}
export const hasFilters = (f: Filter) => !!(f.place || f.kind || f.source || f.sender)

function PlaceName({ entry }: { entry: InboxEntry }) {
  if (entry.where.kind !== 'channel') return null
  return (
    <Name
      of={isPeer(entry) ? roomName(entry.where.serverName) : serverCalled(entry.where.serverName)}
      look="truncate"
    />
  )
}

export function FilterSummary({ filter, entries }: { filter: Filter; entries: InboxEntry[] }) {
  const from = filter.sender && entries.find(e => senderKey(e) === filter.sender)
  const place = filter.place && entries.find(e => placeKey(e) === filter.place)
  return (
    <Row gap="xs" place="min-w-0 overflow-hidden" look="text-xs text-on-surface-variant">
      {filter.kind && <span>{KIND_FILTERS.find(f => f.value === filter.kind)?.label}</span>}
      {filter.source && <span>{filter.source === 'hosted' ? 'Hosted' : 'P2P'}</span>}
      {filter.place === 'dm' ? (
        <span>Direct messages</span>
      ) : (
        filter.place && (place ? <PlaceName entry={place} /> : <span>Selected server</span>)
      )}
      {filter.sender && (from ? <Sender entry={from} /> : <span>Selected sender</span>)}
    </Row>
  )
}

export function FolderPicker({
  custom,
  letters,
  selected,
  pick,
  close,
}: {
  custom: Destination[]
  letters: Letter[]
  selected: Box
  pick(box: Box): void
  close(): void
}) {
  const options: Box[] = ['inbox', 'starred', ...custom, 'archive', 'spam', 'trash', 'all']
  return (
    <InboxDialog title="Folders" close={close}>
      <Stack gap="2xs">
        {options.map(box => (
          <ListRow
            key={box}
            icon={boxIcon(box)}
            label={<LocalText>{boxTitle(box)}</LocalText>}
            pressed={box === selected}
            trailing={
              <Badge tone={box === selected ? 'primary' : 'neutral'}>
                {letters.filter(l => inBox(l, box)).length}
              </Badge>
            }
            onClick={() => {
              pick(box)
              close()
            }}
          />
        ))}
      </Stack>
      <Hint>
        Counts include loaded notifications on this tab. Filing a notification keeps its read
        status.
      </Hint>
    </InboxDialog>
  )
}

export function MovePicker({
  custom,
  letters,
  close,
  moved = close,
}: {
  custom: Destination[]
  letters: Letter[]
  close(): void
  moved?(): void
}) {
  const [name, setName] = useState('')
  const [error, setError] = useState(false)
  const { mailbox } = useAccount()
  const move = (folder: Destination | null) => {
    if (
      mailbox.mark(
        letters.map(l => l.entry),
        { folder }
      )
    )
      moved()
    else setError(true)
  }
  const current = letters.every(l => l.folder === letters[0]?.folder) ? letters[0]?.folder : null
  const options: Destination[] = ['inbox', ...custom, 'archive', 'spam', 'trash']
  return (
    <InboxDialog title="Move to folder" close={close}>
      {letters.length > 1 && (
        <Hint>Move {letters.length} notifications. Their read status stays the same.</Hint>
      )}
      <Stack gap="2xs">
        {options.map(folder => (
          <ListRow
            key={folder}
            label={<LocalText>{folderName(folder)}</LocalText>}
            icon={boxIcon(folder)}
            current={folder === current}
            trailing={folder === current && <Check size={16} aria-hidden />}
            onClick={() => move(folder)}
          />
        ))}
        {letters.some(l => l.manual) && (
          <ListRow icon={ListFilter} label="Use rule destination" onClick={() => move(null)} />
        )}
      </Stack>
      <Stack
        as="form"
        gap="sm"
        onSubmit={e => {
          e.preventDefault()
          if (validFolder(name.trim())) move(`folder:${name.trim()}`)
        }}
      >
        <Stack as="label" gap="xs">
          <span className="text-sm font-medium">New folder</span>
          <NameInput
            className={fieldCls}
            value={name}
            maxLength={LIMITS.folder}
            autoComplete="off"
            onChange={e => setName(e.target.value)}
          />
        </Stack>
        <Button variant="filled" type="submit" disabled={!validFolder(name.trim())}>
          Create and move
        </Button>
      </Stack>
      {error && <SaveError />}
    </InboxDialog>
  )
}

export function FilterPicker({
  filter,
  sort,
  entries,
  apply,
  close,
}: {
  filter: Filter
  sort: Order
  entries: InboxEntry[]
  apply(filter: Filter, sort: Order): void
  close(): void
}) {
  const follows = useStore(supportsFollows)
  const [draft, setDraft] = useState(filter)
  const [order, setOrder] = useState(sort)
  const patch = (p: Partial<Filter>) => setDraft(d => ({ ...d, ...p }))
  const id = useId()
  const { inbox } = useAccount()
  const { places, senders } = useMemo(() => {
    const map = new Map<string, InboxEntry>()
    const senders = new Map<string, InboxEntry>()
    for (const e of entries) {
      if (inbox.adapterOf(e.adapter)?.canPreview?.(e) === false) continue
      if (draft.source && (isPeer(e) ? 'peer' : 'hosted') !== draft.source) continue
      if (e.where.kind === 'channel') map.set(placeKey(e), e)
      if (!draft.place || draft.place === placeKey(e)) senders.set(senderKey(e), e)
    }
    return { places: [...map], senders }
  }, [entries, inbox, draft.source, draft.place])
  return (
    <InboxDialog
      title="Filter and sort"
      close={close}
      wide
      actions={
        <Row gap="sm" justify="between">
          <Button
            onClick={() => {
              setDraft({ ...clearFilter(), search: draft.search })
              setOrder('recent')
            }}
          >
            Reset
          </Button>
          <Button
            variant="filled"
            onClick={() => {
              apply(draft, order)
              close()
            }}
          >
            Apply
          </Button>
        </Row>
      }
    >
      <Stack gap="xs">
        <h3 className="text-sm font-medium">Sort by</h3>
        <Chips<Order>
          label="Sort by"
          value={order}
          onChange={setOrder}
          options={(Object.keys(ORDERS) as Order[]).map(value => ({ value, label: ORDERS[value] }))}
        />
      </Stack>
      <Stack gap="xs">
        <h3 className="text-sm font-medium">Notification type</h3>
        <Chips
          label="Filter by kind"
          value={draft.kind ?? 'all'}
          options={KIND_FILTERS.filter(k => k.value !== 'following' || follows).map(k => ({
            label: k.label,
            value: k.value ?? ('all' as const),
          }))}
          onChange={v => patch({ kind: v === 'all' ? null : v })}
        />
      </Stack>
      <Stack gap="xs">
        <h3 className="text-sm font-medium">Source</h3>
        <Chips<'all' | 'hosted' | 'peer'>
          label="Source"
          value={draft.source ?? 'all'}
          options={[
            { value: 'all', label: 'Both' },
            { value: 'hosted', label: 'Hosted' },
            { value: 'peer', label: 'P2P' },
          ]}
          onChange={v => patch({ source: v === 'all' ? null : v, place: null, sender: null })}
        />
      </Stack>
      <Stack as="fieldset" gap="2xs">
        <legend className="text-sm font-medium">Place</legend>
        <RadioRow
          name={id}
          label="Everywhere"
          checked={!draft.place}
          onChange={() => patch({ place: null, sender: null })}
        />
        <RadioRow
          name={id}
          label="Direct messages"
          checked={draft.place === 'dm'}
          onChange={() => patch({ place: 'dm', sender: null })}
        />
        {places.map(([key, entry]) => {
          if (entry.where.kind !== 'channel') return null
          const identity = inbox.adapterOf(entry.adapter)?.identityLabel?.()
          return (
            <RadioRow
              key={key}
              name={id}
              checked={draft.place === key}
              onChange={() => patch({ place: key, sender: null })}
              label={<PlaceName entry={entry} />}
              line={
                identity && (
                  <>
                    P2P · <Identity peer label={identity} />
                  </>
                )
              }
            />
          )
        })}
      </Stack>
      <details>
        <summary className="cursor-pointer text-sm font-medium text-primary">
          Sender{draft.sender && ' · 1 selected'}
        </summary>
        <Stack gap="2xs" role="radiogroup" aria-label="Sender">
          <RadioRow
            name={id + '-sender'}
            label="Anyone"
            checked={!draft.sender}
            onChange={() => patch({ sender: null })}
          />
          {draft.sender && !senders.has(draft.sender) && (
            <Hint>This sender has no loaded notifications here.</Hint>
          )}
          {[...senders].map(([key, entry]) => (
            <RadioRow
              key={key}
              name={id + '-sender'}
              label={<SenderOption entry={entry} />}
              checked={draft.sender === key}
              onChange={() => patch({ sender: key })}
            />
          ))}
        </Stack>
      </details>
      <Hint>Search, filters and sorting use notifications loaded on this device.</Hint>
    </InboxDialog>
  )
}
