import { LetterKind } from '../../fed/gen/rchat/fed/v1/letters_pb'
import type { LetterThread, Via } from '../../letters/types'
import {
  applyLetterRules,
  MAX_LETTER_RULES,
  validPattern,
  type LetterRule,
} from '../../letters/rules'
import type { Contact } from '../contacts'
import type { P2pDatabase, P2pStore } from '../db'
import type { ProfileWire } from '../profile_posts/model'
import { keyId } from '../keys'
import { clip } from '../rate'
import {
  ancestors,
  checkPath,
  fieldFor,
  readObject,
  type Destination,
  type Field,
  type SignedMessage,
} from './objects'

export const LIFETIME = 30 * 86400
export const isContact = (c?: Contact) => c?.state === 'mutual' && !c.ignored
export const withheld = (c?: Contact) => c?.state === 'blocked' || !!c?.ignored

export const ruleKey = (owner: string) => 'letters_rules:' + owner

export function peerRules(value: unknown): LetterRule[] {
  if (!Array.isArray(value) || value.length > MAX_LETTER_RULES) return []
  return value.filter(
    r =>
      r &&
      typeof r.pattern === 'string' &&
      validPattern(r.pattern) &&
      typeof r.enabled === 'boolean' &&
      typeof r.stop === 'boolean' &&
      ['sender', 'body', 'subject'].includes(r.field) &&
      ['pin', 'mute', 'archive', 'mark_read'].includes(r.action)
  )
}

// Only this payload contains text. The device sealing adapter also protects it
// on encrypted installations and opens it inside the encrypted device export.
export interface PeerObject {
  owner: string
  room: string
  id: string
  wire:
    | { encoded: string; earlier?: string[]; bcc?: string[]; snapshots?: string[] }
    | { subject: string; body: string; author: string }
    | ProfileWire
  unreadable?: true
}
export interface PeerCopy {
  owner: string
  cid: string
  id: string
  via: Via
  source: string | null
  at: number
  read: boolean
  files: string[]
}
export interface PeerThread {
  owner: string
  cid: string
  latest: string
  at: number
  count: number
  unread: number
  sent: boolean
  pinned?: boolean
  muted?: boolean
  folder: LetterThread['folder']
  trashed?: number
  request?: { id: string; author: string; source: string; accepted: boolean }
}
export interface DeliveryJob extends Destination {
  owner: string
  id: string
  cid: string
  created: number
  pass: boolean
  carrier?: string
  status: 'waiting' | 'sent' | 'expired' | 'unsupported'
  files: string[]
}

export function storedMessage(row?: PeerObject) {
  if (!row || row.unreadable || !('encoded' in row.wire)) return null
  const m = readObject(row.wire.encoded, undefined, row.wire.snapshots)
  return m && typeof m !== 'string' && m.id === row.id ? m : null
}

export async function heldPath(db: P2pDatabase, owner: string, id: string) {
  const last = storedMessage(await db.get('letters_objects', [owner, id]))
  if (!last) throw new Error('That message is unavailable on this device.')
  const tx = db.transaction(['letters_box', 'letters_objects'])
  const path: SignedMessage[] = []
  for (const key of [...ancestors(last), id]) {
    const held = await tx.objectStore('letters_box').get([owner, key])
    const row =
      key === id ? last : storedMessage(await tx.objectStore('letters_objects').get([owner, key]))
    if (!held || held.cid !== last.cid || !row)
      throw new Error('Earlier messages are missing on this device.')
    path.push(row)
  }
  await tx.done
  checkPath(path)
  return path
}

const tables = ['letters_objects', 'letters_box', 'letters_threads', 'letters_outbox'] as const
export const threads = (db: P2pDatabase, owner: string) =>
  db.getAllFromIndex('letters_threads', 'owner', owner)

export interface Arrival {
  owner: string
  path: SignedMessage[]
  // A null source is an original send. Only the author's outbox contains Bcc names.
  source: string | null
  carrier?: boolean
  accountBcc?: string[]
  via: Field | 'author'
  destinations: Destination[]
  now: number
  current: () => boolean
}

