'use client'

import { useLayoutEffect, useRef, useState, type KeyboardEvent } from 'react'
import { AlarmClock, BellRing, Mail, MailOpen, Paperclip, Pin, PinOff, VolumeX } from 'lucide-react'
import { useClock } from '../../lib/client/react'
import { tooltipText } from '../../lib/controls'
import { nextLetter, type LetterRow } from '../../lib/letters/mail_folders'
import { mixedLabel, useCarriers, type Carriers } from '../../lib/letters/mixed_contacts'
import type { RemoteLetterSummary } from '../../lib/letters/remote'
import type { ConversationView, LetterNode } from '../../lib/letters/types'
import { personCalled, p2pName } from '../../lib/names'
import { parseQualified } from '../../lib/qualified'
import { whenText } from '../../lib/scheduled'
import { formatStamp, fullTime, STAMP_MAX } from '../../lib/timestamps'
import { IconButton, ListRow, Pill } from '../controls'
import { Covered } from '../covered'
import { HostChip } from '../host_chip'
import { FirstLine, Row, Stack } from '../layout'
import { EmptyState, PanelRows } from '../layout/panel_list'
import { Name } from '../name'
import { Masked } from '../ui'
import type { ThreadTools } from './thread_actions'

export type { LetterRow } from '../../lib/letters/mail_folders'

export const rowFromSummary = (summary: RemoteLetterSummary): LetterRow => ({
  cid: summary.cid,
  folder: summary.folder,
  subject: summary.subject,
  snippet: summary.snippet,
  people: summary.author ? [summary.author] : [],
  unread: summary.unread,
  lastAt: summary.last_at,
  request: summary.folder === 'requests',
  count: summary.count,
  pinned: summary.pinned,
  muted: summary.muted,
  hasFiles: 'has_files' in summary && summary.has_files === true,
  snoozeUntil: summary.snooze_until,
  followUpAt: summary.follow_up_at,
  labels: summary.labels,
})

function attachments(node: LetterNode) {
  if (node.removed || node.request || node.hidden || node.opened === null) return false
  return !!(
    node.mixedFiles?.length ||
    node.snapshots?.some(quote => quote.files?.length) ||
    node.opened?.content.files.length ||
    node.opened?.forwarded?.files.length
  )
}

export const rowFromConversation = (conversation: ConversationView): LetterRow => {
  const visible = conversation.nodes.filter(node => !node.hidden)
  const last = visible.at(-1)
  // A sealed subject and body are private to the opened reader. Never turn
  // decrypted text, hidden copies or a Bcc list into mailbox metadata.
  const sealed = last?.opened !== undefined
  return {
    cid: conversation.cid,
    left: conversation.youLeft,
    subject: sealed ? 'Sealed letter' : last && !last.removed ? last.subject : '',
    snippet: last && !last.removed && !sealed ? last.body.slice(0, 140) : '',
    people: last ? [last.author] : [],
    unread: visible.some(node => !node.read),
    lastAt: last?.at ?? 0,
    request: visible.some(node => node.request),
    count: visible.length,
    hasFiles: visible.some(attachments),
  }
}

const stamp = (seconds?: number | null): seconds is number =>
  seconds != null && Number.isSafeInteger(seconds) && Math.abs(seconds) <= STAMP_MAX

function DateStamp({ seconds, now }: { seconds: number; now: number }) {
  if (!stamp(seconds)) return null
  const ms = seconds * 1000
  const date = new Date(ms)
  return (
    <time
      dateTime={date.toISOString()}
      {...tooltipText(fullTime(ms))}
      className="max-w-full self-baseline truncate text-xs tabular-nums"
    >
      {formatStamp(ms, date.toDateString() === new Date(now).toDateString() ? 't' : 'd', now)}
    </time>
  )
}

