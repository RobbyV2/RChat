'use client'

import { useCallback, useEffect, useRef, useState } from 'react'
import { Plus, Trash2 } from 'lucide-react'
import type { OnboardingConfig, OnboardingState, WaitingMember } from '../lib/automation_source'
import type { Problem } from '../lib/automation'
import { onboardingOf, type OnboardingAt, type OnboardingPlace } from '../lib/place/onboarding'
import { useLive } from '../lib/place/react'
import { missingLine } from '../lib/onboarding_text'
import { solveTime } from '../lib/place/onboarding_proof'
import { errorText, useStore } from '../lib/store'
import { p2pName, personCalled } from '../lib/names'
import { Name } from './name'
import { Button, IconButton, CheckRow, Select, TextField, TextArea } from './controls'
import { SettingNotes, SettingSwitch } from './settings_fields'
import { Row, Stack, Surface } from './layout'
import { FieldError, sectionCls } from './ui'
import { notAName } from '../lib/label'
import { useAction } from './loaded'
import { ChannelPicks, freshId, GuideEditor } from './onboarding_join/editor'
import { ApplicationEditor, ReviewAnswers } from './onboarding_join/application'

type Question = NonNullable<OnboardingConfig['questions']>[number]
type Choice = NonNullable<Question['options']>[number]
type Rule = NonNullable<NonNullable<OnboardingConfig['rules']>['items']>[number]

const problemLine = (p: Problem) => `${p.path || 'setup'}: ${p.reason.replaceAll('_', ' ')}`

// A server's onboarding: what people agree to and answer before they are let in, how they see the
// server meanwhile, and on a P2P server the role that lets them in. The members who may change it
// edit it here; everyone else reads it.
export function OnboardingSection({ place }: { place: OnboardingPlace }) {
  const at = onboardingOf(place)
  const manages = useLive(at.manages)
  const revision = useLive(at.revision)
  const moderates = useLive(at.moderates)
  const [state, setState] = useState<OnboardingState | null>(null)
  const [failed, setFailed] = useState<string | null>(null)
  const request = useRef(0)
  const load = useCallback(() => {
    const id = ++request.current
    setFailed(null)
    at.source.load().then(
      next => {
        if (id === request.current) setState(next)
      },
      (e: unknown) => {
        if (id === request.current) setFailed(errorText(e))
      }
    )
  }, [at])
  useEffect(() => {
    load()
    return () => {
      request.current++
    }
  }, [load, revision])
  const retry = failed && (
    <Row gap="sm">
      <p className="text-sm text-on-surface-variant">Couldn&apos;t load the onboarding.</p>
      <Button onClick={load}>Retry</Button>
    </Row>
  )
  if (!state) return retry || <p className="text-sm text-on-surface-variant">Loading…</p>
  return (
    <Stack gap="2xl" data-onboarding-section>
      {moderates && <WaitingSection at={at} config={state.config} />}
      {retry}
      <Editor
        key={place.id}
        at={at}
        state={state}
        manages={manages}
        onSaved={next => {
          request.current++
          setState(next)
          setFailed(null)
        }}
      />
    </Stack>
  )
}

