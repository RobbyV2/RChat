import { forwardedPoll } from './polls'
import { readFwdSrc } from './content'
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
  const num = new Map<string, number>()
  let last = 0
  for (const m of list) {
    const n = Math.max(m.ts * 1000, last + 1)
    num.set(m.id, n)
    last = n
  }
  return num
}

const seconds = (ms: number) => Math.floor(ms / 1000)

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
export const callLogOf = (p: P2pMessage): CallLog | null => {
  const c = p.call
  if (!c) return null
  const end = seconds(p.ts)
  const ended = c.outcome === 'ended'
  return {
    from: p.sender,
    answered_at: ended ? end - (c.dur ?? 0) : null,
    ended_at: end,
    outcome: c.outcome === 'ended' ? 'completed' : c.outcome,
    p2p: true,
    video: c.video,
  }
}

// What a row says as a message: a storage line's switch, or the text that shows.
export const shownContent = (m: P2pMessage) => {
  if (m.system?.kind === 'storage') return m.system.on ? 'on' : 'off'
  if (m.system?.kind === 'automation') return m.body
  if (m.unreadable) return `_${UNREADABLE_TEXT}_`
  if (m.unavailable) return '_Message unavailable_'
  return m.fwd ? m.fwd.body : shownBody(m.body, m.emb ?? [])
}

export const asMessage = (
  m: P2pMessage,
  num: number,
  replyNum: number,
  user: (ik: string) => UserRef,
  me: string
): Message => ({
  id: num,
  expires_at: m.expiresAt ?? null,
  channel_id: null,
  dm_id: null,
  thread_root_id: null,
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
  ...(m.unreadable ? { unreadable: true } : {}),
  created_at: seconds(m.ts),
  reply_count: m.replies ?? 0,
  media: null,
  embeds: [],
  ...(m.embedsHidden ? { embeds_hidden: true, no_previews: true } : {}),
  rich_embeds: m.emb ?? [],
  ...(m.prev?.length ? { sender_previews: m.prev } : {}),
  kind: m.system ? m.system.kind : m.call ? 'call' : m.poll ? 'poll' : 'user',
  call: callLogOf(m),
  reactions: m.reactions.map(r => ({
    emoji: r.key,
    count: r.count,
    me: r.me,
    first_at: seconds(r.first),
  })),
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
  edited_at: m.edited !== null ? seconds(m.edited) : null,
  forward: m.fwd
    ? {
        author: {
          username: m.fwd.name,
          display_name: m.fwd.name,
          avatar_kind: 'color',
          avatar_color: null,
          avatar_image: null,
        },
        created_at: seconds(m.fwd.ts),
        source_id: 0,
        origin: null,
        dropped: null,
        origin_channel: null,
        origin_channel_id: null,
        origin_server: null,
        origin_server_channel: null,
        p2p: readFwdSrc(m.fwd),
      }
    : null,
  ...(m.follow
    ? {
        follow: {
          server: m.follow.serverName,
          channel: m.follow.channelName,
          published_at: seconds(m.follow.published),
          source_id: null,
          follow_id: null,
          p2p: {
            room: m.follow.room,
            ch: m.follow.channel,
            original: m.follow.original,
            deliveredBy: m.follow.deliveredBy,
            follow: m.follow.id,
          },
        },
      }
    : {}),
  ...(m.publishedAt === undefined ? {} : { published_at: seconds(m.publishedAt) }),
  pinned_at: m.pinned !== null ? seconds(m.pinned) : null,
  pin_message_id: null,
  poll: m.poll?.poll ?? (m.fwd?.poll ? forwardedPoll(m.fwd.poll) : null),
  webhook: m.hook ? { id: 0 } : null,
  ...(m.system?.kind === 'automation' && m.system.auto
    ? { automation: { name: m.system.auto } }
    : m.auto
      ? { automation: { name: m.auto } }
      : {}),
})

// The number of a message outside the list that numbers its rows.
export const looseNumber = (m: P2pMessage) => Math.max(1, m.ts * 1000)
