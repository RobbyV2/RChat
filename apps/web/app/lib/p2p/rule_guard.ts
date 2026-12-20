// The guard docs of a P2P server checked on one message by the shared rules: a sender's device
// warns before sending what they match, and a reader who asked hides what they flag. Each check
// sees the message alone, so rates and copies count only it, and neither ever refuses or changes
// what is stored or sent.
import { type AutoEvent, guards, type Guards, ready } from '../automation'
import { isRecord } from '../bytes'
import type { Summary } from './acl/summary'
import type { Docs } from './automation_docs'
import type { P2pMessage } from './dm'
import { knownRules } from './acl/rules'
import { jsonText } from './canonical'
import { answer, core } from './core_load'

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
  poll?: boolean
  hook?: boolean
  auto?: string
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
  const member = s.members[d.sender]
  const facts = {
    category: s.chcats[d.ch]?.cat,
    joined: member?.m === 'join',
    roles: member?.roles,
    bits: member?.perms,
  }
  return answer(core().serverGuardEvent(JSON.stringify(d), JSON.stringify(facts)))
}

export type RoomGuards = (d: GuardDraft) => boolean

interface RoomChecks {
  active?: { mark: string; guards: Guards }
  latest?: Promise<RoomGuards | null>
}

const kept = new WeakMap<GuardHost, Map<string, RoomChecks>>()

// A doc read can finish after a later one. Let only the latest request replace
// the compiled rules. A previously returned checker consults the live handle,
// so it never calls a WASM object that a newer read already freed.
export async function roomGuards(host: GuardHost, room: string): Promise<RoomGuards | null> {
  let rooms = kept.get(host)
  if (!rooms) {
    rooms = new Map()
    kept.set(host, rooms)
  }
  const slot: RoomChecks = rooms.get(room) ?? {}
  const clear = () => {
    slot.active?.guards.free()
    delete slot.active
    rooms.delete(room)
    return null
  }
  if (!knownRules(host.sumOf(room).rules)) {
    delete slot.latest
    return clear()
  }
  rooms.set(room, slot)

  const load = async (): Promise<RoomGuards | null> => {
    const docs = guardDocs(await host.docs.roomDocs(room))
    if (docs.length) {
      try {
        await ready()
      } catch {
        return slot.latest === pending ? clear() : (slot.latest ?? null)
      }
    }
    if (slot.latest !== pending) return slot.latest ?? null
    const rules = host.sumOf(room).rules
    if (!docs.length || !knownRules(rules)) return clear()
    const mark = JSON.stringify([rules, docs])
    if (slot.active?.mark !== mark) {
      const compiled = guards(docs, rules)
      slot.active?.guards.free()
      slot.active = { mark, guards: compiled }
    }
    return d => {
      try {
        const s = host.sumOf(room)
        return (
          !!slot.active &&
          s.rules === rules &&
          slot.active.guards.verdict(guardEvent(s, d)).fired.length > 0
        )
      } catch {
        return false
      }
    }
  }
  const pending = load()
  slot.latest = pending
  return pending
}

// Everything of a message that the rules read, a line each: its text, the text of the copy it
// forwards, and the question and options of its poll or of the poll it forwards.
export const readOf = (m: {
  title?: string
  body: string
  fwd?: unknown
  poll?: unknown
}): string => {
  if (!m.title && !m.fwd && !m.poll) return m.body
  const fwd = isRecord(m.fwd) ? { body: m.fwd.body, poll: m.fwd.poll } : null
  return core().serverGuardText(jsonText({ title: m.title, body: m.body, fwd, poll: m.poll }))
}

// A message of channel `ch` as the rules read it.
export const draftOf = (p: P2pMessage, ch: string): GuardDraft => ({
  ch,
  sender: p.forum?.post?.editor ?? p.sender,
  body: readOf({ title: p.forum?.post?.state.title, body: p.body, fwd: p.fwd, poll: p.poll?.poll }),
  mentions: p.mentions,
  attachments: p.att.length,
  reply: p.reply !== null,
  thread: !!p.thread,
  poll: p.poll !== undefined,
  hook: p.hook !== undefined,
  auto: p.autoId,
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
          .filter(x => check(x.draft))
          .map(x => x.id)
      : []
  )