// The signed objects, this recipient's holdings and each authorized delivery
// commit together. In particular a retry can't double count or restore unread.
export async function land(store: P2pStore, a: Arrival) {
  const { owner, path, source, via, destinations, now } = a
  checkPath(path)
  const direct = path.at(-1)!
  const { cid, id } = direct
  if (
    source &&
    path[0].snapshots?.length &&
    ((!a.carrier && source !== direct.from) || destinations.length)
  )
    return false
  const room = 'letter:' + owner + ':' + cid
  const db = store.db
  const tx = db.transaction([...tables, 'contacts', 'self', 'meta'] as const, 'readwrite')
  const objects = tx.objectStore('letters_objects')
  const box = tx.objectStore('letters_box')
  const list = tx.objectStore('letters_threads')
  const out = tx.objectStore('letters_outbox')
  const contacts = tx.objectStore('contacts')
  const self = await tx.objectStore('self').get('me')
  if (
    !self ||
    keyId(self.ik.pk) !== owner ||
    self.moved ||
    (!source && self.moving) ||
    !a.current()
  )
    throw new Error('This P2P identity changed. Reopen Letters.')
  if (source && !isContact(await contacts.get(source))) return false
  const author = source ? await contacts.get(a.carrier ? source : direct.from) : undefined
  if (withheld(author)) return false
  // The selection can change while a file is being prepared or uploaded.
  // Commit only while each quoted source is still held in an accepted box.
  if (!source && direct.core.kind === LetterKind.FORWARD) {
    if (!direct.quotes?.length || direct.quotes.length !== direct.core.share.length) return false
    for (const quote of direct.quotes) {
      const copy = await box.get([owner, quote.source])
      if (!copy) return false
      const thread = await list.get([owner, copy.cid])
      const earlier = storedMessage(await objects.get([owner, quote.source]))
      if (
        !thread?.count ||
        thread.request ||
        thread.folder === 'requests' ||
        thread.folder === 'trash' ||
        !earlier ||
        earlier.cid !== copy.cid ||
        earlier.core.body !== quote.body ||
        earlier.core.subject !== quote.subject ||
        earlier.core.author !== quote.author ||
        Number(earlier.core.ts) !== quote.ts ||
        quote.files?.some(f => !copy.files.includes(f.root))
      )
        return false
      if (withheld(await contacts.get(earlier.from))) return false
    }
  }
  const before = await list.get([owner, cid])
  if (before?.count === 0) return false // Ignored request. Suppress retries until expiry.
  const request = before?.request
  const prior = await box.get([owner, id])
  if (prior && !source) throw new Error('This message has already been sent.')
  if (request && !(request.accepted && request.id === id && request.source === source && source))
    return false
  if (prior && !request && prior.via !== 'chain') return false
  if (!before && source && !isContact(author)) {
    const pending = (await list.index('owner').getAll(owner)).filter(t => t.request)
    if (pending.length >= 50 || pending.filter(t => t.request?.author === direct.from).length >= 3)
      return false
    if (!a.current()) return false
    await objects.put({
      owner,
      room,
      id,
      wire: {
        author: direct.from,
        subject: direct.core.subject,
        body: clip(direct.core.body, 500),
      },
    })
    await box.put({ owner, cid, id, source, via, at: now, read: false, files: [] })
    await list.put({
      owner,
      cid,
      latest: id,
      at: now,
      count: 1,
      unread: 1,
      sent: false,
      folder: 'requests',
      request: { id, author: direct.from, source, accepted: false },
    })
    await tx.done
    return false
  }

  const accepted: Destination[] = []
  for (const r of destinations) {
    if (isContact(await contacts.get(r.peer))) accepted.push(r)
    else if (!source) throw new Error('Choose current P2P contacts only.')
  }
  const additions: SignedMessage[] = []
  for (const m of path) {
    const held = await box.get([owner, m.id])
    if (held && held.cid !== cid) return false
    if (!held || (m === direct && request)) additions.push(m)
    // A device can only use its own locally held ancestors when sending a reply.
    if (!source && m !== direct && !held) throw new Error('That message is no longer available.')
  }
  const count = (before && !request ? before.count : 0) + additions.length
  if (count > 2000) throw new Error('This letter is full. Start a new letter.')
  // Only accepted, incoming direct copies run this identity's local rules.
  // Sender patterns must match a case-sensitive P2P key before generic folding.
  const rules =
    source && !request
      ? peerRules(await tx.objectStore('meta').get(ruleKey(owner))).filter(
          r => r.field !== 'sender' || r.pattern.trim() === direct.core.author
        )
      : []
  const actions = applyLetterRules(rules, {
    from: direct.core.author,
    subject: direct.core.subject,
    body: direct.core.body,
  })
  const read = !source || actions.has('mark_read')
  if (!a.current()) throw new Error('The P2P session changed.')
  try {
    for (const m of additions) {
      await objects.put({
        owner,
        room,
        id: m.id,
        wire: {
          encoded: m.wire,
          ...(m.snapshots?.length ? { snapshots: m.snapshots } : {}),
          ...(!source && m === direct && a.accountBcc?.length ? { bcc: a.accountBcc } : {}),
        },
      })
      await box.put({
        owner,
        cid,
        id: m.id,
        source,
        via: m === direct ? via : 'chain',
        at: now,
        read: read || m !== direct,
        files: m.files.map(f => f.h),
      })
    }
    if (prior?.via === 'chain') await box.put({ ...prior, source, via, at: now, read })
    await list.put({
      owner,
      cid,
      latest: id,
      at: now,
      count,
      folder: actions.has('archive') ? 'archive' : 'inbox',
      pinned: actions.has('pin') || !!before?.pinned,
      muted: actions.has('mute') || !!before?.muted,
      sent: !source || !!before?.sent,
      unread: (request ? 0 : (before?.unread ?? 0)) + Number(!read),
    })
    const files = [...new Set(path.flatMap(m => m.files.map(f => f.h)))]
    for (const r of accepted) {
      await out.put({
        owner,
        cid,
        id,
        ...r,
        created: now,
        pass: !!source,
        status: 'waiting',
        files,
      })
    }
    await tx.done
    return true
  } catch (error) {
    try {
      tx.abort()
    } catch {
      /* The database may have aborted it already. */
    }
    await tx.done.catch(() => {})
    throw error
  }
}

