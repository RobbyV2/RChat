import { inCode, spliceText, type Trigger } from './autocomplete'
import { arr, bool, lit, obj, parseJson, str, type Infer } from './schema'
import { readLocal, writeLocal, type SettingPlace } from './settings'
import type { Live } from './place/live'

export const SNIPPET_LIMIT = 200
export const TEXT_LIMIT = 4000
const encodedLimit = 5_000_000
const validName = /^[\p{L}\p{N}_-]{1,32}$/u
const entry = obj({
  name: str({ max: 64 }).refine(name => validName.test(name), 'a snippet name'),
  text: str({ max: TEXT_LIMIT * 2 }).refine(
    text => !!text.trim() && Array.from(text).length <= TEXT_LIMIT && !text.includes('\r'),
    'a snippet'
  ),
})
const canon = (name: string) => name.normalize('NFC').toLowerCase()
const list = obj({
  v: lit(1),
  trigger: bool,
  entries: arr(entry, { max: SNIPPET_LIMIT }).refine(
    entries => new Set(entries.map(item => canon(item.name))).size === entries.length,
    'different names'
  ),
})
export type Snippet = Infer<typeof entry>
export type Collection = 'private' | 'device'
export interface SavedSnippet extends Snippet {
  collection: Collection
}
export type SnippetChange =
  | { kind: 'save'; value: Snippet; before?: SavedSnippet; collection: Collection }
  | { kind: 'remove'; before: SavedSnippet }
  | { kind: 'move'; before: SavedSnippet; by: -1 | 1 }
  | { kind: 'trigger'; on: boolean }

export const snippetProblem = ({ name, text }: Snippet) => {
  if (!validName.test(name)) return 'Use 1–32 letters, numbers, underscores or hyphens.'
  if (!text.trim()) return 'Write the text to insert.'
  return entry.parse({ name, text }).ok ? null : 'Use up to 4,000 characters.'
}

export function expandSnippet(text: string, now: Date, locale?: string) {
  let cursor = -1
  let out = ''
  let pos = 0
  let date: string | undefined
  let time: string | undefined
  for (const part of text.matchAll(/\{\{|\}\}|\{(?:cursor|date|time)\}/g)) {
    out += text.slice(pos, part.index)
    switch (part[0]) {
      case '{cursor}':
        if (cursor < 0) cursor = out.length
        break
      case '{date}':
        out += date ??= now.toLocaleDateString(locale)
        break
      case '{time}':
        out += time ??= now.toLocaleTimeString(locale, { hour: 'numeric', minute: '2-digit' })
        break
      default:
        out += part[0][0]
    }
    pos = part.index! + part[0].length
  }
  out += text.slice(pos)
  return { text: out, cursor: cursor < 0 ? out.length : cursor }
}

export function snippetTrigger(text: string, end: number): Trigger | null {
  const match = /(?:^|\s);;([\p{L}\p{N}_-]{0,32})$/u.exec(text.slice(0, end))
  if (!match) return null
  const query = match[1]
  const start = end - query.length - 2
  return inCode(text, start) ? null : { start, end, query }
}

export function insertSnippet(
  value: string,
  { start, end }: Pick<Trigger, 'start' | 'end'>,
  snippet: Snippet,
  now: Date
) {
  const expanded = expandSnippet(snippet.text, now)
  return {
    text: spliceText(value, start, end, expanded.text),
    caret: start + expanded.cursor,
  }
}

export function searchSnippets(items: SavedSnippet[], query: string, prefix = false) {
  const q = canon(query.trim())
  if (!q) return items
  const first: SavedSnippet[] = []
  const matches: SavedSnippet[] = []
  for (const item of items) {
    const name = canon(item.name)
    if (name.startsWith(q)) first.push(item)
    else if (!prefix && (name.includes(q) || canon(item.text).includes(q))) matches.push(item)
  }
  return first.concat(matches)
}

const blank = (): Infer<typeof list> => ({ v: 1, trigger: false, entries: [] })

