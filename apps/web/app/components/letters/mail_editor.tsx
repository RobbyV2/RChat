'use client'

import { useAccount, useStore } from '../../lib/client/react'
import { forwardText, type ReplyMode } from '../../lib/letters/compose'
import { forwardSubject, type ForwardSelection } from '../../lib/letters/forward'
import { mixedReply, useCarriers } from '../../lib/letters/mixed_contacts'
import { delivery } from '../../lib/letters/dispatch'
import { deviceQueue } from '../../lib/letters/device_queue'
import {
  draftKey,
  unchangedDraft,
  type StorageLike,
  type StoredDraft,
} from '../../lib/letters/drafts'
import { threadView, type LettersService } from '../../lib/letters/remote'
import type { LetterNode } from '../../lib/letters/types'
import { LetterComposer } from './letter_composer'

export type ComposeMode = ReplyMode | 'forward'
export type Compose =
  | 'new'
  | { slot: string; recipient?: string }
  | { cid: string; node: LetterNode; mode: ComposeMode; snapshot?: ForwardSelection }
export interface MailAccount {
  service: LettersService
  account: string
  home: string
  storage: StorageLike
}

export function editorId(compose: Compose) {
  if (compose === 'new') return 'new'
  if ('slot' in compose) return compose.slot
  return (
    (compose.mode === 'forward' ? 'forward:' : compose.mode === 'all' ? 'all:' : '') +
    compose.node.id
  )
}

// A stored reply remembers a parent, never authority to read or reply.
// A changed draft must not be resumed against the previously fetched thread.
export async function reopenDraft(
  { service, storage, account, home }: MailAccount,
  id: string,
  saved: StoredDraft,
  signal: AbortSignal
): Promise<Compose> {
  const key = draftKey(home, account, id)
  const check = () => {
    if (signal.aborted || !unchangedDraft(storage, key, saved))
      throw new Error('This draft changed. Choose it again from Drafts.')
  }
  check()
  const { parent, cid } = saved
  if (id === 'new' && !parent && !cid) return 'new'
  if (/^to:[0-9a-f]{32}$/.test(id) && !parent && !cid) return { slot: id }
  if (!cid || !parent || (id !== parent && id !== 'all:' + parent))
    throw new Error('This reply draft has no matching conversation.')
  const thread = await service.get(cid, signal)
  check()
  const source = thread.messages.find(m => m.id === parent)
  if (
    thread.cid !== cid ||
    thread.left ||
    thread.folder === 'requests' ||
    thread.folder === 'trash' ||
    !source ||
    source.cid !== cid ||
    source.sealed ||
    source.mixed_salt != null ||
    source.mixed_gap != null ||
    source.hidden ||
    source.request ||
    source.body == null
  )
    throw new Error(
      'The original message is unavailable for this reply. Your draft is still saved.'
    )
  const node = threadView(thread).nodes.find(n => n.id === parent)
  if (
    !node ||
    node.removed ||
    node.hidden ||
    node.request ||
    node.opened !== undefined ||
    (node.via === 'bcc' && id !== parent)
  )
    throw new Error('You can no longer reply to this message from Drafts.')
  return { cid, node, mode: id === parent ? 'reply' : 'all' }
}

export function MailEditor({
  account,
  home,
  service,
  storage,
  compose,
  close,
  delivered,
}: MailAccount & {
  compose: Compose
  close: () => void
  delivered: (message: string) => void
}) {
  const owner = useAccount()
  const carriers = useCarriers()
  const canSchedule = useStore(s => s.settings.scheduled_messages)
  const draftId = editorId(compose)
  const targeted = compose !== 'new' && 'slot' in compose ? compose.recipient : undefined
  const thread = compose !== 'new' && 'cid' in compose ? compose : undefined
  const selected = thread?.cid
  const source = thread?.mode === 'forward' ? thread.node : undefined
  const forward = source?.opened ? source : undefined
  const snapshot = thread?.snapshot
  const text = source && !forward && !snapshot ? forwardText(source) : null
  const reply =
    thread && thread.mode !== 'forward' ? { node: thread.node, mode: thread.mode } : null
  const action = {
    owner,
    account,
    service,
    carriers,
    reply: reply && selected ? { cid: selected, salt: reply.node.mixedSalt } : undefined,
    forward: !!snapshot,
    sealed: !!forward || reply?.node.opened !== undefined,
  }
  return (
    <LetterComposer
      account={account}
      home={home}
      key={draftKey(home, account, draftId)}
      draftId={draftId}
      storage={storage}
      initial={
        forward
          ? { subject: forward.subject, sealed: true }
          : reply && selected
            ? {
                ...mixedReply(home, account, selected, reply.node, reply.mode, carriers),
                sealed: reply.node.opened !== undefined,
              }
            : snapshot && source
              ? { subject: forwardSubject(source.subject) }
              : targeted
                ? { to: [targeted] }
                : (text ?? undefined)
      }
      snapshot={snapshot}
      forwardAsText={!!text}
      mode={reply?.mode}
      parent={reply?.node}
      mail={service.sealed}
      forward={forward}
      onSend={async (draft, review, attachments = [], selection) => {
        const notice = await delivery(action, draft, review, attachments, selection)()
        delivered(notice)
      }}
      onDeviceSchedule={
        canSchedule && service.scheduled
          ? (draft, at, review, files, selection) => {
              const approved = review ? { ...draft, subject: '', body: '' } : draft
              const send = delivery(action, approved, review, files, selection)
              deviceQueue(owner).add(
                at,
                review ? 'sealed' : snapshot ? 'forward' : 'plain',
                approved.subject,
                async () => {
                  if (!owner.store.getState().settings.scheduled_messages)
                    throw new Error('Scheduling was turned off.')
                  return send()
                }
              )
              delivered('Scheduled in this tab. Keep it open and signed in until delivery.')
            }
          : undefined
      }
      onSchedule={
        canSchedule && service.schedule && reply?.node.mixedSalt === undefined && !snapshot
          ? async (draft, sendAt, id) => {
              if (draft.sealed || forward || reply?.node.opened !== undefined)
                throw new Error('Sealed letters cannot be scheduled.')
              await service.schedule?.(draft, sendAt, { id })
              delivered('Letter scheduled.')
            }
          : undefined
      }
      onClose={close}
    />
  )
}
