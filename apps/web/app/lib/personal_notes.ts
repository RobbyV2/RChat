// Each person has a separate local record, so editing one note cannot replace another tab's edits.
import { isRecord } from './bytes'
import { localKeys, readLocal, versioned, writeLocal, type SettingPlace } from './settings'
import { obj, str } from './schema'

export const NOTE_LIMIT = 256
export const limitNote = (text: string) =>
  Array.from(text.slice(0, NOTE_LIMIT * 2))
    .slice(0, NOTE_LIMIT)
    .join('')
const codec = versioned(
  1,
  obj({ text: str() }).map(row => limitNote(row.text)),
  text => ({ text }),
  ''
)
type Notes = Record<string, string>
type Home = SettingPlace & { readonly origin: string }

export interface PersonalNotes {
  origin: string
  account: string
  hosted?: Notes
  peer?: { identity: string; notes: Notes }
}

const listeners = new Map<string, Set<() => void>>()

export function noteBook(home: Home, account: string, identity: string | null = null) {
  const prefix =
    home.scoped('rchat_notes:' + JSON.stringify([home.origin, account, identity])) + '/'
  const get = (person: string) => codec.decode(readLocal(prefix + person))
  const set = (person: string, value: string) => {
    const text = limitNote(value)
    const saved = writeLocal(prefix + person, text ? codec.encode(text) : null)
    if (saved) for (const listener of listeners.get(prefix) ?? []) listener()
    return saved
  }
  const entries = (): Notes => {
    const notes: Notes = Object.create(null)
    for (const key of localKeys(prefix).sort()) {
      const person = key.slice(prefix.length)
      const text = get(person)
      if (text) notes[person] = text
    }
    return notes
  }
  const subscribe = (fn: () => void) => {
    const group = listeners.get(prefix) ?? new Set()
    group.add(fn)
    listeners.set(prefix, group)
    const changed = (event: StorageEvent) => {
      if (event.key === null || event.key.startsWith(prefix)) fn()
    }
    const page = typeof window !== 'undefined' ? window : null
    page?.addEventListener?.('storage', changed)
    return () => {
      group.delete(fn)
      if (!group.size) listeners.delete(prefix)
      page?.removeEventListener?.('storage', changed)
    }
  }
  return { get, set, entries, subscribe }
}

const cleanNotes = (value: unknown): Notes | undefined => {
  if (!isRecord(value)) return undefined
  const notes: Notes = Object.create(null)
  for (const [person, text] of Object.entries(value)) {
    if (person && person.length <= 1024 && typeof text === 'string' && text)
      notes[person] = limitNote(text)
  }
  return Object.keys(notes).length ? notes : undefined
}

export function cleanPersonalNotes(value: unknown): PersonalNotes | undefined {
  if (
    !isRecord(value) ||
    typeof value.account !== 'string' ||
    !value.account ||
    typeof value.origin !== 'string' ||
    !value.origin
  )
    return undefined
  const hosted = cleanNotes(value.hosted)
  const peer =
    isRecord(value.peer) && typeof value.peer.identity === 'string' && value.peer.identity
      ? { identity: value.peer.identity, notes: cleanNotes(value.peer.notes) }
      : null
  if (!hosted && !peer?.notes) return undefined
  return {
    origin: value.origin,
    account: value.account,
    ...(hosted && { hosted }),
    ...(peer?.notes && { peer: { identity: peer.identity, notes: peer.notes } }),
  }
}

export const exportPersonalNotes = (home: Home, account: string, identity: string | null) =>
  cleanPersonalNotes({
    origin: home.origin,
    account,
    hosted: noteBook(home, account).entries(),
    ...(identity && { peer: { identity, notes: noteBook(home, account, identity).entries() } }),
  })

export function importPersonalNotes(
  home: Home,
  account: string,
  identity: string | null,
  doc: PersonalNotes
) {
  if (doc.origin !== home.origin || doc.account !== account) return false
  const peer = doc.peer && identity !== null && doc.peer.identity === identity ? doc.peer : null
  if (!doc.hosted && !peer) return false
  const apply = (notes: Notes, owner: string | null) => {
    const book = noteBook(home, account, owner)
    return Object.entries(notes).every(([person, text]) => book.set(person, text))
  }
  return (!doc.hosted || apply(doc.hosted, null)) && (!peer || apply(peer.notes, peer.identity))
}
