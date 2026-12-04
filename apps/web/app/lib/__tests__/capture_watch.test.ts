import { describe, expect, test } from 'bun:test'
import {
  CAPTURE_POLL_MS,
  NOT_WATCHING,
  afterLook,
  followCapture,
  type CaptureState,
} from '../capture_watch'

// Runs looks in turn: each is whether capture runs, and optionally what the person did to
// streamer mode before it. Gives each look's change and the mode after it.
const run = (
  looks: readonly (boolean | { running: boolean; person: boolean })[],
  start = false
) => {
  let state: CaptureState = NOT_WATCHING
  let streamer = start
  return looks.map(look => {
    const { running, person } = typeof look === 'boolean' ? { running: look, person: null } : look
    if (person !== null) streamer = person
    const next = afterLook(state, running, streamer)
    state = next.state
    if (next.set !== null) streamer = next.set
    return [next.set, streamer]
  })
}

describe('streamer mode that follows capture software', () => {
  test('is looked for every ten seconds, and is off unless chosen', () => {
    expect(CAPTURE_POLL_MS).toBe(10_000)
    expect(followCapture.decode(null)).toBe(false)
    expect(followCapture.decode(followCapture.encode(true))).toBe(true)
    for (const bad of ['', '{', 'true', '{"v":2,"on":true}', '{"v":1,"on":"yes"}'])
      expect(followCapture.decode(bad)).toBe(false)
  })

  test('turns on while capture runs and off again when it stops', () => {
    expect(run([false, true, true, false, false])).toEqual([
      [null, false],
      [true, true],
      [null, true],
      [false, false],
      [null, false],
    ])
  })

  test('keeps streamer mode that was on before capture started', () => {
    expect(run([true, true, false], true)).toEqual([
      [null, true],
      [null, true],
      [null, true],
    ])
  })

  test('a person who turns it off while capture runs keeps it off until capture runs again', () => {
    expect(run([true, { running: true, person: false }, true, false, true])).toEqual([
      [true, true],
      [null, false],
      [null, false],
      [null, false],
      [true, true],
    ])
  })

  test('a person who turns it back on and off again while capture runs is left as they chose', () => {
    expect(
      run([
        true,
        { running: true, person: false },
        { running: true, person: true },
        { running: true, person: false },
        true,
        false,
      ])
    ).toEqual([
      [true, true],
      [null, false],
      [null, true],
      [null, false],
      [null, false],
      [null, false],
    ])
  })

  test('streamer mode a person turns on while capture runs stays on when capture stops', () => {
    expect(
      run([true, { running: true, person: false }, { running: true, person: true }, false])
    ).toEqual([
      [true, true],
      [null, false],
      [null, true],
      [null, true],
    ])
  })
})
