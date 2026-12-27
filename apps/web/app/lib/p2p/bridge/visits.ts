import type { Summary } from '../acl/summary'
import { parseRoomJoin } from '../../join_modes'
import { decode } from '../../api/gen'
import { assembled } from '../server/admission'
import type { Docs } from '../automation_docs'
import { visibleSteps } from '../../onboarding_steps'
import { visitorReadsHistory, visitorSees, visitorSends, visitorVoice } from '../acl/rules'
import { registeredSwitches } from '../../features/parts'
import { guestPausedUntil, isGuestId } from '../guest_mod'
import { SlowModeError } from '../server/types'
import { guestLabel } from '../../guest_voice'
import type { P2pMessage } from '../dm'
import { plainLine } from '../../replies'
import type { ServerArrival, ServerView } from '../server/types'
import type { Clock } from '../session'
import { shownContent } from '../shown_message'
import { chanFactsOf, historyOf } from '../state'
import { parseVisitors } from '../visitors'
import { roomFrames, type FrameMode, type RoomFrame } from '../room_frames'
import { forumPage } from './forum'

// What the bridge shows of a published room to people outside it: the channels a member without
// roles would view, the messages in them, and what arrives while they look. A room that does not
// list this bridge, or has not turned reading on, shows nothing.

export const VISIT_PAGE = 50
const TEXT_MAX = 16_384
const QUOTE_MAX = 300
// The guests' last posts the bridge keeps for slow mode before it forgets those an hour old.
const POSTS_KEPT = 10_000
const HOUR = 3_600_000

export interface VisitChannel {
  id: string
  name: string
  kind: 'text' | 'voice'
  topic: string
  sensitive: boolean
  disappear_seconds?: number
  // Visitors are shown what was said before they came.
  history: boolean
  // Guests may send text there.
  send: boolean
  // Guests may join the voice channel, and their audio counts there.
  connect?: boolean
  speak?: boolean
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
  author: { id: string; name: string; hook: boolean; guest?: boolean }
  content: string
  created_at: number
  expires_at?: number
  edited_at: number | null
  reply_to: { id: string; author: string | null; content: string | null } | null
}

// The channel a frame of the room shows, as the room's own configuration says now.
export interface VisitFrame {
  ch: string
  name: string
  kind: 'text' | 'forum' | 'voice'
  sensitive: boolean
  mode: FrameMode
  composer: boolean
  // Guests may send text in the channel, or join it when it is a voice channel.
  send: boolean
}

// Whether guests may join voice channel `ch` of the room, and whether their audio counts there.
const guestsJoin = (sum: Summary, ch: string) => {
  const may = visitorVoice(chanFactsOf(sum), ch)
  const on =
    parseVisitors(sum.visitors).voice && registeredSwitches(sum.features).part('calls') !== null
  return { connect: on && may.connect, speak: on && may.speak }
}

// What the bridge answers to a guest's text: the message it posted, or why it did not (`slow`
// and `paused` with the Unix second the guest may send again).
export type VisitPost = { message: VisitMessage } | { refused: 'slow' | 'paused'; until: number }

export type VisitPush =
  | { room: string; ch: string; kind: 'message'; message: VisitMessage }
  | { room: string; ch: string; kind: 'changed' }
  // Something moved in a channel only a frame shows.
  | { room: string; ch: string; kind: 'frame' }
  // What visitors see of the room itself changed: its name, its channels, or whether they read.
  | { room: string; kind: 'updated' }

export interface VisitServers {
  readonly docs?: { roomDocs(room: string): Promise<Docs> }
  readonly me: string
  readonly views: {
    view: (room: string) => ServerView | null
    listThreads(room: string, ch: string): Promise<{ root: P2pMessage }[]>
  }
  sumOf: (room: string) => Summary
  nameOf: (ik: string, room?: string) => string
  loadChannel: (
    room: string,
    ch: string,
    opts: { before?: string; limit?: number }
  ) => Promise<{ messages: P2pMessage[]; more: boolean }>
  loadThread(
    room: string,
    root: string,
    opts: { before?: string; limit: number }
  ): Promise<{ root: P2pMessage | null; ch: string; messages: P2pMessage[]; more: boolean } | null>
  onArrive: (fn: (a: ServerArrival) => void) => () => void
  onChange: (fn: (room: string) => void) => () => void
}

// Sending a guest's text needs no more than this of the bridge's node.
export interface VisitSend {
  send: (
    room: string,
    msg: { ch: string; body: string; reply?: string; guest: string }
  ) => Promise<string>
}

