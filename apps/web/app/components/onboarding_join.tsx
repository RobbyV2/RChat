'use client'

import { useCallback, useEffect, useRef, useState, type ReactNode } from 'react'
import type { MyJoining, OnboardingConfig } from '../lib/automation_source'
import { onboarding, type OnboardingAt } from '../lib/place/onboarding'
import { isUnsupported } from '../lib/place/feature'
import { useFeature, useLive } from '../lib/place/react'
import { missingLine } from '../lib/onboarding_text'
import { solveTime } from '../lib/place/onboarding_proof'
import { useClock } from '../lib/client/react'
import { Button, CheckRow } from './controls'
import {
  applicationAnswers,
  beforeQuestions,
  joinAnswers,
  type Application,
} from '../lib/onboarding_steps'
import { JoinRules, JoinQuestions } from './onboarding_join/steps'
import { JoinApplication } from './onboarding_join/application'
import { GateNote } from './gate_note'
import { Row, Stack } from './layout'
import { Dialog, FieldError, sectionCls } from './ui'
import { useAction } from './loaded'
import { GuidePanel } from './onboarding_join/welcome'

const REFRESH_MS = 30_000

// Where the viewer stands in a server with onboarding, kept fresh: on mount, every half minute
// (a P2P server's setup may arrive later) and after each step they take.
function useJoining(at: OnboardingAt) {
  const clock = useClock()
  const revision = useLive(at.revision)
  const moderates = useLive(at.moderates)
  useEffect(() => (moderates ? at.readCount() : undefined), [at, moderates])
  const data = useLive(at.guide.data)
  const refresh = useCallback(() => {
    void at.guide.refresh().catch(() => {})
  }, [at])
  useEffect(() => {
    refresh()
    return clock.every(REFRESH_MS, refresh)
  }, [refresh, clock, revision])
  return { data, refresh }
}

// The line in a server's composer area for a member who isn't let in yet, or who is asked to
// agree to the rules again. The generic read-only notice is only needed without a join step.
export function JoinBanner({ fallback = null }: { fallback?: ReactNode }) {
  const here = useFeature(onboarding)
  return isUnsupported(here) ? fallback : <Banner at={here} fallback={fallback} />
}

function Banner({ at, fallback }: { at: OnboardingAt; fallback: ReactNode }) {
  const { data, refresh } = useJoining(at)
  const [open, setOpen] = useState(false)
  if (!data) return fallback
  const { me: mine, config } = data
  const due = mine.rulesDue !== null
  const offer = mine.state === 'pending' && at.widget?.draft(config)
  const applied =
    mine.state === 'pending' &&
    !!config.application?.length &&
    mine.missing.length > 0 &&
    mine.missing.every(item => item.kind === 'approval')
  if (mine.state === 'in' && !due)
    return (
      <>
        <GuidePanel at={at} data={data} />
        {fallback}
      </>
    )
  const line =
    mine.state === 'held'
      ? 'A moderator has to let you in.'
      : applied
        ? 'Your application is waiting for moderator approval.'
        : mine.state === 'pending'
          ? 'Join this server to participate.'
          : 'Agree to the updated rules to keep talking.'
  return (
    <>
      <GateNote data-join-banner role="status">
        <span className="min-w-0 grow basis-48 wrap-anywhere">{line}</span>
        {mine.state !== 'held' && (
          <Button variant="tonal" onClick={() => setOpen(true)}>
            {applied
              ? 'Review application'
              : mine.state === 'pending'
                ? 'Finish joining'
                : 'Read the rules'}
          </Button>
        )}
      </GateNote>
      {(open || offer) && (
        <JoinSteps
          key={config.rules?.version ?? 0}
          at={at}
          mine={mine}
          config={config}
          onDone={next => {
            if (next.state === 'in' && next.rulesDue === null) setOpen(false)
            refresh()
          }}
          onClose={() => {
            at.widget?.clear()
            setOpen(false)
            refresh()
          }}
        />
      )}
    </>
  )
}

