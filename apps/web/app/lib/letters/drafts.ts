import { randomHex } from '../bytes'
import { cell, type Cell, type Live } from '../place/live'
import { arr, exactObject, int, lit, obj, opt, parseJson, str } from '../schema'
import type { LetterDraft } from './types'

export interface StorageLike {
  readonly draftSession?: AbortSignal
  getItem(key: string): string | null
  setItem(key: string, value: string): void
  removeItem(key: string): void
}

export interface StoredDraft extends LetterDraft {
  v: 1
  id: string
  updatedAt: number
}

// The handoff store deliberately cannot enumerate keys. Keep the list of
// available slots in memory with the login, without duplicating any content.
const indexes = new WeakMap<StorageLike, { keys: Set<string>; revision: Cell<number> }>()
function index(storage: StorageLike) {
  let known = indexes.get(storage)
  if (!known) {
    known = { keys: new Set(), revision: cell(0) }
    indexes.set(storage, known)
  }
  return known
}

// A draft list can stay mounted underneath its editor.
export function draftRevision(storage: StorageLike): Live<number> {
  return index(storage).revision
}

// An account's handoff store can outlive a login. Use a fresh slot even if the
// same username signs in again, or the browser prevented cleanup on sign-out.
const sessions = new WeakMap<AbortSignal, WeakMap<StorageLike, StorageLike>>()

export function draftStorage(storage: StorageLike, session: AbortSignal): StorageLike {
  let stores = sessions.get(session)
  if (!stores) sessions.set(session, (stores = new WeakMap()))
  const current = stores.get(storage)
  if (current) return current
  const prefix = 'rchat_letter_session:' + randomHex(16) + ':'
  const bound: StorageLike = {
    draftSession: session,
    getItem(key) {
      session.throwIfAborted()
      return storage.getItem(prefix + key)
    },
    setItem(key, value) {
      session.throwIfAborted()
      storage.setItem(prefix + key, value)
    },
    removeItem(key) {
      session.throwIfAborted()
      storage.removeItem(prefix + key)
    },
  }
  const { keys, revision } = index(bound)
  const clear = () => {
    for (const key of keys) {
      try {
        storage.removeItem(prefix + key)
      } catch {
        // A blocked store must not prevent the rest of sign-out.
      }
    }
    keys.clear()
    revision.set(n => n + 1)
  }
  session.addEventListener('abort', clear, { once: true })
  if (typeof window !== 'undefined' && typeof window.addEventListener === 'function') {
    window.addEventListener(
      'pagehide',
      event => {
        if (!event.persisted) clear()
      },
      { signal: session }
    )
  }
  stores.set(storage, bound)
  return bound
}

export const draftKey = (origin: string, account: string, id: string) =>
  `rchat_letter_draft:${encodeURIComponent(origin)}:${encodeURIComponent(account.toLowerCase())}:${id}`

// A new letter opened from a profile gets an opaque id, never a name or
// address. Replies must have their exact parent and a conversation id.
const slot = /^rchat_letter_draft:[^:]+:[^:]+:(to:[0-9a-f]{32}|(?:all:)?[\w-]{1,128})$/
const messageId = str().refine(id => /^[\w-]{1,128}$/.test(id), 'a letter id')
const address = str({ min: 1, max: 320 }).refine(
  value => !/[\s,;]/u.test(value) && !/^@?(?:p2p[:~]|blind:)/i.test(value),
  'one account address or partial address'
)
const recipients = arr(address, { max: 500 })
const fields = {
  to: recipients,
  cc: recipients,
  bcc: recipients,
  subject: str({ max: 1000 }),
  body: str({ max: 200_000 }),
  parent: opt(messageId),
  cid: opt(messageId),
}
const saved = exactObject(
  obj({
    v: lit(1),
    id: str(),
    updatedAt: int({ min: 0, max: 8_640_000_000_000_000 }),
    ...fields,
  })
)

