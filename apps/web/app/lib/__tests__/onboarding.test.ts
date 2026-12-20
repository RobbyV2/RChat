import { expect, test } from 'bun:test'
import {
  afterRegister,
  closeAt,
  dismissCard,
  move,
  onboardingValue,
  parseOnboarding,
  reopen,
  retentionText,
  showCard,
  showTour,
  stepsFor,
} from '../onboarding'

test('registration starts a tour and closing saves its place until explicitly reopened', () => {
  const fresh = afterRegister()
  expect(showTour(fresh)).toBe(true)
  const third = move(move(fresh, 1, 6), 1, 6)
  const closed = parseOnboarding(onboardingValue(closeAt(third, 2)))
  expect(showTour(closed)).toBe(false)
  expect(reopen(closed)).toEqual(third)
  expect(move(fresh, -1, 6)).toEqual(fresh)
})

test('completion survives a reload and replay starts over', () => {
  let state = afterRegister()
  for (let i = 0; i < 6; i++) state = move(state, 1, 6)
  const saved = parseOnboarding(onboardingValue(state))
  expect(saved?.done).toBe(true)
  expect(showTour(saved)).toBe(false)
  expect(reopen(saved)).toEqual(afterRegister())
})

test('only accounts without a tour record get the invitation', () => {
  expect(showTour(null)).toBe(false)
  expect(showCard(null, true, false, true)).toBeNull()
  expect(showCard(null, false, false, true)).toEqual({ tour: true, phrase: true })
  expect(showCard(null, false, true, true)?.phrase).toBe(false)
  expect(showCard(null, false, false, false)?.phrase).toBe(false)
  expect(showCard(dismissCard(), false, false, true)).toBeNull()
  expect(showCard(afterRegister(), false, false, true)).toBeNull()
})

test('bad and unknown records never open a dialog', () => {
  for (const raw of [
    null,
    '',
    '{',
    '{}',
    ...[{ v: 2 }, { step: '0' }, { step: -1 }, { step: 6 }, { step: 1.5 }, { dismissed: 1 }].map(
      change => JSON.stringify({ ...afterRegister(), ...change })
    ),
  ])
    expect(parseOnboarding(raw)).toBeNull()
})

test('the backup phrase step follows the site switch', () => {
  expect(stepsFor({})).toEqual(['about', 'where', 'safety', 'yours', 'start'])
  expect(stepsFor({ backup_phrase: true })[0]).toBe('phrase')
  expect(move({ ...afterRegister(), step: 5 }, 1, 5).done).toBe(true)
})

test('whole days of retention are read in days', () => {
  expect(retentionText(86400)).toBe('1 day')
  expect(retentionText(172800)).toBe('2 days')
  expect(retentionText(3600)).toBe('1 hour')
})
