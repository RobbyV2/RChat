import { addressKey } from './address'
import type { Addr, LetterMessage, ConversationView, LetterNode, StoredMailbox, Via } from './types'

const cmp = (messages: Map<string, LetterMessage>) => (a: string, b: string) => {
  const x = messages.get(a)!
  const y = messages.get(b)!
  return x.at - y.at || (x.id < y.id ? -1 : x.id > y.id ? 1 : 0)
}

const visibleBcc = (mailbox: StoredMailbox, actor: Addr, message: LetterMessage, via: Via) => {
  const envelope = mailbox.bcc.get(message.id) ?? []
  if (addressKey(message.author) === addressKey(actor)) return [...envelope]
  return via === 'bcc' ? [addressKey(actor)] : null
}

const people = (mailbox: StoredMailbox, actor: Addr, message: LetterMessage, via: Via) =>
  new Set([
    message.author,
    ...message.to,
    ...message.cc,
    ...(visibleBcc(mailbox, actor, message, via) ?? []),
  ])

// Only walk messages in this reader's projection. A missing or hidden ancestor
// starts a new branch. Compute positions while building the visible paths.
type Link = { parent?: string | null }
export function letterPath(id: string, read: (key: string) => Link | undefined) {
  const seen = new Set<string>()
  let current: string | null | undefined = id
  while (current && !seen.has(current)) {
    const message = read(current)
    if (!message) break
    seen.add(current)
    current = message.parent
  }
  return [...seen].reverse()
}

export function letterBranches(byId: ReadonlyMap<string, Link>) {
  const roots: string[] = []
  const parents = new Set<string>()
  for (const [id, { parent }] of byId) {
    if (parent && byId.has(parent)) parents.add(parent)
    else roots.push(id)
  }
  const leaves = [...byId.keys()].filter(id => !parents.has(id))
  const positions = new Map<string, { depth: number; branch: number }>()
  const branches = leaves.map((leaf, branch) => {
    const path = letterPath(leaf, id => byId.get(id))
    path.forEach((id, depth) => {
      if (!positions.has(id)) positions.set(id, { depth, branch })
    })
    return path
  })
  const position = (id: string) => positions.get(id) ?? { depth: 0, branch: 0 }
  return { roots, leaves, branches, position }
}

export const conversationView = (
  mailbox: StoredMailbox,
  actor: Addr,
  cid: string
): ConversationView | null => {
  const user = addressKey(actor)
  const holdings = mailbox.holdings.get(user)
  const thread = mailbox.threads.get(user)?.get(cid)
  if (!holdings || !thread) return null
  const ids = [...holdings.values()]
    .filter(h => h.cid === cid && !h.hidden && mailbox.messages.has(h.id))
    .map(h => h.id)
    .sort(cmp(mailbox.messages))
  const visible = new Map(ids.map(id => [id, mailbox.messages.get(id)!]))
  const { roots, leaves, branches, position } = letterBranches(visible)
  const nodes = ids.map((id): LetterNode => {
    const message = mailbox.messages.get(id)!
    const holding = holdings.get(id)!
    const parent = message.parent ? visible.get(message.parent) : undefined
    const parentHolding = message.parent ? holdings.get(message.parent) : undefined
    const currentPeople = people(mailbox, user, message, holding.via)
    const previousPeople =
      parent && parentHolding ? people(mailbox, user, parent, parentHolding.via) : null
    return {
      id,
      parent: message.parent,
      author: message.author,
      to: [...message.to],
      cc: [...message.cc],
      bcc: visibleBcc(mailbox, user, message, holding.via),
      subject: message.subject,
      body: message.body,
      at: message.at,
      via: holding.via,
      sharedBy: holding.sharedBy,
      read: holding.read,
      request: holding.request,
      hidden: holding.hidden,
      ...position(id),
      added: previousPeople ? [...currentPeople].filter(x => !previousPeople.has(x)).sort() : [],
      dropped: previousPeople ? [...previousPeople].filter(x => !currentPeople.has(x)).sort() : [],
    }
  })
  const participants = new Set<Addr>()
  nodes.forEach(node => {
    participants.add(node.author)
    node.to.forEach(x => participants.add(x))
    node.cc.forEach(x => participants.add(x))
    node.bcc?.forEach(x => participants.add(x))
  })
  return {
    cid,
    subject: nodes[0]?.subject ?? '',
    nodes,
    roots,
    leaves,
    branches,
    participants: [...participants].sort(),
    youLeft: thread.left,
  }
}

export const recipientsVisibleTo = (mailbox: StoredMailbox, actor: Addr, id: string): Addr[] => {
  const message = mailbox.messages.get(id)
  const holding = mailbox.holdings.get(addressKey(actor))?.get(id)
  if (!message || !holding || holding.hidden) return []
  return [...people(mailbox, addressKey(actor), message, holding.via)].sort()
}
