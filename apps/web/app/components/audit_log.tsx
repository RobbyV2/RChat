'use client'

import { IconButton, CardButton } from './controls'
import { personName } from '../lib/names'
import { Name, NameInput } from './name'

import { useEffect, useState, type ReactNode } from 'react'
import { X } from 'lucide-react'
import { useStore } from '../lib/store'
import { useAccount } from '../lib/client/react'
import { HostedServer } from '../lib/place/place'
import { hostedEntry } from '../lib/place/modlog'
import { LogRow, ModerationLogSection } from './moderation_log'
import { AUDIT_GROUPS, type AuditFilters, type AuditGroup } from '../lib/audit'
import type { AuditEntry, UserRef } from '../lib/types'
import { nameWithUsername } from '../lib/display_name'
import { useMemberSearch } from './member_search'
import { UserAvatar } from './user_avatar'
import { Dialog, fieldCls } from './ui'
import { Grid, Row, Surface } from './layout'
import { useShownMembers } from './shown_user'
import { time } from '../lib/platform/time'

const TEXT_DEBOUNCE = 300
const SUGGESTIONS = 5

const smallField = `${fieldCls} w-full`

export default function AuditLogDialog() {
  const dialog = useStore(s => s.activeDialog)
  return dialog?.kind === 'audit_log' ? <AuditLog server={dialog.server} /> : null
}

function useDebounced<T>(value: T, ms: number): T {
  const [out, setOut] = useState(value)
  useEffect(() => {
    const t = time().after(ms, () => setOut(value))
    return () => t()
  }, [value, ms])
  return out
}

// The entries of one page run, with the looks of the people they name.

function AuditLog({ server }: { server: string }) {
  const acct = useAccount()
  const openDialog = useStore(s => s.openDialog)
  const back = () => openDialog({ kind: 'server_settings', server, section: 'audit' })
  return (
    <Dialog full title="Audit Log" onClose={back}>
      <ModerationLogSection place={HostedServer.open(acct, server)} />
    </Dialog>
  )
}

// The filters of a hosted server's audit log: action type, who did it, the target's name and
// dates. The target's name reaches `onChange` after a pause in typing.
export function AuditFilterBar({
  server,
  value,
  onChange,
  automations,
}: {
  server: string
  value: AuditFilters
  onChange: (next: AuditFilters) => void
  // The pick of an automation, where the viewer has one.
  automations?: ReactNode
}) {
  const [targetText, setTargetText] = useState(value.target)
  const target = useDebounced(targetText, TEXT_DEBOUNCE)
  useEffect(() => {
    if (target !== value.target) onChange({ ...value, target })
  }, [target, value, onChange])
  const set = (patch: Partial<AuditFilters>) => onChange({ ...value, ...patch })
  return (
    <Grid cols={2} gap="sm">
      <label className="col-span-2 sm:col-span-1">
        <span className="sr-only">Action type</span>
        <select
          value={value.group}
          onChange={e => set({ group: e.target.value as AuditGroup | '' })}
          title="Action type"
          className={`${smallField} bg-surface-container-high`}
        >
          <option value="">All actions</option>
          {AUDIT_GROUPS.map(g => (
            <option key={g.key} value={g.key}>
              {g.label}
            </option>
          ))}
        </select>
      </label>
      <ActorField server={server} value={value.actor} onChange={actor => set({ actor })} />
      {automations}
      <input
        type="search"
        value={targetText}
        onChange={e => setTargetText(e.target.value)}
        placeholder="Target name"
        title="Only entries whose target name contains this"
        aria-label="Target name"
        className={`${smallField} col-span-2`}
      />
      <label className="min-w-0 text-xs text-on-surface-variant">
        <Row as="span" gap="sm">
          From
          <input
            type="date"
            value={value.from}
            max={value.to || undefined}
            onChange={e => set({ from: e.target.value })}
            className={smallField}
          />
        </Row>
      </label>
      <label className="min-w-0 text-xs text-on-surface-variant">
        <Row as="span" gap="sm">
          To
          <input
            type="date"
            value={value.to}
            min={value.from || undefined}
            onChange={e => set({ to: e.target.value })}
            className={smallField}
          />
        </Row>
      </label>
    </Grid>
  )
}

export function ActorHit({
  m: account,
  server,
  onPick,
}: {
  m: UserRef
  server: string
  onPick: (shown: UserRef) => void
}) {
  const m = useShownMembers(server)(account)
  return (
    <CardButton
      onMouseDown={e => e.preventDefault()}
      onClick={() => onPick(m)}
      pad="sm"
      place="w-full"
    >
      <UserAvatar person={m} size={20} />
      <Name of={personName(m)} withUsername look="min-w-0 flex-1 truncate text-sm" />
    </CardButton>
  )
}

function ActorField({
  server,
  value,
  onChange,
}: {
  server: string
  value: string
  onChange: (username: string) => void
}) {
  const [text, setText] = useState('')
  const [open, setOpen] = useState(false)
  const found = useMemberSearch(server, open ? text : '')
  const hits = found.list.slice(0, SUGGESTIONS)
  const pick = (username: string, shown: string) => {
    onChange(username)
    setText(shown)
    setOpen(false)
  }
  return (
    <div className="relative col-span-2 sm:col-span-1">
      <NameInput
        type="text"
        value={text}
        onChange={e => {
          setText(e.target.value)
          setOpen(true)
          if (!e.target.value.trim()) onChange('')
        }}
        onKeyDown={e => {
          if (e.key === 'Enter') pick(text.trim().toLowerCase(), text.trim())
        }}
        onBlur={() => time().after(150, () => setOpen(false))}
        placeholder="Done by"
        title="Only entries by this member. Press Enter to use a username."
        aria-label="Done by"
        named={!!value}
        className={smallField}
      />
      {value && (
        <IconButton
          icon={X}
          label="Clear member filter"
          size="sm"
          type="button"
          onClick={() => pick('', '')}
          place="absolute top-1/2 right-1.5 -translate-y-1/2"
        />
      )}
      {open && found.active && hits.length > 0 && (
        <Surface
          pad="2xs"
          tone="highest"
          radius="lg"
          elevation={2}
          place="absolute inset-x-0 top-full z-raised translate-y-1"
        >
          {hits.map(m => (
            <ActorHit
              key={m.username}
              m={m}
              server={server}
              onPick={shown => pick(shown.username, nameWithUsername(shown))}
            />
          ))}
        </Surface>
      )}
    </div>
  )
}

// Someone an entry names, as the server shows them now, the username after the name.

// One hosted audit entry, the people in it as `server` shows them now.
export function AuditRow({ entry, server = null }: { entry: AuditEntry; server?: string | null }) {
  const acct = useAccount()
  const looks = useStore(s => s)
  return <LogRow entry={hostedEntry(acct, server, entry, looks)} />
}