function People({ row, carriers }: { row: LetterRow; carriers: Carriers }) {
  if (!row.people.length)
    return <span className="truncate text-on-surface-variant">Unknown sender</span>
  return (
    <span dir="auto" className="min-w-0 truncate">
      {row.people.map((person, index) => {
        const blind = /^(?:blind:|p2p~)/i.test(person)
        const name = blind
          ? p2pName('P2P contact')
          : (mixedLabel(person, person, undefined, carriers) ?? personCalled(person))
        return (
          <span key={index}>
            {index > 0 ? ', ' : ''}
            <Name of={name} />
            {!blind && <HostChip host={parseQualified(person).host} />}
          </span>
        )
      })}
    </span>
  )
}

function Details({ row, now }: { row: LetterRow; now: number }) {
  const { labels, snoozeUntil, followUpAt } = row
  if (!labels?.length && !stamp(snoozeUntil) && !stamp(followUpAt)) return null
  return (
    <Row as="span" gap="xs" lineGap="3xs" text="xs" wrap>
      {stamp(snoozeUntil) && (
        <Row as="span" gap="2xs" align="start" ink="primary">
          <FirstLine>
            <AlarmClock aria-hidden size={14} />
          </FirstLine>
          <span className="wrap-anywhere">Snoozed until {whenText(snoozeUntil * 1000, now)}</span>
        </Row>
      )}
      {stamp(followUpAt) && (
        <Row as="span" gap="2xs" align="start" ink="primary">
          <FirstLine>
            <BellRing aria-hidden size={14} />
          </FirstLine>
          <span className="wrap-anywhere">
            {followUpAt * 1000 <= now
              ? 'Follow up now'
              : 'Follow up · ' + whenText(followUpAt * 1000, now)}
          </span>
        </Row>
      )}
      {labels?.map(label => (
        <Pill key={label} place="max-w-full">
          <Covered what="value" look="truncate" dir="auto">
            <Masked text={label} />
          </Covered>
        </Pill>
      ))}
    </Row>
  )
}

function Summary({
  row,
  now,
  carriers,
  pinButton,
}: {
  row: LetterRow
  now: number
  carriers: Carriers
  pinButton: boolean
}) {
  return (
    <Row as="span" gap="xs" lineGap="3xs" wrap align="baseline">
      <Row
        as="span"
        gap="xs"
        place="min-w-0 max-w-full grow basis-20 @xl:flex-none @xl:w-1/4"
        look={row.unread ? 'font-semibold' : 'font-medium'}
      >
        <span className="sr-only">{row.unread ? 'Unread' : 'Read'}</span>
        <People row={row} carriers={carriers} />
        {row.count != null && row.count > 1 && (
          <span className="max-w-full shrink-0 truncate text-xs tabular-nums text-on-surface-variant">
            {row.count}
            <span className="sr-only"> messages</span>
          </span>
        )}
      </Row>
      <Row
        as="span"
        gap="xs"
        place="ml-auto min-w-0 max-w-full @xl:order-last"
        look={row.unread ? 'font-semibold text-primary' : 'text-on-surface-variant'}
      >
        {row.pinned &&
          (pinButton ? (
            <span className="sr-only">Pinned</span>
          ) : (
            <Pin size={14} aria-label="Pinned" className="shrink-0 text-primary" />
          ))}
        {row.muted && <VolumeX size={14} aria-label="Muted" className="shrink-0" />}
        {row.hasFiles && <Paperclip size={14} aria-label="Has attachments" className="shrink-0" />}
        <DateStamp seconds={row.lastAt} now={now} />
      </Row>
      <Stack as="span" gap="3xs" place="min-w-0 w-full @xl:flex-1">
        <Covered what="title" dir="auto" look={row.unread ? 'truncate font-semibold' : 'truncate'}>
          <Masked text={row.subject || '(No subject)'} />
        </Covered>
        {row.request && <span className="sr-only">Request</span>}
        {row.snippet && (
          <Covered what="preview" dir="auto" look="truncate text-xs text-on-surface-variant">
            <Masked text={row.snippet} />
          </Covered>
        )}
        <Details row={row} now={now} />
      </Stack>
    </Row>
  )
}

