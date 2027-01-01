'use client'

import { useRef, useState, type KeyboardEvent } from 'react'
import {
  AlarmClock,
  Archive,
  BellRing,
  Check,
  ChevronDown,
  Clock,
  FilePenLine,
  Folder,
  HardDrive,
  Inbox,
  ListFilter,
  Mail,
  MailQuestion,
  Paperclip,
  Pin,
  RefreshCw,
  Send,
  SlidersHorizontal,
  SquarePen,
  Trash2,
  X,
  type LucideIcon,
} from 'lucide-react'
import { useAccount, useStore } from '../../lib/client/react'
import {
  FILTERS,
  FOLDERS,
  nextLetter,
  type Folder as Mailbox,
  type MailFilter,
} from '../../lib/letters/mail_folders'
import { hostedLetterCounts } from '../../lib/letters/navigation'
import { badgeText } from '../../lib/pings'
import { useLive } from '../../lib/place/react'
import { Badge, Button, Chip, IconButton, ListRow, TextField } from '../controls'
import { Inset, Row, Stack } from '../layout'
import { useRefreshWhen } from '../loaded'
import { Anchored, PanelHeader } from '../ui'

export { FOLDERS, filterRows, type Folder, type MailFilter } from '../../lib/letters/mail_folders'

const folders = {
  inbox: { icon: Inbox, label: FOLDERS.inbox.label },
  sent: { icon: Send, label: FOLDERS.sent.label },
  drafts: { icon: FilePenLine, label: 'Drafts' },
  requests: { icon: MailQuestion, label: FOLDERS.requests.label },
  snoozed: { icon: AlarmClock, label: FOLDERS.snoozed.label },
  scheduled: { icon: Clock, label: 'Scheduled' },
  archive: { icon: Archive, label: FOLDERS.archive.label },
  trash: { icon: Trash2, label: FOLDERS.trash.label },
  offline: { icon: HardDrive, label: 'Offline' },
  rules: { icon: SlidersHorizontal, label: 'Letter rules' },
} as const

type Destination = keyof typeof folders
type Extra = Exclude<Destination, Mailbox>

// The same movement keys work in the rail and the two compact choosers.
// Enter and Space are left to the buttons, Escape to the anchored panel.
function moveChoice(event: KeyboardEvent<HTMLElement>) {
  if (event.nativeEvent.isComposing || event.defaultPrevented) return
  const current = event.target
  if (!(current instanceof HTMLButtonElement)) return
  const options = Array.from(event.currentTarget.querySelectorAll('button:enabled'))
  const index = options.indexOf(current)
  if (index < 0) return
  const next = nextLetter(event, index, options.length, options.length)
  if (next === null) return
  event.preventDefault()
  event.stopPropagation()
  ;(options[next] as HTMLButtonElement).focus()
}

interface FoldersProps {
  folder: Mailbox
  active?: Extra
  compact?: boolean
  hasDraft?: boolean
  draftCount?: number
  revision?: unknown
  onFolder(folder: Mailbox): void
  onCompose(): void
  onScheduled?(): void
  onOffline?(): void
  onRules?(): void
  onDraft?(): void
}

function Compose({ onCompose, resume }: { onCompose(): void; resume?: boolean }) {
  return (
    <Button
      size="md"
      variant="filled"
      icon={SquarePen}
      place="min-w-0 max-w-full"
      data-letter-compose=""
      onClick={onCompose}
    >
      <span className="min-w-0 wrap-anywhere @max-[18rem]/letters:sr-only">
        {resume ? 'Resume draft' : 'New letter'}
      </span>
    </Button>
  )
}

function FolderBadge({ id, count }: { id: Destination; count?: number }) {
  if (!count) return null
  return (
    <Badge tone={id === 'drafts' ? 'neutral' : 'primary'}>
      <span aria-hidden>{badgeText(count)}</span>
      <span className="sr-only">
        {count}
        {id === 'inbox' ? ' unread' : ''}
      </span>
    </Badge>
  )
}

