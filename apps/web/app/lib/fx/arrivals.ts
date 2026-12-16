// Only the displayed list can consume a cue. The source carries the original delivery
// path, so a history page or sync cannot become live by reaching an open view.
import type { Cancel, Time } from '../clock'
import { looksLikeEmoji } from '../emoji'
import type { P2pMessage } from '../p2p/dm'
import { shownContent } from '../p2p/shown_message'
import {
  inDm,
  isHosted,
  P2pDm,
  type HostedDm,
  type HostedServer,
  type P2pRoom,
  type Place,
} from '../place/place'
import { shownBody } from '../rich_embeds'
import { sealedTextOf, sealedViewOf } from '../slices/e2ee'
import type { Message } from '../types'
import { threadKey } from '../view'
import { isKeyedAuthor, isWebhookMessage } from '../webhooks'
import type { FxAccount } from './account'
import {
  createGate,
  decideMessage,
  decideReaction,
  MESSAGE_GATE,
  p2pLive,
  REACTION_GATE,
  replayEffect,
} from './cues'
import { dayOf, milestoneLine } from './moments'
import type { Box } from './program'
import type { FxHandle } from './runtime'

interface Address {
  place: Place
  // The draft key, including its thread root when applicable.
  key: string
}

export interface FxList extends Address {
  handle: FxHandle
  atBottom(): boolean
  rect(id: string, emoji?: string): Box | null
}

type Hosted = { source: 'hosted'; place: HostedServer | HostedDm; message: Message }
type Peer = { source: 'peer'; place: P2pDm | P2pRoom; message: P2pMessage }
type Row = (Hosted | Peer) & { key: string }

// Only the local send acknowledgment can know this was the first message. A
// viewport with no loaded rows (or a freshly paged thread) is insufficient.
type Delivery =
  | ((Hosted | Peer) & { via: 'ack'; first?: true })
  | (Hosted & { via: 'message' | 'history' | 'sync' | 'edit' })
  | (Peer & { via: 'push' | 'history' | 'sync' | 'edit' })
export type FxDelivery = Delivery & { key: string }

type ReactionSource =
  | { source: 'hosted'; place: HostedDm | HostedServer; via: 'event' | 'toggle'; id: number }
  | {
      source: 'peer'
      place: P2pDm | P2pRoom
      via: 'push' | 'toggle' | 'history' | 'sync'
      sentAt: number
      id: string
    }
export type FxReaction = ReactionSource & {
  key: string
  actor: string
  automation: boolean
  emoji: string
  added: boolean
  previous: number | null
  count: number | null
}

function address({ place, key }: Address) {
  const { account } = place
  const identity = isHosted(place) ? null : [place.app.localId, place.app.useP2p.getState().me]
  return JSON.stringify([
    account.conn.origin,
    account.store.getState().me?.username,
    identity,
    place.id,
    key,
  ])
}

const mine = (place: Place) =>
  isHosted(place) ? place.account.store.getState().me?.username : place.app.useP2p.getState().me

const blocked = (place: Place, author: string) =>
  isHosted(place)
    ? place.account.store.getState().blocked[author] === true
    : place.app.useP2p
        .getState()
        .contacts.some(contact => contact.ik === author && contact.state === 'blocked')

// The device tally doesn't need plaintext. Only the separate cue path reads it.
function authored(row: Row) {
  if (row.source === 'hosted') {
    const { place, key, message: m } = row
    const expected =
      m.thread_root_id !== null
        ? threadKey(m.thread_root_id)
        : m.dm_id !== null
          ? `d${m.dm_id}`
          : `c${m.channel_id}`
    return (
      expected === key &&
      (inDm(place) ? m.dm_id === place.dmId : m.dm_id === null) &&
      m.kind === 'user' &&
      !m.call &&
      !m.follow &&
      !m.unreadable &&
      !m.automation &&
      !isWebhookMessage(m) &&
      m.edited_at === null &&
      !('bot' in m.author && m.author.bot) &&
      !blocked(place, m.author.username)
    )
  }
  const { place, message: m } = row
  return (
    !m.call &&
    !m.system &&
    !m.auto &&
    !m.hook &&
    !m.guest &&
    !m.follow &&
    !m.pending &&
    !m.failed &&
    !m.removed &&
    !m.unreadable &&
    !m.unavailable &&
    !m.slowHidden &&
    !m.archived &&
    m.edited === null &&
    !blocked(place, m.sender)
  )
}

