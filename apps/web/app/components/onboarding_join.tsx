'use client'

import { useCallback, useEffect, useRef, useState } from 'react'
import type { MyJoining, OnboardingConfig } from '../lib/automation_source'
import { onboarding, type OnboardingAt } from '../lib/place/onboarding'
import { isUnsupported } from '../lib/place/feature'
import { useFeature, useLive } from '../lib/place/react'
import { missingLine } from '../lib/onboarding_text'
import { solveTime } from '../lib/place/onboarding_proof'
import { useClock } from '../lib/client/react'
import { Button, CheckRow, RadioRow } from './controls'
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
// agree to the rules again, with the steps a dialog takes them through. Nothing in a DM.
export function JoinBanner() {
  const here = useFeature(onboarding)
  return isUnsupported(here) ? null : <Banner at={here} />
}

function Banner({ at }: { at: OnboardingAt }) {
  const { data, refresh } = useJoining(at)
  const [open, setOpen] = useState(false)
  if (!data) return null
  const { me: mine, config } = data
  const due = mine.rulesDue !== null
  if (mine.state === 'in' && !due) return <GuidePanel at={at} data={data} />
  const line =
    mine.state === 'held'
      ? 'A moderator has to let you in.'
      : mine.state === 'pending'
        ? "You're not in yet. Finish joining this server first."
        : 'Agree to the updated rules to keep talking.'
  return (
    <>
      <GateNote data-join-banner role="status">
        <span className="min-w-0 flex-1">{line}</span>
        {mine.state !== 'held' && (
          <Button variant="tonal" onClick={() => setOpen(true)}>
            {mine.state === 'pending' ? 'Finish joining' : 'Read the rules'}
          </Button>
        )}
      </GateNote>
      {open && (
        <JoinSteps
          at={at}
          mine={mine}
          config={config}
          onDone={next => {
            if (next.state === 'in' && next.rulesDue === null) setOpen(false)
            refresh()
          }}
          onClose={() => setOpen(false)}
        />
      )}
    </>
  )
}

// The rules to agree to, the questions asked before joining, and what else is left, with a step
// for each the member takes here.
function JoinSteps({
  at,
  mine,
  config,
  onDone,
  onClose,
}: {
  at: OnboardingAt
  mine: MyJoining
  config: OnboardingConfig
  onDone: (next: MyJoining) => void
  onClose: () => void
}) {
  const rules = config.rules ?? { version: 0, items: [] }
  const version = mine.rulesDue ?? rules.version ?? 0
  const behind = mine.rulesDue !== null
  const questions = (config.questions ?? []).filter(q => (q.when ?? 'before') === 'before')
  const [picks, setPicks] = useState<Record<string, string[]>>(mine.answers)
  const [agreed, setAgreed] = useState(false)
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
  const toggle = (q: string, choice: string, one: boolean) =>
    setPicks(p => {
      const had = p[q] ?? []
      const next = one
        ? [choice]
        : had.includes(choice)
          ? had.filter(c => c !== choice)
          : [...had, choice]
      return { ...p, [q]: next }
    })
  return (
    <Dialog title={mine.state === 'pending' ? 'Finish joining' : 'The rules'} onClose={onClose}>
      <Stack gap="xl" data-join-steps>
        {(rules.items?.length ?? 0) > 0 && (
          <Stack gap="none">
            <p className={sectionCls}>Rules</p>
            <Stack gap="sm">
              {rules.intro && <p className="text-sm text-on-surface-variant">{rules.intro}</p>}
              <ol className="list-inside list-decimal text-sm text-on-surface">
                {(rules.items ?? []).map(r => (
                  <li key={r.id}>{r.text}</li>
                ))}
              </ol>
              {behind && (
                <Row gap="sm" wrap>
                  <CheckRow
                    checked={agreed}
                    onChange={setAgreed}
                    label="I've read the rules and agree"
                    place="w-fit"
                  />
                  <Button
                    variant="filled"
                    disabled={!agreed}
                    busy={busy}
                    onClick={() => step(() => at.steps.agree(version))}
                  >
                    Agree
                  </Button>
                </Row>
              )}
            </Stack>
          </Stack>
        )}
        {mine.state === 'pending' && questions.length > 0 && (
          <Stack gap="md">
            {questions.map(q => {
              const one = (q.kind ?? 'single') === 'single'
              return (
                <fieldset key={q.id} className="min-w-0">
                  <legend className="text-sm font-medium text-on-surface">
                    {q.title}
                    {q.required ? '' : ' (optional)'}
                  </legend>
                  {q.help && <p className="text-xs text-on-surface-variant">{q.help}</p>}
                  <Stack gap="none">
                    {(q.options ?? []).map(o => {
                      const pick = {
                        name: `q-${q.id}`,
                        checked: (picks[q.id ?? ''] ?? []).includes(o.id ?? ''),
                        onChange: () => toggle(q.id ?? '', o.id ?? '', one),
                        label: o.label,
                      }
                      return one ? (
                        <RadioRow key={o.id} {...pick} />
                      ) : (
                        <CheckRow key={o.id} {...pick} />
                      )
                    })}
                  </Stack>
                </fieldset>
              )
            })}
            <Row gap="sm">
              <Button
                variant="filled"
                busy={busy}
                onClick={() => step(() => at.steps.answer(picks))}
              >
                Save answers
              </Button>
            </Row>
          </Stack>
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
            <Row gap="sm">
              <progress aria-label="Proving this device" max={1} value={fraction} />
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