export type Change =
  | 'read'
  | 'archive'
  | 'trash'
  | 'restore'
  | 'accept'
  | 'ignore'
  | 'purge'
  | 'pin'
  | 'unpin'
  | 'mute'
  | 'unmute'
export async function change(
  db: P2pDatabase,
  owner: string,
  cid: string,
  what: Change,
  now: number,
  release?: (hashes: string[]) => Promise<void>
) {
  const tx = db.transaction([...tables], 'readwrite')
  const list = tx.objectStore('letters_threads')
  const thread = await list.get([owner, cid])
  if (!thread) return
  const box = tx.objectStore('letters_box')
  const all = () => box.index('thread').getAll([owner, cid])
  const released = new Set<string>()
  if (what === 'ignore' || what === 'purge') {
    if (what === 'ignore' && !thread.request) return
    if (
      what === 'purge' &&
      ((!thread.request && thread.trashed === undefined) ||
        (thread.trashed ?? thread.at) > now - LIFETIME)
    )
      return
    for (const m of await all()) {
      for (const h of m.files) released.add(h)
      await box.delete([owner, m.id])
      await tx.objectStore('letters_objects').delete([owner, m.id])
    }
    const out = tx.objectStore('letters_outbox')
    for (const job of await out.index('thread').getAll([owner, cid]))
      if (!job.carrier) await out.delete([owner, job.id, job.peer])
    await list.delete([owner, cid])
    if (what === 'ignore')
      await tx.objectStore('letters_threads').put({
        ...thread,
        folder: 'trash',
        trashed: now,
        unread: 0,
        count: 0,
        request: undefined,
      })
  } else {
    if (what === 'accept' && thread.request) thread.request.accepted = true
    else if (what === 'read') {
      for (const m of await all()) if (!m.read) await box.put({ ...m, read: true })
      thread.unread = 0
    } else if (what === 'pin' || what === 'unpin') thread.pinned = what === 'pin'
    else if (what === 'mute' || what === 'unmute') thread.muted = what === 'mute'
    else if (!thread.request && what !== 'accept') {
      thread.folder = what === 'restore' ? 'inbox' : what
      thread.trashed = what === 'trash' ? now : undefined
    }
    await list.put(thread)
  }
  await tx.done
  if (released.size) await release?.([...released])
  return thread
}

