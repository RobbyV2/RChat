import { afterEach, expect, test } from 'bun:test'
import { decodeConfig, decodeLink, encodeConfig, linkDoc, sanitizeConfig } from '../config_transfer'
import { exportPersonalNotes, importPersonalNotes, noteBook } from '../personal_notes'
import { memoryStorage } from './fixtures'

const home = { origin: 'https://chat.test', scoped: (key: string) => key }
const otherSite = { ...home, origin: 'http://chat.test' }

afterEach(() => memoryStorage.clear())

test('notes reopen under the author, site and identity that wrote them', () => {
  const alice = noteBook(home, 'alice')
  const phone = noteBook(home, 'alice', 'phone')
  const laptop = noteBook(home, 'alice', 'laptop')
  alice.set('carol', 'Hosted')
  phone.set('carol', 'Peer')
  laptop.set('carol', 'Other identity')
  expect(noteBook(home, 'alice').get('carol')).toBe('Hosted')
  expect(noteBook(home, 'alice', 'phone').get('carol')).toBe('Peer')
  expect(noteBook(home, 'alice', 'laptop').get('carol')).toBe('Other identity')
  expect(noteBook(home, 'bob').get('carol')).toBe('')
  expect(noteBook(otherSite, 'alice').get('carol')).toBe('')
  alice.set('carol', '')
  expect(exportPersonalNotes(home, 'alice', null)).toBeUndefined()
  expect(phone.get('carol')).toBe('Peer')
})

test('each note preserves 256 Unicode characters and edits to different people', () => {
  const first = noteBook(home, 'alice')
  const second = noteBook(home, 'alice')
  const changes: string[] = []
  const stop = first.subscribe(() => changes.push(first.get('bob')))
  const text = '😄'.repeat(256)
  first.set('carol', 'book club')
  second.set('bob', text + 'x')
  stop()
  expect(first.get('bob')).toBe(text)
  expect(first.entries()).toEqual({ carol: 'book club', bob: text })
  expect(changes).toEqual(['', text])
})

test('local transfers carry the selected account and identity, and share links omit both', async () => {
  noteBook(home, 'alice').set('carol', 'hosted secret')
  noteBook(home, 'alice', 'first').set('person', 'peer secret')
  noteBook(home, 'alice', 'second').set('person', 'other secret')
  const notes = exportPersonalNotes(home, 'alice', 'first')!
  const doc = { v: 1 as const, theme: 'light' as const, notes }
  const packed = await encodeConfig(doc)
  expect(await decodeConfig(packed)).toEqual({ ok: true, doc })
  expect(linkDoc(doc)).toEqual({ v: 1, theme: 'light' })
  expect(await decodeLink(packed)).toEqual({ ok: true, doc: { v: 1, theme: 'light' } })
  memoryStorage.clear()
  expect(importPersonalNotes(home, 'bob', 'first', notes)).toBe(false)
  expect(importPersonalNotes(otherSite, 'alice', 'first', notes)).toBe(false)
  expect(exportPersonalNotes(home, 'bob', 'first')).toBeUndefined()
  expect(importPersonalNotes(home, 'alice', 'second', notes)).toBe(true)
  expect(noteBook(home, 'alice', 'second').get('person')).toBe('')
  expect(noteBook(home, 'alice').get('carol')).toBe('hosted secret')
  expect(importPersonalNotes(home, 'alice', 'first', notes)).toBe(true)
  expect(exportPersonalNotes(home, 'alice', 'first')).toEqual(notes)
})

test('reading a transfer ignores malformed entries and clips long notes', () => {
  const source = {
    origin: home.origin,
    account: 'alice',
    hosted: { bob: 'x'.repeat(700), carol: false },
    peer: { identity: 'mobile', notes: 42 },
  }
  expect(sanitizeConfig({ v: 1, notes: source })).toEqual({
    ok: true,
    doc: {
      v: 1,
      notes: { origin: home.origin, account: 'alice', hosted: { bob: 'x'.repeat(256) } },
    },
  })
})