function visibleText(row: Row) {
  if (row.source === 'hosted') {
    const { place, message: m } = row
    if (m.poll || m.forward) return null
    const s = place.account.store.getState()
    if (m.e2ee) {
      const inner = s.e2ee.shown[m.id]
      if (inner?.kind !== 'ok' || inner.inner.poll || sealedViewOf(s, m)?.text != null) return null
      return sealedTextOf(s, m)
    }
    return shownBody(m.content, m.rich_embeds ?? [])
  }
  const { message: m } = row
  return m.poll || m.fwd ? null : shownContent(m)
}

function live(event: FxDelivery, now: number) {
  const author = event.source === 'hosted' ? event.message.author.username : event.message.sender
  if (author === mine(event.place)) return event.via === 'ack'
  if (event.source === 'hosted') return event.via === 'message'
  return (
    event.via === 'push' &&
    !event.message.late &&
    p2pLive(event.via, true, event.message.sentTs, now)
  )
}

const validCount = (count: number | null) =>
  count === null || (Number.isSafeInteger(count) && count >= 0)

// A conversation's streak counts its thread replies with it.
export function streakKey(place: HostedDm | P2pDm) {
  if (isHosted(place)) return place.id
  const home = place.list === 'main' ? place : P2pDm.open(place.app, place.room)
  return JSON.stringify([place.app.localId, place.app.useP2p.getState().me, home.id])
}

