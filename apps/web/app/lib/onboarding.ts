import { bool, int, jsonOr, lit, obj } from './schema'
import { spokenDuration } from './voice_layout'

const steps = ['phrase', 'about', 'where', 'safety', 'yours', 'start'] as const
export type StepId = (typeof steps)[number]
export const stepsFor = ({ backup_phrase }: { backup_phrase?: boolean }): readonly StepId[] =>
  backup_phrase ? steps : steps.slice(1)

const record = obj({
  v: lit(1),
  step: int({ min: 0, max: steps.length - 1 }),
  done: bool,
  dismissed: bool,
})
export interface Onboarding {
  v: 1
  step: number
  done: boolean
  dismissed: boolean
}

export const onboardingKey = (username: string) => 'rchat_onboarding:' + username
export const parseOnboarding = (raw: string | null): Onboarding | null => jsonOr(raw, record, null)
export const onboardingValue = (o: Onboarding) => JSON.stringify(o)
export const afterRegister = (): Onboarding => ({ v: 1, step: 0, done: false, dismissed: false })
export const showTour = (o: Onboarding | null): o is Onboarding => !!o && !o.done && !o.dismissed
export const showCard = (
  o: Onboarding | null,
  guest: boolean,
  phraseSet: boolean,
  phraseFeature: boolean
) => (guest || o ? null : { tour: true, phrase: phraseFeature && !phraseSet })

export const closeAt = (o: Onboarding, step: number): Onboarding => ({
  ...o,
  step,
  dismissed: true,
})
export const dismissCard = () => closeAt(afterRegister(), 0)
// Returning to an account never launches a modal. Keep the position for Show the tour again.
export function restoredTour(raw: string | null) {
  const saved = parseOnboarding(raw)
  return showTour(saved) ? closeAt(saved, saved.step) : saved
}
export const reopen = (o: Onboarding | null): Onboarding =>
  !o || o.done ? afterRegister() : { ...o, dismissed: false }
export const move = (o: Onboarding, by: 1 | -1, count: number): Onboarding => {
  const step = Math.min(o.step, count - 1) + by
  return { ...o, step: Math.max(0, Math.min(step, count - 1)), done: step >= count }
}

export const retentionText = (secs: number) =>
  secs > 0 && secs % 86400 === 0
    ? secs === 86400
      ? '1 day'
      : secs / 86400 + ' days'
    : spokenDuration(secs)
