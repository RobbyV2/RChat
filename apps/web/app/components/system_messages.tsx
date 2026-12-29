'use client'

import { useEffect, useId, useState, type ReactNode } from 'react'
import { ArrowLeft, ArrowRight, Bot, Lock, LockOpen } from 'lucide-react'
import { errorText, useMask } from '../lib/store'
import { useLive } from '../lib/place/react'
import {
  systemMessagesOf,
  type SystemPlace,
  type SystemSettings,
} from '../lib/place/system_messages'
import {
  SITE_NAME,
  SYSTEM_CHANNEL_LABEL,
  SYSTEM_DEFAULT_NOTE,
  SYSTEM_JOIN_LABEL,
  SYSTEM_LEAVE_LABEL,
  bySite,
  isStorage,
  sealsFromHere,
  systemParts,
} from '../lib/system_messages'
import type { Message } from '../lib/types'
import { Button, Select } from './controls'
import { SettingNotes, SettingSwitch } from './settings_fields'
import { LineInset, type LineReactions } from './system_line'
import { noticeIconCls } from './grouped_row'
import { MessageTime } from './timestamp'
import { ProfileButton } from './profile_card'
import { FieldError } from './ui'
import { Name } from './name'
import { useAuthor } from '../lib/place/use_looks'
import { Inset, Row, Stack } from './layout'
import { MarkdownMessage } from './markdown_message'
import { automationBy } from '../lib/audit_format'

// "alice joined the party." with a green arrow, "alice left the server." with a red one, a
// storage line with a lock.
export function SystemNotice({
  m,
  event,
  canReact,
  canUnreact,
  divider,
  onMenu,
}: LineReactions & {
  event?: string
  divider: ReactNode
  onMenu?: (m: Message, x: number, y: number) => void
}) {
  const face = useAuthor(m, event)
  const [before, after] = systemParts(m)
  const join = m.kind === 'join'
  const storage = isStorage(m)
  const Arrow = storage ? (sealsFromHere(m) ? Lock : LockOpen) : join ? ArrowRight : ArrowLeft
  const tone = storage ? 'text-on-surface-variant' : join ? 'text-status-green' : 'text-error'
  return (
    <div data-row data-mid={m.id} data-event={event}>
      {divider}
      <LineInset
        reactions={{ m, canReact, canUnreact }}
        onMenu={onMenu ? (x, y) => onMenu(m, x, y) : undefined}
        data-system={m.kind}
        icon={
          <span className={`${noticeIconCls} ${tone}`}>
            <Arrow size={16} aria-hidden />
          </span>
        }
      >
        <p className="text-message text-on-surface-variant">
          {before}
          {bySite(m) ? (
            <span className="font-medium text-on-surface">{SITE_NAME}</span>
          ) : face.who.kind === 'key' ? (
            <Name of={face.name} look="font-medium text-on-surface" />
          ) : (
            <ProfileButton user={m.author} server={face.who.server} inline>
              <Name of={face.name} withUsername link look="font-medium text-on-surface" />
            </ProfileButton>
          )}
          {after} <MessageTime ts={m.created_at} className="text-xs opacity-70" />
        </p>
      </LineInset>
    </div>
  )
}

// "Automation Welcome (saved by dave)" above the message it renders: a P2P server's welcome or
// leave message that this reader shows by itself, where the member event happened.
export function AutomationNotice({ m, divider }: { m: Message; divider: ReactNode }) {
  const face = useAuthor(m)
  const [before, after] = automationBy(m.automation?.name ?? '', 'saved by')
  return (
    <div data-row data-mid={m.id}>
      {divider}
      <Inset data-system="automation" row pad="md" inset="line" gap="md" align="start">
        <span className={`${noticeIconCls} text-on-surface-variant`}>
          <Bot size={16} aria-hidden />
        </span>
        <Stack gap="2xs" place="min-w-0 flex-1" look="wrap-anywhere">
          <p className="text-message text-on-surface-variant">
            {before}
            <Name of={face.name} look="font-medium text-on-surface" />
            {after} <MessageTime ts={m.created_at} className="text-xs opacity-70" />
          </p>
          <MarkdownMessage message={m} />
        </Stack>
      </Inset>
    </div>
  )
}

// Where a server's or a room's join and leave lines go and which of them show. Whoever may not
// change them reads them.
export function SystemMessagesSection({ place }: { place: SystemPlace }) {
  const at = systemMessagesOf(place)
  const shown = useLive(at.settings)
  const editor = useLive(at.editor)
  const [saving, setSaving] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const [done, setDone] = useState(false)
  const selectId = useId()
  const ready = shown.state === 'ready' ? shown : null
  const mask = useMask(!ready?.masked)
  const channelKey = ready?.choices
    .filter(c => c.channel !== undefined)
    .map(c => c.value)
    .join(',')
  useEffect(() => at.load(), [at, channelKey])
  if (!ready)
    return shown.state === 'failed' ? (
      <Row gap="sm">
        <p className="text-sm text-on-surface-variant">Couldn&apos;t load these settings.</p>
        <Button onClick={at.load}>Retry</Button>
      </Row>
    ) : (
      <p className="text-sm text-on-surface-variant">Loading…</p>
    )
  const locked = editor === null || saving
  const save = (patch: Partial<SystemSettings>) => {
    if (!editor || saving) return
    setSaving(true)
    setError(null)
    setDone(false)
    editor
      .save(patch)
      .then(
        () => setDone(true),
        (err: unknown) => setError(errorText(err))
      )
      .finally(() => setSaving(false))
  }
  const { settings, choices } = ready
  return (
    <Stack gap="sm">
      <SettingNotes gap="2xs">
        <label htmlFor={selectId} className="text-sm text-on-surface">
          {SYSTEM_CHANNEL_LABEL}
        </label>
        <Select
          maxWidth={80}
          id={selectId}
          value={settings.channel}
          disabled={locked}
          onChange={e => save({ channel: e.target.value })}
          named="outside"
        >
          {choices.map(c => (
            <option key={c.value} value={c.value}>
              {c.channel === undefined ? c.label : `#${mask(c.channel)}`}
            </option>
          ))}
        </Select>
        <p className="text-xs text-on-surface-variant">{SYSTEM_DEFAULT_NOTE}</p>
      </SettingNotes>
      <Stack gap="none">
        <SettingSwitch
          label={SYSTEM_JOIN_LABEL}
          value={settings.join}
          disabled={locked}
          onChange={join => save({ join })}
        />
        <SettingSwitch
          label={SYSTEM_LEAVE_LABEL}
          value={settings.leave}
          disabled={locked}
          onChange={leave => save({ leave })}
        />
      </Stack>
      {(at.note !== null || error !== null || done) && (
        <SettingNotes gap="2xs">
          {done && !error && (
            <span role="status" className="text-xs text-on-surface">
              Saved.
            </span>
          )}
          <FieldError message={error} />
          {at.note !== null && <p className="text-xs text-on-surface-variant">{at.note}</p>}
        </SettingNotes>
      )}
    </Stack>
  )
}