export function MailFolders({
  folder,
  active,
  compact = false,
  hasDraft,
  draftCount,
  revision,
  onFolder,
  onCompose,
  onScheduled,
  onOffline,
  onRules,
  onDraft,
}: FoldersProps) {
  const owner = useAccount()
  const source = useStore(() => hostedLetterCounts(owner))
  const counts = useLive(source)
  useRefreshWhen(source, revision)
  const [open, setOpen] = useState(false)
  const trigger = useRef<HTMLButtonElement>(null)
  const current = active ?? folder
  const close = () => setOpen(false)
  const controls = { drafts: onDraft, offline: onOffline, scheduled: onScheduled, rules: onRules }
  const numbers: Partial<Record<Destination, number>> = {
    ...counts,
    drafts: draftCount ?? (hasDraft ? 1 : 0),
  }
  function item(key: Destination) {
    const action = key in controls ? controls[key as Extra] : () => onFolder(key as Mailbox)
    if (!action) return null
    const { icon, label } = folders[key]
    return (
      <ListRow
        key={key}
        data-letter-folder={key}
        data-mail-drop={key === 'inbox' || key === 'archive' || key === 'trash' ? key : undefined}
        wrap
        current={key === current ? 'page' : false}
        tone={key === current ? 'primary' : 'plain'}
        icon={icon}
        label={
          <span className={key === current || numbers[key] ? 'font-semibold' : undefined}>
            {label}
          </span>
        }
        trailing={<FolderBadge id={key} count={numbers[key]} />}
        onClick={() => {
          close()
          action()
        }}
      />
    )
  }
  const destinations = (
    <Stack as="nav" aria-label="Letter folders" gap="sm" place="min-w-0" onKeyDown={moveChoice}>
      <Stack gap="3xs">
        {item('inbox')}
        {item('sent')}
        {item('drafts')}
        {item('requests')}
        {item('snoozed')}
        {item('scheduled')}
      </Stack>
      <Stack gap="3xs">
        {item('archive')}
        {item('trash')}
        {item('offline')}
        {item('rules')}
      </Stack>
    </Stack>
  )
  const compose = <Compose onCompose={onCompose} resume={hasDraft && !onDraft} />
  if (!compact)
    return (
      <Inset pad="sm" gap="md" place="min-w-0">
        {compose}
        {destinations}
      </Inset>
    )
  const selected = folders[current]
  return (
    <Inset pad="sm" inset="chip" place="min-w-0 max-w-full">
      <Row gap="xs" wrap justify="end">
        <Stack gap="none" place="max-w-full flex-auto">
          <ListRow
            ref={trigger}
            data-letter-folders=""
            wrap
            aria-expanded={open}
            aria-haspopup="dialog"
            leading={
              <selected.icon
                aria-hidden
                size={18}
                className="shrink-0 @max-[18rem]/letters:hidden"
              />
            }
            label={
              <span className="font-semibold">
                {selected.label}
                <span className="sr-only">, choose folder</span>
              </span>
            }
            trailing={
              <Row as="span" gap="3xs" place="shrink-0">
                <FolderBadge id={current} count={numbers[current]} />
                <ChevronDown aria-hidden size={16} className="shrink-0" />
              </Row>
            }
            onClick={() => setOpen(value => !value)}
          />
        </Stack>
        {compose}
      </Row>
      {open && (
        <Anchored anchor={{ el: trigger }} label="Letter folders" onClose={close} isolated raised>
          <PanelHeader
            icon={Folder}
            title="Letter folders"
            closeTitle="Close folders"
            onClose={close}
          />
          <Inset pad="sm">{destinations}</Inset>
        </Anchored>
      )}
    </Inset>
  )
}

const filters: Record<MailFilter, LucideIcon> = {
  all: Inbox,
  unread: Mail,
  pinned: Pin,
  attachments: Paperclip,
  'follow-up': BellRing,
}

function FilterButton({ filter, change }: { filter: MailFilter; change(value: MailFilter): void }) {
  const anchor = useRef<HTMLButtonElement>(null)
  const [open, setOpen] = useState(false)
  const close = () => setOpen(false)
  return (
    <>
      <IconButton
        ref={anchor}
        icon={ListFilter}
        label="Filter letters"
        aria-haspopup="dialog"
        aria-expanded={open}
        tone={filter === 'all' ? 'plain' : 'primary'}
        onClick={() => setOpen(value => !value)}
      />
      {open && (
        <Anchored
          anchor={{ el: anchor, align: 'end' }}
          label="Filter letters"
          onClose={close}
          isolated
          raised
        >
          <PanelHeader
            icon={ListFilter}
            title="Filter letters"
            closeTitle="Close filters"
            onClose={close}
          />
          <Inset pad="sm" gap="3xs" onKeyDown={moveChoice}>
            {(Object.keys(filters) as MailFilter[]).map(key => (
              <ListRow
                key={key}
                icon={filters[key]}
                wrap
                label={FILTERS[key]}
                current={filter === key}
                trailing={key === filter && <Check aria-hidden size={16} />}
                onClick={() => {
                  close()
                  change(key)
                }}
              />
            ))}
          </Inset>
        </Anchored>
      )}
    </>
  )
}

export function MailToolbar({
  folder,
  query,
  onQuery,
  onRefresh,
  onClose,
  filter = 'all',
  onFilter,
  onCompose,
}: {
  folder: Mailbox
  query: string
  onQuery(text: string): void
  onRefresh(): void
  onClose?(): void
  filter?: MailFilter
  onFilter?(value: MailFilter): void
  onCompose?(): void
}) {
  return (
    <Inset
      as="header"
      aria-label={FOLDERS[folder].label}
      pad="sm"
      inset="bar"
      gap="xs"
      border="bottom"
      place="min-w-0 max-w-full shrink-0"
    >
      <Row gap="xs" wrap place="min-h-10 md:min-h-9">
        <Stack gap="none" place="min-w-0 max-w-full grow basis-32">
          <TextField
            type="search"
            grow={false}
            data-letter-search=""
            label="Search loaded letters"
            labelShown={false}
            placeholder="Search letters"
            value={query}
            onChange={event => onQuery(event.target.value)}
            onKeyDown={event => {
              if (event.nativeEvent.isComposing || event.key !== 'Escape' || !query) return
              event.stopPropagation()
              event.preventDefault()
              onQuery('')
            }}
          />
        </Stack>
        <Row gap="2xs" wrap justify="end" place="ml-auto max-w-full">
          {onFilter && <FilterButton filter={filter} change={onFilter} />}
          <IconButton icon={RefreshCw} label="Refresh letters" onClick={onRefresh} />
          {onCompose && <Compose onCompose={onCompose} />}
          {onClose && <IconButton icon={X} label="Close letters" onClick={onClose} />}
        </Row>
      </Row>
      {onFilter && filter !== 'all' && (
        <Chip as="action" icon={X} place="self-start max-w-full" onClick={() => onFilter('all')}>
          <span className="sr-only">Remove filter </span>
          {FILTERS[filter]}
        </Chip>
      )}
    </Inset>
  )
}
