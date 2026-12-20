import type { JoinOnboarding, OnboardingConfig, OnboardingQuestion } from './api/gen'

export type Answers = Record<string, string[]>
export type QuickAnswers = Required<Pick<JoinOnboarding, 'rules_version' | 'answers'>>

export const beforeQuestions = (config: OnboardingConfig) =>
  (config.questions ?? []).filter(q => (q.when ?? 'before') === 'before')

// Keep after-questions when changing a member's earlier answers. Remove an empty pick so it
// can never satisfy a required question merely because the key is present.
export function toggleAnswer(picks: Answers, q: OnboardingQuestion, choice: string): Answers {
  const id = q.id ?? ''
  const had = Object.hasOwn(picks, id) ? picks[id] : []
  const next =
    q.kind !== 'multiple'
      ? [choice]
      : had.includes(choice)
        ? had.filter(c => c !== choice)
        : [...had, choice]
  const out = { ...picks, [id]: next }
  if (!next.length) delete out[id]
  return out
}

// Project a draft against the questions currently shown. An edit by a manager can remove
// a question or a choice between opening the checklist and submitting it.
export function joinAnswers(
  config: OnboardingConfig,
  agreed: boolean,
  picks: Answers
): QuickAnswers | null {
  const rules = !!config.rules?.items?.length
  if (rules && !agreed) return null
  const answers: [string, string[]][] = []
  for (const q of beforeQuestions(config)) {
    if (!q.id) continue
    const selected = Object.hasOwn(picks, q.id) ? picks[q.id] : []
    const allowed = new Set(q.options?.map(o => o.id))
    const now = [...new Set(selected.filter(choice => allowed.has(choice)))]
    if (q.required && !now.length) return null
    if (now.length) answers.push([q.id, q.kind === 'multiple' ? now : now.slice(0, 1)])
  }
  return {
    rules_version: rules ? (config.rules?.version ?? 0) : null,
    answers: Object.fromEntries(answers),
  }
}

// Only what the visitor needs to read and answer. Neither role grants nor private channel
// references travel from the bridge. The joining identity checks the same projection.
export const visibleSteps = (config: OnboardingConfig) => ({
  rules: config.rules ?? {},
  questions: beforeQuestions(config).map(q => ({
    ...q,
    options: (q.options ?? []).map(choice => ({ ...choice, channels: [], roles: [] })),
  })),
})
