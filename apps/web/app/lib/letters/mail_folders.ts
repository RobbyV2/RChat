import { rowAfter, rowKeyAct } from '../row_keys'

export const FOLDERS = {
  inbox: { label: 'Inbox', empty: 'No letters yet. Choose New letter to start a conversation.' },
  sent: { label: 'Sent', empty: 'Letters you send will appear here.' },
  requests: { label: 'Requests', empty: 'No requests to review.' },
  snoozed: { label: 'Snoozed', empty: 'No snoozed letters.' },
  archive: { label: 'Archive', empty: 'Your archived letters will appear here.' },
  trash: { label: 'Trash', empty: 'Trash is empty.' },
} as const

export type Folder = keyof typeof FOLDERS

export interface LetterRow {
  cid: string
  // Sent spans several folders. The recipient's own copy determines its actions.
  folder?: string
  left?: boolean
  subject: string
  snippet: string
  people: string[]
  unread: boolean
  lastAt: number
  request?: boolean
  count?: number
  pinned?: boolean
  muted?: boolean
  hasFiles?: boolean
  snoozeUntil?: number | null
  followUpAt?: number | null
  labels?: readonly string[]
}

export const FILTERS = {
  all: 'All letters',
  unread: 'Unread',
  pinned: 'Pinned',
  attachments: 'Has attachments',
  'follow-up': 'Follow up',
} as const

export type MailFilter = keyof typeof FILTERS

const normalize = (value: string) => value.normalize('NFKD').toLowerCase().replace(/\p{M}/gu, '')

// Search just this recipient's loaded summaries. Never open a conversation,
// dereference a blind address or request an attachment to evaluate a filter.
export function filterRows(
  rows: readonly LetterRow[],
  query: string,
  filter: MailFilter = 'all'
): LetterRow[] {
  const terms = normalize(query).split(/\s+/u).filter(Boolean)
  return rows.filter(row => {
    if (filter === 'unread' && !row.unread) return false
    if (filter === 'pinned' && !row.pinned) return false
    if (filter === 'attachments' && !row.hasFiles) return false
    if (filter === 'follow-up' && row.followUpAt == null) return false
    if (!terms.length) return true
    const text = normalize(
      [
        row.subject,
        row.snippet,
        ...row.people.filter(p => !/^(?:p2p~|blind:)/i.test(p)),
        ...(row.labels ?? []),
      ].join('\n')
    )
    return terms.every(term => text.includes(term))
  })
}

export function nextLetter(
  key: Pick<KeyboardEvent, 'key' | 'ctrlKey' | 'metaKey' | 'altKey' | 'shiftKey'>,
  at: number,
  count: number,
  page: number
) {
  if (key.altKey || key.metaKey || key.ctrlKey || key.shiftKey || count < 1) return null
  if (key.key === 'j' || key.key === 'k')
    return rowAfter(at, count, key.key === 'j' ? 'down' : 'up', page)
  const action = rowKeyAct(key)
  return action?.kind === 'move' ? rowAfter(at, count, action.to, page) : null
}
