'use client'

import { Mail, MailOpen } from 'lucide-react'
import { ListRow } from '../controls'
import { Stack, Surface } from '../layout'
import { Name } from '../name'
import { personCalled } from '../../lib/names'
import type { ConversationView } from '../../lib/letters/types'

export interface LetterRow {
  cid: string
  subject: string
  snippet: string
  people: string[]
  unread: boolean
  lastAt: number
  request?: boolean
}

export function LetterList({
  rows,
  onOpen,
}: {
  rows: readonly LetterRow[]
  onOpen: (cid: string) => void
}) {
  if (!rows.length)
    return (
      <Surface tone="plain" pad="xl" align="center">
        <span className="text-on-surface-variant">No letters yet.</span>
      </Surface>
    )
  return (
    <Stack gap="2xs">
      {rows.map(row => (
        <ListRow
          key={row.cid}
          variant="card"
          icon={row.unread ? Mail : MailOpen}
          label={row.subject || '(No subject)'}
          description={
            <>
              <span>
                {row.people.map((person, index) => (
                  <span key={person}>
                    {index > 0 ? ', ' : ''}
                    <Name of={personCalled(person)} />
                  </span>
                ))}
              </span>
              <span>{row.snippet}</span>
            </>
          }
          trailing={
            row.request ? (
              <span className="shrink-0 text-xs font-medium text-secondary">Request</span>
            ) : undefined
          }
          onClick={() => onOpen(row.cid)}
        />
      ))}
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
  }
}
