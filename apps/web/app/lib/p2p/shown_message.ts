import { forwardedPoll } from './polls'
import { answer, core } from './core_load'
import { shownBody } from '../rich_embeds'
import type { P2pMessage } from './dm'
import type { RoomHook } from './hooks'
import { guestRef } from '../guest_voice'
import { plainLine } from '../replies'
import { UNREADABLE_TEXT } from '../sealing'
import type { CallLog, Message, UserRef } from '../types'

// Shared message components key rows by a number that grows in display order (jumps and the
// unread line rely on it): display time in ms times 1000, plus a counter for ties.
export const numbering = (list: P2pMessage[]) => {
  if (!list.length) return new Map<string, number>()
  const numbers = core().shownNumbers(Float64Array.from(list, m => m.ts))
  return new Map(list.map((m, i) => [m.id, numbers[i]]))
}

// A room webhook as the shared rows show a webhook author: its own name and picture, under a key
// no member has.
export const hookAuthor = (hook: RoomHook): UserRef => ({
  username: `@webhook:${hook.id}`,
  display_name: hook.name,
  avatar_kind: hook.av ? 'color' : 'identicon',
  avatar_color: hook.av ?? null,
  avatar_image: null,
})

// A call row of a P2P conversation as the shared call row reads it: the caller is the sender,
// and only its outcome and length are known.
export const callLogOf = (p: P2pMessage): CallLog | null =>
  p.call ? answer<CallLog>(core().shownCall(p.sender, p.ts, JSON.stringify(p.call))) : null

// What a row says as a message: a storage line's switch, or the text that shows.
export const shownContent = (m: P2pMessage) => {
  if (m.system?.kind === 'storage') return m.system.on ? 'on' : 'off'
  if (m.system?.kind === 'automation') return m.body
  if (m.unreadable) return `_${UNREADABLE_TEXT}_`
  if (m.unavailable) return '_Message unavailable_'
  return m.fwd ? m.fwd.body : shownBody(m.body, m.emb ?? [])
}

// Resolve users and text in the host. Pass only the metadata needed to build the
// common message shape. Previews, polls and reactor lists stay on this side.
type Metadata = Omit<
  Message,
  'id' | 'author' | 'content' | 'rich_embeds' | 'sender_previews' | 'reply_to' | 'poll'
>

function metadata(m: P2pMessage) {
  const {
    sender,
    ts,
    expiresAt,
    system,
    call,
    unreadable,
    replies,
    embedsHidden,
    edited,
    pinned,
    publishedAt,
    fwd,
    follow,
    auto,
  } = m
  return answer<Metadata>(
    core().shownMessage(
      JSON.stringify({
        sender,
        ts,
        expiresAt,
        system,
        call,
        unreadable,
        replies,
        embedsHidden,
        edited,
        pinned,
        publishedAt,
        fwd,
        follow,
        auto,
        poll: !!m.poll,
        hook: !!m.hook,
        reactions: m.reactions.map(({ key, me, count, first }) => ({ key, me, count, first })),
      })
    )
  )
}

export const asMessage = (
  m: P2pMessage,
  num: number,
  replyNum: number,
  user: (ik: string) => UserRef,
  me: string
): Message => ({
  ...metadata(m),
  id: num,
  author: m.follow
    ? {
        ...user(m.follow.author),
        display_name: m.follow.name,
        avatar_kind: 'identicon',
        avatar_color: null,
        avatar_image: null,
        avatar_pic: null,
      }
    : m.hook
      ? hookAuthor(m.hook)
      : m.guest
        ? guestRef(`@guest:${m.guest}`)
        : user(m.sender),
  content: shownContent(m),
  rich_embeds: m.emb ?? [],
  ...(m.prev?.length ? { sender_previews: m.prev } : {}),
  reply_to: m.reply
    ? {
        id: replyNum,
        author: m.reply.sender ? user(m.reply.sender) : null,
        content: m.reply.body === null ? '' : plainLine(m.reply.body),
        has_media: false,
        deleted: m.reply.body === null,
        mention: m.reply.sender === me && m.sender !== me && !m.reply.quiet,
        forward: null,
      }
    : null,
  poll: m.poll?.poll ?? (m.fwd?.poll ? forwardedPoll(m.fwd.poll) : null),
})

// The number of a message outside the list that numbers its rows.
export const looseNumber = (m: P2pMessage) => core().shownNumber(m.ts)
