import { replyDraft, sharedPath, type ReplyDraft } from './compose'
import { conversationView } from './view'
import type { Addr, Cid, LetterDraft, LetterMessage, StoredMailbox, Via } from './types'
import { emptyMailbox } from './types'

export interface SendResult {
  message: LetterMessage
  cid: Cid
  recipients: Addr[]
  shared: string[]
}

const norm = (addr: Addr) => addr.trim().toLowerCase()
const unique = (values: readonly Addr[]) => [...new Set(values.map(norm))].filter(Boolean)

export class LetterMailbox {
  readonly data: StoredMailbox
  private clock = 0

  constructor(data: StoredMailbox = emptyMailbox()) {
    this.data = data
    for (const message of data.messages.values()) this.clock = Math.max(this.clock, message.at)
  }

  private id(prefix: 'm' | 'c') {
    return `${prefix}${this.data.next++}`
  }

  private hold(
    user: Addr,
    message: LetterMessage,
    via: Via,
    sharedBy: Addr | null,
    request = false
  ) {
    const actor = norm(user)
    let holdings = this.data.holdings.get(actor)
    if (!holdings) this.data.holdings.set(actor, (holdings = new Map()))
    if (holdings.has(message.id)) return
    holdings.set(message.id, {
      id: message.id,
      cid: message.cid,
      via,
      sharedBy,
      read: actor === norm(message.author),
      request,
      hidden: false,
    })
    let threads = this.data.threads.get(actor)
    if (!threads) this.data.threads.set(actor, (threads = new Map()))
    const existing = threads.get(message.cid)
    if (!existing)
      threads.set(message.cid, {
        cid: message.cid,
        folder: request ? 'requests' : 'inbox',
        left: false,
      })
    else if (existing.folder === 'trash' || existing.folder === 'requests')
      existing.folder = 'inbox'
  }

  private path(actor: Addr, parent: string) {
    return sharedPath(this.data, norm(actor), parent)
  }

  send(author: Addr, draft: LetterDraft): SendResult {
    const actor = norm(author)
    const to = unique(draft.to).filter(x => x !== actor)
    const cc = unique(draft.cc).filter(x => x !== actor && !to.includes(x))
    const bcc = unique(draft.bcc).filter(x => x !== actor && !to.includes(x) && !cc.includes(x))
    const recipients = [...to, ...cc, ...bcc]
    if (!recipients.length) throw new Error('A letter needs at least one recipient.')
    const parent = draft.parent ? this.data.messages.get(draft.parent) : undefined
    if (draft.parent && !this.data.holdings.get(actor)?.has(draft.parent))
      throw new Error('You do not have that message.')
    const cid = parent?.cid ?? draft.cid ?? this.id('c')
    const message: LetterMessage = {
      id: this.id('m'),
      cid,
      parent: parent?.id ?? null,
      author: actor,
      to,
      cc,
      subject: draft.subject.trim(),
      body: draft.body,
      at: ++this.clock,
    }
    this.data.messages.set(message.id, message)
    if (bcc.length) this.data.bcc.set(message.id, bcc)
    const path = parent ? this.path(actor, parent.id) : []
    this.hold(actor, message, 'author', null)
    for (const recipient of recipients) {
      const via: Via = to.includes(recipient) ? 'to' : cc.includes(recipient) ? 'cc' : 'bcc'
      for (const ancestor of path)
        this.hold(recipient, this.data.messages.get(ancestor)!, 'chain', actor)
      this.hold(recipient, message, via, null)
    }
    return { message, cid, recipients, shared: path }
  }

  reply(
    author: Addr,
    parent: string,
    mode: 'reply' | 'all' = 'all',
    options?: Partial<LetterDraft>
  ): SendResult {
    const actor = norm(author)
    const message = this.data.messages.get(parent)
    const holding = this.data.holdings.get(actor)?.get(parent)
    if (!message || !holding) throw new Error('You do not have that message.')
    const context = replyDraft(
      {
        actor,
        parent: message,
        holding,
        threadLeft: this.data.threads.get(actor)?.get(message.cid)?.left ?? false,
        actorBcc: this.data.bcc.get(parent),
      },
      mode
    )
    if (context.dropped.length)
      throw new Error(
        `Some recipients were dropped: ${context.dropped.map(x => x.addr).join(', ')}`
      )
    return this.send(actor, {
      ...context,
      ...options,
      to: options?.to ?? context.to,
      cc: options?.cc ?? context.cc,
      bcc: options?.bcc ?? context.bcc,
      subject: options?.subject ?? context.subject,
      body: options?.body ?? '',
      parent,
      cid: message.cid,
    })
  }

  markRead(actor: Addr, id: string) {
    const holding = this.data.holdings.get(norm(actor))?.get(id)
    if (holding) holding.read = true
  }

  view(actor: Addr, cid: string) {
    return conversationView(this.data, norm(actor), cid)
  }

  replyDraft(actor: Addr, parent: string, mode: 'reply' | 'all' = 'all'): ReplyDraft {
    const message = this.data.messages.get(parent)
    const holding = this.data.holdings.get(norm(actor))?.get(parent)
    if (!message || !holding) throw new Error('You do not have that message.')
    return replyDraft(
      {
        actor: norm(actor),
        parent: message,
        holding,
        threadLeft: false,
        actorBcc: this.data.bcc.get(parent),
      },
      mode
    )
  }
}
