import type { Addr, LetterMessage, ConversationView, LetterNode, StoredMailbox, Via } from './types'

const cmp = (messages: Map<string, LetterMessage>) => (a: string, b: string) => {
  const x = messages.get(a)!
  const y = messages.get(b)!
  return x.at - y.at || (x.id < y.id ? -1 : x.id > y.id ? 1 : 0)
}

const visibleBcc = (mailbox: StoredMailbox, actor: Addr, message: LetterMessage, via: Via) => {
  const envelope = mailbox.bcc.get(message.id) ?? []
  if (message.author.toLowerCase() === actor.toLowerCase()) return [...envelope]
  return via === 'bcc' ? [actor.toLowerCase()] : null
}

const people = (mailbox: StoredMailbox, actor: Addr, message: LetterMessage, via: Via) =>
  new Set([
    message.author,
    ...message.to,
    ...message.cc,
    ...(visibleBcc(mailbox, actor, message, via) ?? []),
  ])

export const conversationView = (
  mailbox: StoredMailbox,
  actor: Addr,
  cid: string
): ConversationView | null => {
  const user = actor.toLowerCase()
  const holdings = mailbox.holdings.get(user)
  const thread = mailbox.threads.get(user)?.get(cid)
  if (!holdings || !thread) return null
  const ids = [...holdings.values()]
    .filter(h => h.cid === cid && !h.hidden && mailbox.messages.has(h.id))
    .map(h => h.id)
    .sort(cmp(mailbox.messages))
  const held = new Set(ids)
  const children = new Map<string, string[]>()
  for (const id of ids) {
    const parent = mailbox.messages.get(id)!.parent
    if (parent && held.has(parent)) children.set(parent, [...(children.get(parent) ?? []), id])
  }
  const roots = ids.filter(id => {
    const parent = mailbox.messages.get(id)!.parent
    return !parent || !held.has(parent)
  })
  const leaves = ids.filter(id => !children.get(id)?.length)
  const path = (leaf: string): string[] => {
    const out: string[] = []
    let current: string | null = leaf
    while (current && held.has(current)) {
      out.push(current)
      current = mailbox.messages.get(current)!.parent
    }
    return out.reverse()
  }
  const branches = leaves.map(path)
  const branchOf = new Map<string, number>()
  branches.forEach((branch, index) =>
    branch.forEach(id => branchOf.has(id) || branchOf.set(id, index))
  )
  const nodes = ids.map((id): LetterNode => {
    const message = mailbox.messages.get(id)!
    const holding = holdings.get(id)!
    const parent = message.parent ? mailbox.messages.get(message.parent) : undefined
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
      depth: path(id).length - 1,
      branch: branchOf.get(id) ?? 0,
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
  const holding = mailbox.holdings.get(actor.toLowerCase())?.get(id)
  if (!message || !holding) return []
  return [...people(mailbox, actor.toLowerCase(), message, holding.via)].sort()
}
