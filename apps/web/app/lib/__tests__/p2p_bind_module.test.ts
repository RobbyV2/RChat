import { describe, expect, test } from 'bun:test'
import { bindModule, type ServerCtx } from '../p2p/server/context'

const cx = { tag: 'facade' } as unknown as ServerCtx

const mod = {
  join: (seen: ServerCtx, a: string, b: number) => ({ seen, text: `${a}${b}` }),
  none: (seen: ServerCtx) => seen,
  left: (seen: ServerCtx, a: string) => a,
}

describe('bindModule', () => {
  test('hands the facade over ahead of the arguments', () => {
    const bound = bindModule(mod, cx, ['join', 'none'])
    expect(bound.join('a', 1)).toEqual({ seen: cx, text: 'a1' })
    expect(bound.none()).toBe(cx)
  })

  test('binds only the operations named', () => {
    const bound = bindModule(mod, cx, ['join'])
    expect(Object.keys(bound)).toEqual(['join'])
  })
})
