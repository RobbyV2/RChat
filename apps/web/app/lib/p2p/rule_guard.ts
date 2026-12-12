// The guard docs of a P2P server checked on one message by the shared rules: a sender's device
// warns before sending what they match, and a reader who asked hides what they flag. Each check
// sees the message alone, so rates and copies count only it, and neither ever refuses or changes
// what is stored or sent.
import { type AutoEvent, guards, type Guards, ready } from '../automation'
import { isRecord } from '../bytes'
import type { Summary } from './acl/summary'
import type { Docs } from './automation_docs'
import type { P2pMessage } from './dm'
import { memberOf, permsOf } from './state'

export interface GuardHost {
  sumOf(room: string): Summary
  readonly docs: { roomDocs(room: string): Promise<Docs> }
}

// One message as the rules read it.
export interface GuardDraft {
  ch: string
  sender: string
  body: string
  mentions: readonly string[]
  attachments: number
  reply: boolean
  thread: boolean
  // Posted for a guest through a bridge: no member wrote it.
  guest: boolean
  // Unix seconds.
  at: number
}

export const isGuardDoc = (body: Record<string, unknown>) =>
  isRecord(body.trigger) && body.trigger.type === 'message_sent' && body.trigger.guard === true

export const guardDocs = (docs: Docs) =>
  docs.autos
    .filter(a => !a.doc.gone && isGuardDoc(a.doc.body))
    .map(a => ({ id: a.doc.id, body: a.doc.body }))

export const guardEvent = (s: Summary, d: GuardDraft): AutoEvent => {
  const m = memberOf(s, d.sender)
  const cat = s.chcats[d.ch]?.cat
  return {
    kind: 'message_sent',
    at: d.at,
    channel: d.ch,
    ...(cat ? { category: cat } : {}),
    ...(d.guest
      ? { author: { kind: 'guest' as const } }
      : {
          author: { kind: 'member' as const },
          member: {
            name: d.sender,
            roles: m?.m === 'join' ? [...m.roles] : [],
            bits: permsOf(s, d.sender),
          },
        }),
    content: {
      text: d.body,
      mentions: [...d.mentions],
      attachments: d.attachments,
      reply: d.reply,
      thread: d.thread,
    },
  }
}

export type RoomGuards = (d: GuardDraft) => boolean

interface Kept {
  mark: string
  guards: Guards
}

const kept = new WeakMap<object, Map<string, Kept>>()

const keptOf = (host: GuardHost) => {
  let rooms = kept.get(host)
  if (!rooms) {
    rooms = new Map()
    kept.set(host, rooms)
  }
  return rooms
}

// The check of a room's guard docs, compiled once while they stay the same; null when the room
// has none, its rules can't be read, or the shared rules can't load on this device.
export async function roomGuards(host: GuardHost, room: string): Promise<RoomGuards | null> {
  const s = host.sumOf(room)
  if (s.rules === null) return null
  const docs = guardDocs(await host.docs.roomDocs(room))
  const rooms = keptOf(host)
  if (!docs.length) {
    rooms.get(room)?.guards.free()
    rooms.delete(room)
    return null
  }
  try {
    await ready()
  } catch {
    return null
  }
  const mark = JSON.stringify([s.rules, docs])
  let held = rooms.get(room)
  if (held?.mark !== mark) {
    held?.guards.free()
    held = { mark, guards: guards(docs, s.rules) }
    rooms.set(room, held)
  }
  const g = held.guards
  return d => {
    try {
      return g.verdict(guardEvent(host.sumOf(room), d)).fired.length > 0
    } catch {
      return false
    }
  }
}

const pollWords = (poll: unknown): string[] => {
  if (!isRecord(poll)) return []
  const options: unknown[] = Array.isArray(poll.options) ? poll.options : []
  return [
    ...(typeof poll.question === 'string' ? [poll.question] : []),
    ...options.flatMap(o => (isRecord(o) && typeof o.text === 'string' ? [o.text] : [])),
  ]
}

// Everything of a message that the rules read, a line each: its text, the text of the copy it
// forwards, and the question and options of its poll or of the poll it forwards.
export const readOf = (m: {
  title?: string
  body: string
  fwd?: unknown
  poll?: unknown
}): string => {
  const fwd = isRecord(m.fwd) ? m.fwd : null
  return [
    m.title ?? '',
    m.body,
    ...(fwd && typeof fwd.body === 'string' ? [fwd.body] : []),
    ...pollWords(m.poll),
    ...pollWords(fwd?.poll),
  ]
    .filter(part => part !== '')
    .join('\n')
}

// A message of channel `ch` as the rules read it.
export const draftOf = (p: P2pMessage, ch: string): GuardDraft => ({
  ch,
  sender: p.forum?.post?.editor ?? p.sender,
  body: readOf({ title: p.forum?.post?.state.title, body: p.body, fwd: p.fwd, poll: p.poll?.poll }),
  mentions: p.mentions,
  attachments: p.att.length,
  reply: p.reply !== null,
  thread: false,
  guest: p.guest !== undefined,
  at: Math.floor(p.ts / 1000),
})

// The messages a reader hides: none unless they turned hiding on, never their own or a line the
// app made, and only what the room's guards flag.
export const flaggedIds = (
  on: boolean,
  messages: readonly P2pMessage[],
  ch: string,
  me: string | null,
  check: RoomGuards | null
): ReadonlySet<string> =>
  new Set(
    on && check
      ? messages
          .filter(p => (p.forum?.post?.editor ?? p.sender) !== me && !p.system)
          .map(p => ({ id: p.id, draft: draftOf(p, ch) }))
          .filter(x => x.draft.body !== '' && check(x.draft))
          .map(x => x.id)
      : []
  )