export async function acknowledge(
  db: P2pDatabase,
  owner: string,
  id: string,
  peer: string,
  status: DeliveryJob['status']
) {
  const tx = db.transaction('letters_outbox', 'readwrite')
  const row = await tx.store.get([owner, id, peer])
  if (row?.status === 'waiting') await tx.store.put({ ...row, status })
  await tx.done
}

// A carrier is not a recipient. Keep one sealed-at-rest payload for all its
// jobs, outside the identity's mailbox, under a disjoint non-content id.
export async function queueCarrier(
  store: P2pStore,
  owner: string,
  path: SignedMessage[],
  destinations: Destination[],
  now: number,
  current: () => boolean
) {
  const direct = path.at(-1)!
  checkPath(path)
  const { id, cid, from: carrier } = direct
  if (
    !destinations.length ||
    new Set(destinations.map(d => d.peer)).size !== destinations.length ||
    destinations.some(
      d => d.peer === owner || d.via !== fieldFor(direct, path[0].core.salt, d.peer)
    )
  )
    throw new Error('The carrier recipients changed.')
  const tx = store.db.transaction(
    ['letters_objects', 'letters_outbox', 'contacts', 'self'],
    'readwrite'
  )
  const self = await tx.objectStore('self').get('me')
  if (
    !self ||
    keyId(self.ik.pk) !== owner ||
    self.moved ||
    self.moving ||
    !self.badge?.on ||
    self.badge.ik !== owner ||
    self.badge.sub !== carrier ||
    self.badge.exp <= now
  )
    throw new Error('The carrier badge changed.')
  for (const dest of destinations)
    if (!isContact(await tx.objectStore('contacts').get(dest.peer)))
      throw new Error('This contact changed.')
  if (!current()) throw new Error('The carrier changed.')
  try {
    await tx.objectStore('letters_objects').add({
      owner,
      room: 'letter:' + owner + ':' + cid,
      id: 'carry:' + id,
      wire: {
        encoded: direct.wire,
        earlier: path.slice(0, -1).map(m => m.wire),
        ...(path[0].snapshots?.length ? { snapshots: path[0].snapshots } : {}),
      },
    })
    for (const dest of destinations)
      await tx.objectStore('letters_outbox').add({
        owner,
        cid,
        id,
        carrier,
        ...dest,
        created: now,
        pass: false,
        status: 'waiting',
        files: [...new Set(path.flatMap(m => m.files.map(f => f.h)))],
      })
    await tx.done
  } catch (error) {
    try {
      tx.abort()
    } catch {
      /* Already aborted */
    }
    await tx.done.catch(() => {})
    throw error
  }
}

export async function carriedPath(db: P2pDatabase, job: DeliveryJob) {
  const row = await db.get('letters_objects', [job.owner, 'carry:' + job.id])
  if (!row || row.unreadable || !('encoded' in row.wire) || !row.wire.earlier) return null
  const path: SignedMessage[] = []
  for (const wire of [...row.wire.earlier, row.wire.encoded]) {
    const m = readObject(wire, undefined, path.length ? undefined : row.wire.snapshots)
    if (!m || typeof m === 'string') return null
    path.push(m)
  }
  checkPath(path)
  return path
}

export async function expireCarriers(db: P2pDatabase, owner: string, now: number) {
  const tx = db.transaction(['letters_outbox', 'letters_objects'], 'readwrite')
  const jobs = tx.objectStore('letters_outbox')
  const released = new Set<string>()
  for (const j of await jobs.getAll()) {
    if (j.owner !== owner || !j.carrier || j.created + LIFETIME > now) continue
    await tx.objectStore('letters_objects').delete([owner, 'carry:' + j.id])
    if (j.status === 'waiting' || j.files.length) {
      for (const hash of j.files) released.add(hash)
      await jobs.put({ ...j, status: j.status === 'waiting' ? 'expired' : j.status, files: [] })
    }
  }
  await tx.done
  return [...released]
}