function Editor({
  at,
  state,
  manages,
  onSaved,
}: {
  at: OnboardingAt
  state: OnboardingState
  manages: boolean
  onSaved: (s: OnboardingState) => void
}) {
  // A live update should refresh a clean editor without replacing another manager's draft.
  const [edits, setEdits] = useState<Pick<OnboardingState, 'config' | 'version'> | null>(null)
  const draft = edits?.config ?? state.config
  const conflict = edits !== null && edits.version !== state.version
  const { busy, error, run: runAction } = useAction()
  const [problems, setProblems] = useState<Problem[]>([])
  const [done, setDone] = useState<string | null>(null)
  const [hold, setHold] = useState(false)
  const [gate, setGate] = useState<string | null>(null)
  const locked = !manages || busy
  const p2p = at.side === 'p2p'
  const roles = at.roles()
  const channels = at.textChannels()
  const set = (patch: Partial<OnboardingConfig>) => {
    setDone(null)
    setEdits(old => ({
      version: old ? old.version : state.version,
      config: { ...(old?.config ?? state.config), ...patch },
    }))
  }
  const req = draft.requirements ?? {}
  const prompts = draft.application ?? []
  const invalidForm =
    req.approval &&
    prompts.some(
      p => !p.text?.trim() || !Number.isInteger(p.max) || !p.max || p.max < 1 || p.max > 1000
    )
  const rules = draft.rules ?? { version: 0, intro: '', items: [] }
  const items: Rule[] = rules.items ?? []
  const questions: Question[] = draft.questions ?? []
  const waitingRoom = (draft.waiting_room ?? []).map(String)
  const run = (what: () => Promise<void>) => {
    setDone(null)
    void runAction(() => what())
  }
  const save = () =>
    run(async () => {
      const saved = await at.source.save(
        !req.approval && prompts.length ? { ...draft, application: [] } : draft
      )
      if ('problems' in saved) {
        setProblems(saved.problems)
        return
      }
      setProblems([])
      onSaved(saved.ok)
      setEdits(null)
      setDone('Saved.')
    })
  const askAgain = () =>
    run(async () => {
      const next = await at.source.reprompt(hold)
      onSaved(next)
      setEdits(null)
      setDone('Everyone is asked to agree to the rules again.')
    })
  const setQuestion = (i: number, patch: Partial<Question>) =>
    set({ questions: questions.map((q, j) => (j === i ? { ...q, ...patch } : q)) })
  const setChoice = (i: number, k: number, patch: Partial<Choice>) =>
    setQuestion(i, {
      options: (questions[i].options ?? []).map((o, j) => (j === k ? { ...o, ...patch } : o)),
    })
  const setGateRole = () => {
    const runGate = at.gate
    if (!runGate) return
    run(async () => {
      const role = typeof draft.member_role === 'string' ? draft.member_role : null
      const done = await runGate(
        { role, name: 'Member', waitingRooms: waitingRoom, talk: draft.waiting_talk === true },
        p => setGate(`Giving ${p.given} of ${p.total} members the Member role`)
      )
      setGate(
        done.done
          ? 'Everyone in the server has the Member role.'
          : done.blocked.length
            ? `${done.blocked.length} members couldn't get the role from this device.`
            : `Giving ${done.given} of ${done.total} members the Member role`
      )
      if ('role' in done && typeof done.role === 'string') set({ member_role: done.role })
    })
  }
  return (
    <Stack gap="xl" data-onboarding-editor>
      {!manages && (
        <p className="text-sm text-on-surface-variant">
          Only members who manage automations and channels change this.
        </p>
      )}
      <Stack gap="none">
        <SettingSwitch
          label="Ask new members to join step by step"
          value={draft.enabled === true}
          disabled={locked}
          onChange={enabled => set({ enabled })}
        />
        <SettingSwitch
          label="A moderator lets each new member in"
          value={req.approval === true}
          disabled={locked}
          onChange={approval =>
            set({ ...(approval && { enabled: true }), requirements: { ...req, approval } })
          }
        />
      </Stack>
      {req.approval ? (
        <Stack gap="sm">
          <ApplicationEditor
            prompts={prompts}
            disabled={locked}
            change={application => set({ application })}
          />
          {invalidForm && (
            <FieldError message="Enter each question and an answer limit from 1 to 1,000." />
          )}
          {!draft.enabled && (
            <p className="text-sm text-on-surface-variant">
              Turn on step-by-step joining to require applications.
            </p>
          )}
        </Stack>
      ) : prompts.length > 0 ? (
        <p className="text-sm text-on-surface-variant" role="status">
          Saving without moderator approval removes the application questions. Turn approval back on
          to keep them.
        </p>
      ) : null}
      <Stack gap="sm">
        <p className={sectionCls}>Before they are let in</p>
        <Select
          maxWidth={80}
          label="What new members see before they are let in"
          labelShown={false}
          value={draft.pending_view ?? 'read_only'}
          disabled={locked}
          onChange={e => set({ pending_view: e.target.value as OnboardingConfig['pending_view'] })}
        >
          <option value="read_only">Everything everyone can read, read only</option>
          <option value="waiting_room">Only the waiting room</option>
        </Select>
        {draft.pending_view === 'waiting_room' && (
          <SettingNotes gap="xs">
            {channels.map(c => (
              <CheckRow
                key={c.id}
                disabled={locked}
                checked={waitingRoom.includes(c.id)}
                onChange={on =>
                  set({
                    waiting_room: (on
                      ? [...waitingRoom, c.id]
                      : waitingRoom.filter(id => id !== c.id)
                    ).map(at.wireId),
                  })
                }
                label={`#${c.name}`}
              />
            ))}
            <SettingSwitch
              label="People can talk here before they're let in"
              value={draft.waiting_talk === true}
              disabled={locked}
              onChange={waiting_talk => set({ waiting_talk })}
            />
          </SettingNotes>
        )}
        <Row gap="md" wrap>
          {!p2p && (
            <Stack as="label" gap="2xs" text="sm">
              Account age (minutes)
              <TextField
                maxWidth={40}
                type="number"
                min={0}
                named="outside"
                value={req.account_age_minutes ?? 0}
                disabled={locked}
                onChange={e =>
                  set({
                    requirements: { ...req, account_age_minutes: Number(e.target.value) || 0 },
                  })
                }
              />
            </Stack>
          )}
          <Stack as="label" gap="2xs" text="sm">
            Time in the server (minutes)
            <TextField
              maxWidth={40}
              type="number"
              min={0}
              named="outside"
              value={req.member_minutes ?? 0}
              disabled={locked}
              onChange={e =>
                set({ requirements: { ...req, member_minutes: Number(e.target.value) || 0 } })
              }
            />
          </Stack>
        </Row>
        {!p2p && (
          <Stack gap="none">
            <SettingSwitch
              label="Their account has a backup phrase"
              value={req.backup_phrase === true}
              disabled={locked}
              onChange={backup_phrase => set({ requirements: { ...req, backup_phrase } })}
            />
            <SettingSwitch
              label="They signed in with single sign-on"
              value={req.sso === true}
              disabled={locked}
              onChange={sso => set({ requirements: { ...req, sso } })}
            />
            <SettingSwitch
              label="Their account has two-factor turned on"
              value={req.totp === true}
              disabled={locked}
              onChange={totp => set({ requirements: { ...req, totp } })}
            />
            {state.proof && (
              <ProofChoice
                policy={state.proof}
                value={req.pow_work ?? 0}
                disabled={locked}
                change={pow_work => set({ requirements: { ...req, pow_work } })}
              />
            )}
          </Stack>
        )}
      </Stack>
      {p2p && (
        <Stack gap="sm">
          <p className={sectionCls}>Member role</p>
          <p className="text-xs text-on-surface-variant">
            Members without this role wait. The devices of members who give roles let people in.
          </p>
          <Row gap="sm" wrap>
            <Select
              maxWidth={60}
              label="Member role"
              labelShown={false}
              value={typeof draft.member_role === 'string' ? draft.member_role : ''}
              disabled={locked}
              onChange={e => set({ member_role: e.target.value || undefined })}
            >
              <option value="">No role</option>
              {roles.map(r => (
                <option key={r.id} value={r.id}>
                  {r.name}
                </option>
              ))}
            </Select>
            <Button disabled={locked} onClick={setGateRole}>
              Set up the Member role
            </Button>
          </Row>
          {gate && (
            <p role="status" className="text-xs text-on-surface">
              {gate}
            </p>
          )}
        </Stack>
      )}
      <Stack gap="sm">
        <p className={sectionCls}>Rules</p>
        <TextArea
          label="Rules intro"
          labelShown={false}
          rows={2}
          value={rules.intro ?? ''}
          disabled={locked}
          placeholder="A line above the rules"
          onChange={e => set({ rules: { ...rules, intro: e.target.value } })}
        />
        {items.map((r, i) => (
          <Row key={r.id} gap="sm">
            <TextField
              label={notAName(`Rule ${i + 1}`)}
              labelShown={false}
              value={r.text}
              disabled={locked}
              onChange={e =>
                set({
                  rules: {
                    ...rules,
                    items: items.map((x, j) => (j === i ? { ...x, text: e.target.value } : x)),
                  },
                })
              }
            />
            <IconButton
              icon={Trash2}
              label="Remove rule"
              disabled={locked}
              onClick={() => set({ rules: { ...rules, items: items.filter((_, j) => j !== i) } })}
            />
          </Row>
        ))}
        <Row gap="sm" wrap>
          <Button
            icon={Plus}
            disabled={locked}
            onClick={() =>
              set({ rules: { ...rules, items: [...items, { id: freshId('r', items), text: '' }] } })
            }
          >
            Add rule
          </Button>
          {state.rulesVersion > 0 && items.length > 0 && (
            <>
              <Button disabled={locked || edits !== null} onClick={askAgain}>
                Ask everyone to agree again
              </Button>
              {!p2p && (
                <CheckRow
                  checked={hold}
                  disabled={locked}
                  onChange={setHold}
                  label="Hold them until they agree"
                  place="w-fit"
                />
              )}
            </>
          )}
        </Row>
      </Stack>
      <Stack gap="sm">
        <p className={sectionCls}>Questions</p>
        {questions.map((q, i) => (
          <Surface key={q.id} pad="sm" gap="sm" tone="plain" radius="lg" data-question>
            <Row gap="sm">
              <TextField
                label={notAName(`Question ${i + 1}`)}
                labelShown={false}
                value={q.title ?? ''}
                disabled={locked}
                placeholder="What brings you here?"
                onChange={e => setQuestion(i, { title: e.target.value })}
              />
              <IconButton
                icon={Trash2}
                label="Remove question"
                disabled={locked}
                onClick={() => set({ questions: questions.filter((_, j) => j !== i) })}
              />
            </Row>
            <Row gap="md" wrap>
              <Select
                minWidth={36}
                maxWidth={48}
                label="Answers"
                labelShown={false}
                value={q.kind ?? 'single'}
                disabled={locked}
                onChange={e => setQuestion(i, { kind: e.target.value as Question['kind'] })}
              >
                <option value="single">One answer</option>
                <option value="multiple">Several answers</option>
              </Select>
              <Select
                minWidth={36}
                maxWidth={48}
                label="Asked"
                labelShown={false}
                value={q.when ?? 'before'}
                disabled={locked}
                onChange={e => setQuestion(i, { when: e.target.value as Question['when'] })}
              >
                <option value="before">Before joining</option>
                <option value="after">After joining</option>
              </Select>
              <CheckRow
                checked={q.required === true}
                disabled={locked}
                onChange={on => setQuestion(i, { required: on })}
                label="Required"
                place="w-fit"
              />
            </Row>
            {(q.options ?? []).map((o, k) => (
              <Stack key={o.id} gap="xs">
                <Row gap="sm" wrap>
                  <TextField
                    label={notAName(`Answer ${k + 1}`)}
                    labelShown={false}
                    value={o.label ?? ''}
                    disabled={locked}
                    onChange={e => setChoice(i, k, { label: e.target.value })}
                  />
                  <Select
                    minWidth={36}
                    maxWidth={48}
                    label="Role it gives"
                    labelShown={false}
                    value={o.roles?.[0] === undefined ? '' : String(o.roles[0])}
                    disabled={locked}
                    onChange={e =>
                      setChoice(i, k, { roles: e.target.value ? [at.wireId(e.target.value)] : [] })
                    }
                  >
                    <option value="">No role</option>
                    {roles.map(r => (
                      <option key={r.id} value={r.id}>
                        {r.name}
                      </option>
                    ))}
                  </Select>
                  <IconButton
                    icon={Trash2}
                    label="Remove answer"
                    disabled={locked}
                    onClick={() =>
                      setQuestion(i, { options: (q.options ?? []).filter((_, j) => j !== k) })
                    }
                  />
                </Row>
                <ChannelPicks
                  at={at}
                  disabled={locked}
                  picked={o.channels}
                  change={channels => setChoice(i, k, { channels })}
                />
              </Stack>
            ))}
            <Row gap="sm">
              <Button
                icon={Plus}
                disabled={locked}
                onClick={() =>
                  setQuestion(i, {
                    options: [
                      ...(q.options ?? []),
                      { id: freshId('a', q.options ?? []), label: '', roles: [], channels: [] },
                    ],
                  })
                }
              >
                Add answer
              </Button>
            </Row>
          </Surface>
        ))}
        <Row gap="sm">
          <Button
            icon={Plus}
            disabled={locked}
            onClick={() =>
              set({
                questions: [
                  ...questions,
                  {
                    id: freshId('q', questions),
                    title: '',
                    kind: 'single',
                    required: true,
                    when: 'before',
                    options: [{ id: 'a1', label: '', roles: [], channels: [] }],
                  },
                ],
              })
            }
          >
            Add question
          </Button>
        </Row>
      </Stack>
      <GuideEditor at={at} config={draft} disabled={locked} change={set} />
      <SettingNotes gap="2xs">
        <p className="text-xs text-on-surface-variant">
          {p2p
            ? 'Everyone who can read the channel the setup is posted in can read it.'
            : 'The rules and questions show to anyone with an invite before they join.'}
        </p>
        {problems.length > 0 && (
          <ul className="list-inside list-disc text-xs text-error" data-onboarding-problems>
            {problems.map(p => (
              <li key={`${p.path}-${p.reason}`}>{problemLine(p)}</li>
            ))}
          </ul>
        )}
        <FieldError message={error} />
        {done && !error && (
          <span role="status" className="text-xs text-on-surface">
            {done}
          </span>
        )}
      </SettingNotes>
      {manages && conflict && (
        <Stack gap="sm">
          <p role="status" className="text-sm text-on-surface-variant">
            Another manager saved changes. Your draft is still here. Saving it will replace their
            changes.
          </p>
          <Row gap="sm" wrap>
            <Button
              disabled={busy}
              onClick={() => {
                setProblems([])
                setEdits(null)
              }}
            >
              Load their changes
            </Button>
            <Button
              disabled={busy}
              onClick={() => setEdits({ version: state.version, config: draft })}
            >
              Keep my draft
            </Button>
          </Row>
        </Stack>
      )}
      {manages && (
        <Row gap="sm" justify="end">
          <Button variant="filled" busy={busy} disabled={conflict || invalidForm} onClick={save}>
            Save
          </Button>
        </Row>
      )}
    </Stack>
  )
}

