import type { Summary } from '../acl/summary'
import { visitorReadsHistory, visitorSees } from '../acl/rules'
import type { P2pMessage } from '../dm'
import { plainLine } from '../../replies'
import type { ServerArrival, ServerView } from '../server/types'
import type { Clock } from '../session'
import { shownContent } from '../shown_message'
import { chanFactsOf, historyOf } from '../state'
import { parseVisitors } from '../visitors'

// What the bridge shows of a published room to people outside it: the channels a member without
// roles would view, the messages in them, and what arrives while they look. A room that does not
// list this bridge, or has not turned reading on, shows nothing.

export const VISIT_PAGE = 50
const TEXT_MAX = 16_384
const QUOTE_MAX = 300

export interface VisitChannel {
  id: string
  name: string
  topic: string
  sensitive: boolean
  // Visitors are shown what was said before they came.
  history: boolean
}

export interface VisitRoom {
  name: string
  color: number | null
  // How many members the room has; null when the room keeps that from visitors.
  members: number | null
  channels: VisitChannel[]
}

export interface VisitMessage {
  id: string
  author: { id: string; name: string; hook: boolean }
  content: string
  created_at: number
  edited_at: number | null
  reply_to: { id: string; author: string | null; content: string | null } | null
}

export type VisitPush =
  | { room: string; ch: string; kind: 'message'; message: VisitMessage }
  | { room: string; ch: string; kind: 'changed' }
  // What visitors see of the room itself changed: its name, its channels, or whether they read.
  | { room: string; kind: 'updated' }

export interface VisitServers {
  readonly me: string
  view: (room: string) => ServerView | null
  sumOf: (room: string) => Summary
  nameOf: (ik: string, room?: string) => string
  loadChannel: (
    room: string,
    ch: string,
    opts: { before?: string; limit?: number }
  ) => Promise<{ messages: P2pMessage[]; more: boolean }>
  onArrive: (fn: (a: ServerArrival) => void) => () => void
  onChange: (fn: (room: string) => void) => () => void
}

export interface VisitsDeps {
  servers: VisitServers
  // The rooms the bridge is published in.
  published: (room: string) => boolean
  push: (ev: VisitPush) => void
  clock: Clock
  // How long changes of a room are gathered before its visitors are told.
  settleMs?: number
}

const seconds = (ms: number) => Math.floor(ms / 1000)

export class BridgeVisits {
  private stops: (() => void)[] = []
  // What visitors were last told each room looks like, and the rooms that changed since.
  private told = new Map<string, string>()
  // The newest stored content visitors were told of, by room, and the rooms a message was
  // pushed for since.
  private seqs = new Map<string, number>()
  private fresh = new Set<string>()
  private dirty = new Set<string>()
  private timer: unknown = null

  constructor(private deps: VisitsDeps) {}

  start() {
    const { servers, clock } = this.deps
    this.stops.push(servers.onArrive(a => void this.arrived(a).catch(() => {})))
    this.stops.push(
      servers.onChange(room => {
        this.dirty.add(room)
        this.timer ??= clock.set(() => this.settle(), this.deps.settleMs ?? 500)
      })
    )
  }

  stop() {
    for (const stop of this.stops.splice(0)) stop()
    this.deps.clock.clear(this.timer)
    this.timer = null
  }

  private settle() {
    this.timer = null
    for (const room of [...this.dirty]) {
      this.dirty.delete(room)
      const now = JSON.stringify(this.view(room))
      const had = this.told.get(room) ?? 'null'
      // What the room holds changed without a message arriving (an edit, a removal): visitors
      // read it again.
      const seq = now === 'null' ? undefined : this.deps.servers.view(room)?.seq
      const moved = seq !== undefined && seq !== this.seqs.get(room) && !this.fresh.delete(room)
      if (seq === undefined) this.seqs.delete(room)
      else this.seqs.set(room, seq)
      if (now === had && !(moved && had !== 'null')) continue
      if (now === 'null') this.told.delete(room)
      else this.told.set(room, now)
      this.deps.push({ room, kind: 'updated' })
    }
  }

