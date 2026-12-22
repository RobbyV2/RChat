import type { ConversationView, LetterDraft } from './types'
import { ask, ops, type Ask } from '../asks'

export interface RemoteLetterSummary {
  cid: string
  subject: string
  snippet: string
  last_at: number
  unread: boolean
  count: number
  folder: string
}

export interface RemoteLetterMessage {
  id: string
  cid: string
  parent: string | null
  author: string
  to: string[]
  cc: string[]
  subject: string
  body: string | null
  ts: number
  reasons: string
  from: string
  read: boolean
  hidden: boolean
  request: boolean
}

export interface RemoteLetterThread {
  cid: string
  subject: string
  folder: string
  pinned: boolean
  muted: boolean
  unread: number
  messages: RemoteLetterMessage[]
}

export interface LettersService {
  list(folder?: string): Promise<RemoteLetterSummary[]>
  get(cid: string): Promise<RemoteLetterThread>
  create(draft: LetterDraft): Promise<{ cid: string; id: string }>
  reply(cid: string, draft: LetterDraft): Promise<{ cid: string; id: string }>
  /** Lifecycle operations are optional while talking to an older 0.8 server. */
  markRead?(cid: string): Promise<void>
  accept?(cid: string): Promise<void>
  ignore?(cid: string): Promise<void>
  archive?(cid: string): Promise<void>
  trash?(cid: string): Promise<void>
  restore?(cid: string): Promise<void>
  pin?(cid: string): Promise<void>
  mute?(cid: string): Promise<void>
  leave?(cid: string): Promise<void>
  rejoin?(cid: string): Promise<void>
}

const optionalCall = <T>(
  send: <U>(request: Ask<U>) => Promise<U>,
  name: string,
  args: unknown
): Promise<T> => {
  const operation = (ops as unknown as Record<string, unknown>)[name]
  if (!operation) return Promise.reject(new Error('This Letters action needs a newer server.'))
  return send(ask.call(operation as never, args as never) as Ask<T>)
}

export const lettersService = (send: <T>(request: Ask<T>) => Promise<T>): LettersService => {
  const lifecycle = (name: string) => (cid: string) =>
    optionalCall<{ ok?: boolean }>(send, name, { path: { cid } }).then(() => undefined)
  return {
    list: folder =>
      send(ask.call(ops.letters_list, { query: { folder, limit: 50 } })) as Promise<
        RemoteLetterSummary[]
      >,
    get: cid => send(ask.call(ops.letters_get, { path: { cid } })) as Promise<RemoteLetterThread>,
    create: draft =>
      send(ask.call(ops.letters_create, { body: draft })) as Promise<{ cid: string; id: string }>,
    reply: (cid, draft) => {
      if (!draft.parent) throw new Error('A reply needs its parent message.')
      return send(
        ask.call(ops.letters_reply, {
          path: { cid },
          body: draft as LetterDraft & { parent: string },
        })
      ) as Promise<{ cid: string; id: string }>
    },
    markRead: lifecycle('letters_mark_read'),
    accept: lifecycle('letters_accept'),
    ignore: lifecycle('letters_ignore'),
    archive: lifecycle('letters_archive'),
    trash: lifecycle('letters_trash'),
    restore: lifecycle('letters_restore'),
    pin: lifecycle('letters_pin'),
    mute: lifecycle('letters_mute'),
    leave: lifecycle('letters_leave'),
    rejoin: lifecycle('letters_rejoin'),
  }
}

const reasonsToVia = (reasons: string): 'author' | 'to' | 'cc' | 'bcc' | 'chain' => {
  const value = reasons.toLowerCase()
  if (value.includes('bcc')) return 'bcc'
  if (value.includes('cc')) return 'cc'
  if (value.includes('chain') || value.includes('shared')) return 'chain'
  if (value.includes('author') || value.includes('sender')) return 'author'
  return 'to'
}

/** Convert the recipient-scoped REST shape into the UI's branch-aware view shape. */
export const threadView = (thread: RemoteLetterThread): ConversationView => {
  const messages = thread.messages.filter(message => !message.hidden)
  const byId = new Map(messages.map(message => [message.id, message]))
  const children = new Map<string, string[]>()
  for (const message of messages) {
    if (message.parent && byId.has(message.parent))
      children.set(message.parent, [...(children.get(message.parent) ?? []), message.id])
  }
  const roots = messages
    .filter(message => !message.parent || !byId.has(message.parent))
    .map(message => message.id)
  const leaves = messages
    .filter(message => !children.get(message.id)?.length)
    .map(message => message.id)
  const path = (leaf: string) => {
    const out: string[] = []
    let current: string | null = leaf
    while (current) {
      const message = byId.get(current)
      if (!message) break
      out.push(current)
      current = message.parent && byId.has(message.parent) ? message.parent : null
    }
    return out.reverse()
  }
  const branches = leaves.map(path)
  const branchOf = new Map<string, number>()
  branches.forEach((branch, index) =>
    branch.forEach(id => {
      if (!branchOf.has(id)) branchOf.set(id, index)
    })
  )
  const participants = new Set<string>()
  const nodes = messages.map(message => {
    participants.add(message.author)
    message.to.forEach(person => participants.add(person))
    message.cc.forEach(person => participants.add(person))
    return {
      id: message.id,
      parent: message.parent,
      author: message.author,
      to: [...message.to],
      cc: [...message.cc],
      bcc: reasonsToVia(message.reasons) === 'bcc' ? [message.from] : null,
      subject: message.subject,
      body: message.body ?? '[This message is no longer available.]',
      at: message.ts,
      via: reasonsToVia(message.reasons),
      sharedBy: null,
      read: message.read,
      request: message.request,
      hidden: message.hidden,
      depth: path(message.id).length - 1,
      branch: branchOf.get(message.id) ?? 0,
      added: [],
      dropped: [],
    }
  })
  return {
    cid: thread.cid,
    subject: thread.subject,
    nodes,
    roots,
    leaves,
    branches,
    participants: [...participants].sort(),
    youLeft: thread.folder === 'trash',
  }
}
