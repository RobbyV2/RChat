import { currentServer } from '../current_server'
import { previewText } from '../invite'
import { channelAllowed } from '../offline/owner'
import { loaded } from '../perms'
import type { P2pMessage } from '../p2p/dm'
import { p2pBucket } from '../p2p/palette_source'
import type { ServerView } from '../p2p/server'
import { channels } from '../place/channels'
import { featureAt, isUnsupported } from '../place/feature'
import type { Live } from '../place/live'
import type { HostedServer, P2pRoom } from '../place/place'
import type { ShownPerson } from '../people'
import { maskOf } from '../profanity'
import { lastingMessage } from '../selection'
import { sealedTextOf, sealedTimerOf } from '../slices/e2ee'
import type { Message } from '../types'

type Place = HostedServer | P2pRoom

const clipped = (text: string) => {
  const line = previewText(text, true)
  return line.length > 120 ? line.slice(0, 119) + '…' : line
}

// Never read a messages endpoint from a preview. The text of a sealed
// envelope must already be open on this device.
function hostedLine(place: HostedServer, channel: number, message: Message) {
  const s = place.account.store.getState()
  if (
    message.kind !== 'user' ||
    message.id <= 0 ||
    message.channel_id !== channel ||
    message.dm_id !== null ||
    message.thread_root_id != null ||
    !lastingMessage(message) ||
    message.no_previews ||
    message.forward ||
    message.follow ||
    message.webhook ||
    Object.hasOwn(s.blocked, message.author.username)
  )
    return null
  if (message.e2ee) {
    const opened = s.e2ee.shown[message.id]
    if (opened?.kind !== 'ok' || opened.mismatch || sealedTimerOf(s, message)) return null
  }
  const text = message.e2ee ? sealedTextOf(s, message) : message.content
  return text ? clipped(maskOf(s)(text)) : null
}

export function peerLine(
  message: P2pMessage,
  blocked: ReadonlySet<string>,
  mask: (s: string) => string
) {
  if (
    message.pending ||
    message.failed ||
    message.removed ||
    message.slowHidden ||
    message.noThread ||
    message.thread ||
    message.unreadable ||
    message.unavailable ||
    message.system ||
    message.auto ||
    message.hook ||
    message.call ||
    message.expiresAt != null ||
    message.fwd ||
    message.follow ||
    message.embedsHidden ||
    blocked.has(message.sender)
  )
    return null
  return clipped(mask(message.body)) || null
}

export function hostedActivity(place: HostedServer, ids: Iterable<string>) {
  const s = place.account.store.getState()
  let at: number | null = null
  if (!loaded()) return at
  for (const id of ids) {
    const key = 'c' + id
    const message = s.messages[key]?.at(-1)
    if (!message || s.stale[key] || !channelAllowed(place.account, place.server, Number(id)))
      continue
    if (hostedLine(place, Number(id), message)) at = Math.max(at ?? 0, message.created_at)
  }
  return at
}

export function peerActivity(place: P2pRoom, view: ServerView, ids: Iterable<string>) {
  const { app, account } = place
  const p = app.useP2p.getState()
  const s = account.store.getState()
  const index = account.indexer.paletteIndex()
  let at: number | null = null
  if (!app.isCurrent() || view.awaitingAcl || view.me !== 'join') return at
  for (const ch of ids) {
    if (p.chat?.room === view.id && p.chat.ch === ch) {
      const m = p.chat.messages.at(-1)
      if (
        m &&
        peerLine(
          m,
          new Set(p.contacts.filter(c => c.state === 'blocked').map(c => c.ik)),
          maskOf(s)
        )
      )
        at = Math.max(at ?? 0, Math.floor(m.ts / 1000))
    }
    const docs = index?.docsIn(p2pBucket(view.id, ch, app))
    if (docs)
      for (const d of docs)
        if (d.kind === 'message' && d.at > (at ?? 0) && account.indexer.docVisible(s, d)) at = d.at
  }
  return at
}

function permitted(place: Place, id: string) {
  const { account } = place
  const s = account.store.getState()
  if (!s.me || s.guest || s.streamer || s.signedOut || s.authExpired || !loaded()) return false
  if (place.kind === 'hostedServer') {
    const ch = currentServer(s, place.server)?.channels.find(c => String(c.id) === id)
    return ch?.kind === 'text' && !ch.sensitive && channelAllowed(account, place.server, ch.id)
  }
  const { app, room } = place
  const p = app.useP2p.getState()
  const v = p.servers[room]
  return (
    s.settings.p2p &&
    app.isCurrent() &&
    p.account === s.me.username &&
    p.enabled &&
    !!p.me &&
    !p.reader &&
    !p.elsewhere &&
    v?.me === 'join' &&
    !v.awaitingAcl &&
    v.channels.some(c => c.id === id && !c.gone && !c.sensitive && c.kind === 'text') &&
    app.peerVisible(p, room, id)
  )
}

