import { expect, test } from 'bun:test'
import { sha256 } from '../crypto/hash'
import { b64u, utf8 } from '../p2p/canonical'
import { haveFilter, readHaveFilter } from '../p2p/have_filter'

const id = (i: number) => b64u(sha256(utf8(String(i))))

test('head filters match every inserted id with a bounded false-positive rate', () => {
  for (const n of [4, 32, 50, 256]) {
    const heads = Array.from({ length: n }, (_, i) => id(i))
    const matches = readHaveFilter(haveFilter(heads))!
    expect(heads.every(matches)).toBe(true)
    let extra = 0
    for (let i = 0; i < 10_000; i++) if (matches(id(n + i))) extra++
    expect(extra).toBeLessThan(50)
  }
})

test('a head filter has a bounded power-of-two byte length and canonical encoding', () => {
  for (const value of [
    null,
    42,
    {},
    '',
    '!',
    b64u(new Uint8Array(7)),
    b64u(new Uint8Array(9)),
    'A'.repeat(700),
  ]) {
    expect(readHaveFilter(value)).toBeNull()
  }
})