  // The room's summary while visitors read it through this bridge.
  private open(room: string): Summary | null {
    const { servers, published } = this.deps
    if (!published(room)) return null
    const sum = servers.sumOf(room)
    const v = parseVisitors(sum.visitors)
    return v.read && v.bridges.includes(servers.me) ? sum : null
  }

  private channels(room: string, sum: Summary): VisitChannel[] {
    const view = this.deps.servers.view(room)
    if (!view || view.me !== 'join') return []
    const F = chanFactsOf(sum)
    const joined = historyOf(sum) === 'joined'
    return view.channels
      .filter(c => c.kind === 'text' && visitorSees(F, c.id))
      .map(c => ({
        id: c.id,
        name: c.name,
        topic: c.topic ?? '',
        sensitive: c.sensitive === true,
        history: visitorReadsHistory(F, c.id, joined),
      }))
  }

  view(room: string): VisitRoom | null {
    const sum = this.open(room)
    const view = sum && this.deps.servers.view(room)
    if (!sum || !view) return null
    const shown = parseVisitors(sum.visitors).members
    return {
      name: view.name,
      color: view.color,
      // The bridge is a member device of the room and no person in it.
      members: shown ? Math.max(0, view.joined - 1) : null,
      channels: this.channels(room, sum),
    }
  }

  private message(room: string, m: P2pMessage): VisitMessage | null {
    if (m.system || m.call) return null
    const { servers } = this.deps
    const author = m.follow
      ? { id: m.follow.author, name: m.follow.name, hook: false }
      : m.hook
        ? { id: `hook:${m.hook.id}`, name: m.hook.name, hook: true }
        : { id: m.sender, name: servers.nameOf(m.sender, room), hook: false }
    return {
      id: m.id,
      author,
      content: shownContent(m).slice(0, TEXT_MAX),
      created_at: seconds(m.ts),
      edited_at: m.edited !== null ? seconds(m.edited) : null,
      reply_to: m.reply
        ? {
            id: m.reply.id,
            author: m.reply.sender ? servers.nameOf(m.reply.sender, room) : null,
            content: m.reply.body === null ? null : plainLine(m.reply.body).slice(0, QUOTE_MAX),
          }
        : null,
    }
  }

  // A page of a channel's messages, oldest first, and where the page before it ends (null:
  // nothing earlier). Null for a channel visitors do not see. A channel without history has no
  // pages: its visitors see only what arrives.
  async page(
    room: string,
    ch: string,
    before?: string
  ): Promise<{ messages: VisitMessage[]; next: string | null } | null> {
    const sum = this.open(room)
    const channel = sum && this.channels(room, sum).find(c => c.id === ch)
    if (!channel) return null
    if (!channel.history) return { messages: [], next: null }
    const got = await this.deps.servers.loadChannel(room, ch, { before, limit: VISIT_PAGE })
    const messages: VisitMessage[] = []
    let oldest: string | null = null
    for (const m of got.messages) {
      if (m.archived) continue
      if (oldest === null || m.sortKey < oldest) oldest = m.sortKey
      const shown = this.message(room, m)
      if (shown) messages.push(shown)
    }
    return { messages, next: got.more ? oldest : null }
  }

  private async arrived(a: ServerArrival) {
    const sum = this.open(a.room)
    if (!sum || !this.channels(a.room, sum).some(c => c.id === a.ch)) return
    const { servers, push } = this.deps
    const fresh = a.rec.type === 'msg' && a.thread === null
    if (fresh) {
      const got = await servers.loadChannel(a.room, a.ch, { limit: 5 })
      const m = got.messages.find(x => x.id === a.rec.id)
      const shown = m && this.message(a.room, m)
      if (shown) {
        this.fresh.add(a.room)
        return push({ room: a.room, ch: a.ch, kind: 'message', message: shown })
      }
    }
    push({ room: a.room, ch: a.ch, kind: 'changed' })
  }
}
