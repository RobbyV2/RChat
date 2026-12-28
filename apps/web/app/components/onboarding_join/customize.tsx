'use client'

import { useState } from 'react'
import type { Channels } from '../../lib/place/channels'
import type { OnboardingAt } from '../../lib/place/onboarding'
import { useLive } from '../../lib/place/react'
import { hasWelcome, type GuideState } from '../../lib/server_onboarding'
import { useAction } from '../loaded'
import { Row, Stack } from '../layout'
import { Button, RadioRow, CheckRow } from '../controls'
import { Dialog, FieldError, Masked, sectionCls } from '../ui'
import { SettingSwitch } from '../settings_fields'

export function Customize({
  at,
  data,
  list,
  onClose,
}: {
  at: OnboardingAt
  data: GuideState
  list: Channels
  onClose: () => void
}) {
  const state = useLive(list.state)
  const { config, me, progress } = data
  const { busy, error, run } = useAction()
  const [answers, setAnswers] = useState(me.answers)
  const questions = config.questions ?? []
  const all = progress.mode === 'all'
  const picks = new Set(progress.picked)
  const save = () =>
    void run(async () => {
      await at.steps.answer(answers)
      await at.guide.refresh()
    })
  return (
    <Dialog title="Channels and roles" full onClose={onClose}>
      <Stack gap="xl" look="wrap-anywhere" data-browse-channels>
        {!!questions.length && (
          <Stack gap="md">
            {questions.map(q => {
              const id = q.id ?? ''
              const selected = answers[id] ?? []
              const one = (q.kind ?? 'single') === 'single'
              return (
                <fieldset key={id} className="min-w-0">
                  <legend className="text-sm font-medium text-on-surface">
                    <Masked text={q.title ?? ''} />
                  </legend>
                  {q.help && (
                    <p className="text-xs text-on-surface-variant">
                      <Masked text={q.help} />
                    </p>
                  )}
                  {(q.options ?? []).map(o => {
                    const key = o.id ?? ''
                    const props = {
                      disabled: busy,
                      checked: selected.includes(key),
                      label: <Masked text={o.label ?? ''} />,
                      onChange: () =>
                        setAnswers(prev => ({
                          ...prev,
                          [id]: one
                            ? [key]
                            : selected.includes(key)
                              ? selected.filter(p => p !== key)
                              : [...selected, key],
                        })),
                    }
                    return one ? (
                      <RadioRow key={key} name={'guide-' + id} {...props} />
                    ) : (
                      <CheckRow key={key} {...props} />
                    )
                  })}
                </fieldset>
              )
            })}
            <Button busy={busy} variant="tonal" onClick={save}>
              Save answers
            </Button>
          </Stack>
        )}
        <Stack gap="sm">
          <p className={sectionCls}>Browse channels</p>
          <SettingSwitch
            label="Show all channels"
            value={all}
            disabled={busy}
            onChange={value =>
              void run(() =>
                at.guide.update({ mode: value ? 'all' : 'picked', show: [], hide: [] })
              )
            }
          />
          <p className="text-xs text-on-surface-variant">
            {all
              ? 'Your choices are saved while all channels are shown.'
              : 'Open channels and unread mentions also appear in your list.'}
          </p>
          {[state.uncategorized, ...state.categories.map(c => c.channels)].flat().map(c => (
            <CheckRow
              key={c.key}
              label={<Masked text={'#' + c.name} own={state.ownPlace} />}
              checked={all || picks.has(c.key)}
              disabled={busy || all}
              onChange={show =>
                void run(() =>
                  at.guide.update({
                    mode: 'picked',
                    show: show ? [c.key] : [],
                    hide: show ? [] : [c.key],
                  })
                )
              }
            />
          ))}
        </Stack>
        <FieldError message={error} />
        <Row justify="end" gap="sm" wrap>
          {hasWelcome(config) && (
            <Button onClick={() => at.guide.open('welcome')}>Server guide</Button>
          )}
          <Button variant="filled" onClick={onClose}>
            Done
          </Button>
        </Row>
      </Stack>
    </Dialog>
  )
}