// Reuse a mounted card's local page read through unrelated account updates.
// The last reader releases both the subscription and the message.
type MountedLine = { allowed(): boolean; line: Live<string | null> }
const mounted = new WeakMap<P2pRoom, Map<string, MountedLine>>()

export function snippetsFor(place: Place): (id: string) => Live<string | null> | undefined {
  const { account } = place
  const mark = account.lifetime.sessionMark()
  const { token, me } = account.store.getState()
  const username = me?.username
  const identity = place.kind === 'p2pRoom' ? place.app.useP2p.getState().me : null
  return id => {
    const allowed = () =>
      !mark.aborted &&
      account.store.getState().token === token &&
      account.store.getState().me?.username === username &&
      (place.kind === 'hostedServer' || place.app.useP2p.getState().me === identity) &&
      permitted(place, id)
    if (!allowed()) return
    if (place.kind === 'hostedServer') {
      const key = 'c' + id
      return {
        get() {
          if (!allowed()) return null
          const state = account.store.getState()
          const row = state.messages[key]?.at(-1)
          if (!row || state.stale[key] || state.newer[key]?.more) return null
          return hostedLine(place, Number(id), row)
        },
        subscribe(changed) {
          const off = [
            account.store.subscribe(changed),
            account.viewing.useViewing.subscribe(changed),
          ]
          return () => off.forEach(stop => stop())
        },
      }
    }
    const { app, room } = place
    const open = mounted.get(place)?.get(id)
    if (open?.allowed()) return open.line
    let held: { seq: number; message: P2pMessage } | null = null
    const get = () => {
      if (!allowed() || !held) return null
      const p = app.useP2p.getState()
      if (p.servers[room]?.seq !== held.seq) return null
      const blocked = new Set(p.contacts.filter(c => c.state === 'blocked').map(c => c.ik))
      return peerLine(held.message, blocked, maskOf(account.store.getState()))
    }
    const listeners = new Set<() => void>()
    const changed = () => listeners.forEach(notify => notify())
    const watch = () => {
      let generation = 0
      let last: number | undefined
      const read = () => {
        const seq = allowed() ? app.useP2p.getState().servers[room]?.seq : undefined
        if (seq !== last) {
          last = seq
          const turn = ++generation
          held = null
          if (seq !== undefined)
            void app
              .p2pRecent(room, id)
              .then(rows => {
                const message = rows?.at(-1)
                if (turn !== generation || !message || !allowed()) return
                held = { seq, message }
                changed()
              })
              .catch(() => {})
        }
        changed()
      }
      const off = [
        account.store.subscribe(read),
        account.viewing.useViewing.subscribe(read),
        app.useP2p.subscribe(read),
      ]
      read()
      return () => {
        ++generation
        held = null
        off.forEach(stop => stop())
      }
    }
    let release: () => void
    const line: Live<string | null> = {
      get,
      subscribe(notify) {
        listeners.add(notify)
        if (listeners.size === 1) {
          const lines = mounted.get(place) ?? new Map<string, MountedLine>()
          lines.set(id, { allowed, line })
          mounted.set(place, lines)
          release = watch()
        }
        return () => {
          listeners.delete(notify)
          if (listeners.size) return
          const lines = mounted.get(place)
          if (lines?.get(id)?.line === line) lines.delete(id)
          release()
        }
      },
    }
    return line
  }
}

export type Speakers = { people: ShownPerson[]; peer: boolean }
export function voiceFaces(
  place: Place,
  allowed: ReadonlyMap<string, unknown>
): Speakers | undefined {
  const s = place.account.store.getState()
  if (s.streamer || s.settings.member_lists === false) return
  const roster = featureAt(channels, place)
  if (isUnsupported(roster)) return
  const peer = place.kind === 'p2pRoom'
  const blocked = peer
    ? new Set(
        place.app.useP2p
          .getState()
          .contacts.filter(c => c.state === 'blocked')
          .map(c => c.ik)
      )
    : null
  const unique = new Map<string, ShownPerson>()
  for (const [channel, people] of roster.ends.get().voices) {
    if (!allowed.has(channel)) continue
    for (const person of people) {
      if (blocked ? blocked.has(person.username) : Object.hasOwn(s.blocked, person.username))
        continue
      unique.set(person.username, person)
      if (unique.size === 3) break
    }
    if (unique.size === 3) break
  }
  return unique.size ? { people: [...unique.values()], peer } : undefined
}