// The members who wait to be let in, with what is left for each, their answers, and the steps a
// moderator takes on them.
function WaitingSection({ at, config }: { at: OnboardingAt; config: OnboardingConfig }) {
  const count = useLive(at.waitingCount)
  const restores = useLive(at.restores)
  const askConfirm = useStore(s => s.askConfirm)
  const [notice, setNotice] = useState<string | null>(null)
  const [rows, setRows] = useState<WaitingMember[] | null>(null)
  const [error, setError] = useState<string | null>(null)
  const [busy, setBusy] = useState<string | null>(null)
  const request = useRef(0)
  const load = useCallback(() => {
    const id = ++request.current
    setError(null)
    at.waiting.list().then(
      next => {
        if (id === request.current) setRows(next)
      },
      (e: unknown) => {
        if (id === request.current) setError(errorText(e))
      }
    )
  }, [at])
  useEffect(() => {
    load()
    return () => {
      request.current++
    }
  }, [load, count, config])
  const act = (id: string, run: () => Promise<void>) => {
    setBusy(id)
    setNotice(null)
    setError(null)
    run()
      .then(load, (e: unknown) => setError(errorText(e)))
      .finally(() => setBusy(null))
  }
  const pending = rows?.filter(w => w.state === 'pending' && w.joinedAt !== null) ?? []
  const confirmAll = () => {
    const n = pending.length
    const before =
      pending.reduce((t, w) => Math.max(t, w.joinedAt ?? 0), 0) + (at.side === 'hosted' ? 1000 : 1)
    const limit = at.side === 'hosted' ? 500 : 50
    askConfirm({
      title: 'Let everyone in?',
      body: `Let in ${n === 1 ? '1 pending member' : `up to ${Math.min(n, limit)} of ${n} pending members`} without completing the remaining steps? Members on hold and those you cannot moderate will stay in the queue.`,
      confirm: 'Let everyone in',
      action: () =>
        act('*', async () => {
          const count = await at.waiting.letInAll(before)
          setNotice(
            count === 0
              ? 'No eligible members were admitted.'
              : `Let in ${count} ${count === 1 ? 'member' : 'members'}.`
          )
        }),
    })
  }
  return (
    <Stack gap="sm" data-waiting-list>
      <Row gap="sm" wrap>
        <p className={`${sectionCls} min-w-0 grow basis-32 wrap-anywhere`}>Waiting to be let in</p>
        <Button onClick={load} disabled={busy !== null}>
          Refresh
        </Button>
      </Row>
      {pending.length > 0 && (
        <Button variant="tonal" busy={busy === '*'} disabled={busy !== null} onClick={confirmAll}>
          Let everyone in ({pending.length})
        </Button>
      )}
      {notice && (
        <p role="status" className="text-sm text-on-surface-variant">
          {notice}
        </p>
      )}
      {rows === null ? (
        <p className="text-sm text-on-surface-variant">Loading…</p>
      ) : rows.length === 0 ? (
        <p className="text-sm text-on-surface-variant">Nobody is waiting.</p>
      ) : (
        rows.map(w => (
          <Surface key={w.id} pad="sm" gap="xs" tone="plain" radius="lg" data-waiting={w.id}>
            <Row gap="sm" wrap>
              <Name
                of={at.side === 'p2p' ? p2pName(w.name) : personCalled(w.name, w.id)}
                look="min-w-0 flex-1 truncate text-sm font-medium"
              />
              {w.quarantined ? (
                <Button
                  variant="tonal"
                  busy={busy === w.id}
                  disabled={!restores || !at.waiting.restore}
                  onClick={() => act(w.id, () => at.waiting.restore!(w.id))}
                >
                  Restore
                </Button>
              ) : (
                <Button
                  variant="tonal"
                  busy={busy === w.id}
                  onClick={() => act(w.id, () => at.waiting.letIn(w.id, false))}
                >
                  Let in
                </Button>
              )}
              {at.side === 'hosted' && w.state === 'pending' && (
                <Button
                  busy={busy === w.id}
                  onClick={() => act(w.id, () => at.waiting.letIn(w.id, true))}
                >
                  Let in anyway
                </Button>
              )}
              {w.state === 'pending' && at.side === 'hosted' && (
                <Button
                  variant="danger"
                  busy={busy === w.id}
                  onClick={() => act(w.id, () => at.waiting.hold(w.id))}
                >
                  Hold
                </Button>
              )}
            </Row>
            <p className="text-xs text-on-surface-variant">
              {w.quarantined
                ? 'Staff safety removed this member’s admin permissions and roles. Restore returns them and ends the hold.'
                : w.state === 'held'
                  ? 'Held by a moderator'
                  : w.missing
                      .map(kind => missingLine({ kind }))
                      .filter(Boolean)
                      .join(' · ') || 'Nothing left'}
            </p>
            <ReviewAnswers member={w} config={config} />
          </Surface>
        ))
      )}
      <FieldError message={error} />
    </Stack>
  )
}

