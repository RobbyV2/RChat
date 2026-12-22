import { describe, expect, test } from 'bun:test'
import { defaultForum, type ForumActor, type ForumOptions, type PostChange } from '../forum/rules'
import { b64u, canonicalBytes } from '../p2p/canonical'
import { forumConfig, forumSave } from '../p2p/chcfg'
import {
  countVotes,
  forumFields,
  resolvePost,
  V_MAX,
  type PostOp,
  type VoteOp,
} from '../p2p/forum_ops'

const key = (n: number) => b64u(new Uint8Array(8).fill(n))
const ch = key(1)
const options: ForumOptions = {
  ...defaultForum,
  votes: 'updown',
  types: ['discussion', 'question'],
  tags: [
    { id: key(2), name: 'Official', pos: 0, mod: true },
    { id: key(3), name: 'Help', pos: 1 },
  ],
}
const member = (id: string, moderator = false): ForumActor => ({
  id,
  moderator,
  send: true,
  roles: [],
})
const author = member('alice')
const mod = member('bob', true)
const stranger = member('carol')
const fields = forumFields('msg', { body: '# Question', tags: [key(2), key(3)], ptype: 'question' })
if (!fields || fields.kind !== 'root') throw new Error('Expected a post')
const root = { ...fields, actor: author, id: 'r', ts: 1, options }
const op = (v: number, actor: ForumActor, change: PostChange, ts = v): PostOp => ({
  actor,
  id: actor.id + v + change.field,
  ts,
  options,
  kind: 'fpost',
  changes: [change],
  v,
})
const reply = (v: number, actor = stranger) => ({ v, actor })
const resolve = (ops: PostOp[]) =>
  resolvePost(root, options, ops, id => (id === 'answer' ? reply(1) : null))

describe('signed forum posts', () => {
  test('locked replies, concurrent changes and forged high counters', () => {
    const lock = op(2, mod, { field: 'locked', value: true }, 90)
    const forged = op(V_MAX, stranger, { field: 'locked', value: false })
    const title = op(2, author, { field: 'title', value: 'Concurrent' })
    const late = op(3, author, { field: 'title', value: 'After' })
    const a = resolve([forged, late, title, lock])
    expect(a.post).toEqual(resolve([lock, forged, title, late]).post)
    expect(a.post.state.title).toBe('Concurrent')
    expect(a.post.state.tags).toEqual([key(3)])
    expect(a.post.next).toBe(3)
    expect(a.replyAllowed(reply(2))).toBe(true)
    expect(a.replyAllowed(reply(3))).toBe(false)
    expect(a.replyAllowed(reply(3, mod))).toBe(true)
    expect(a.post.seen).not.toContain(forged.id)
  })

  test('one allowed field cannot authorize a sibling lock', () => {
    const mixed: PostOp = {
      id: 'mixed',
      actor: author,
      options,
      ts: 5,
      v: 1,
      kind: 'fpost',
      changes: [
        { field: 'title', value: 'New title' },
        { field: 'locked', value: true },
      ],
    }
    const post = resolve([mixed]).post
    expect(post.state.title).toBe('New title')
    expect(post.state.locked).toBe(false)
    expect(post.seen).toEqual(['mixed'])
  })

  test('a removed intermediate operation cannot freeze the correction', () => {
    const pin = op(1, mod, { field: 'pin', value: 0 }, 999)
    const off = op(3, mod, { field: 'pin', value: null }, 10)
    const noise = Array.from({ length: 64 }, (_, i) =>
      op(i + 4, stranger, { field: 'pin', value: 2 })
    )
    expect(resolve([off, ...noise, pin]).post).toMatchObject({
      next: 4,
      seen: [off.id, pin.id],
      state: { pin: null },
    })
    expect(forumFields('fpost', { v: V_MAX + 1, f: { pin: 1 } })).toBeUndefined()
    expect(forumFields('vote', { v: -1, val: 1 })).toBeUndefined()
  })

  test('the OP cannot claim or reopen a moderator close', () => {
    const close = op(1, mod, { field: 'closed', value: true })
    const claim = op(2, author, { field: 'closed', value: true })
    const reopen = op(3, author, { field: 'closed', value: false })
    expect(resolve([reopen, claim, close]).post.state.closed?.by).toBe(mod.id)
    expect(
      resolve([close, op(4, mod, { field: 'closed', value: false })]).post.state.closed
    ).toBeNull()
  })

  test('a redacted answer counts as none and an answer cannot survive a type change', () => {
    const accepted = op(1, author, { field: 'answer', value: 'answer' })
    expect(resolve([accepted]).post.state.answer).toBe('answer')
    expect(resolvePost(root, options, [accepted], () => null).post.state.answer).toBeNull()
    const change = op(2, author, { field: 'ptype', value: 'discussion' })
    expect(resolve([accepted, change]).post.state.answer).toBeNull()
  })

  test('a wiki restore wins by counter, ignoring a removed edit', () => {
    const edit = (v: number, actor: ForumActor): PostOp => ({
      actor,
      kind: 'wedit',
      options,
      id: 'w' + v,
      ts: 100 - v,
      v,
    })
    const wiki = op(1, author, { field: 'wiki', value: true })
    expect(resolve([edit(1, stranger), wiki]).post.wikiEdit).toBeNull()
    expect(resolve([wiki, edit(2, stranger), edit(3, mod)]).post.wikiEdit).toBe('w3')
    expect(resolve([wiki, edit(3, mod)]).post.wikiEdit).toBe('w3')
  })

  test('per-voter order counts changes only once, excludes the author and hides disabled votes', () => {
    const vote = (actor: ForumActor, v: number, value: -1 | 0 | 1): VoteOp => ({
      actor,
      v,
      value,
      id: actor.id + v,
      ts: 100 - v,
      kind: 'vote',
      options,
    })
    const votes = [vote(stranger, 4, -1), vote(author, 8, 1), vote(stranger, 2, 1), vote(mod, 1, 1)]
    expect(countVotes(author.id, 'updown', stranger.id, votes)).toEqual({
      ups: 1,
      downs: 1,
      mine: -1,
      next: 5,
    })
    expect(countVotes(author.id, 'up', stranger.id, votes).downs).toBe(0)
    expect(countVotes(author.id, 'off', mod.id, votes).mine).toBe(0)
    expect(
      countVotes(author.id, 'updown', stranger.id, [...votes, vote(stranger, 8, 0)]).downs
    ).toBe(0)
  })
})

