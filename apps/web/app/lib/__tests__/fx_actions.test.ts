import { expect, test } from 'bun:test'
import { paletteCtx } from '../actions/ctx'
import { paletteEgg } from '../actions/fx'
import {
  actionById,
  actionsFor,
  allActions,
  defineAction,
  isAvailable,
  isolateActions,
  ownsEgg,
  runAction,
  targetActions,
} from '../actions/registry'
import type { Action } from '../actions/types'
import { testAccount } from './test_account'

test('an exact command can match only in the root palette query', () => {
  for (const prefix of ['#', '@', '/', '?', '$', '*', '!', '>>', '> #'])
    expect(paletteEgg(prefix + 'credits', [])).toBeNull()
  expect(paletteEgg('  > Do a barrel roll! ', [])).toBe('barrel_roll')
  expect(paletteEgg('credits', ['Credits!'])).toBeNull()
  expect(paletteEgg('credits', ['Open credits'])).toBe('credits')
  expect(paletteEgg('askew', ['Tilt'])).toBe('tilt')
  expect(paletteEgg('up up down down left right left right b a', [])).toBe('konami')
  expect(paletteEgg('credits' + ' '.repeat(300), [])).toBeNull()
})

test('no ordinary action path can enumerate or run an egg, even with its id', async () => {
  const restore = isolateActions()
  try {
    const acct = testAccount('alice')
    const ctx = paletteCtx(acct.store.getState(), acct)
    let hits = 0
    const hidden: Action = {
      id: 'fx.egg_credits',
      title: 'Credits',
      egg: true,
      scope: 'global',
      targets: ['none'],
      available: () => true,
      run: () => {
        hits++
      },
    }
    const listed = { ...hidden, id: 'normal', title: 'Normal', egg: undefined, secret: true }
    const off = defineAction(hidden)
    defineAction(listed)
    expect(ownsEgg(hidden)).toBe(true)
    expect(ownsEgg({ ...hidden })).toBe(false)
    expect(allActions()).toEqual([listed])
    expect(actionsFor(ctx)).toEqual([listed])
    expect(targetActions(ctx)).toEqual([listed])
    expect(isAvailable(hidden, ctx)).toBe(false)
    expect(actionById(hidden.id, ctx)).toBeUndefined()
    expect(await runAction(hidden.id, ctx)).toBe(false)
    expect(hits).toBe(0)
    off()
    defineAction({ ...hidden })
    expect(ownsEgg(hidden)).toBe(false)
  } finally {
    restore()
  }
})
