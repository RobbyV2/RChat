import type { Cancel } from '../clock'
import { time } from '../platform/time'
import type { Message, WsEvent } from '../types'
import { compareId, type Entry, type Position } from './frames'

const KEEP = 120_000
const MAX_HELD = 2_048

type Stamped = { expires: number; at: Position }
type Waiting = Entry & { expires: number }

// Events from two streams have no shared sequence. Order updates to the same
// value by stream time, breaking ties consistently across the two sockets.
function compare(a: Position, b: Position) {
  return compareId(a.id, b.id) || (a.stream < b.stream ? -1 : a.stream > b.stream ? 1 : 0)
}

// Only updates to the same value supersede each other. A later edit does
// not cancel a reaction, nor does a reaction to one emoji cancel another.
function field(event: Entry['event']) {
  switch (event.type) {
    case 'reaction_added':
    case 'reaction_removed':
      return 'reaction/' + event.emoji
    case 'message_pinned':
    case 'message_unpinned':
      return 'pin'
    case 'embeds_removed':
      return 'embed/' + event.ord + '/' + event.banner
    default:
      return event.type
  }
}

export type Delivery = {
  deliver(event: WsEvent): void
  known(id: number): boolean
  resync(servers: string[]): void
}

export class GroupEvents {
  // Stay active through fallback and replay until this account disconnects.
  split = false
  private readonly seen = new Map<string, number>()
  private readonly deleted = new Map<number, number>()
  private readonly removed = new Map<number, { expires: number; byAuthor: boolean }>()
  private readonly messages = new Map<number, number>()
  private readonly latest = new Map<string, Stamped>()
  private readonly held = new Map<number, Waiting[]>()
  private pending = 0
  private sweep: Cancel | null = null

  constructor(private readonly out: Delivery) {}

  private prune(now: number) {
    // Entries are inserted in expiry order. A newer timestamp goes to the end.
    const drop = <K, V extends number | { expires: number }>(table: Map<K, V>) => {
      for (const [key, value] of table) {
        if ((typeof value === 'number' ? value : value.expires) > now) break
        table.delete(key)
      }
    }
    drop(this.seen)
    drop(this.deleted)
    drop(this.messages)
    drop(this.removed)
    drop(this.latest)
  }

  private scheduleSweep() {
    if (this.sweep) return
    this.sweep = time().after(KEEP, () => {
      this.sweep = null
      const now = time().elapsed()
      this.prune(now)
      for (const [id, list] of this.held) {
        const kept = list.filter(item => item.expires > now)
        this.pending -= list.length - kept.length
        if (kept.length) this.held.set(id, kept)
        else this.held.delete(id)
      }
      if (this.seen.size || this.held.size || this.latest.size || this.messages.size)
        this.scheduleSweep()
    })
  }

  private take(id: number) {
    const list = this.held.get(id) ?? []
    this.held.delete(id)
    this.pending -= list.length
    return list
  }

  forget(server: string) {
    for (const [id, list] of this.held) if (list[0].event.server === server) this.take(id)
  }

  clear() {
    this.split = false
    this.sweep?.()
    this.sweep = null
    this.seen.clear()
    this.latest.clear()
    this.messages.clear()
    this.deleted.clear()
    this.removed.clear()
    this.held.clear()
    this.pending = 0
  }

  // The normal history loader can supply a missing base while the sockets
  // are changing over. Keep a deletion authoritative even over a late page.
  private deletedMessage(id: number) {
    return (this.deleted.get(id) ?? 0) > time().elapsed()
  }

  // Attachment removal must reach the existing unhost/cleanup path even
  // for a closed channel. A late page or message must not restore the file.
  private withRemovals(message: Message): Message {
    const removed = this.removed.get(message.id)
    if (!removed || !message.media || removed.expires <= time().elapsed()) return message
    return {
      ...message,
      media: { ...message.media, removed: true, removed_by_author: removed.byAuthor },
    }
  }

  // A normal history or pins request can overlap either socket. Keep the
  // server's original page length for pagination, then filter at install.
  history(rows: Message[]) {
    if (!this.deleted.size && !this.removed.size) return rows
    return rows.filter(m => !this.deletedMessage(m.id)).map(m => this.withRemovals(m))
  }

  // Updates held for a missing base can only run after the store commits.
  loadedPage(rows: Message[]) {
    if (!this.split) return
    for (const m of rows) if (m.channel_id !== null) this.loaded(m.id)
  }

  private loaded(id: number) {
    const now = time().elapsed()
    if (this.deletedMessage(id)) return
    // The HTTP catch-up may win a race with a fallback replay. Never
    // notify for a base message a second time or increment a thread twice.
    if (!this.messages.has(id)) {
      this.messages.set(id, now + KEEP)
      this.scheduleSweep()
    }
    for (const item of this.take(id).sort((a, b) => compare(a.at, b.at)))
      if (item.expires > now && !this.deletedMessage(id)) this.update(id, item)
  }

  private update(id: number, { event, at }: Waiting) {
    const key = id + '/' + field(event)
    const previous = this.latest.get(key)
    if (previous && compare(at, previous.at) <= 0) return
    this.latest.delete(key)
    this.latest.set(key, { at, expires: time().elapsed() + KEEP })
    if (event.type === 'message_updated' && event.message)
      this.out.deliver({
        type: event.type,
        channel_id: event.channel_id,
        server: event.server,
        message: this.withRemovals(event.message),
      })
    else this.out.deliver(event)
  }

  apply({ event, at }: Entry) {
    const now = time().elapsed()
    this.prune(now)
    const key = at.stream + '/' + at.id
    if (this.seen.has(key)) return
    const expires = now + KEEP
    this.seen.set(key, expires)
    this.scheduleSweep()
    const erase = (id: number) => {
      if (this.deleted.has(id)) return false
      this.deleted.set(id, expires)
      this.take(id)
      return true
    }
    switch (event.type) {
      case 'typing':
        this.out.deliver(event)
        return
      case 'messages_deleted': {
        const ids = event.ids.filter(erase)
        if (ids.length) this.out.deliver({ ...event, ids })
        return
      }
      case 'message_deleted':
        if (erase(event.id)) this.out.deliver(event)
        return
      case 'media_removed':
        if (this.deleted.has(event.message_id)) return
        this.removed.delete(event.message_id)
        this.removed.set(event.message_id, { expires, byAuthor: event.removed_by_author })
        this.out.deliver(event)
        return
      case 'message': {
        const id = event.message.id
        if (this.deleted.has(id) || this.messages.has(id)) return
        this.messages.set(id, expires)
        this.out.deliver({ ...event, message: this.withRemovals(event.message) })
        this.loaded(id)
        return
      }
    }
    const id =
      event.type === 'message_updated'
        ? event.message
          ? event.message.id
          : event.id
        : event.message_id
    if (this.deleted.has(id)) return
    const item = { event, at, expires }
    if (this.messages.has(id) || this.out.known(id)) {
      this.loaded(id)
      this.update(id, item)
    } else {
      // A server may send an edit or an absolute reaction count before
      // the other socket delivers the message. Bound untrusted pending work.
      if (this.pending >= MAX_HELD) {
        this.out.resync([event.server])
        return
      }
      const list = this.held.get(id) ?? []
      list.push(item)
      this.held.set(id, list)
      this.pending++
    }
  }
}
