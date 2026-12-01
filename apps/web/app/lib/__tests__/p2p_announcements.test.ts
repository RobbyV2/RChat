import { expect, test } from 'bun:test'
import { announcementContent, publicationOf, validAnnouncement } from '../p2p/announcements'
import type { ContentEv } from '../p2p/acl/visibility'

const original: ContentEv = {
  id: 'original',
  t: 'msg',
  a: 'author',
  dev: 'phone',
  seq: 1,
  ap: ['start'],
  ts: 10,
  c: { ch: 'news', body: 'Hello' },
}
function change(
  id: string,
  seq: number,
  on: boolean,
  override: Partial<ContentEv> = {}
): ContentEv {
  return {
    id,
    t: 'publish',
    a: 'author',
    dev: 'phone',
    seq,
    ap: ['start'],
    ts: seq + 10,
    c: { ch: 'news', target: 'original', on },
    ...override,
  }
}
const after = (a: ContentEv, b: ContentEv) => a.ap.every(p => b.ap.includes(p))
const allowed = (m: ContentEv) => m.a === 'author' || m.a === 'moderator'

test('announcement settings preserve future fields, can be cleared and reject malformed input', () => {
  const stored = { ch: 'news', on: true, auto: true, future: 'value' }
  expect(validAnnouncement(stored)).toBe(true)
  expect(announcementContent(stored, 'news', { auto: false })).toEqual({ ...stored, auto: false })
  expect(validAnnouncement({ ch: 'news', auto: true })).toBe(false)
  expect(validAnnouncement({ ...stored, on: 'yes' })).toBe(false)
  expect(validAnnouncement({ ch: 'news', gone: true, future: 'value' })).toBe(true)
  expect(validAnnouncement({ ...stored, future: '🐋'.repeat(1025) })).toBe(false)
})

test('only authorized marks on the original channel change its publication', () => {
  const made = change('valid', 2, true)
  const wrong = change('elsewhere', 4, false, { c: { ch: 'town', target: 'original', on: false } })
  const outside = change('outside', 4, false, { a: 'outsider' })
  const earlier = change('earlier', 4, false, { ap: ['other'] })
  const marks = [made, wrong, outside, earlier]
  expect(publicationOf(original, marks, false, after, allowed)).toEqual({
    event: 'valid',
    publishedAt: 12,
  })
  expect(
    publicationOf({ ...original, c: { ch: 'news', thread: 'root' } }, marks, true, after, allowed)
  ).toBeNull()
})

test('a later signed choice overrides automatic publication even across a device clock change', () => {
  const withdraw = change('withdraw', 3, false, { ts: 1 })
  const publish = change('publish', 2, true, { ts: 300 })
  expect(publicationOf(original, [], true, after, allowed)).toEqual({ publishedAt: original.ts })
  for (const marks of [
    [publish, withdraw],
    [withdraw, publish],
  ]) {
    expect(publicationOf(original, marks, true, after, allowed)).toEqual({
      publishedAt: null,
      event: withdraw.id,
    })
  }
})

test('concurrent devices agree on their winning publication before and after a causal successor', () => {
  const a = change('a', 2, false, { dev: 'desktop', ts: 30, ap: ['start', 'left'] })
  const b = change('b', 6, true, { a: 'moderator', dev: 'right', ts: 30, ap: ['start', 'right'] })
  const c = change('c', 1, false, {
    a: 'moderator',
    dev: 'third',
    ts: 20,
    ap: ['start', 'left', 'right'],
  })
  for (const concurrent of [
    [a, b],
    [b, a],
  ]) {
    expect(publicationOf(original, concurrent, false, after, allowed)).toEqual({
      event: 'b',
      publishedAt: 30,
    })
    for (const marks of [
      [...concurrent, c],
      [c, ...concurrent],
    ]) {
      expect(publicationOf(original, marks, true, after, allowed)).toEqual({
        publishedAt: null,
        event: c.id,
      })
    }
  }
})

test('a decision from another device survives a clock change and out-of-order delivery', () => {
  const a = change('one', 2, true, { ts: 100 })
  const b = change('two', 2, false, { dev: 'other', ts: 30, c: { ...a.c, on: false, after: a.id } })
  const c = change('three', 1, true, { dev: 'third', ts: 15, c: { ...a.c, after: b.id } })
  const unrelated = change('elsewhere', 3, false, {
    a: 'outsider',
    c: { ...a.c, on: false, after: c.id },
  })
  for (const marks of [
    [a, b],
    [b, a],
  ]) {
    expect(publicationOf(original, marks, false, after, allowed)).toEqual({
      publishedAt: null,
      event: b.id,
    })
    for (const all of [
      [...marks, c, unrelated],
      [c, unrelated, ...marks],
    ]) {
      expect(publicationOf(original, all, false, after, allowed)).toEqual({
        publishedAt: 15,
        event: c.id,
      })
    }
  }
})
