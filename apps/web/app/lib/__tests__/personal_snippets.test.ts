import { afterEach, describe, expect, test } from 'bun:test'
import {
  expandSnippet,
  insertSnippet,
  searchSnippets,
  snippetBook,
  snippetProblem,
  snippetTrigger,
  STALE_SNIPPET,
  type SavedSnippet,
  type SnippetBook,
} from '../snippets'
import { memoryStorage } from './fixtures'

const home = { origin: 'https://one.test', scoped: (key: string) => key }
const book = (me = 'alice', peer: string | null = null) => snippetBook(home, me, peer, () => true)
const save = (b: SnippetBook, name: string, text: string, shared = false) =>
  b.change({ kind: 'save', collection: shared ? 'device' : 'private', value: { name, text } })
const now = new Date(2026, 10, 11, 14, 5)
afterEach(() => memoryStorage.clear())

describe('inserting replies', () => {
  test('expands once and uses a textarea offset for the first cursor', () => {
    expect(expandSnippet('🙂{cursor}{date} {{time}} {cursor}{other}', now, 'en-US')).toEqual({
      text: '🙂11/11/2026 {time} {other}',
      cursor: 2,
    })
    expect(expandSnippet('{time}', now, 'en-US').text).toBe(
      now.toLocaleTimeString('en-US', { hour: 'numeric', minute: '2-digit' })
    )
    expect(expandSnippet('{{cursor}}', now)).toEqual({ text: '{cursor}', cursor: 8 })
  })

  test('preserves the rest of a draft and places the caret inside the replacement', () => {
    const item = { name: 'hey', text: 'hi {cursor}!' }
    expect(insertSnippet('a ;;he b', { start: 2, end: 6 }, item, now)).toEqual({
      text: 'a hi ! b',
      caret: 5,
    })
    expect(insertSnippet('👋', { start: 0, end: 2 }, item, now).text).toBe('hi !')
  })

  test('the optional trigger respects fences, inline code, Unicode and boundaries', () => {
    for (const s of ['x;;abc', ';;a.b', '`;;test', '~~~ts\n;;', ';;' + 'a'.repeat(33)])
      expect(snippetTrigger(s, s.length)).toBeNull()
    expect(snippetTrigger('  ;;𠮷_hi later', 9)).toEqual({ start: 2, end: 9, query: '𠮷_hi' })
    expect(snippetTrigger(';;', 2)).toEqual({ start: 0, end: 2, query: '' })
  })
})

describe('the saved reply book', () => {
  test('uses exact origin, account and identity, with explicit device sharing', () => {
    const b = book()
    expect(b.get().trigger).toBe(false)
    save(b, 'hi', 'personal')
    save(b, 'hi', 'shared', true)
    b.change({ kind: 'trigger', on: true })
    const device: SavedSnippet[] = [{ collection: 'device', name: 'hi', text: 'shared' }]
    expect(book('bob').get().items).toEqual(device)
    expect(book('alice', 'main').get()).toEqual({ items: device, trigger: false, damaged: false })
    expect(
      snippetBook({ ...home, origin: 'http://one.test' }, 'alice', null, () => true).get().items
    ).toEqual(device)
    save(book('alice', 'main'), 'mine', 'secret')
    expect(book('alice', 'other').get().items).toEqual(device)
    expect(
      book()
        .get()
        .items.map(i => i.text)
    ).toEqual(['personal', 'shared'])
    expect(book().get().trigger).toBe(true)
  })

  test('a revoked handle cannot reveal, edit or insert a cached reply', () => {
    let current = true
    const b = snippetBook(home, 'alice', null, () => current)
    save(b, 'one', 'private')
    const before = b.get().items[0]
    current = false
    expect(b.get().items).toEqual([])
    expect(b.contains(before)).toBe(false)
    expect(b.change({ kind: 'remove', before })).toBe(STALE_SNIPPET)
    expect(save(b, 'new', 'private', true)).toBe(STALE_SNIPPET)
    expect(book().get().items).toEqual([before])
  })

  test('stale edits and changing the scope of a private reply are refused', () => {
    const b = book()
    save(b, 'one', 'a')
    const before = b.get().items[0]
    const value = { name: 'one', text: 'b' }
    expect(b.change({ kind: 'save', collection: 'device', before, value })).toBe(STALE_SNIPPET)
    const other = book()
    const seen: string[] = []
    const stop = b.subscribe(() => seen.push(b.get().items[0].text))
    try {
      expect(other.change({ kind: 'save', collection: 'private', before, value })).toBeNull()
      expect(seen).toEqual(['b'])
      expect(b.contains(before)).toBe(false)
      expect(b.change({ kind: 'remove', before })).toBe(STALE_SNIPPET)
      expect(b.change({ kind: 'move', before, by: 1 })).toBe(STALE_SNIPPET)
    } finally {
      stop()
    }
  })

  test('reorder, canonical names and local search', () => {
    const b = book()
    save(b, 'Café', 'lunch')
    expect(save(b, 'CAFE\u0301', 'breakfast')).toContain('in use')
    save(b, 'menu', 'café open')
    b.change({ kind: 'move', before: b.get().items[1], by: -1 })
    const { items } = book().get()
    expect(items.map(i => i.name)).toEqual(['menu', 'Café'])
    expect(searchSnippets(items, 'CAFÉ')).toEqual([items[1], items[0]])
    expect(searchSnippets(items, 'ca', true)).toEqual([items[1]])
    expect(searchSnippets(items, 'lunch', true)).toEqual([])
  })

  test('counts code points, enforces limits and refuses to overwrite unknown storage', () => {
    expect(snippetProblem({ name: 'a', text: '🙂'.repeat(4000) })).toBeNull()
    expect(snippetProblem({ name: 'a', text: '🙂'.repeat(4001) })).toContain('4,000')
    expect(snippetProblem({ name: 'a b', text: 'hi' })).toContain('letters')
    const b = book()
    for (let i = 0; i < 200; i++) expect(save(b, 'item' + i, 'x')).toBeNull()
    expect(save(b, 'extra', 'x')).toContain('200')
    const key = 'rchat_snippets:' + JSON.stringify([home.origin, 'alice', null])
    expect(memoryStorage.getItem(key)).not.toBeNull()
    for (const raw of ['{', '{"v":2}', '{"v":1,"trigger":false,"entries":[null]}']) {
      memoryStorage.setItem(key, raw)
      expect(book().get().damaged).toBe(true)
      expect(save(book(), 'new', 'another')).toContain('unchanged')
      expect(memoryStorage.getItem(key)).toBe(raw)
    }
  })
})