// The rules to agree to, the questions asked before joining, and what else is left, with a step
// for each the member takes here.
export function JoinSteps({
  at,
  actor,
  mine,
  config,
  onDone,
  onClose,
}: {
  at: OnboardingAt
  actor?: ReactNode
  mine: MyJoining
  config: OnboardingConfig
  onDone: (next: MyJoining) => void
  onClose: () => void
}) {
  const rules = config.rules ?? { version: 0, items: [] }
  const version = mine.rulesDue ?? rules.version ?? 0
  const behind = mine.rulesDue !== null
  const questions = beforeQuestions(config)
  const widget = mine.state === 'pending' ? at.widget : undefined
  const draft = widget?.draft(config)
  const [picks, setPicks] = useState<Record<string, string[]>>(draft?.answers ?? mine.answers)
  const [writing, setWriting] = useState<Application>(mine.application ?? {})
  const [saved, setSaved] = useState(false)
  const prompts = config.application ?? []
  const application = applicationAnswers(config, writing)
  const complete = questions.every(
    q => !q.required || (q.id && Object.hasOwn(picks, q.id) && picks[q.id].length)
  )
  const [agreed, setAgreed] = useState(!!draft && draft.rules_version === version)
  const answer = draft && joinAnswers(config, agreed, picks, writing)
  const { busy, error, run: runAction } = useAction()
  const step = (run: () => Promise<MyJoining>) => {
    void runAction(() => run().then(onDone))
  }
  const work = mine.missing.find(item => item.kind === 'pow')?.work
  const twoFactor = mine.missing.some(item => item.kind === 'totp')
  const [fraction, setFraction] = useState<number | null>(null)
  const active = useRef<AbortController | null>(null)
  useEffect(() => () => active.current?.abort(), [])
  const prove = () => {
    if (!at.prove || busy) return
    const solve = at.prove
    void runAction(async () => {
      const controller = new AbortController()
      active.current = controller
      setFraction(0)
      try {
        await solve(controller.signal, setFraction)
        if (!controller.signal.aborted) onDone(await at.steps.mine())
      } catch (e) {
        if (!controller.signal.aborted) throw e
      } finally {
        active.current = null
        setFraction(null)
      }
    })
  }
  const left = mine.missing
    .filter(item => item.kind !== 'totp' && item.kind !== 'pow')
    .map(m => missingLine(m))
    .filter((line): line is string => line !== null)
  return (
    <Dialog
      title={mine.state === 'pending' ? 'Finish joining' : 'The rules'}
      actor={actor}
      onClose={onClose}
    >
      <Stack gap="xl" look="wrap-anywhere" data-join-steps>
        {(rules.items?.length ?? 0) > 0 && (
          <Stack gap="sm">
            <JoinRules config={config} />
            {behind && (
              <Row gap="sm" wrap>
                <CheckRow
                  checked={agreed}
                  onChange={setAgreed}
                  label="I've read the rules and agree"
                  place="w-fit"
                />
                {!draft && (
                  <Button
                    variant="filled"
                    disabled={!agreed}
                    busy={busy}
                    onClick={() => step(() => at.steps.agree(version))}
                  >
                    Agree
                  </Button>
                )}
              </Row>
            )}
          </Stack>
        )}
        {mine.state === 'pending' && (questions.length > 0 || prompts.length > 0) && (
          <Stack gap="md">
            <JoinQuestions
              config={config}
              picks={picks}
              onChange={next => {
                setPicks(next)
                setSaved(false)
              }}
              disabled={busy}
            />
            <JoinApplication
              prompts={prompts}
              draft={writing}
              change={next => {
                setWriting(next)
                setSaved(false)
              }}
              disabled={busy}
            />
            {!draft && (
              <Row gap="sm" wrap>
                <Button
                  variant="filled"
                  busy={busy}
                  disabled={!application || !complete}
                  onClick={() =>
                    step(async () => {
                      const next = await at.steps.answer(
                        picks,
                        prompts.length && application ? application : undefined
                      )
                      setSaved(true)
                      return next
                    })
                  }
                >
                  {prompts.length
                    ? Object.keys(mine.application ?? {}).length
                      ? 'Update application'
                      : 'Submit application'
                    : 'Save answers'}
                </Button>
                {saved && (
                  <span role="status" className="text-sm text-on-surface-variant">
                    Answers saved.
                  </span>
                )}
              </Row>
            )}
          </Stack>
        )}
        {draft && widget && (
          <Button
            variant="filled"
            busy={busy}
            disabled={!answer}
            onClick={() => {
              if (answer)
                step(async () => {
                  await widget.submit(answer)
                  return at.steps.mine()
                })
            }}
          >
            Confirm and send answers
          </Button>
        )}
        {left.length > 0 && (
          <Stack gap="xs">
            <p className={sectionCls}>Still to do</p>
            <ul className="list-inside list-disc text-sm text-on-surface-variant">
              {left.map(line => (
                <li key={line}>{line}</li>
              ))}
            </ul>
          </Stack>
        )}
        {twoFactor && at.setupTotp && (
          <Button
            variant="tonal"
            onClick={() => {
              onClose()
              at.setupTotp?.()
            }}
          >
            Turn on two-factor
          </Button>
        )}
        {typeof work === 'number' &&
          at.prove &&
          (fraction === null ? (
            <Button variant="tonal" disabled={busy} onClick={prove}>
              Prove this device ({solveTime(work)})
            </Button>
          ) : (
            <Row gap="sm" wrap>
              <progress
                aria-label="Proving this device"
                max={1}
                value={fraction}
                className="min-w-0 max-w-full grow basis-40"
              />
              <Button onClick={() => active.current?.abort()}>Cancel</Button>
            </Row>
          ))}
        <FieldError message={error} />
        <Row gap="sm" justify="end">
          <Button busy={busy} onClick={() => step(() => at.steps.check())}>
            Check now
          </Button>
        </Row>
      </Stack>
    </Dialog>
  )
}