export function createArrivals(clock: Time, profileFor?: (place: Place) => FxAccount | null) {
  const messages = createGate(MESSAGE_GATE.scopeMs, MESSAGE_GATE.globalMs)
  const reactions = createGate(REACTION_GATE.scopeMs, REACTION_GATE.globalMs)
  const activity = createGate(0, 0)
  const views = new Map<string, FxList>()
  const pending = new Map<FxList, Cancel>()
  const senders = new Map<string, () => void>()

  const find = (row: Address, kind: 'messages' | 'reactions' | 'moments') => {
    const view = views.get(address(row))
    if (!view || view.place.account !== row.place.account || !view.handle.enabled(kind)) return null
    if (
      !isHosted(row.place) &&
      (!row.place.app.isCurrent() || isHosted(view.place) || view.place.app !== row.place.app)
    )
      return null
    return view
  }
  const count = (event: FxDelivery) => {
    const { place } = event
    const own = event.via === 'ack'
    if (!own && !inDm(place)) return false
    const profile = profileFor?.(place)
    if (!profile || profile.account !== place.account || !profile.member()) return false
    const scope = address(event)
    if (!activity.allow(scope, String(event.message.id), clock.elapsed())) return 'duplicate'
    if (
      inDm(place) &&
      (!isHosted(place) ||
        !place.account.store.getState().dms.find(dm => dm.id === place.dmId)?.is_self)
    )
      profile.noteDm(streakKey(place), own ? 'me' : 'them', dayOf(new Date(clock.now())))
    if (!own) return false
    const milestone = profile.countSent()
    if (milestone !== null) {
      place.account.store.getState().showToast(milestoneLine(milestone))
      senders.get(scope)?.()
    }
    return (
      event.first === true &&
      (event.source === 'hosted' ? event.message.thread_root_id === null : !event.message.thread)
    )
  }

  // A newly arrived row or an optimistic reaction chip may still be awaiting its
  // first layout. Keep the id only, and drop it if the list changes in the meantime.
  const afterLayout = (list: FxList, play: () => void) => {
    if (pending.has(list)) return false
    const key = address(list)
    pending.set(
      list,
      clock.frame(() => {
        pending.delete(list)
        if (views.get(key) === list && address(list) === key) play()
      })
    )
    return true
  }
  const replay = (row: Row) => {
    const list = find(row, 'messages')
    if (!list || !authored(row)) return null
    const content = visibleText(row)
    const effect = content && replayEffect(content, inDm(row.place))
    const id = String(row.message.id)
    if (!effect || !list.rect(id)) return null
    return () => list.handle.play({ kind: 'messages', effect, target: () => list.rect(id) })
  }
  const forget = (list: FxList) => {
    pending.get(list)?.()
    pending.delete(list)
    list.handle.stop()
  }
  return {
    sender(row: Address, play: () => void) {
      const scope = address(row)
      senders.set(scope, play)
      return () => {
        if (senders.get(scope) === play) senders.delete(scope)
      }
    },
    register(list: FxList) {
      const scope = address(list)
      const previous = views.get(scope)
      if (previous) forget(previous)
      views.set(scope, list)
      return () => {
        if (views.get(scope) !== list) return
        views.delete(scope)
        forget(list)
      }
    },
    cancel() {
      for (const stop of pending.values()) stop()
      pending.clear()
    },
    dispose() {
      for (const list of views.values()) forget(list)
      views.clear()
      senders.clear()
    },
    canReplay: (row: Row) => replay(row) !== null,
    replay: (row: Row) => replay(row)?.() ?? false,
    message(event: FxDelivery) {
      if (!live(event, clock.now()) || !authored(event)) return false
      const { place } = event
      const id = String(event.message.id)
      const first = count(event)
      if (first === 'duplicate') return false
      const list = find(event, first ? 'moments' : 'messages')
      if (!list || !list.atBottom()) return false
      if (first)
        return afterLayout(list, () => {
          list.handle.play({
            kind: 'moments',
            effect: 'confetti',
            target: () => (list.atBottom() ? list.rect(id) : null),
          })
        })
      const text = visibleText(event)
      if (!text) return false
      const effect = decideMessage(
        {
          id,
          scope: address(list),
          text,
          dm: inDm(place),
          kind: 'user',
          live: true,
          blocked: false,
          placeOn: true,
        },
        messages,
        clock.elapsed()
      )
      if (!effect) return false
      const author =
        event.source === 'hosted' ? event.message.author.username : event.message.sender
      return afterLayout(list, () => {
        list.handle.play({
          kind: 'messages',
          effect,
          target: () => (list.atBottom() && !blocked(place, author) ? list.rect(id) : null),
        })
      })
    },
    reaction(event: FxReaction) {
      const list = find(event, 'reactions')
      if (!list) return false
      const { actor, emoji, added, count, previous, place } = event
      const id = String(event.id)
      if (
        !added ||
        !actor ||
        event.automation ||
        isKeyedAuthor(actor) ||
        !looksLikeEmoji(emoji) ||
        !validCount(count) ||
        !validCount(previous) ||
        !list.rect(id) ||
        blocked(place, actor)
      )
        return false
      const own = actor === mine(place)
      if (own !== (event.via === 'toggle')) return false
      if (
        event.source === 'peer' &&
        event.via !== 'toggle' &&
        !p2pLive(event.via, true, event.sentAt, clock.now())
      )
        return false
      const result = decideReaction(
        {
          messageId: id,
          scope: address(list),
          emoji,
          reactor: actor,
          count,
          previous,
          added,
          mine: own,
          reactorBlocked: false,
          byAutomation: false,
          onScreen: true,
          placeOn: true,
        },
        reactions,
        clock.elapsed()
      )
      if (!result) return false
      return afterLayout(list, () => {
        list.handle.play({
          kind: 'reactions',
          emoji,
          target: () => (blocked(place, actor) ? null : list.rect(id, emoji)),
        })
      })
    },
  }
}
