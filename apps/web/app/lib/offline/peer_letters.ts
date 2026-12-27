import { client } from '../client/client'
import { identityRecords } from '../client/identity_enrollment'
import { peerStorage } from '../client/keys'
import type { AccountSession } from '../client/session'
import { readLocal } from '../instances'
import { parseOn, p2pKey } from '../p2p/app/store'
import { ready as coreReady } from '../p2p/core_load'
import { P2pStore } from '../p2p/db'
import { keyId } from '../p2p/keys'
import { isId, peerIdOf } from '../p2p/letters/objects'
import { storedMessage, threads, withheld, type PeerThread } from '../p2p/letters/store'
import { checkedCopy, matchingMessages, type CopyMessage, type LetterCopy } from './letter_copy'

export interface PeerSlot {
  local: string
  ik: string
  name: string
}

export function peerSlots(account: AccountSession, username: string): PeerSlot[] {
  const rows = identityRecords(client.book.getState(), account.conn.origin, username) ?? []
  return rows.flatMap(row => {
    if (!row.ik || row.pendingImport || row.enrollment) return []
    const keys = peerStorage(account.conn, username, row.local)
    if (!parseOn(readLocal(keys.scoped(p2pKey(username))))) return []
    return [{ local: row.local, ik: row.ik, name: row.name }]
  })
}

function readable(t: PeerThread, owner: string) {
  return (
    t.owner === owner &&
    isId(t.cid) &&
    t.count > 0 &&
    !t.request &&
    (t.folder === 'inbox' || t.folder === 'archive')
  )
}

// Read only the selected identity's actual holdings. The object store also
// contains private carrier jobs and post records, neither of which is a copy.
export async function peerCopy(
  store: P2pStore,
  owner: string,
  cid: string,
  signal: AbortSignal
): Promise<LetterCopy | null> {
  signal.throwIfAborted()
  const tx = store.db.transaction([
    'self',
    'letters_box',
    'letters_objects',
    'letters_threads',
    'contacts',
  ])
  const self = await tx.objectStore('self').get('me')
  if (!self || self.moved || self.moving || keyId(self.ik.pk) !== owner) return null
  const thread = await tx.objectStore('letters_threads').get([owner, cid])
  if (!thread || !readable(thread, owner) || thread.cid !== cid) return null
  const messages: CopyMessage[] = []
  const hidden = new Map<string, boolean>()
  async function blocked(ik: string | null) {
    if (!ik || ik === owner) return false
    if (!hidden.has(ik)) hidden.set(ik, withheld(await tx.objectStore('contacts').get(ik)))
    return hidden.get(ik)
  }
  const copies = await tx.objectStore('letters_box').index('thread').getAll([owner, cid], 5001)
  if (copies.length > 5000) throw new Error('Open this large conversation in P2P Letters.')
  for (const held of copies) {
    signal.throwIfAborted()
    if (held.owner !== owner || held.cid !== cid || !isId(held.id)) continue
    const record = await tx.objectStore('letters_objects').get([owner, held.id])
    if (
      !record ||
      record.owner !== owner ||
      record.id !== held.id ||
      record.room !== 'letter:' + owner + ':' + cid
    )
      continue
    const message = storedMessage(record)
    if (!message || message.cid !== cid) continue
    if ((await blocked(message.from)) || (await blocked(held.source))) continue
    // A forwarder's own message can still be readable when a quoted author
    // is blocked. Filter before both offline search and display.
    const quotes: CopyMessage['quotes'] = []
    for (const { author, body, subject, ts } of message.quotes ?? []) {
      if (!(await blocked(peerIdOf(author)))) quotes.push({ author, body, subject, ts })
    }
    const { core } = message
    messages.push({
      id: held.id,
      author: core.author,
      subject: core.subject,
      body: core.body,
      ts: Math.min(held.at + 300, Number(core.ts)),
      quotes,
    })
  }
  await tx.done
  signal.throwIfAborted()
  messages.sort((a, b) => a.ts - b.ts || a.id.localeCompare(b.id))
  return messages.length ? checkedCopy({ v: 1, cid, saved: thread.at * 1000, messages }, cid) : null
}

export async function peerLibrary(
  account: AccountSession,
  username: string,
  slot: PeerSlot,
  signal: AbortSignal
) {
  const current = () => {
    signal.throwIfAborted()
    if (!peerSlots(account, username).some(s => s.local === slot.local && s.ik === slot.ik))
      throw new Error('This P2P identity is no longer available.')
  }
  current()
  const name = peerStorage(account.conn, username, slot.local).db
  if (!name) throw new Error('There are no local copies for this identity.')
  await coreReady()
  current()
  const store = await P2pStore.open(name)
  if (!store) throw new Error('There are no local copies for this identity.')
  const close = () => {
    signal.removeEventListener('abort', close)
    store.close()
  }
  try {
    current()
    const self = await store.self()
    if (!self || self.moved || self.moving || keyId(self.ik.pk) !== slot.ik)
      throw new Error('This P2P identity changed.')
    current()
    signal.addEventListener('abort', close, { once: true })
  } catch (error) {
    close()
    throw error
  }
  async function get(cid: string) {
    current()
    const row = await peerCopy(store!, slot.ik, cid, signal)
    current()
    return row
  }
  return {
    close,
    get,
    async list(query: string) {
      current()
      const rows = []
      const all = (await threads(store!.db, slot.ik))
        .filter(t => readable(t, slot.ik))
        .sort((a, b) => b.at - a.at)
      for (const thread of all) {
        const item = await get(thread.cid)
        if (!item || !matchingMessages(item, query).length) continue
        const latest = item.messages.at(-1)!
        rows.push({
          cid: item.cid,
          saved: item.saved,
          count: item.messages.length,
          subject: latest.subject,
          author: latest.author,
          bytes: new TextEncoder().encode(JSON.stringify(item)).length,
        })
      }
      current()
      return rows
    },
  }
}
