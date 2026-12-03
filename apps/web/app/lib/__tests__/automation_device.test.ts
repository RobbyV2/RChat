import { describe, expect, test } from 'bun:test'
import {
  AUTHORS_MAX,
  consent,
  decide,
  decline,
  NO_RUNS,
  ONBOARDING_RUN,
  parseRuns,
  roomRunOf,
  runsHere,
  runsText,
  setAutomation,
  setRunsHere,
} from '../automation_device'

const ask = (d = NO_RUNS, over: Partial<Parameters<typeof decide>[2]> = {}) =>
  decide(d, 'r1', { me: 'me', manages: true, authors: ['dave'], automation: 'a1', ...over })

describe('run automations on this device', () => {
  test('is on by default where the member manages the server or its roles, off elsewhere', () => {
    expect(runsHere(NO_RUNS, 'r1', true)).toBe(true)
    expect(runsHere(NO_RUNS, 'r1', false)).toBe(false)
    const off = setRunsHere(NO_RUNS, 'r1', false)
    expect(runsHere(off, 'r1', true)).toBe(false)
    expect(runsHere(setRunsHere(NO_RUNS, 'r1', true), 'r1', false)).toBe(true)
    expect(runsHere(off, 'r2', true)).toBe(true)
    expect(ask(off)).toEqual({ run: false, why: 'off' })
  })

  test('asks once per author, never about the member themself', () => {
    expect(ask()).toEqual({ run: false, why: 'ask', ask: ['dave'] })
    expect(ask(NO_RUNS, { authors: ['me'] })).toEqual({ run: true })
    expect(ask(NO_RUNS, { authors: ['dave', 'erin', 'dave', 'me'] })).toEqual({
      run: false,
      why: 'ask',
      ask: ['dave', 'erin'],
    })
    const yes = consent(NO_RUNS, 'r1', 'dave')
    expect(ask(yes)).toEqual({ run: true })
    expect(ask(yes, { authors: ['dave', 'erin'] })).toEqual({
      run: false,
      why: 'ask',
      ask: ['erin'],
    })
    const no = decline(NO_RUNS, 'r1', 'dave')
    expect(ask(no)).toEqual({ run: false, why: 'declined' })
    expect(ask(no, { authors: ['dave', 'erin'] })).toEqual({
      run: false,
      why: 'ask',
      ask: ['erin'],
    })
    expect(roomRunOf(consent(no, 'r1', 'dave'), 'r1')).toMatchObject({
      authors: ['dave'],
      declined: [],
    })
    expect(ask(yes, { manages: false })).toEqual({ run: false, why: 'off' })
  })

  test('leaves an automation to other devices by its id, the onboarding too', () => {
    const yes = consent(NO_RUNS, 'r1', 'dave')
    const off = setAutomation(yes, 'r1', 'a1', false)
    expect(ask(off)).toEqual({ run: false, why: 'excepted' })
    expect(ask(off, { automation: 'a2' })).toEqual({ run: true })
    expect(ask(setAutomation(off, 'r1', 'a1', true))).toEqual({ run: true })
    const onb = setAutomation(yes, 'r1', ONBOARDING_RUN, false)
    expect(ask(onb, { automation: ONBOARDING_RUN })).toEqual({ run: false, why: 'excepted' })
  })

  test('is stored versioned and read back as it was', () => {
    expect(runsText(NO_RUNS)).toBeNull()
    expect(runsText(setRunsHere(NO_RUNS, 'r1', false))).toBe('{"v":1,"rooms":{"r1":{"on":false}}}')
    const d = setAutomation(
      decline(consent(NO_RUNS, 'r1', 'dave'), 'r2', 'erin'),
      'r1',
      'a1',
      false
    )
    expect(parseRuns(runsText(d))).toEqual(d)
    expect(
      runsText(setAutomation(setAutomation(NO_RUNS, 'r1', 'a1', false), 'r1', 'a1', true))
    ).toBeNull()
  })

  test('reads anything broken as nothing chosen', () => {
    for (const raw of [
      null,
      '',
      'not json',
      '[]',
      '{"v":2,"rooms":{}}',
      '{"v":1}',
      '{"v":1,"rooms":{"r1":{"on":"yes"}}}',
      '{"v":1,"rooms":{"r1":{"authors":[1]}}}',
      `{"v":1,"rooms":{"r1":{"authors":${JSON.stringify(Array.from({ length: AUTHORS_MAX + 1 }, (_, i) => `a${i}`))}}}}`,
    ])
      expect(parseRuns(raw)).toEqual(NO_RUNS)
    expect(parseRuns('{"v":1,"rooms":{"r1":{"on":true,"later":1}},"more":2}')).toEqual({
      v: 1,
      rooms: { r1: { on: true, authors: [], declined: [], off: [] } },
    })
  })

  test('keeps at most the authors it may', () => {
    let d = NO_RUNS
    for (let i = 0; i < AUTHORS_MAX + 5; i++) d = consent(d, 'r1', `a${i}`)
    expect(roomRunOf(d, 'r1').authors.length).toBe(AUTHORS_MAX)
  })
})
