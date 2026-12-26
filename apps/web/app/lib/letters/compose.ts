import type { Addr, LetterDraft, LetterMessage, LetterNode, StoredMailbox, Via } from './types'
import { displayQualified } from '../qualified'
import { letterHost } from './address'

export type ReplyMode = 'reply' | 'all'
export type Warning = 'bcc' | 'not_recipient' | 'dropped'
export type DropReason = 'left' | 'blocked' | 'unreachable'
export interface Dropped {
  addr: Addr
  reason: DropReason
}

export interface ReplyContext {
  actor: Addr
  parent: LetterMessage
  holding: { via: Via }
  threadLeft: boolean
  blocked?: ReadonlySet<Addr>
  left?: ReadonlySet<Addr>
  reachable?: (addr: Addr) => boolean
  actorBcc?: Addr[]
}

export interface ReplyDraft extends LetterDraft {
  warnings: Warning[]
  dropped: Dropped[]
  offerBcc: Addr[]
  fellBack: boolean
}

const unique = (values: readonly Addr[], drop: ReadonlySet<Addr> = new Set()) => {
  const out: Addr[] = []
  const seen = new Set<Addr>()
  for (const value of values) {
    const addr = value.trim().toLowerCase()
    if (!addr || seen.has(addr) || drop.has(addr)) continue
    seen.add(addr)
    out.push(addr)
  }
  return out
}

const dropReason = (ctx: ReplyContext, addr: Addr): DropReason | null => {
  if (ctx.left?.has(addr)) return 'left'
  if (ctx.blocked?.has(addr)) return 'blocked'
  if (ctx.reachable && !ctx.reachable(addr)) return 'unreachable'
  return null
}

// Reply all is intentionally recipient scoped. BCC recipients fall back to Reply so the
// default action cannot reveal a private envelope to someone who was not shown it.
export const replyDraft = (ctx: ReplyContext, mode: ReplyMode = 'all'): ReplyDraft => {
  const actor = ctx.actor.toLowerCase()
  const own = ctx.parent.author.toLowerCase() === actor
  const bccOnly = ctx.holding.via === 'bcc'
  const chainOnly = ctx.holding.via === 'chain'
  const warnings: Warning[] = []
  let effective = mode
  let fellBack = false
  if (mode === 'all' && bccOnly) {
    effective = 'reply'
    fellBack = true
    warnings.push('bcc')
  }
  if (mode === 'all' && chainOnly) warnings.push('not_recipient')
  const to = own
    ? ctx.parent.to
    : effective === 'all'
      ? [ctx.parent.author, ...ctx.parent.to]
      : [ctx.parent.author]
  const cc = own
    ? effective === 'all'
      ? ctx.parent.cc
      : []
    : effective === 'all'
      ? ctx.parent.cc
      : []
  const dropped: Dropped[] = []
  const keep = (addr: Addr) => {
    const reason = dropReason(ctx, addr)
    if (reason) dropped.push({ addr, reason })
    return !reason
  }
  const dedupedTo = unique(to, new Set([actor])).filter(keep)
  const dedupedCc = unique(cc, new Set([actor, ...dedupedTo])).filter(keep)
  if (dropped.length) warnings.push('dropped')
  return {
    to: dedupedTo,
    cc: dedupedCc,
    bcc: [],
    subject: ctx.parent.subject,
    body: '',
    parent: ctx.parent.id,
    cid: ctx.parent.cid,
    warnings,
    dropped,
    offerBcc: own ? [...(ctx.actorBcc ?? [])] : [],
    fellBack,
  }
}

export const getsChain = (
  parent: Pick<LetterMessage, 'author' | 'to' | 'cc'>,
  actor: Addr,
  draft: Pick<LetterDraft, 'to' | 'cc' | 'bcc'>
): Addr[] => {
  const already = new Set([parent.author, ...parent.to, ...parent.cc].map(x => x.toLowerCase()))
  return unique([...draft.to, ...draft.cc, ...draft.bcc], new Set([actor.toLowerCase()])).filter(
    x => !already.has(x)
  )
}

// The hosted projection can mix bare and locally qualified usernames on the same letter.
// Resolve both forms before removing the current account from Reply all.
export const hostedReply = (
  home: string,
  account: string,
  cid: string,
  node: LetterNode,
  mode: ReplyMode
) => {
  const host = letterHost(home)
  const local = (person: string) => displayQualified(person, host)
  return replyDraft(
    {
      actor: local(account),
      parent: {
        ...node,
        cid,
        author: local(node.author),
        to: node.to.map(local),
        cc: node.cc.map(local),
      },
      holding: node,
      threadLeft: false,
    },
    mode
  )
}

const pathOf = (mailbox: StoredMailbox, actor: Addr, id: string): string[] => {
  const own = mailbox.holdings.get(actor.toLowerCase()) ?? new Map()
  const out: string[] = []
  let current: string | null = id
  while (current && own.has(current)) {
    out.push(current)
    current = mailbox.messages.get(current)?.parent ?? null
  }
  return out.reverse()
}

export const sharedPath = (mailbox: StoredMailbox, actor: Addr, parent: string): string[] =>
  pathOf(mailbox, actor.toLowerCase(), parent)
