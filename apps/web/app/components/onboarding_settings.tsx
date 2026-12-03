'use client'

import { useCallback, useEffect, useState } from 'react'
import { Plus, Trash2 } from 'lucide-react'
import type { OnboardingConfig, OnboardingState, WaitingMember } from '../lib/automation_source'
import type { Problem } from '../lib/automation'
import { onboardingOf, type OnboardingAt, type OnboardingPlace } from '../lib/place/onboarding'
import { useLive } from '../lib/place/react'
import { missingLine } from '../lib/onboarding_text'
import { errorText } from '../lib/store'
import { p2pName, personCalled } from '../lib/names'
import { Name } from './name'
import { Button, IconButton } from './controls'
import { SettingNotes, SettingSwitch } from './settings_fields'
import { Row, Stack, Surface } from './layout'
import { FieldError, fieldCls, sectionCls } from './ui'

type Question = NonNullable<OnboardingConfig['questions']>[number]
type Choice = NonNullable<Question['options']>[number]
type Rule = NonNullable<NonNullable<OnboardingConfig['rules']>['items']>[number]

// A short id for a new rule, question or choice, unique in its list.
const freshId = (prefix: string, taken: { id?: string }[]) => {
  for (let n = taken.length + 1; ; n++) {
    const id = `${prefix}${n}`
    if (!taken.some(t => t.id === id)) return id
  }
}

const problemLine = (p: Problem) => `${p.path || 'setup'}: ${p.reason.replaceAll('_', ' ')}`

