import { describe, expect, test } from 'bun:test'
import type { Book } from '../client/book'
import {
  NOT_ALLOWED,
  buildManifest,
  conflicts,
  defaultPlan,
  everything,
  landing,
  withHow,
  withSettings,
  type Held,
} from '../move/manifest'

const A = 'https://a.example'
const B = 'https://b.example'

const identity = (local: string, ik: string | null, name = local) => ({
  local,
  ik,
  name,
  background: false,
  added: 1,
})

const book: Book = {
  v: 1,
  instances: [
    {
      origin: A,
      id: 'a',
      name: 'A',
      guest: false,
      accounts: [
        {
          username: 'ana',
          display: 'Ana',
          avatar: null,
          connect: true,
          added: 1,
          identities: [
            identity('main', 'ik1', 'Ana'),
            identity('second', null),
            identity('work', 'ik2'),
          ],
        },
      ],
    },
    {
      origin: B,
      id: 'b',
      name: 'B',
      guest: false,
      accounts: [
        { username: 'bo', display: null, avatar: null, connect: true, added: 2, identities: [] },
      ],
    },
    { origin: 'https://g.example', id: 'g', name: 'G', guest: true, accounts: [] },
  ],
}

const held = (over: Partial<Held> = {}): Held => ({
  allows: () => true,
  signedIn: () => false,
  admission: () => null,
  identities: () => [],
  ...over,
})

describe('the offer', () => {
  test('starts with every account, its settings and the identities that have a key', () => {
    expect(everything(book, () => true)).toEqual([
      { origin: A, username: 'ana', settings: true, identities: ['main', 'work'] },
      { origin: B, username: 'bo', settings: true, identities: [] },
    ])
    expect(everything(book, o => o === B).map(c => c.origin)).toEqual([B])
  })

  test('lists the chosen accounts, their sites and guest sites, and no credentials', () => {
    const m = buildManifest(
      book,
      [{ origin: A, username: 'ana', settings: false, identities: ['work'] }],
      'm1'
    )
    expect(m.accounts).toEqual([
      {
        origin: A,
        username: 'ana',
        display: 'Ana',
        settings: false,
        identities: [{ local: 'work', name: 'work', ik: 'ik2', filesBytes: 0 }],
      },
    ])
    expect(m.instances.map(i => i.origin)).toEqual([A, 'https://g.example'])
    expect(JSON.stringify(m)).not.toMatch(/token|password/)
  })

  test('an account that left the book since the choice is left out', () => {
    const m = buildManifest(
      book,
      [{ origin: A, username: 'gone', settings: true, identities: [] }],
      'm'
    )
    expect(m.accounts).toEqual([])
  })
})

describe('the plan', () => {
  const m = buildManifest(
    book,
    everything(book, () => true),
    'm1'
  )

  test('a new device takes everything', () => {
    expect(defaultPlan(m, held())).toEqual([
      {
        origin: A,
        username: 'ana',
        signIn: true,
        settings: true,
        identities: [
          { local: 'main', how: 'new' },
          { local: 'work', how: 'new' },
        ],
      },
      { origin: B, username: 'bo', signIn: true, settings: true, identities: [] },
    ])
  })

  test('an account signed in here needs no grant and keeps its settings unless chosen', () => {
    const plan = defaultPlan(m, held({ signedIn: o => o === A }))
    expect([plan[0].signIn, plan[0].settings]).toEqual([false, false])
    expect(withSettings(plan, A, 'ana', true)[0].settings).toBe(true)
  })

  test('a device that keeps to its own site leaves other sites out', () => {
    const plan = defaultPlan(m, held({ allows: o => o === A }))
    expect(plan[1]).toEqual({
      origin: B,
      username: 'bo',
      signIn: false,
      refused: NOT_ALLOWED,
      settings: false,
      identities: [],
    })
  })

  test('an account past the device limit is refused with the reason', () => {
    const plan = defaultPlan(m, held({ admission: o => (o === B ? 'Too many accounts' : null) }))
    expect(plan[1].refused).toBe('Too many accounts')
    expect(plan[0].signIn).toBe(true)
  })

  test('the same identity merges, a free slot takes it new, another identity there is a choice', () => {
    expect(landing([{ local: 'x', ik: 'ik1' }], { local: 'main', ik: 'ik1' }).how).toBe('merge')
    expect(landing([{ local: 'main', ik: null }], { local: 'main', ik: 'ik1' }).how).toBe('new')
    expect(landing([{ local: 'main', ik: 'other' }], { local: 'main', ik: 'ik1' })).toEqual({
      how: 'add',
      conflict: true,
      room: true,
    })
    const full = Array.from({ length: 8 }, (_, i) => ({
      local: i === 0 ? 'main' : `i${i}`,
      ik: `k${i}`,
    }))
    expect(landing(full, { local: 'main', ik: 'ik1' })).toEqual({
      how: 'skip',
      conflict: true,
      room: false,
    })
  })

  test('conflicts are listed for the person and their answer goes into the plan', () => {
    const h = held({ identities: o => (o === A ? [{ local: 'main', ik: 'other' }] : []) })
    const list = conflicts(m, h)
    expect(list).toEqual([{ origin: A, username: 'ana', local: 'main', name: 'Ana', room: true }])
    const plan = withHow(defaultPlan(m, h), list[0], 'replace')
    expect(plan[0].identities).toEqual([
      { local: 'main', how: 'replace' },
      { local: 'work', how: 'new' },
    ])
  })
})
