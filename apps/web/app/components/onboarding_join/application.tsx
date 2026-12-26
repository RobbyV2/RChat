import { Plus, Trash2 } from 'lucide-react'
import type { OnboardingConfig, WaitingMember } from '../../lib/automation_source'
import type { Application } from '../../lib/onboarding_steps'
import { randomHex } from '../../lib/bytes'
import { notAName } from '../../lib/label'
import { Button, CheckRow, IconButton, TextArea, TextField } from '../controls'
import { Row, Stack, Surface } from '../layout'
import { Masked, sectionCls } from '../ui'

type Prompts = NonNullable<OnboardingConfig['application']>

export function ApplicationEditor({
  prompts,
  disabled,
  change,
}: {
  prompts: Prompts
  disabled: boolean
  change: (next: Prompts) => void
}) {
  const edit = (index: number, patch: Partial<Prompts[number]>) =>
    change(prompts.map((prompt, i) => (i === index ? { ...prompt, ...patch } : prompt)))
  return (
    <Stack gap="sm" data-application-editor>
      <p className={sectionCls}>Join application</p>
      <p className="text-sm text-on-surface-variant">
        Ask up to five written questions. Moderators can review answers in the waiting list.
      </p>
      {prompts.map((prompt, i) => (
        <Surface key={prompt.id} pad="md" gap="sm" radius="lg">
          <Row gap="sm" align="end">
            <Stack gap="none" place="flex-1">
              <TextField
                label={notAName(`Application question ${i + 1}`)}
                placeholder="What would you like to do here?"
                value={prompt.text ?? ''}
                maxLength={200}
                disabled={disabled}
                onChange={e => edit(i, { text: e.target.value })}
              />
            </Stack>
            <IconButton
              icon={Trash2}
              label={notAName(`Remove application question ${i + 1}`)}
              disabled={disabled}
              onClick={() => change(prompts.filter((_, index) => index !== i))}
            />
          </Row>
          <Row gap="md" wrap align="end">
            <TextField
              label="Answer limit (characters)"
              maxWidth={40}
              type="number"
              min={1}
              max={1000}
              value={prompt.max || ''}
              disabled={disabled}
              onChange={e => edit(i, { max: Number(e.target.value) })}
            />
            <CheckRow
              checked={!!prompt.required}
              onChange={required => edit(i, { required })}
              disabled={disabled}
              label="Required"
              place="w-fit"
            />
          </Row>
        </Surface>
      ))}
      <Button
        icon={Plus}
        place="self-start"
        disabled={disabled || prompts.length >= 5}
        onClick={() =>
          // Never bind an earlier applicant's reply to a replacement question.
          change([...prompts, { id: randomHex(8), text: '', required: true, max: 500 }])
        }
      >
        Add application question
      </Button>
    </Stack>
  )
}

export function JoinApplication({
  prompts,
  draft,
  change,
  disabled,
}: {
  prompts: Prompts
  draft: Application
  change: (next: Application) => void
  disabled: boolean
}) {
  if (!prompts.length) return null
  return (
    <Stack gap="md" data-join-application>
      <Stack gap="2xs">
        <p className={sectionCls}>Join application</p>
        <p className="text-sm text-on-surface-variant">
          Server moderators can read your answers. Leave out sensitive information.
        </p>
      </Stack>
      {prompts.map(({ id, text, required, max = 1000 }) => {
        if (!id) return null
        const value = Object.hasOwn(draft, id) ? draft[id] : ''
        const length = [...value.trim()].length
        return (
          <Stack as="label" gap="xs" key={id} text="sm">
            <span className="wrap-anywhere font-medium">
              <Masked text={text ?? ''} />
              {required ? ' (required)' : ' (optional)'}
            </span>
            <TextArea
              named="outside"
              rows={3}
              resize="y"
              required={required}
              disabled={disabled}
              value={value}
              wrong={length > max}
              onChange={e => change({ ...draft, [id]: e.target.value })}
            />
            <span
              className={length > max ? 'text-xs text-error' : 'text-xs text-on-surface-variant'}
            >
              {length > max ? `Shorten by ${length - max}` : `${length} / ${max}`}
            </span>
          </Stack>
        )
      })}
    </Stack>
  )
}

export function ReviewAnswers({
  member,
  config,
}: {
  member: WaitingMember
  config: OnboardingConfig
}) {
  const { application = {}, answers } = member
  if (!Object.keys(application).length && !Object.keys(answers).length) return null
  return (
    <Stack gap="sm" as="dl" data-application-answers>
      {Object.entries(application).map(([id, answer]) => (
        <div key={'application-' + id} className="wrap-anywhere">
          <dt className="text-xs font-medium text-on-surface-variant">
            <Masked
              text={
                config.application?.find(p => p.id === id)?.text ?? 'Previous application question'
              }
            />
          </dt>
          <dd className="whitespace-pre-wrap text-sm">
            <Masked text={answer} />
          </dd>
        </div>
      ))}
      {Object.entries(answers).map(([id, choices]) => {
        const question = config.questions?.find(q => q.id === id)
        return (
          <div key={'question-' + id} className="wrap-anywhere">
            <dt className="text-xs font-medium text-on-surface-variant">
              <Masked text={question?.title ?? 'Previous question'} />
            </dt>
            <dd className="text-sm">
              <Masked
                text={choices
                  .map(
                    choice =>
                      question?.options?.find(o => o.id === choice)?.label ?? 'Previous option'
                  )
                  .join(', ')}
              />
            </dd>
          </div>
        )
      })}
    </Stack>
  )
}
