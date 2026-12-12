import { expect, test } from 'bun:test'
import { runtimeCredits } from './licenses'

test('credits keep only sorted runtime package names and declared licenses', () => {
  const records = runtimeCredits({ zoom: '1', '@scope/lens': '2' }, name => ({
    name,
    license: '(MIT OR Apache-2.0)',
    scripts: { prepare: 'private' },
    author: 'private',
  }))
  expect(records).toEqual([
    { name: '@scope/lens', license: '(MIT OR Apache-2.0)' },
    { name: 'zoom', license: '(MIT OR Apache-2.0)' },
  ])
})

test('bad names never reach a filesystem lookup and licenses must be explicit', () => {
  let reads = 0
  for (const name of ['../outside', '@a/../b', '@rchat/web', 'module/thing', '', '/tmp/p']) {
    expect(() =>
      runtimeCredits({ [name]: '1' }, () => {
        reads++
        return {}
      })
    ).toThrow()
  }
  expect(reads).toBe(0)
  expect(() => runtimeCredits({ valid: '1' }, () => ({ name: 'valid' }))).toThrow()
  expect(() =>
    runtimeCredits({ valid: '1' }, () => ({ name: 'different', license: 'MIT' }))
  ).toThrow()
})
