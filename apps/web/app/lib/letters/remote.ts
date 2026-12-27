import { letterBranches } from './view'
import { forwardInput, type ForwardSelection } from './forward'
import type { Opened } from './seal_chain'
import type { SealedMail } from './sealed_mail'
import type { ConversationView, LetterDraft } from './types'
import type { LetterRuleSource } from './rules'
import { randomHex } from '../bytes'
import { ask, ops, type Ask } from '../asks'
import type {
  LetterMessage,
  LetterSummary,
  LetterThread,
  CreatedLetter,
  DraftView,
} from '../api/gen'

export type RemoteLetterSummary = LetterSummary
export type RemoteLetterMessage = LetterMessage
export type RemoteLetterThread = LetterThread & { opened?: ReadonlyMap<string, Opened> }
type SentLetter = Pick<CreatedLetter, 'cid' | 'id'> &
  Partial<Pick<CreatedLetter, 'local' | 'remote'>>

export type LetterTimer = 'snooze_until' | 'follow_up_at'
type DraftRevision = { id: string; updated_at?: number }
const accountRecipients = (draft: LetterDraft) => {
  if ([...draft.to, ...draft.cc, ...draft.bcc].some(a => /^(p2p[:~]|blind:)/i.test(a.trim())))
    throw new Error('Peer recipients require a verified carrier.')
}
export const LETTER_PAGE_SIZE = 50

export interface LettersService {
  rules?: LetterRuleSource
  list(folder?: string, offset?: number, signal?: AbortSignal): Promise<RemoteLetterSummary[]>
  get(cid: string, signal?: AbortSignal): Promise<RemoteLetterThread>
  create(draft: LetterDraft): Promise<SentLetter>
  forward?(selection: ForwardSelection, draft: LetterDraft): Promise<SentLetter>
  schedule?(draft: LetterDraft, sendAt: number, prior?: DraftRevision): Promise<void>
  scheduled?(signal: AbortSignal): Promise<DraftView[]>
  cancelScheduled?(draft: DraftView): Promise<void>
  reply(cid: string, draft: LetterDraft): Promise<SentLetter>
  /** Lifecycle operations are optional while talking to an older 0.8 server. */
  timer?(cid: string, field: LetterTimer, seconds: number | null): Promise<void>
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
  sealed?: SealedMail
}

export const lettersService = (
  send: <T>(request: Ask<T>) => Promise<T>,
  sealed?: SealedMail
): LettersService => {
  const lifecycle = (op: typeof ops.letters_archive) => async (cid: string) => {
    await send(ask.call(op, { path: { cid } }))
  }
  const toggle =
    (op: typeof ops.letters_pin) =>
    async (cid: string, value = true) => {
      await send(ask.call(op, { path: { cid }, body: { value } }))
    }
  return {
    rules: {
      read: async signal => (await send(ask.call(ops.letters_rules, { signal }))).rules,
      save: async rules => {
        await send(ask.call(ops.letters_rules_save, { body: { rules } }))
      },
    },
    list: (folder, offset = 0, signal) =>
      send(
        ask.call(ops.letters_list, { query: { folder, offset, limit: LETTER_PAGE_SIZE }, signal })
      ),
    get: (cid, signal) => send(ask.call(ops.letters_get, { path: { cid }, signal })),
    forward: (selection, draft) => {
      accountRecipients(draft)
      return send(ask.call(ops.letters_forward, { body: forwardInput(selection, draft) }))
    },
    create: draft => {
      accountRecipients(draft)
      if (draft.sealed) throw new Error('A sealed letter needs encrypted content.')
      return send(ask.call(ops.letters_create, { body: draft }))
    },
    scheduled: signal => send(ask.call(ops.letters_drafts_list, { signal })),
    cancelScheduled: async ({ id, updated_at }) => {
      await send(ask.call(ops.letters_draft_delete, { path: { id }, query: { updated_at } }))
    },
    schedule: async (draft, sendAt, prior) => {
      accountRecipients(draft)
      if (draft.sealed) throw new Error('Sealed letters cannot be scheduled.')
      const id = prior?.id ?? randomHex(16)
      const { to, cc, bcc, subject, body, parent } = draft
      await send(
        ask.call(ops.letters_draft_save, {
          path: { id },
          body: {
            id,
            to,
            cc,
            bcc,
            subject,
            body,
            parent,
            send_at: Math.floor(sendAt / 1000),
            updated_at: prior?.updated_at,
          },
        })
      )
    },
    reply: (cid, draft) => {
      accountRecipients(draft)
      if (draft.sealed) throw new Error('A sealed reply needs encrypted content.')
      if (!draft.parent) throw new Error('A reply needs its parent message.')
      return send(
        ask.call(ops.letters_reply, {
          path: { cid },
          body: { ...draft, parent: draft.parent },
        })
      )
    },
    timer: async (cid, field, seconds) => {
      await send(ask.call(ops.letters_timer, { path: { cid }, body: { [field]: seconds } }))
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
    sealed,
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
  const { roots, leaves, branches, position } = letterBranches(byId)
  const participants = new Set<string>()
  const addresses = (message: RemoteLetterMessage) =>
    new Set([message.author, ...message.to, ...message.cc])
  const nodes = messages.map(message => {
    const parent = message.parent ? byId.get(message.parent) : undefined
    const opened = message.sealed ? (thread.opened?.get(message.id) ?? null) : undefined
    const subject = opened?.content.subject ?? (opened === null ? 'Sealed letter' : message.subject)
    const body =
      opened?.content.body ??
      (opened === null
        ? "This message can't be opened."
        : (message.body ?? '[This message is no longer available.]'))
    const readablePlain =
      !message.request && !message.hidden && !message.sealed && message.body != null
    const before = parent && addresses(parent)
    const current = addresses(message)
    participants.add(message.author)
    message.to.forEach(person => participants.add(person))
    message.cc.forEach(person => participants.add(person))
    return {
      id: message.id,
      mixedSalt: readablePlain ? (message.mixed_salt ?? undefined) : undefined,
      mixedGap: readablePlain ? message.mixed_gap : undefined,
      snapshots: readablePlain ? message.snapshots : undefined,
      mixedFiles: readablePlain ? message.mixed_files : undefined,
      removed: !message.sealed && message.body == null,
      parent: message.parent,
      author: message.author,
      to: [...message.to],
      cc: [...message.cc],
      // 'from' is the sender, including on blind copies. Only the author sees the envelope.
      bcc: reasonsToVia(message.reasons) === 'author' && message.bcc ? [...message.bcc] : null,
      subject,
      body:
        message.request && opened ? [...body].slice(0, 2000 - [...subject].length).join('') : body,
      opened,
      at: message.ts,
      via: reasonsToVia(message.reasons),
      sharedBy: null,
      read: message.read,
      request: message.request,
      hidden: message.hidden,
      ...position(message.id),
      added: before ? [...current].filter(person => !before.has(person)) : [],
      dropped: before ? [...before].filter(person => !current.has(person)) : [],
    }
  })
  return {
    cid: thread.cid,
    subject: nodes.find(n => n.opened)?.subject ?? thread.subject,
    nodes,
    roots,
    leaves,
    branches,
    participants: [...participants].sort(),
    youLeft: thread.left ?? false,
  }
}