function decode(raw: string | null) {
  if (raw === null) return blank()
  if (raw.length > encodedLimit) return null
  const decoded = parseJson(raw, list)
  return decoded.ok ? decoded.value : null
}

export const STALE_SNIPPET = 'This snippet changed. Reopen it to see the latest text.'
const noSpace = 'Could not save on this device. Check site storage and try again.'
const listeners = new Set<(key: string | null) => void>()
export interface SnippetList {
  items: SavedSnippet[]
  trigger: boolean
  damaged: boolean
}
const empty: SnippetList = { items: [], trigger: false, damaged: false }
export interface SnippetBook extends Live<SnippetList> {
  change(edit: SnippetChange): string | null
  contains(item: SavedSnippet): boolean
}
const same = (a: Snippet, b: Snippet) => a.name === b.name && a.text === b.text

export function snippetBook(
  home: SettingPlace & { origin: string },
  account: string,
  identity: string | null,
  current: () => boolean
): SnippetBook {
  const keys = {
    private: home.scoped('rchat_snippets:' + JSON.stringify([home.origin, account, identity])),
    device: 'rchat_snippets_all',
  }
  let cached: SnippetList | undefined
  const read = (collection: Collection) => decode(readLocal(keys[collection]))
  function get() {
    if (!current()) return empty
    if (!cached) {
      const local = read('private')
      const shared = read('device')
      const rows = (collection: Collection, data: ReturnType<typeof read>) =>
        (data?.entries ?? []).map(item => ({ ...item, collection }))
      cached = {
        items: [...rows('private', local), ...rows('device', shared)],
        damaged: !local || !shared,
        trigger: local?.trigger ?? false,
      }
    }
    return cached
  }
  function subscribe(changed: () => void) {
    cached = undefined
    const onChange = (key: string | null) => {
      if (key === null || key === keys.private || key === keys.device) {
        cached = undefined
        changed()
      }
    }
    const storage = (event: StorageEvent) => onChange(event.key)
    listeners.add(onChange)
    if (typeof window !== 'undefined') window.addEventListener('storage', storage)
    return () => {
      listeners.delete(onChange)
      if (typeof window !== 'undefined') window.removeEventListener('storage', storage)
    }
  }
  function change(edit: SnippetChange) {
    if (!current()) return STALE_SNIPPET
    const collection =
      edit.kind === 'trigger'
        ? 'private'
        : edit.kind === 'save'
          ? edit.collection
          : edit.before.collection
    const key = keys[collection]
    const data = read(collection)
    if (!data) return 'These snippets could not be read. Your saved data is unchanged.'
    const { entries } = data
    if (edit.kind === 'trigger') data.trigger = edit.on
    else {
      const { before } = edit
      const index = before ? entries.findIndex(item => same(item, before)) : -1
      if (before && (index < 0 || collection !== before.collection)) return STALE_SNIPPET
      if (edit.kind === 'remove') entries.splice(index, 1)
      if (edit.kind === 'move') {
        const at = index + edit.by
        if (at < 0 || at >= entries.length) return null
        entries.splice(at, 0, ...entries.splice(index, 1))
      }
      if (edit.kind === 'save') {
        const value = {
          name: edit.value.name.trim().normalize('NFC'),
          text: edit.value.text.replace(/\r\n?/g, '\n'),
        }
        const problem = snippetProblem(value)
        if (problem) return problem
        if (entries.some((row, i) => i !== index && canon(row.name) === canon(value.name)))
          return 'This name is in use. Choose another.'
        if (index >= 0) entries[index] = value
        else if (entries.length >= SNIPPET_LIMIT)
          return 'You have 200 snippets. Delete one to add another.'
        else entries.push(value)
      }
    }
    const encoded = JSON.stringify(data)
    if (encoded.length > encodedLimit || !writeLocal(key, encoded) || readLocal(key) !== encoded)
      return noSpace
    cached = undefined
    for (const fn of listeners) fn(key)
    return null
  }
  return {
    get,
    initial: () => empty,
    subscribe,
    change,
    contains: item => current() && !!read(item.collection)?.entries.some(row => same(row, item)),
  }
}
