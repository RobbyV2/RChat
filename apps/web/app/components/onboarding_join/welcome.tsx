'use client'

import { useEffect, useState } from 'react'
import { Hash, Check } from 'lucide-react'
import { useFeature, useLive } from '../../lib/place/react'
import { channels } from '../../lib/place/channels'
import type { OnboardingAt } from '../../lib/place/onboarding'
import { isUnsupported } from '../../lib/place/feature'
import type { GuideState } from '../../lib/server_onboarding'
import { Celebrate } from '../fx/fun_moments'
import { useCardText } from '../markdown_message'
import { useAction } from '../loaded'
import { Button, CheckRow } from '../controls'
import { Masked, Dialog, FieldError, sectionCls } from '../ui'
import { Row, Stack } from '../layout'
import { Customize } from './customize'

const taskLabel = (kind: string | undefined, channel?: string) => {
  if (kind === 'pick_roles') return 'Pick roles'
  if (kind === 'read_channel') return `Read #${channel}`
  if (kind === 'post_in') return `Send a message in #${channel}`
  return 'Mark as done'
}

export function GuidePanel({ at, data }: { at: OnboardingAt; data: GuideState }) {
  const page = useLive(at.guide.page)
  const list = useFeature(channels)
  if (!page || isUnsupported(list)) return null
  const close = () => at.guide.open(null)
  const open = (id: string) => {
    close()
    list.open(id)
  }
  if (page === 'browse') return <Customize at={at} data={data} list={list} onClose={close} />
  return (
    <Dialog title="Server guide" full onClose={close}>
      <Welcome at={at} data={data} open={open} onClose={close} />
    </Dialog>
  )
}

export function Welcome({
  at,
  data,
  open,
  onClose,
}: {
  at: Pick<OnboardingAt, 'textChannels'> & { guide: Pick<OnboardingAt['guide'], 'open' | 'update'> }
  data: GuideState
  open: (id: string) => void
  onClose: () => void
}) {
  const { progress, config } = data
  const [first] = useState(progress.welcomeDue)
  const { busy, error, run } = useAction()
  const card = useCardText()
  const welcome = config.welcome
  const visible = new Map(at.textChannels().map(ch => [ch.id, ch.name]))
  const recommendations = (welcome?.recommended ?? []).filter(r => visible.has(String(r.channel)))
  const tasks = (welcome?.todos ?? []).filter(
    t => (t.kind !== 'read_channel' && t.kind !== 'post_in') || visible.has(String(t.channel))
  )
  useEffect(() => {
    if (first) void run(() => at.guide.update({ seen: true }))
  }, [at, first, run])
  return (
    <Stack gap="xl" look="wrap-anywhere" data-server-guide>
      {first && <Celebrate />}
      {welcome?.description && (
        <p className="text-sm text-on-surface-variant">
          <Masked text={welcome.description} />
        </p>
      )}
      {welcome?.message && (
        <div className="text-sm break-words text-on-surface">{card.text(welcome.message)}</div>
      )}
      {!!recommendations.length && (
        <Stack gap="xs">
          <p className={sectionCls}>Recommended channels</p>
          {recommendations.map((rec, i) => (
            <Button key={i} align="start" onClick={() => open(String(rec.channel))}>
              <span>
                {rec.emoji ?? '#'} <Masked text={visible.get(String(rec.channel)) ?? ''} />
                {rec.text && (
                  <>
                    {' - '}
                    <Masked text={rec.text} />
                  </>
                )}
              </span>
            </Button>
          ))}
        </Stack>
      )}
      {!!tasks.length && (
        <Stack gap="xs">
          <p className={sectionCls}>Things to do</p>
          {tasks.map(task => {
            const id = task.id ?? ''
            const done = progress.todos.includes(id)
            const ch = String(task.channel)
            const label = <Masked text={task.text || taskLabel(task.kind, visible.get(ch))} />
            if (done)
              return (
                <Row key={id} gap="sm">
                  <Check size={16} aria-label="Done" className="shrink-0" />
                  <span className="text-sm text-on-surface-variant line-through">{label}</span>
                </Row>
              )
            if (task.kind === 'pick_roles')
              return (
                <Button key={id} align="start" onClick={() => at.guide.open('browse')}>
                  {label}
                </Button>
              )
            if (task.kind === 'read_channel' || task.kind === 'post_in') {
              return (
                <Button key={id} align="start" icon={Hash} onClick={() => open(ch)}>
                  {label}
                </Button>
              )
            }
            return (
              <CheckRow
                key={id}
                checked={false}
                disabled={busy}
                label={label}
                onChange={() => void run(() => at.guide.update({ todo: id }))}
              />
            )
          })}
        </Stack>
      )}
      <FieldError message={error} />
      <Row gap="sm" justify="end" wrap>
        <Button onClick={() => at.guide.open('browse')}>Channels and roles</Button>
        <Button variant="filled" onClick={onClose}>
          Done
        </Button>
      </Row>
    </Stack>
  )
}
