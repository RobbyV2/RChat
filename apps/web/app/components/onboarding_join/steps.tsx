import type { OnboardingConfig } from '../../lib/automation_source'
import { beforeQuestions, toggleAnswer, type Answers } from '../../lib/onboarding_steps'
import { CheckRow, RadioRow } from '../controls'
import { Stack } from '../layout'
import { Masked, sectionCls } from '../ui'

export function JoinRules({ config }: { config: OnboardingConfig }) {
  const rules = config.rules
  if (!rules?.items?.length) return null
  return (
    <Stack gap="2xs">
      <p className={sectionCls}>Rules</p>
      {rules.intro && (
        <p className="text-sm text-on-surface-variant">
          <Masked text={rules.intro} />
        </p>
      )}
      <ol className="list-inside list-decimal text-sm text-on-surface">
        {rules.items.map(r => (
          <li key={r.id}>
            <Masked text={r.text ?? ''} />
          </li>
        ))}
      </ol>
    </Stack>
  )
}

export function JoinQuestions({
  config,
  picks,
  onChange,
  disabled,
}: {
  config: OnboardingConfig
  picks: Answers
  onChange: (next: Answers) => void
  disabled: boolean
}) {
  return beforeQuestions(config).map(q => {
    const id = q.id ?? ''
    const had = Object.hasOwn(picks, id) ? picks[id] : []
    return (
      <fieldset key={id} className="min-w-0" disabled={disabled}>
        <legend className="text-sm font-medium text-on-surface">
          <Masked text={q.title ?? ''} />
          {q.required ? '' : ' (optional)'}
        </legend>
        {q.help && (
          <p className="text-xs text-on-surface-variant">
            <Masked text={q.help} />
          </p>
        )}
        <Stack gap="none">
          {(q.options ?? []).map(o => {
            const pick = {
              name: `q-${id}`,
              checked: had.includes(o.id ?? ''),
              onChange: () => onChange(toggleAnswer(picks, q, o.id ?? '')),
              label: <Masked text={o.label ?? ''} />,
            }
            return q.kind === 'multiple' ? (
              <CheckRow key={o.id} {...pick} />
            ) : (
              <RadioRow key={o.id} {...pick} />
            )
          })}
        </Stack>
      </fieldset>
    )
  })
}
