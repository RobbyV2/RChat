import { describe, expect, test } from 'bun:test'
import { actionRunner, type ActionState } from '../action'

const recorded = (live: () => boolean = () => true) => {
  const states: ActionState[] = []
  return { states, ...actionRunner(s => void states.push(s), live) }
}

describe('actionRunner', () => {
  test('is busy while the work runs and answers what it answered', async () => {
    const { states, run } = recorded()
    expect(await run(async () => 7)).toBe(7)
    expect(states).toEqual([
      { busy: true, error: null },
      { busy: false, error: null },
    ])
  })

  test('shows what the work threw', async () => {
    const { states, run } = recorded()
    expect(
      await run(async () => {
        throw new Error('No room left')
      })
    ).toBeUndefined()
    expect(states.at(-1)).toEqual({ busy: false, error: 'No room left' })
  })

  test('clears the earlier error when it starts again', async () => {
    const { states, run } = recorded()
    await run(() => Promise.reject(new Error('first')))
    await run(async () => 'done')
    expect(states.slice(2)).toEqual([
      { busy: true, error: null },
      { busy: false, error: null },
    ])
  })

  test('does not start a second run while one runs', async () => {
    const { states, run } = recorded()
    const held = Promise.withResolvers<string>()
    let starts = 0
    const first = run(() => {
      starts += 1
      return held.promise
    })
    expect(
      await run(() => {
        starts += 1
        return 'second'
      })
    ).toBeUndefined()
    held.resolve('first')
    expect(await first).toBe('first')
    expect(starts).toBe(1)
    expect(states.length).toBe(2)
  })

  test('leaves an ignored error unsaid, and words one as asked', async () => {
    const { states, run } = recorded()
    await run(() => Promise.reject(new Error('cancelled')), { ignore: () => true })
    expect(states.at(-1)).toEqual({ busy: false, error: null })
    await run(() => Promise.reject(new Error('raw')), { text: () => 'Try again.' })
    expect(states.at(-1)).toEqual({ busy: false, error: 'Try again.' })
  })

  test('says nothing more once nobody shows it', async () => {
    let shown = true
    const { states, run } = recorded(() => shown)
    const held = Promise.withResolvers<void>()
    const going = run(() => held.promise)
    shown = false
    held.resolve()
    await going
    expect(states).toEqual([{ busy: true, error: null }])
  })

  test('says an error only through the guard it was given', async () => {
    const { states, run } = recorded()
    await run(() => Promise.reject(new Error('late')), { guard: () => () => {} })
    expect(states.at(-1)).toEqual({ busy: false, error: null })
    await run(() => Promise.reject(new Error('heard')), { guard: say => say })
    expect(states.at(-1)).toEqual({ busy: false, error: 'heard' })
  })

  test('keeps a line said while the work runs', async () => {
    const { states, run, fail } = recorded()
    await run(async () => fail('Fix this first.'))
    expect(states).toEqual([
      { busy: true, error: null },
      { busy: true, error: 'Fix this first.' },
      { busy: false, error: 'Fix this first.' },
    ])
  })

  test('shows a line of the caller when nothing runs', () => {
    const { states, fail } = recorded()
    fail('Choose a file')
    fail(null)
    expect(states).toEqual([
      { busy: false, error: 'Choose a file' },
      { busy: false, error: null },
    ])
  })

  test('keeps the earlier line until the answer comes, where asked', async () => {
    const { states, run } = recorded()
    await run(() => Promise.reject(new Error('first')))
    const held = Promise.withResolvers<void>()
    const going = run(() => held.promise, { keep: true })
    expect(states.at(-1)).toEqual({ busy: true, error: 'first' })
    held.resolve()
    await going
    expect(states.at(-1)).toEqual({ busy: false, error: null })
  })

  test('replaces a kept line with the new one when the work fails', async () => {
    const { states, run } = recorded()
    await run(() => Promise.reject(new Error('first')))
    await run(() => Promise.reject(new Error('second')), { keep: true })
    expect(states.slice(-2)).toEqual([
      { busy: true, error: 'first' },
      { busy: false, error: 'second' },
    ])
  })

  test('a kept line gives way to what the work says itself', async () => {
    const { states, run, fail } = recorded()
    await run(() => Promise.reject(new Error('first')))
    await run(async () => fail('Fix this first.'), { keep: true })
    expect(states.at(-1)).toEqual({ busy: false, error: 'Fix this first.' })
  })
})
