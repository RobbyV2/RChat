import type { LetterDraft } from './types'
import { anything, parseJson } from '../schema'

export interface StorageLike {
  getItem(key: string): string | null
  setItem(key: string, value: string): void
  removeItem(key: string): void
}

export interface StoredDraft extends LetterDraft {
  v: 1
  id: string
  updatedAt: number
}

const cleanList = (value: unknown): string[] =>
  Array.isArray(value)
    ? value.filter(x => typeof x === 'string' && x.length <= 320).slice(0, 500)
    : []

const read = (value: unknown): StoredDraft | null => {
  if (!value || typeof value !== 'object' || Array.isArray(value)) return null
  const x = value as Record<string, unknown>
  if (x.v !== 1 || typeof x.id !== 'string' || typeof x.updatedAt !== 'number') return null
  if (typeof x.subject !== 'string' || typeof x.body !== 'string') return null
  const to = cleanList(x.to)
  const cc = cleanList(x.cc)
  const bcc = cleanList(x.bcc)
  if (to.length + cc.length + bcc.length > 500) return null
  return {
    v: 1,
    id: x.id,
    updatedAt: x.updatedAt,
    to,
    cc,
    bcc,
    subject: x.subject.slice(0, 1000),
    body: x.body.slice(0, 200_000),
    parent: typeof x.parent === 'string' ? x.parent : undefined,
    cid: typeof x.cid === 'string' ? x.cid : undefined,
  }
}

export const draftKey = (origin: string, account: string, id: string) =>
  `rchat_letter_draft:${origin}:${account.toLowerCase()}:${id}`

export const loadDraft = (storage: StorageLike, key: string): StoredDraft | null => {
  try {
    const raw = storage.getItem(key)
    if (!raw) return null
    const parsed = parseJson(raw, anything)
    return parsed.ok ? read(parsed.value) : null
  } catch {
    return null
  }
}

export const saveDraft = (storage: StorageLike, key: string, draft: LetterDraft, now: number) => {
  const addresses = [...draft.to, ...draft.cc, ...draft.bcc]
  if (addresses.length > 500 || addresses.some(address => address.length > 320)) return false
  const value: StoredDraft = {
    v: 1,
    id: key,
    updatedAt: now,
    to: cleanList(draft.to),
    cc: cleanList(draft.cc),
    bcc: cleanList(draft.bcc),
    subject: draft.subject.slice(0, 1000),
    body: draft.body.slice(0, 200_000),
    parent: draft.parent,
    cid: draft.cid,
  }
  try {
    // The session store may swallow a quota error. An older value at the same key
    // doesn't mean this edit was saved.
    const serialized = JSON.stringify(value)
    storage.setItem(key, serialized)
    return storage.getItem(key) === serialized
  } catch {
    return false
  }
}

export const deleteDraft = (storage: StorageLike, key: string) => {
  try {
    storage.removeItem(key)
    return storage.getItem(key) === null
  } catch {
    return false
  }
}