// A server's onboarding: what people agree to and answer before they are let in, how they see the
// server meanwhile, and on a P2P server the role that lets them in. The members who may change it
// edit it here; everyone else reads it.
export function OnboardingSection({ place }: { place: OnboardingPlace }) {
  const at = onboardingOf(place)
  const manages = useLive(at.manages)
  const moderates = useLive(at.moderates)
  const [state, setState] = useState<OnboardingState | null>(null)
  const [failed, setFailed] = useState<string | null>(null)
  const load = useCallback(() => {
    setFailed(null)
    at.source.load().then(setState, (e: unknown) => setFailed(errorText(e)))
  }, [at])
  useEffect(load, [load])
  if (failed)
    return (
      <Row gap="sm">
        <p className="text-sm text-on-surface-variant">Couldn&apos;t load the onboarding.</p>
        <Button onClick={load}>Retry</Button>
      </Row>
    )
  if (!state) return <p className="text-sm text-on-surface-variant">Loading…</p>
  return (
    <Stack gap="2xl" data-onboarding-section>
      <Editor at={at} state={state} manages={manages} onSaved={setState} />
      {moderates && <WaitingSection at={at} />}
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
  const [draft, setDraft] = useState<OnboardingConfig>(state.config)
  const [busy, setBusy] = useState(false)
  const [problems, setProblems] = useState<Problem[]>([])
  const [error, setError] = useState<string | null>(null)
  const [done, setDone] = useState<string | null>(null)
  const [hold, setHold] = useState(false)
  const [gate, setGate] = useState<string | null>(null)
  const locked = !manages || busy
  const p2p = at.side === 'p2p'
  const roles = at.roles()
  const channels = at.textChannels()
  const set = (patch: Partial<OnboardingConfig>) => setDraft(d => ({ ...d, ...patch }))
  const req = draft.requirements ?? {}
  const rules = draft.rules ?? { version: 0, intro: '', items: [] }
  const items: Rule[] = rules.items ?? []
  const questions: Question[] = draft.questions ?? []
  const waitingRoom = (draft.waiting_room ?? []).map(String)
  const run = (what: () => Promise<void>) => {
    setBusy(true)
    setError(null)
    setDone(null)
    what()
      .catch((e: unknown) => setError(errorText(e)))
      .finally(() => setBusy(false))
  }
  const save = () =>
    run(async () => {
      const saved = await at.source.save(draft)
      if ('problems' in saved) {
        setProblems(saved.problems)
        return
      }
      setProblems([])
      onSaved(saved.ok)
      setDraft(saved.ok.config)
      setDone('Saved.')
    })
  const askAgain = () =>
    run(async () => {
      const next = await at.source.reprompt(hold)
      onSaved(next)
      setDraft(next.config)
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
          onChange={approval => set({ requirements: { ...req, approval } })}
        />
      </Stack>
      <Stack gap="sm">
        <p className={sectionCls}>Before they are let in</p>
        <select
          aria-label="What new members see before they are let in"
          className={`${fieldCls} max-w-80`}
          value={draft.pending_view ?? 'read_only'}
          disabled={locked}
          onChange={e => set({ pending_view: e.target.value as OnboardingConfig['pending_view'] })}
        >
          <option value="read_only">Everything everyone can read, read only</option>
          <option value="waiting_room">Only the waiting room</option>
        </select>
        {draft.pending_view === 'waiting_room' && (
          <SettingNotes gap="xs">
            {channels.map(c => (
              <Row as="label" key={c.id} gap="xs" text="sm">
                <input
                  type="checkbox"
                  disabled={locked}
                  checked={waitingRoom.includes(c.id)}
                  onChange={e =>
                    set({
                      waiting_room: (e.target.checked
                        ? [...waitingRoom, c.id]
                        : waitingRoom.filter(id => id !== c.id)
                      ).map(at.wireId),
                    })
                  }
                />
                #{c.name}
              </Row>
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
              <input
                type="number"
                min={0}
                className={`${fieldCls} max-w-40`}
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
            <input
              type="number"
              min={0}
              className={`${fieldCls} max-w-40`}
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
            <select
              aria-label="Member role"
              className={`${fieldCls} max-w-60`}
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
            </select>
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
        <textarea
          aria-label="Rules intro"
          className={fieldCls}
          rows={2}
          value={rules.intro ?? ''}
          disabled={locked}
          placeholder="A line above the rules"
          onChange={e => set({ rules: { ...rules, intro: e.target.value } })}
        />
        {items.map((r, i) => (
          <Row key={r.id} gap="sm">
            <input
              aria-label={`Rule ${i + 1}`}
              className={`${fieldCls} min-w-0 flex-1`}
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
              <Button disabled={locked} onClick={askAgain}>
                Ask everyone to agree again
              </Button>
              {!p2p && (
                <Row as="label" gap="xs" text="sm">
                  <input
                    type="checkbox"
                    checked={hold}
                    disabled={locked}
                    onChange={e => setHold(e.target.checked)}
                  />
                  Hold them until they agree
                </Row>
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
              <input
                aria-label={`Question ${i + 1}`}
                className={`${fieldCls} min-w-0 flex-1`}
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
              <select
                aria-label="Answers"
                className={`${fieldCls} min-w-36 max-w-48`}
                value={q.kind ?? 'single'}
                disabled={locked}
                onChange={e => setQuestion(i, { kind: e.target.value as Question['kind'] })}
              >
                <option value="single">One answer</option>
                <option value="multiple">Several answers</option>
              </select>
              <select
                aria-label="Asked"
                className={`${fieldCls} min-w-36 max-w-48`}
                value={q.when ?? 'before'}
                disabled={locked}
                onChange={e => setQuestion(i, { when: e.target.value as Question['when'] })}
              >
                <option value="before">Before joining</option>
                <option value="after">After joining</option>
              </select>
              <Row as="label" gap="xs" text="sm">
                <input
                  type="checkbox"
                  checked={q.required === true}
                  disabled={locked}
                  onChange={e => setQuestion(i, { required: e.target.checked })}
                />
                Required
              </Row>
            </Row>
            {(q.options ?? []).map((o, k) => (
              <Row key={o.id} gap="sm" wrap>
                <input
                  aria-label={`Answer ${k + 1}`}
                  className={`${fieldCls} min-w-0 flex-1`}
                  value={o.label ?? ''}
                  disabled={locked}
                  onChange={e => setChoice(i, k, { label: e.target.value })}
                />
                <select
                  aria-label="Role it gives"
                  className={`${fieldCls} min-w-36 max-w-48`}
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
                </select>
                <IconButton
                  icon={Trash2}
                  label="Remove answer"
                  disabled={locked}
                  onClick={() =>
                    setQuestion(i, { options: (q.options ?? []).filter((_, j) => j !== k) })
                  }
                />
              </Row>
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
      <Stack gap="sm">
        <p className={sectionCls}>Welcome</p>
        <textarea
          aria-label="Welcome message"
          className={fieldCls}
          rows={3}
          value={draft.welcome?.message ?? ''}
          disabled={locked}
          placeholder="What new members read once they are in"
          onChange={e => set({ welcome: { ...(draft.welcome ?? {}), message: e.target.value } })}
        />
      </Stack>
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
      {manages && (
        <Row gap="sm" justify="end">
          <Button variant="filled" busy={busy} onClick={save}>
            Save
          </Button>
        </Row>
      )}
    </Stack>
  )
}

// The members who wait to be let in, with what is left for each, their answers, and the steps a
// moderator takes on them.
function WaitingSection({ at }: { at: OnboardingAt }) {
  const [rows, setRows] = useState<WaitingMember[] | null>(null)
  const [error, setError] = useState<string | null>(null)
  const [busy, setBusy] = useState<string | null>(null)
  const load = useCallback(() => {
    at.waiting.list().then(setRows, (e: unknown) => setError(errorText(e)))
  }, [at])
  useEffect(load, [load])
  const act = (id: string, run: () => Promise<void>) => {
    setBusy(id)
    setError(null)
    run()
      .then(load, (e: unknown) => setError(errorText(e)))
      .finally(() => setBusy(null))
  }
  return (
    <Stack gap="sm" data-waiting-list>
      <Row gap="sm">
        <p className={`${sectionCls} flex-1`}>Waiting to be let in</p>
        <Button onClick={load}>Refresh</Button>
      </Row>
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
              <Button
                variant="tonal"
                busy={busy === w.id}
                onClick={() => act(w.id, () => at.waiting.letIn(w.id, false))}
              >
                Let in
              </Button>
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
              {w.state === 'held'
                ? 'Held by a moderator'
                : w.missing
                    .map(kind => missingLine({ kind }))
                    .filter(Boolean)
                    .join(' · ') || 'Nothing left'}
            </p>
            {Object.keys(w.answers).length > 0 && (
              <p className="text-xs text-on-surface-variant">
                Answers:{' '}
                {Object.entries(w.answers)
                  .map(([q, picks]) => `${q}: ${picks.join(', ')}`)
                  .join('; ')}
              </p>
            )}
          </Surface>
        ))
      )}
      <FieldError message={error} />
    </Stack>
  )
}