export interface VisitsDeps {
  servers: VisitServers
  // The rooms the bridge is published in.
  published: (room: string) => boolean
  push: (ev: VisitPush) => void
  clock: Clock
  // How long changes of a room are gathered before its visitors are told.
  settleMs?: number
  // Posts guests' text.
  sender?: VisitSend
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
  // When each guest last posted in a channel, by room, channel and guest.
  private lastPost = new Map<string, number>()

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
      const seq = now === 'null' ? undefined : this.deps.servers.views.view(room)?.seq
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
    const view = this.deps.servers.views.view(room)
    if (!view || view.me !== 'join') return []
    const F = chanFactsOf(sum)
    const joined = historyOf(sum) === 'joined'
    const chat = parseVisitors(sum.visitors).chat
    const voice = parseVisitors(sum.visitors).voice
    return view.channels
      .filter(c => (c.kind === 'text' || (voice && c.kind === 'voice')) && visitorSees(F, c.id))
      .map(c =>
        c.kind === 'voice'
          ? {
              id: c.id,
              name: c.name,
              kind: 'voice' as const,
              topic: c.topic ?? '',
              sensitive: c.sensitive === true,
              history: false,
              send: false,
              ...guestsJoin(sum, c.id),
            }
          : {
              id: c.id,
              name: c.name,
              kind: 'text' as const,
              topic: c.topic ?? '',
              sensitive: c.sensitive === true,
              ...(c.disappear_seconds ? { disappear_seconds: c.disappear_seconds } : {}),
              history: visitorReadsHistory(F, c.id, joined),
              send: chat && visitorSends(F, c.id),
            }
      )
  }

  view(room: string): VisitRoom | null {
    const sum = this.open(room)
    const view = sum && this.deps.servers.views.view(room)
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
        : m.guest
          ? {
              id: `guest:${m.guest}`,
              name: guestLabel(`@guest:${m.guest}`),
              hook: false,
              guest: true,
            }
          : { id: m.sender, name: servers.nameOf(m.sender, room), hook: false }
    return {
      id: m.id,
      author,
      content: shownContent(m).slice(0, TEXT_MAX),
      created_at: seconds(m.ts),
      ...(m.expiresAt === undefined ? {} : { expires_at: m.expiresAt }),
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
    if (!channel || channel.kind !== 'text') return null
    if (!channel.history) return { messages: [], next: null }
    return this.pageOf(room, ch, before)
  }

  private async pageOf(room: string, ch: string, before?: string) {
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

  // The room's summary while this bridge is published in it and the room lists it.
  private listed(room: string): Summary | null {
    const { servers, published } = this.deps
    if (!published(room)) return null
    const sum = servers.sumOf(room)
    return parseVisitors(sum.visitors).bridges.includes(servers.me) ? sum : null
  }

  // The frame `id` of the room while it is on and may show its channel: a public frame shows
  // what visitors read, a voice frame a voice channel visitors see while the room lets guests
  // into voice, and a private read link any text channel this bridge views.
  private live(room: string, id: string): { frame: RoomFrame; shown: VisitFrame } | null {
    const sum = this.listed(room)
    const view = sum && this.deps.servers.views.view(room)
    if (!sum || !view || view.me !== 'join') return null
    const frame = roomFrames(sum.frames).find(f => f.id === id)
    const channel = frame?.on ? view.channels.find(c => c.id === frame.ch) : undefined
    if (!frame || !channel) return null
    const kind = channel.kind
    if (kind !== 'text' && kind !== 'forum' && kind !== 'voice') return null
    const visitors = parseVisitors(sum.visitors)
    const seen = visitors.read && visitorSees(chanFactsOf(sum), channel.id)
    const ok =
      frame.mode === 'read_link'
        ? kind !== 'voice'
        : frame.mode === 'voice'
          ? kind === 'voice' && seen && visitors.voice
          : kind !== 'voice' && seen
    if (!ok) return null
    return {
      frame,
      shown: {
        ch: channel.id,
        name: channel.name,
        kind,
        sensitive: channel.sensitive === true,
        mode: frame.mode,
        composer: kind !== 'forum' && frame.composer,
        send:
          kind === 'text'
            ? visitors.chat && visitorSends(chanFactsOf(sum), channel.id)
            : kind === 'voice' && guestsJoin(sum, channel.id).connect,
      },
    }
  }

  frame(room: string, id: string): VisitFrame | null {
    return this.live(room, id)?.shown ?? null
  }

  // One shared bridge sees a public frame. The viewer joins on their own device through
  // the listed room, never as the bridge. Private setup messages stay inside the room.
  async frameWithJoining(room: string, id: string) {
    const shown = this.frame(room, id)
    const { servers } = this.deps
    if (shown?.mode !== 'public_chat' || !shown.composer || !servers.docs) return shown
    const mayJoin = (s: Summary) => {
      const join = parseRoomJoin(s.joinMode)
      return join.listed && (join.mode === 'name' || join.mode === 'password')
    }
    if (!mayJoin(servers.sumOf(room))) return shown
    const docs = await servers.docs.roomDocs(room).catch(() => null)
    const now = this.frame(room, id)
    const sum = this.open(room)
    if (!docs || !sum || !now?.composer || now.mode !== 'public_chat' || !mayJoin(sum)) return now
    const visible = new Set(
      this.channels(room, sum)
        .filter(ch => ch.history && !ch.sensitive)
        .map(ch => ch.id)
    )
    const { requirements, rules, questions } = docs.onboarding
    if ([requirements, rules, questions].some(d => d && (!d.channel || !visible.has(d.channel))))
      return now
    const config = decode.OnboardingConfig.parse(assembled(docs))
    if (!config.ok || !config.value.enabled) return now
    return { ...now, onboarding: { room, ...visibleSteps(config.value) } }
  }

  // The newest messages of the channel the frame shows, oldest first. A public frame of a
  // channel without history for visitors has none.
  async framePage(
    room: string,
    id: string
  ): Promise<{ messages: VisitMessage[]; next: string | null } | null> {
    const live = this.live(room, id)
    if (!live || live.shown.kind !== 'text') return null
    const sum = this.deps.servers.sumOf(room)
    const history =
      live.frame.mode === 'read_link' ||
      visitorReadsHistory(chanFactsOf(sum), live.shown.ch, historyOf(sum) === 'joined')
    if (!history) return { messages: [], next: null }
    return this.pageOf(room, live.shown.ch)
  }

  async frameForum(room: string, id: string, ch: string, post?: string, before?: string) {
    const access = () => {
      const live = this.live(room, id)
      if (!live || live.shown.ch !== ch || live.shown.kind !== 'forum') return null
      const sum = this.deps.servers.sumOf(room)
      return (
        live.frame.mode === 'read_link' ||
        visitorReadsHistory(chanFactsOf(sum), ch, historyOf(sum) === 'joined')
      )
    }
    const allowed = access()
    if (allowed === null) return null
    if (!allowed) return post ? null : { posts: [], messages: [], next_cursor: null }
    const page = await forumPage(this.deps.servers, room, ch, post, before)
    return access() ? page : null
  }

  // Posts guest `g`'s text in a channel where visitors read and guests may send, at most once
  // per the channel's slow mode for each guest, unless the room's moderators paused the guest.
  // Null where the guest may not send.
  async post(
    room: string,
    ch: string,
    body: string,
    reply: string | undefined,
    g: string
  ): Promise<VisitPost | null> {
    const sender = this.deps.sender
    const sum = this.open(room)
    const channel = sum && this.channels(room, sum).find(c => c.id === ch)
    if (!sender || !sum || !channel?.send || !isGuestId(g) || !body.trim()) return null
    const now = this.deps.clock.now()
    const paused = guestPausedUntil(sum.guestMods, g, now)
    if (paused) return { refused: 'paused', until: Math.ceil(paused / 1000) }
    const slow = sum.channels[ch]?.slow
    const key = `${room}\u0001${ch}\u0001${g}`
    const last = this.lastPost.get(key)
    if (Number.isSafeInteger(slow) && (slow as number) > 0 && last !== undefined) {
      const until = last + (slow as number) * 1000
      if (until > now) return { refused: 'slow', until: Math.ceil(until / 1000) }
    }
    if (this.lastPost.size >= POSTS_KEPT)
      for (const [k, at] of this.lastPost) if (now - at > HOUR) this.lastPost.delete(k)
    this.lastPost.set(key, now)
    let id: string
    try {
      id = await sender.send(room, { ch, body, ...(reply ? { reply } : {}), guest: g })
    } catch (e) {
      if (e instanceof SlowModeError)
        return { refused: 'slow', until: Math.ceil((now + e.waitMs) / 1000) }
      this.lastPost.delete(key)
      return null
    }
    const got = await this.deps.servers.loadChannel(room, ch, { limit: 5 })
    const m = got.messages.find(x => x.id === id)
    // Members' devices show it as the guest's, or not at all.
    const shown = m?.guest === g ? this.message(room, m) : null
    return shown ? { message: shown } : null
  }

  // Whether a frame that is on shows `ch` now.
  private framed(room: string, ch: string) {
    const sum = this.listed(room)
    return !!sum && roomFrames(sum.frames).some(f => f.ch === ch && this.live(room, f.id) !== null)
  }

  private async arrived(a: ServerArrival) {
    const sum = this.open(a.room)
    if (!sum || !this.channels(a.room, sum).some(c => c.id === a.ch)) {
      if (this.framed(a.room, a.ch)) this.deps.push({ room: a.room, ch: a.ch, kind: 'frame' })
      return
    }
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