function ProofChoice({
  policy,
  value,
  disabled,
  change,
}: {
  policy: NonNullable<OnboardingState['proof']>
  value: number
  disabled: boolean
  change: (work: number) => void
}) {
  const levels = new Map<number, string>()
  for (const [factor, label] of [
    [1, 'Low'],
    [4, 'Medium'],
    [16, 'High'],
  ] as const) {
    const work = Math.min(policy.general * factor, policy.maximum)
    if (!levels.has(work)) levels.set(work, label)
  }
  const cost = value ? Math.max(policy.general, Math.min(policy.maximum, value)) : 0
  if (cost && !levels.has(cost)) levels.set(cost, 'Current')
  const days = policy.exempt_account_days
  return (
    <Stack gap="sm">
      <Select
        label="Prove this device"
        value={cost}
        disabled={disabled}
        onChange={e => change(Number(e.target.value))}
      >
        <option value={0}>Off</option>
        {[...levels].map(([work, label]) => (
          <option key={work} value={work}>
            {label} ({solveTime(work)})
          </option>
        ))}
      </Select>
      <p className="text-xs text-on-surface-variant">
        {days > 0 && `Accounts at least ${days} ${days === 1 ? 'day' : 'days'} old skip this. `}
        {policy.exempt_sso && 'Single sign-on accounts skip this. '}
        Trusted networks are exempt.
      </p>
    </Stack>
  )
}
