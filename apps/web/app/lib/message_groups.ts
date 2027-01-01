import { sameDay } from './date_dividers'
import type { P2pMessage } from './p2p/dm'
import type { Outgoing } from './store_types'
import { isNotice } from './system_messages'
import type { Message } from './types'
import { isWebhookMessage } from './webhooks'

// Seconds after the previous message during which the same author's next one joins its group.
export const GROUP_WINDOW = 7 * 60

// What grouping needs to know about one row of a message list.
export interface GroupCue {
  // Who posted it: the account, or a hook together with the name and avatar it posted under.
  who: string
  // Unix seconds.
  at: number
  // Shows its own header whatever is above it: a reply, a forwarded card, a failed send.
  head: boolean
  // The row below shows its own header: a system line, a call, a failed send.
  end: boolean
}

// Where a row sits in its group: the first one shows the avatar, name and time.
export interface GroupPlace {
  readonly first: boolean
  readonly last: boolean
}

// Unchanged rows keep their place across edits and new pages.
const alone = Object.freeze({ first: true, last: true })
const start = Object.freeze({ first: true, last: false })
const middle = Object.freeze({ first: false, last: false })
const end = Object.freeze({ first: false, last: true })

export const continues = (prev: GroupCue | undefined, cur: GroupCue) =>
  prev !== undefined &&
  !prev.end &&
  !cur.head &&
  prev.who === cur.who &&
  Math.abs(cur.at - prev.at) <= GROUP_WINDOW &&
  (prev.at === cur.at || sameDay(prev.at, cur.at))

// The next cue tells whether the previous row was last in its group.
function grouped(
  count: number,
  breaks: ReadonlySet<number> | undefined,
  at: (i: number) => GroupCue
) {
  const places = new Array<GroupPlace>(count)
  let previous: GroupCue | undefined
  let first = true
  for (let i = 0; i < count; i++) {
    const current = at(i)
    const last = !!breaks?.has(i) || !continues(previous, current)
    if (previous) places[i - 1] = first ? (last ? alone : start) : last ? end : middle
    first = last
    previous = current
  }
  if (count) places[count - 1] = first ? alone : end
  return places
}

// `breaks` holds the rows with a separator above them (the new messages line, a gap).
export const groupPlaces = (cues: readonly GroupCue[], breaks?: ReadonlySet<number>) =>
  grouped(cues.length, breaks, i => cues[i])

const identity = (m: Message) => {
  const { username, display_name, avatar_kind, avatar_color } = m.author
  return isWebhookMessage(m)
    ? [username, display_name, avatar_kind, avatar_color ?? ''].join('\n')
    : username
}

export const messageCue = (m: Message, status?: Outgoing['status']): GroupCue => {
  const alone = status === 'failed' || isNotice(m) || m.kind === 'call'
  return {
    who: identity(m),
    at: m.created_at,
    head: alone || !!m.reply_to || !!m.forward,
    end: alone,
  }
}

// The places of a list's messages, then of the sends on their way below them.
export const messagePlaces = (
  messages: readonly Message[],
  breaks?: ReadonlySet<number>,
  outgoing: readonly Pick<Outgoing, 'msg' | 'status'>[] = []
) =>
  grouped(messages.length + outgoing.length, breaks, i => {
    if (i < messages.length) return messageCue(messages[i])
    const send = outgoing[i - messages.length]
    return messageCue(send.msg, send.status)
  })

export const p2pCue = (p: P2pMessage): GroupCue => {
  const alone = !!p.system || !!p.call || !!p.removed || !!p.slowHidden || p.failed
  return {
    who: p.sender,
    at: p.ts / 1000,
    head: alone || p.late || !!p.reply || !!p.fwd,
    end: alone,
  }
}
