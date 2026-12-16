import { expect, test } from 'bun:test'
import { hybrid } from './fixtures/hybrid_keys'
import { open, seal } from './helpers/envelope'
import type { Annotation, Message } from '../api/gen'
import { noteInner, openNote, view, type Note } from '../e2ee/annotations'
import type { ContentDeps } from '../e2ee/content'
import { type AadFields, type Inner } from '../e2ee/envelope'
import { sealedPoll, tally } from '../e2ee/polls'
import { preparePoll } from '../p2p/polls'
import type { PollReq } from '../api'

const root = new Uint8Array(32).fill(9)
const bob = hybrid.keygen()
const GID = 'ab'.repeat(16)
const DEVICE = 'cd'.repeat(16)
const T0 = 1_700_000_000

const from = (username = 'bob') => ({ username, device: DEVICE, now: T0 * 1000 })

const message = { id: 40, dm_id: 5, author: { username: 'alice' }, e2ee: { timer: 0 } } as Message

const sealedNote = async (
  kind: Annotation['kind'],
  inner: Inner,
  row: AadFields['row'],
  target = 40
): Promise<Annotation> => {
  const f: AadFields = {
    group: GID,
    epoch: 2,
    leaf: 1,
    timer: 0,
    window: 0,
    row,
    scope: 'd:5',
    threadRoot: 0,
    target,
  }
  const out = await seal({
    root,
    f,
    inner,
    seed: bob.secretKey,
    pad: 'standard',
  })
  if (!out) throw new Error('did not seal')
  return {
    id: 7,
    kind,
    author: 'bob',
    device: DEVICE,
    group: GID,
    epoch: 2,
    sender_leaf: 1,
    env: out.env,
    frank: out.frank,
    created_at: T0,
  }
}

const deps: ContentDeps = {
  open: (f, env, frank, signer) => open({ root, env, f, frank, signer }),
  signerOf: async (_u, device) => (device === DEVICE ? bob.publicKey : null),
}

let next = 1
const note = (kind: Note['kind'], author: string, fields: Record<string, unknown>, at = T0) => ({
  id: next++,
  kind,
  author,
  at,
  inner: noteInner(from(author), { kind, ...fields } as Parameters<typeof noteInner>[1]),
})

test('a reaction opens for its message', async () => {
  const a = await sealedNote('react', noteInner(from(), { kind: 'react', emoji: '👍' }), 3)
  const n = await openNote(message, a, deps)
  expect(n?.inner?.emoji).toBe('👍')
})

test('an annotation sealed for another message does not open', async () => {
  const a = await sealedNote('react', noteInner(from(), { kind: 'react', emoji: '👍' }), 3, 41)
  expect((await openNote(message, a, deps))?.inner).toBeNull()
})

test('an annotation shown as another kind does not open', async () => {
  const a = await sealedNote('react', noteInner(from(), { kind: 'react', emoji: '👍' }), 3)
  expect((await openNote(message, { ...a, kind: 'vote' }, deps))?.inner).toBeNull()
})

test("the newest of the author's edits wins", () => {
  const v = view(
    'alice',
    [
      note('edit', 'alice', { text: 'first' }),
      note('edit', 'alice', { text: 'second' }),
      note('edit', 'bob', { text: 'not theirs' }),
    ],
    'bob'
  )
  expect(v.text).toBe('second')
})

test('reactions count each person once per emoji', () => {
  const v = view(
    'alice',
    [
      note('react', 'bob', { emoji: '👍' }),
      note('react', 'alice', { emoji: '👍' }),
      note('react', 'bob', { emoji: '👍' }),
      note('react', 'bob', { emoji: '🎉' }),
    ],
    'bob'
  )
  expect(v.reactions.map(r => [r.emoji, r.count, r.me])).toEqual([
    ['👍', 2, true],
    ['🎉', 1, true],
  ])
  expect(v.reactors['👍']).toEqual(['bob', 'alice'])
  expect(Object.keys(v.mine)).toEqual(['👍', '🎉'])
})

const req: PollReq = {
  question: 'Lunch?',
  kind: 'single',
  options: [{ text: 'Pizza' }, { text: 'Soup' }],
  anonymous: false,
  show_results: 'always',
  allow_change: true,
  allow_add: false,
  duration_seconds: null,
}

const poll = preparePoll(req, T0 * 1000)
const key = (i: number) => poll.def.options[i].id

test("a voter's newer vote replaces the older one", () => {
  const v = view(
    'alice',
    [
      note('vote', 'bob', { choices: [{ option: key(0), value: 1 }] }, T0 + 1),
      note('vote', 'bob', { choices: [{ option: key(1), value: 1 }] }, T0 + 2),
    ],
    'bob'
  )
  expect(v.votes).toHaveLength(1)
  const p = sealedPoll({
    question: poll.question,
    def: poll.def,
    sentMs: T0 * 1000,
    votes: v.votes,
    closedBy: v.closedBy,
    me: 'bob',
    nowMs: 0,
  })
  expect(p?.poll.mine).toEqual([2])
  expect(p?.poll.results?.counts.map(c => c.count)).toEqual([0, 1])
})

test("only the poll's author closes it, and votes taken after it count for nothing", () => {
  const before = note('vote', 'carol', { choices: [{ option: key(1), value: 1 }] }, T0 + 1)
  const stray = note('poll_close', 'bob', {}, T0 + 1)
  const close = note('poll_close', 'alice', {}, T0 + 2)
  const late = note('vote', 'bob', { choices: [{ option: key(0), value: 1 }] }, T0 + 2)
  const open_ = view('alice', [before, stray, late], 'alice')
  expect(open_.closedBy).toBeNull()
  expect(open_.votes).toHaveLength(2)
  const closed = view('alice', [before, stray, close, late], 'alice')
  expect(closed.closedBy).toBe(close.id)
  const p = sealedPoll({
    question: poll.question,
    def: poll.def,
    sentMs: T0 * 1000,
    votes: closed.votes,
    closedBy: closed.closedBy,
    me: 'alice',
    nowMs: 0,
  })
  expect(p?.poll.closed).toBe(true)
  expect(p?.votes.map(v => v.who)).toEqual(['carol'])
})

test('the count matches the counter every poll uses', () => {
  const ranked = preparePoll(
    { ...req, kind: 'ranked', options: [{ text: 'A' }, { text: 'B' }, { text: 'C' }] },
    T0 * 1000
  )
  const k = ranked.def.options.map(o => o.id)
  const votes = new Map([
    [
      'a',
      [
        { option: k[0], value: 1 },
        { option: k[1], value: 2 },
      ],
    ],
    ['b', [{ option: k[1], value: 1 }]],
    [
      'c',
      [
        { option: k[2], value: 1 },
        { option: k[1], value: 2 },
      ],
    ],
    ['d', [{ option: 'nope', value: 1 }]],
  ])
  const r = tally(ranked.def, votes)
  expect(r?.counts.map(c => c.count)).toEqual([1, 1, 1])
  expect(r?.winner).toBe(2)
})
