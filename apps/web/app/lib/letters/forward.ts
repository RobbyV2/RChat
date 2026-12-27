import type { LetterDraft, LetterNode } from './types'
import { checkAttachments } from './attachments'

/** Keep the forward composer separate from the recipient's address book and reply context. */
export interface ForwardQuote {
  source: string
  author: string
  subject: string
  body: string
  ts: number
  files?: import('./mixed_files').SignedFile[]
  file_start?: number
}

export interface ForwardSelection {
  cid: string
  quotes: ForwardQuote[]
  includeFiles?: boolean
}

export function canForward(node: LetterNode) {
  // A snapshot never copies nested snapshots. A forward without a cover
  // message would therefore create an empty quote.
  return (
    node.opened === undefined &&
    !node.hidden &&
    !node.removed &&
    !node.request &&
    (!node.snapshots?.length || !!node.body.trim())
  )
}

// Walk one branch only. A missing or withheld ancestor cuts off everything above it.
export function selectForward(
  cid: string,
  nodes: readonly LetterNode[],
  selected: string
): ForwardSelection | null {
  const visible = new Map(nodes.map(node => [node.id, node]))
  const quotes: ForwardQuote[] = []
  let node = visible.get(selected)
  while (node && canForward(node)) {
    const { id, author, subject, body, at, parent } = node
    quotes.push({ source: id, author, subject, body, ts: at, files: node.mixedFiles })
    visible.delete(id)
    node = parent ? visible.get(parent) : undefined
  }
  return quotes.length ? { cid, quotes: quotes.reverse() } : null
}

export function selectedQuotes(
  snapshot: ForwardSelection,
  includeEarlier: boolean,
  skipped: ReadonlySet<string>
) {
  if (!includeEarlier) return snapshot.quotes.slice(-1)
  return snapshot.quotes.filter(
    (q, index, all) => index === all.length - 1 || !skipped.has(q.source)
  )
}

export function forwardSubject(subject: string) {
  const marked = /^fwd:/i.test(subject) ? subject : 'Fwd: ' + subject
  return Array.from(marked).length <= 200 ? marked : subject
}

export function forwardInput(source: ForwardSelection, draft: LetterDraft) {
  if (draft.parent || draft.cid || draft.sealed || !source.quotes.length)
    throw new Error('Forward this message as a new plain letter.')
  if (source.quotes.length > 200) throw new Error('Forward up to 200 messages at a time.')
  if (source.includeFiles) checkAttachments(source.quotes.flatMap(q => q.files ?? []))
  const { to, cc, bcc, subject, body } = draft
  return {
    items: source.quotes.map(quote => ({ cid: source.cid, id: quote.source })),
    history: false,
    files: !!source.includeFiles,
    to,
    cc,
    bcc,
    subject,
    body,
  }
}
