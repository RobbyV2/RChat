import { expect, test } from 'bun:test'
import { FollowCopies } from '../p2p/follow_projection'
import type { ContentEv } from '../p2p/acl/visibility'
import type { CopyClaim, EditClaim } from '../p2p/follow_proof'

const fol = {
  id: 'f',
  src: 'source',
  sch: 'news',
  ch: 'feed',
  rn: 'News',
  cn: 'Updates',
  keeper: 'sam',
}
const claims: CopyClaim = {
  original: 'm',
  room: 'source',
  channel: 'news',
  author: 'sam',
  device: 'phone',
  seq: 7,
  name: 'Sam',
  published: 42,
  mark: 'published',
}
const event = (id: string, t: string, seq: number): ContentEv => ({
  id,
  t,
  a: 'relay',
  dev: 'relay-phone',
  ts: seq,
  seq,
  ap: [],
  c: { f: 'f', ch: 'feed' },
})
const copy = (id: string, seq: number) => ({ ...event(id, 'fcopy', seq), copy: claims })
const rights = {
  subscription: () => fol,
  delivers: () => true,
  sound: (m: ContentEv) => m.a !== 'denied',
  before: (a: ContentEv, b: ContentEv) => a.seq < b.seq,
}
const editClaims: EditClaim = {
  original: 'm',
  room: 'source',
  channel: 'news',
  author: 'sam',
  device: 'phone',
  seq: 10,
  certified: false,
  edit: 'source-edit',
}

test('independent deliveries collapse to the first authorized copy, even if it arrives last', () => {
  const rows = new FollowCopies()
  const early = copy('earlier', 10),
    late = copy('later', 20)
  rows.add(late)
  rows.add({ ...copy('outsider', 1), a: 'denied' })
  rows.add({ ...copy('other-room', 2), copy: { ...claims, room: 'another' } })
  expect(rows.label(late, rights)?.original).toBe('m')
  rows.add(early)
  expect(rows.label(late, rights)).toBe(null)
  expect(rows.label(early, rights)?.deliveredBy).toBe('relay')
  const bad = {
    ...event('bad-edit', 'fedit', 30),
    followEdit: { ...editClaims, device: 'unbound' },
  }
  rows.add(bad)
  expect(rows.label(early, rights)?.edit).toBeUndefined()
  rows.add({ ...event('actual-edit', 'fedit', 40), followEdit: editClaims })
  expect(rows.label(early, rights)?.edit).toBe('actual-edit')
  rows.add({ ...event('late-relay', 'fedit', 50), followEdit: { ...editClaims, seq: 9 } })
  expect(rows.label(early, rights)?.edit).toBe('actual-edit')
})

test('withdrawal hides copies of that publication and deletion also reaches a later publication', () => {
  const rows = new FollowCopies(),
    a = copy('first', 2)
  rows.add(a)
  rows.add({
    ...event('unpublish', 'fgone', 3),
    c: { ch: 'feed', f: 'f', src: 'm', why: 'unpublished', mark: 'published' },
  })
  expect(rows.label(a, rights)).toBe(null)
  const b = { ...copy('second', 4), copy: { ...claims, mark: 'again' } }
  rows.add(b)
  expect(rows.label(b, rights)?.mark).toBe('again')
  rows.add({ ...event('delete', 'fgone', 5), c: { ch: 'feed', f: 'f', src: 'm', why: 'deleted' } })
  expect(rows.label(b, rights)).toBe(null)
  expect(rows.label({ ...a, c: { ch: 'other', f: 'f' } }, rights)).toBe(null)
})
