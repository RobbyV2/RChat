import type { ConversationView, LetterDraft } from './types'
import { ask, ops, type Ask } from '../asks'
import type { LetterMessage, LetterSummary, LetterThread, CreatedLetter } from '../api/gen'

export type RemoteLetterSummary = LetterSummary
export type RemoteLetterMessage = LetterMessage
export type RemoteLetterThread = LetterThread
type SentLetter = Pick<CreatedLetter, 'cid' | 'id'> &
  Partial<Pick<CreatedLetter, 'local' | 'remote'>>

export const LETTER_PAGE_SIZE = 50

export interface LettersService {
  list(folder?: string, offset?: number, signal?: AbortSignal): Promise<RemoteLetterSummary[]>
  get(cid: string, signal?: AbortSignal): Promise<RemoteLetterThread>
  create(draft: LetterDraft): Promise<SentLetter>
  reply(cid: string, draft: LetterDraft): Promise<SentLetter>
  /** Lifecycle operations are optional while talking to an older 0.8 server. */
  markRead?(cid: string): Promise<void>
  accept?(cid: string): Promise<void>
  ignore?(cid: string): Promise<void>
  archive?(cid: string): Promise<void>
  trash?(cid: string): Promise<void>
  restore?(cid: string): Promise<void>
  pin?(cid: string, value?: boolean): Promise<void>
  mute?(cid: string, value?: boolean): Promise<void>
  leave?(cid: string): Promise<void>
  rejoin?(cid: string): Promise<void>
}

export const lettersService = (send: <T>(request: Ask<T>) => Promise<T>): LettersService => {
  const lifecycle = (op: typeof ops.letters_archive) => async (cid: string) => {
    await send(ask.call(op, { path: { cid } }))
  }
  const toggle =
    (op: typeof ops.letters_pin) =>
    async (cid: string, value = true) => {
      await send(ask.call(op, { path: { cid }, body: { value } }))
    }
  return {
    list: (folder, offset = 0, signal) =>
      send(
        ask.call(ops.letters_list, { query: { folder, offset, limit: LETTER_PAGE_SIZE }, signal })
      ),
    get: (cid, signal) => send(ask.call(ops.letters_get, { path: { cid }, signal })),
    create: draft => send(ask.call(ops.letters_create, { body: draft })),
    reply: (cid, draft) => {
      if (!draft.parent) throw new Error('A reply needs its parent message.')
      return send(
        ask.call(ops.letters_reply, {
          path: { cid },
          body: { ...draft, parent: draft.parent },
        })
      )
    },
    markRead: lifecycle(ops.letters_mark_read),
    accept: lifecycle(ops.letters_accept),
    ignore: lifecycle(ops.letters_ignore),
    archive: lifecycle(ops.letters_archive),
    trash: lifecycle(ops.letters_trash),
    restore: lifecycle(ops.letters_restore),
    pin: toggle(ops.letters_pin),
    mute: toggle(ops.letters_mute),
    leave: lifecycle(ops.letters_leave),
    rejoin: lifecycle(ops.letters_rejoin),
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
    const seen = new Set<string>()
    while (current && !seen.has(current)) {
      seen.add(current)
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
  const addresses = (message: RemoteLetterMessage) =>
    new Set([message.author, ...message.to, ...message.cc])
  const nodes = messages.map(message => {
    const parent = message.parent ? byId.get(message.parent) : undefined
    const before = parent && addresses(parent)
    const current = addresses(message)
    participants.add(message.author)
    message.to.forEach(person => participants.add(person))
    message.cc.forEach(person => participants.add(person))
    return {
      id: message.id,
      parent: message.parent,
      author: message.author,
      to: [...message.to],
      cc: [...message.cc],
      // 'from' is the sender, including on a blind copy. The server never sends the envelope.
      bcc: null,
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
      added: before ? [...current].filter(person => !before.has(person)) : [],
      dropped: before ? [...before].filter(person => !current.has(person)) : [],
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
    youLeft: thread.left ?? false,
  }
}
