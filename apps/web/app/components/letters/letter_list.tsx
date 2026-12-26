'use client'

import { Mail, MailOpen, Pin, VolumeX } from 'lucide-react'
import { ListRow } from '../controls'
import { Row, Stack, Surface } from '../layout'
import { Name } from '../name'
import { Masked } from '../ui'
import { useClock } from '../../lib/client/react'
import { tooltipText } from '../../lib/controls'
import { personCalled } from '../../lib/names'
import { formatStamp, fullTime, STAMP_MAX } from '../../lib/timestamps'
import type { ConversationView } from '../../lib/letters/types'
import type { RemoteLetterSummary } from '../../lib/letters/remote'

export interface LetterRow {
  cid: string
  subject: string
  snippet: string
  people: string[]
  unread: boolean
  lastAt: number
  request?: boolean
  count?: number
  pinned?: boolean
  muted?: boolean
}

export const rowFromSummary = (summary: RemoteLetterSummary): LetterRow => ({
  cid: summary.cid,
  subject: summary.subject,
  snippet: summary.snippet,
  people: summary.author ? [summary.author] : [],
  unread: summary.unread,
  lastAt: summary.last_at,
  request: summary.folder === 'requests',
  count: summary.count,
  pinned: summary.pinned,
  muted: summary.muted,
})

export function LetterList({
  rows,
  onOpen,
  empty = 'No letters yet.',
}: {
  rows: readonly LetterRow[]
  onOpen: (cid: string) => void
  empty?: string
}) {
  const now = useClock().now()
  if (!rows.length)
    return (
      <Surface tone="plain" pad="xl" gap="sm" align="center">
        <MailOpen size={28} aria-hidden className="text-on-surface-variant" />
        <span role="status" className="text-center text-sm text-on-surface-variant">
          {empty}
        </span>
      </Surface>
    )
  return (
    <Stack as="ul" gap="2xs" aria-label="Letters">
      {rows.map(row => {
        const ms = row.lastAt * 1000
        const date = Math.abs(row.lastAt) <= STAMP_MAX && new Date(ms)
        const Icon = row.unread ? Mail : MailOpen
        return (
          <li key={row.cid}>
            <ListRow
              variant="card"
              leading={
                <Icon
                  aria-hidden
                  size={18}
                  className={
                    row.unread ? 'shrink-0 text-primary' : 'shrink-0 text-on-surface-variant'
                  }
                />
              }
              label={
                <Row as="span" gap="xs">
                  {row.unread && <span className="sr-only">Unread</span>}
                  <span className={row.unread ? 'truncate font-semibold' : 'truncate'}>
                    <Masked text={row.subject || '(No subject)'} />
                  </span>
                  {row.count !== undefined && row.count > 1 && (
                    <span className="shrink-0 text-xs text-on-surface-variant">
                      {row.count}
                      <span className="sr-only"> messages</span>
                    </span>
                  )}
                  {row.pinned && (
                    <Pin size={13} aria-label="Pinned" className="shrink-0 text-primary" />
                  )}
                  {row.muted && (
                    <VolumeX
                      size={13}
                      aria-label="Muted"
                      className="shrink-0 text-on-surface-variant"
                    />
                  )}
                  {date && (
                    <time
                      dateTime={date.toISOString()}
                      {...tooltipText(fullTime(ms))}
                      className="ml-auto shrink-0 text-xs text-on-surface-variant"
                    >
                      {formatStamp(
                        ms,
                        date.toDateString() === new Date(now).toDateString() ? 't' : 'd',
                        now
                      )}
                    </time>
                  )}
                </Row>
              }
              description={
                <Stack as="span" gap="3xs">
                  {row.people.length > 0 && (
                    <span className="truncate font-medium text-on-surface">
                      {row.people.map((person, index) => (
                        <span key={person}>
                          {index > 0 ? ', ' : ''}
                          <Name of={personCalled(person)} />
                        </span>
                      ))}
                    </span>
                  )}
                  {row.request && <span className="sr-only">Request</span>}
                  <span className="truncate">
                    <Masked text={row.snippet} />
                  </span>
                </Stack>
              }
              onClick={() => onOpen(row.cid)}
            />
          </li>
        )
      })}
    </Stack>
  )
}

export const rowFromConversation = (conversation: ConversationView): LetterRow => {
  const last = conversation.nodes.at(-1)
  return {
    cid: conversation.cid,
    subject: conversation.subject,
    snippet: last?.body.slice(0, 140) ?? '',
    people: conversation.participants,
    unread: conversation.nodes.some(x => !x.read),
    lastAt: last?.at ?? 0,
    request: conversation.nodes.some(x => x.request),
    count: conversation.nodes.length,
  }
}