test('the OP may revise title, tags and type after a later lock version', () => {
  const lock = op(1, mod, { field: 'locked', value: true })
  const title = op(1, author, { field: 'title', value: 'After lock' })
  const type = op(1, author, { field: 'ptype', value: 'discussion' })
  const post = resolve([lock, title, type]).post
  expect(post.state.title).toBe('After lock')
  expect(post.state.ptype).toBe('discussion')
  expect(post.state.locked).toBe(true)
})

describe('channel settings registers', () => {
  const heavy = {
    ...options,
    guidelines: '🟩'.repeat(4000),
    templates: { question: '🔧'.repeat(2000) },
    tags: Array.from({ length: 50 }, (_, pos) => ({ id: key(pos), name: '🌿'.repeat(24), pos })),
  }
  const writes = () => forumSave(ch, defaultForum, heavy, 24, () => key(8))
  const rows = () =>
    writes().map((content, index) => ({ index, author: 'm', device: 'd', content, seq: index }))
  const read = (list: ReturnType<typeof rows>) =>
    forumConfig(ch, list, indices => Math.max(...indices))
  test('respects the canonical byte ceiling, writes only changed parts, and preflights the whole batch', () => {
    for (const c of writes()) expect(canonicalBytes(c).length).toBeLessThanOrEqual(4096)
    expect(read(rows().reverse())).toEqual(heavy)
    expect(forumSave(ch, heavy, heavy, 0)).toEqual([])
    expect(() => forumSave(ch, defaultForum, heavy, 1)).toThrow('Other members')
  })
  test('an incomplete group, duplicate index or copied revision cannot replace the intact group', () => {
    const all = rows()
    const first = all.find(w => w.content.part === 'guide')!
    const dup = { ...first, index: 90 }
    expect(read([...all, dup])?.guidelines).toBe('')
    expect(read([...all, { ...dup, author: 'x' }])?.guidelines).toBe(heavy.guidelines)
    const incomplete = all.filter(w => w !== first)
    expect(read(incomplete)?.guidelines).toBe('')
    expect(read(incomplete)?.tags).toEqual(heavy.tags)
  })
})