interface ListProps {
  rows: readonly LetterRow[]
  tools?: ThreadTools
  onOpen(cid: string): void
  onPin?(cid: string, value: boolean): void
  selected?: string | null
  restoreFocus?: string | null
  empty?: string
}

export function LetterList({
  rows,
  tools,
  onOpen,
  onPin,
  selected,
  restoreFocus,
  empty = 'No letters yet.',
}: ListProps) {
  const now = useClock().now()
  const carriers = useCarriers()
  const list = useRef<HTMLElement>(null)
  const restored = useRef<string | null>(null)
  const [focused, focus] = useState<{ cid: string; index: number } | null>(null)
  const chosen =
    rows.find(row => row.cid === focused?.cid) ??
    rows.find(row => row.cid === selected) ??
    rows[Math.min(focused?.index ?? 0, rows.length - 1)]
  const buttons = () => list.current?.querySelectorAll<HTMLButtonElement>('button[data-letter-id]')

  useLayoutEffect(() => {
    if (!restoreFocus) {
      restored.current = null
      return
    }
    if (restoreFocus === restored.current) return
    // Reading an unread result, for example, can remove it from the current
    // filter. Return to its neighbour or the search field if the list emptied.
    const target = rows.find(row => row.cid === restoreFocus) ?? chosen
    const button =
      buttons()?.[rows.indexOf(target)] ??
      list.current
        ?.closest('[data-letter-pane="list"]')
        ?.querySelector<HTMLInputElement>('[data-letter-search]')
    if (button && button.getClientRects().length) {
      restored.current = restoreFocus
      button.focus()
    }
  }, [restoreFocus, rows, chosen])

  function move(event: KeyboardEvent<HTMLButtonElement>, index: number) {
    if (event.nativeEvent.isComposing || event.defaultPrevented) return
    const height =
      list.current?.closest('[data-letter-pane="list"]')?.clientHeight ??
      list.current?.parentElement?.clientHeight ??
      0
    const page = Math.floor(height / Math.max(1, event.currentTarget.offsetHeight)) - 1
    const next = nextLetter(event, index, rows.length, page)
    if (next === null) return
    event.preventDefault()
    event.stopPropagation()
    buttons()?.[next]?.focus()
  }

  if (!rows.length)
    return (
      <EmptyState ref={list} icon={MailOpen}>
        {empty}
      </EmptyState>
    )
  return (
    <PanelRows label="Letters" ref={list} contained divided>
      {rows.map((row, index) => {
        const Status = row.unread ? Mail : MailOpen
        const stop = chosen === row ? 0 : -1
        const check = tools?.check(row.cid, stop)
        const pin = !tools?.picking && !row.request && row.folder !== 'trash' ? onPin : undefined
        const open = () => onOpen(row.cid)
        const remember = () => {
          if (focused?.cid !== row.cid || focused.index !== index) focus({ cid: row.cid, index })
        }
        return (
          <Row as="li" gap="2xs" key={row.cid} onFocus={remember} {...tools?.item(row.cid)}>
            {check}
            <ListRow
              current={selected === row.cid}
              data-letter-id={row.cid}
              tabIndex={stop}
              place="flex-1"
              wrap
              aria-keyshortcuts="ArrowUp ArrowDown Home End PageUp PageDown J K"
              leading={
                !check && (
                  <Status
                    size={18}
                    aria-hidden
                    className={
                      row.unread ? 'shrink-0 text-primary' : 'shrink-0 text-on-surface-variant'
                    }
                  />
                )
              }
              label={<Summary row={row} now={now} carriers={carriers} pinButton={!!pin} />}
              onClick={open}
              {...tools?.row(row.cid, open)}
              onKeyDown={event => move(event, index)}
            />
            {pin && (
              <IconButton
                icon={row.pinned ? PinOff : Pin}
                pressed={!!row.pinned}
                label={row.pinned ? 'Unpin letter' : 'Pin letter'}
                tabIndex={stop}
                onKeyDown={event => move(event, index)}
                onClick={() => pin(row.cid, !row.pinned)}
              />
            )}
          </Row>
        )
      })}
    </PanelRows>
  )
}