function matches(draft: StoredDraft, key: string) {
  const id = slot.exec(key)?.[1]
  if (draft.id !== key || !id || draft.to.length + draft.cc.length + draft.bcc.length > 500)
    return false
  if (id === 'new' || id.startsWith('to:'))
    return draft.parent === undefined && draft.cid === undefined
  return !!draft.cid && !!draft.parent && (id === draft.parent || id === 'all:' + draft.parent)
}

function read(storage: StorageLike, key: string): StoredDraft | null {
  const raw = storage.getItem(key)
  if (raw === null) return null
  const parsed = parseJson(raw, saved)
  if (!parsed.ok || !matches(parsed.value, key)) throw new Error('Invalid letter draft')
  return parsed.value
}

export const loadDraft = (storage: StorageLike, key: string): StoredDraft | null => {
  try {
    return slot.test(key) ? read(storage, key) : null
  } catch {
    return null
  }
}

export const saveDraft = (storage: StorageLike, key: string, draft: LetterDraft, now: number) => {
  if (
    !slot.test(key) ||
    (draft.sealed !== undefined && draft.sealed !== false) ||
    Object.keys(draft).some(k => k !== 'sealed' && !Object.hasOwn(fields, k))
  )
    return false
  const { to, cc, bcc, subject, body, parent, cid } = draft
  const value = saved.parse({
    v: 1,
    id: key,
    updatedAt: now,
    to,
    cc,
    bcc,
    subject,
    body,
    ...(parent !== undefined && { parent }),
    ...(cid !== undefined && { cid }),
  })
  if (!value.ok || !matches(value.value, key)) return false
  try {
    // Some browsers silently refuse writes. Check the exact bytes before
    // recording a draft or telling the editor that this revision is safe.
    const serialized = JSON.stringify(value.value)
    storage.setItem(key, serialized)
    if (storage.getItem(key) !== serialized) return false
    const { keys, revision } = index(storage)
    keys.add(key)
    revision.set(n => n + 1)
    return true
  } catch {
    return false
  }
}

export function deleteDraft(storage: StorageLike, key: string, expected?: StoredDraft) {
  if (!slot.test(key)) return false
  try {
    if (expected && !unchangedDraft(storage, key, expected)) return false
    storage.removeItem(key)
    if (storage.getItem(key) !== null) return false
  } catch {
    return false
  }
  const { keys, revision } = index(storage)
  keys.delete(key)
  revision.set(n => n + 1)
  return true
}

export function unchangedDraft(storage: StorageLike, key: string, expected: StoredDraft) {
  const current = loadDraft(storage, key)
  return current && JSON.stringify(current) === JSON.stringify(expected) ? current : null
}

export function listDrafts(storage: StorageLike, home: string, account: string) {
  const prefix = draftKey(home, account, '')
  let incomplete = false
  const rows: { draftId: string; draft: StoredDraft }[] = []
  const keys = new Set(index(storage).keys)
  keys.add(prefix + 'new')
  for (const key of keys) {
    if (!key.startsWith(prefix)) continue
    try {
      const draft = read(storage, key)
      if (draft) rows.push({ draftId: key.slice(prefix.length), draft })
    } catch {
      incomplete = true
    }
  }
  rows.sort((a, b) => b.draft.updatedAt - a.draft.updatedAt)
  return { rows, incomplete }
}

export function draftCount(storage: StorageLike, home: string, account: string) {
  return listDrafts(storage, home, account).rows.length
}

const normalize = (s: string) => s.normalize('NFKD').toLowerCase().replace(/\p{M}/gu, '')

// Search only visible addressing fields. A match must not disclose a body or Bcc.
export function matchesDraft(draft: StoredDraft, query: string) {
  const terms = normalize(query).split(/\s+/u).filter(Boolean)
  if (!terms.length) return true
  const text = normalize([draft.subject, ...draft.to, ...draft.cc].join('\n'))
  return terms.every(term => text.includes(term))
}
