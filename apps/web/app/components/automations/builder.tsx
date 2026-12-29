'use client'

import { useEffect, useMemo, useState, type ReactNode } from 'react'
import { ArrowLeft, FlaskConical, Trash2 } from 'lucide-react'
import { ready, type Problem } from '../../lib/automation'
import {
  ACTIONS,
  CONDITIONS,
  TRIGGERS,
  fitOf,
  grantsPermissions,
  ownerTrigger,
  bundledRoles,
  fitted,
  hereFits,
  kitOf,
  problemAt,
  problemLine,
  recsOf,
  removed,
  replaced,
  retyped,
  sampleEvent,
  specOf,
  triggerOf,
  whyLine,
  type Fit,
  type Rec,
  type Sample,
  type Spec,
} from '../../lib/automation_builder'
import type { AutomationRow, AutomationRunLine, TryResult } from '../../lib/automation_source'
import { refusalOf } from '../../lib/api_errors'
import { ROW_INSET } from '../../lib/layout'
import type { AutomationsAt, Named } from '../../lib/place/automations'
import { useLive } from '../../lib/place/react'
import { time } from '../../lib/platform/time'
import { whenText } from '../../lib/scheduled'
import { errorText } from '../../lib/store'
import { Button, IconButton, SectionHeading, Select, TextField, TextArea } from '../controls'
import { Inset, Row, Stack, Surface } from '../layout'
import { Name } from '../name'
import { SettingSwitch } from '../settings_fields'
import { FieldError } from '../ui'
import { ItemFields, type Picks } from './fields'
import { OrderControls } from './order_controls'
import { notAName } from '../../lib/label'
import { useAction } from '../loaded'

const OUTCOMES: Record<string, string> = {
  ok: 'Ran',
  skipped: 'Skipped',
  paused: 'Paused',
  failed: 'Failed',
  expired: 'Ran too late',
}

const MET: Record<string, string> = { yes: 'Met', no: 'Not met', unread: "Can't tell" }

const TIMED = new Set(['schedule'])

function Problems({ list }: { list: Problem[] }) {
  if (list.length === 0) return null
  return (
    <Stack as="ul" gap="2xs" text="xs" ink="error" role="alert">
      {list.map(p => (
        <li key={`${p.path}:${p.reason}`}>{problemLine(p.path, p.reason)}</li>
      ))}
    </Stack>
  )
}

// Picks a kind to add: the ones that fit the automation as it stands.
function AddPick({
  label,
  offers,
  disabled,
  onPick,
}: {
  label: string
  offers: { spec: Spec; fit: Fit }[]
  disabled: boolean
  onPick: (spec: Spec, fit: Fit) => void
}) {
  return (
    <Select
      maxWidth={96}
      label={notAName(label)}
      labelShown={false}
      value=""
      disabled={disabled || offers.length === 0}
      onChange={e => {
        const o = offers.find(x => x.spec.type === e.target.value)
        if (o) onPick(o.spec, o.fit)
      }}
    >
      <option value="">{label}</option>
      {offers.map(({ spec, fit }) => (
        <option key={spec.type} value={spec.type}>
          {spec.label}
          {fit === 'after_post' ? ' (after it posts)' : ''}
        </option>
      ))}
    </Select>
  )
}

function Card({ title, children }: { title: string; children: ReactNode }) {
  return (
    <Surface pad={ROW_INSET.pad} tone="low" as="section" aria-label={title}>
      <SectionHeading>{title}</SectionHeading>
      <Stack gap="sm">{children}</Stack>
    </Surface>
  )
}

// Trying an automation on a sample event: who, where and what, and what it would do.
function TryPanel({
  at,
  draft,
  picks,
  labelOf,
}: {
  at: AutomationsAt
  draft: Rec
  picks: Picks
  labelOf: (aid: string) => string
}) {
  const firstText = picks.channels.find(c => c.kind === 'text')?.id ?? null
  const [sample, setSample] = useState<Sample>(() => ({
    member: '',
    channel: firstText,
    text: 'Hello',
    emoji: '👍',
    role: picks.roles[0]?.id ?? null,
  }))
  const [result, setResult] = useState<TryResult | null>(null)
  const [problems, setProblems] = useState<Problem[]>([])
  const { busy, error, run: runAction } = useAction()
  const trigger = triggerOf(draft)
  const kind = typeof trigger.type === 'string' ? trigger.type : ''
  const set = (patch: Partial<Sample>) => setSample(s => ({ ...s, ...patch }))
  const voice = kind === 'voice_joined' || kind === 'voice_left'
  const where = picks.channels.filter(c => c.kind === (voice ? 'voice' : 'text'))
  const channel = where.some(c => c.id === sample.channel) ? sample.channel : (where[0]?.id ?? null)
  const go = () => {
    const who = sample.member.trim() ? at.memberKey(sample.member) : at.myKey()
    const event = sampleEvent(
      trigger,
      { ...sample, member: who, channel },
      Math.floor(time().now() / 1000),
      picks.wireId
    )
    void runAction(() =>
      at.source.tryIt(draft, event).then(t => {
        if ('problems' in t) {
          setProblems(t.problems)
          setResult(null)
        } else {
          setProblems([])
          setResult(t.ok)
        }
      })
    )
  }
  return (
    <Surface pad="md" gap="sm" tone="lowest" border data-automation-try>
      <Stack gap="none">
        <SectionHeading>Try it</SectionHeading>
        <p className="text-xs text-on-surface-variant">
          Nothing is done or kept. Conditions on rates and repeats see only this one event.
        </p>
      </Stack>
      <Row gap="md" align="end" wrap>
        <Stack as="label" gap="2xs" text="sm" place="grow basis-40 max-w-56">
          Who
          <TextField
            label="Who"
            labelShown={false}
            placeholder="You"
            value={sample.member}
            onChange={e => set({ member: e.target.value })}
          />
        </Stack>
        <Stack as="label" gap="2xs" text="sm" place="grow basis-40 max-w-56">
          Where
          <Select
            label="Where"
            labelShown={false}
            value={channel ?? ''}
            onChange={e => set({ channel: e.target.value || null })}
          >
            {where.map(c => (
              <option key={c.id} value={c.id}>
                #{c.name}
              </option>
            ))}
          </Select>
        </Stack>
        {(kind === 'role_added' || kind === 'role_removed') && (
          <Stack as="label" gap="2xs" text="sm" place="grow basis-40 max-w-56">
            Role
            <Select
              label="Role"
              labelShown={false}
              value={sample.role ?? ''}
              onChange={e => set({ role: e.target.value || null })}
            >
              {picks.roles.map(r => (
                <option key={r.id} value={r.id}>
                  {r.name}
                </option>
              ))}
            </Select>
          </Stack>
        )}
        {(kind === 'reaction_added' || kind === 'reaction_removed') && (
          <Stack as="label" gap="2xs" text="sm">
            Emoji
            <TextField
              maxWidth={24}
              label="Emoji"
              labelShown={false}
              value={sample.emoji}
              onChange={e => set({ emoji: e.target.value })}
            />
          </Stack>
        )}
      </Row>
      {kind.startsWith('message_') || kind.startsWith('reaction_') ? (
        <Stack as="label" gap="2xs" text="sm">
          Message
          <TextArea
            label="Message"
            labelShown={false}
            rows={2}
            value={sample.text}
            onChange={e => set({ text: e.target.value })}
          />
        </Stack>
      ) : null}
      <Row gap="sm">
        <Button variant="tonal" icon={FlaskConical} busy={busy} onClick={go}>
          Try
        </Button>
      </Row>
      <FieldError message={error} />
      <Problems list={problems} />
      {result && (
        <Stack gap="xs" text="sm" role="status" data-automation-tried>
          <p className="font-medium">
            {result.fires
              ? 'It would run.'
              : result.trigger
                ? "It wouldn't run: a condition isn't met."
                : "It wouldn't run: the trigger doesn't take this."}
          </p>
          {result.conditions.map((c, i) => (
            <p key={i}>
              {specOf(CONDITIONS, { type: c.type }).label}: {MET[c.met] ?? c.met}
            </p>
          ))}
          {result.actions.map(a => (
            <p key={a.aid}>
              {a.lacking.length
                ? `Can't ${labelOf(a.aid).toLowerCase()}: needs ${a.lacking.join(', ')}`
                : `Would ${labelOf(a.aid).toLowerCase()}`}
              {a.after > 0 ? ` after ${a.after} s` : ''}
            </p>
          ))}
        </Stack>
      )}
    </Surface>
  )
}

function Runs({
  at,
  id,
  labelOf,
}: {
  at: AutomationsAt
  id: string
  labelOf: (aid: string) => string
}) {
  const [runs, setRuns] = useState<AutomationRunLine[] | null>(null)
  const [error, setError] = useState<string | null>(null)
  const load = () => {
    setError(null)
    at.source.runs(id).then(setRuns, (e: unknown) => setError(errorText(e)))
  }
  const now = time().now()
  return (
    <Inset pad={ROW_INSET.pad} inset="sides" gap="sm" data-automation-runs>
      <Row gap="sm" wrap justify="between">
        <h3 className="text-sm font-medium">Runs</h3>
        <Button onClick={load}>{runs ? 'Refresh' : 'Show runs'}</Button>
      </Row>
      {at.side === 'p2p' && (
        <p className="text-xs text-on-surface-variant">Only the runs this device made.</p>
      )}
      <FieldError message={error} />
      {runs && runs.length === 0 && <p className="text-sm text-on-surface-variant">No runs yet.</p>}
      {runs && runs.length > 0 && (
        <Stack as="ul" gap="xs" text="sm">
          {runs.map(r => (
            <li key={r.id}>
              <span className="font-medium">{OUTCOMES[r.outcome] ?? r.outcome}</span>{' '}
              <span className="text-on-surface-variant">{whenText(r.at, now)}</span>
              {r.done.length > 0 && <>. Did: {r.done.map(labelOf).join(', ')}</>}
              {r.skipped.map(s => (
                <span key={s.aid}>
                  . Passed over {labelOf(s.aid)}: {whyLine(s.why).toLowerCase()}
                </span>
              ))}
              {r.why && <>. {whyLine(r.why)}.</>}
              {r.gathered?.map((card, i) => (
                <details key={i}>
                  <summary>
                    {card.count === 1 ? '1 entry' : card.count + ' entries'} ·{' '}
                    {card.ids.length === card.count
                      ? 'Show IDs'
                      : 'Show first ' + card.ids.length + ' IDs'}
                  </summary>
                  <code className="block break-all">{card.ids.join(', ')}</code>
                </details>
              ))}
            </li>
          ))}
        </Stack>
      )}
    </Inset>
  )
}

// The builder of one automation: when it runs, what it checks and what it does, tried on a
// sample before it is saved.
export function AutomationBuilder({
  at,
  row,
  start,
  others,
  step,
  onSaved,
  onBack,
}: {
  at: AutomationsAt
  // The saved automation it edits, or null for a new one.
  row: AutomationRow | null
  // What it starts from: the saved body, a preset's or a blank one.
  start: Rec
  others?: AutomationRow[]
  // Where it is in a preset of several ("2 of 6").
  step: string | null
  onSaved: (row: AutomationRow) => void
  onBack: () => void
}) {
  const manages = useLive(at.manages)
  const locks = useLive(at.locks)
  const [draft, setDraft] = useState<Rec>(start)
  const [loaded, setLoaded] = useState(false)
  const { busy, error, fail: setError, run: runAction } = useAction()
  const [problems, setProblems] = useState<Problem[]>([])
  const [trying, setTrying] = useState(false)
  const [removing, setRemoving] = useState(false)
  useEffect(() => {
    let live = true
    ready().then(
      () => live && setLoaded(true),
      (e: unknown) => live && setError(errorText(e))
    )
    return () => {
      live = false
    }
  }, [])
  const options = (draft.options && typeof draft.options === 'object' ? draft.options : {}) as Rec
  const trigger = triggerOf(draft)
  const safety =
    trigger.type === 'staff_action_rate' ||
    (row && triggerOf(row.body).type === 'staff_action_rate')
  const locked = options.locked === true || row?.locked === true || safety
  const editable = manages && (!locked || locks) && !busy
  const triggers = TRIGGERS.filter(t => t.type !== 'staff_action_rate' || safety || locks)
  const conditions = recsOf(draft.conditions)
  const actions = recsOf(draft.actions)
  const needsWebhook = actions.some(a => a.type === 'webhook_out')
  const [webhooks, setWebhooks] = useState<Named[]>([])
  useEffect(() => {
    if (!needsWebhook || !at.webhooks) return
    let live = true
    at.webhooks().then(
      rows => live && setWebhooks(rows),
      (e: unknown) => live && setError(errorText(e))
    )
    return () => {
      live = false
    }
  }, [needsWebhook, at])
  const guard = trigger.guard === true
  const shape = JSON.stringify([trigger, conditions.length, actions.length])
  const offers = useMemo(() => {
    if (!loaded) return { actions: [], conditions: [], here: true }
    const body = draft
    const of = (list: 'actions' | 'conditions', specs: readonly Spec[]) =>
      specs.flatMap(spec => {
        const fit = fitOf(at.validate, body, list, spec)
        return fit === 'no' ? [] : [{ spec, fit }]
      })
    return {
      actions: of('actions', ACTIONS),
      conditions: of('conditions', CONDITIONS),
      here: hereFits(at.validate, body),
    }
  }, [loaded, shape, at])
  const roles = at.roles()
  const picks: Picks = {
    channels: at.channels(),
    categories: at.categories(),
    webhooks,
    roles,
    bundled: bundledRoles(
      (others ?? []).filter(a => a.enabled && a.id !== row?.id).map(a => a.body),
      roles
    ),
    wireId: at.wireId,
    here: offers.here,
    disabled: !editable,
  }
  const set = (patch: Rec) => setDraft(d => ({ ...d, ...patch }))
  const setOptions = (patch: Rec) => set({ options: { ...options, ...patch } })
  const labelOf = (aid: string) => {
    const a = actions.find(x => x.aid === aid)
    return a ? specOf(ACTIONS, a).label : aid
  }
  const partProblems = (part: string) => problems.filter(p => problemAt(p.path) === part)
  const save = () => {
    const kit = kitOf(draft)
    if (
      kit?.spec.type === 'giveaway' &&
      (!Number.isSafeInteger(kit.kit.ends_at) || Number(kit.kit.ends_at) * 1000 <= time().now())
    ) {
      setError('Choose a future end time for the giveaway.')
      return
    }
    void runAction(
      () =>
        (row ? at.source.update(row.id, draft) : at.source.create(draft)).then(saved => {
          if ('problems' in saved) {
            setProblems(saved.problems)
            return
          }
          setProblems([])
          onSaved(saved.ok)
        }),
      {
        text: e => {
          const r = refusalOf(e)
          return r.detail ? `${errorText(e)}: ${r.detail}` : errorText(e)
        },
      }
    )
  }
  const [posted, setPosted] = useState(false)
  const postPanel = () => {
    if (!row) return
    void runAction(() => at.source.postPanel(row.id).then(() => setPosted(true)))
  }
  const remove = () => {
    if (!row) return
    void runAction(() => at.source.remove(row.id).then(onBack), { keep: true })
  }
  const owner = row?.owner ?? null
  const runsAs = owner ? at.ownerName(owner) : at.me()
  const timed = TIMED.has(String(trigger.type)) || conditions.some(c => c.type === 'time_window')
  const kit = kitOf(draft)
  const giveaway = kit?.spec.type === 'giveaway'
  const canPost = giveaway || kit?.spec.type === 'role_panel'
  const unsavedPanel = !!row && canPost && draft !== start
  return (
    <Stack gap="lg" look="wrap-anywhere" data-automation-builder>
      <Row gap="sm" wrap justify="end">
        <Row gap="xs" place="grow basis-48">
          <IconButton icon={ArrowLeft} label="Back to automations" onClick={onBack} />
          <h2 className="min-w-0 text-lg font-medium">
            {row ? row.name || 'Automation' : 'New automation'}
            {step && <span className="text-sm text-on-surface-variant"> ({step})</span>}
          </h2>
        </Row>
        <Row gap="sm" wrap justify="end">
          <Button icon={FlaskConical} aria-pressed={trying} onClick={() => setTrying(t => !t)}>
            Try it
          </Button>
          {row && row.enabled && manages && canPost && (
            <Button busy={busy} disabled={unsavedPanel} onClick={postPanel}>
              {giveaway ? 'Post giveaway' : 'Post panel'}
            </Button>
          )}
          <Button variant="filled" busy={busy} disabled={!editable || !loaded} onClick={save}>
            Save
          </Button>
        </Row>
      </Row>
      <Inset pad={ROW_INSET.pad} inset="sides" gap="sm">
        {unsavedPanel && (
          <p className="text-sm text-on-surface-variant">
            Save changes before posting this {giveaway ? 'giveaway' : 'panel'}.
          </p>
        )}
        {posted && !unsavedPanel && (
          <p className="text-sm text-on-surface-variant">
            {giveaway ? 'Giveaway posted.' : 'Panel posted.'}
          </p>
        )}
        {!manages && (
          <p className="text-sm text-on-surface-variant">
            Only members who manage automations change these.
          </p>
        )}
        {manages && locked && !locks && (
          <p className="text-sm text-on-surface-variant">
            Only the server creator can change this.
          </p>
        )}
        <Row gap="md" align="end" wrap>
          <Stack as="label" gap="2xs" text="sm" place="w-full max-w-96">
            Name
            <TextField
              label="Name"
              labelShown={false}
              value={typeof draft.name === 'string' ? draft.name : ''}
              disabled={!editable}
              onChange={e => set({ name: e.target.value })}
            />
          </Stack>
          {timed && (
            <Stack as="label" gap="2xs" text="sm" place="w-full max-w-56">
              Time zone
              <TextField
                label="Time zone"
                labelShown={false}
                value={typeof draft.tz === 'string' ? draft.tz : 'UTC'}
                disabled={!editable}
                onChange={e => set({ tz: e.target.value })}
              />
            </Stack>
          )}
        </Row>
        <Problems list={partProblems('')} />
      </Inset>
      <Card title="When">
        <Select
          maxWidth={96}
          label="Trigger"
          labelShown={false}
          value={String(trigger.type ?? '')}
          disabled={!editable}
          onChange={e => {
            const spec = TRIGGERS.find(t => t.type === e.target.value)
            if (spec) set({ trigger: retyped({}, spec) })
          }}
        >
          {!TRIGGERS.some(t => t.type === trigger.type) && (
            <option value={String(trigger.type ?? '')}>{specOf(TRIGGERS, trigger).label}</option>
          )}
          {triggers.map(t => (
            <option key={t.type} value={t.type}>
              {t.label}
            </option>
          ))}
        </Select>
        <ItemFields
          spec={specOf(TRIGGERS, trigger)}
          item={trigger}
          picks={picks}
          onChange={next => set({ trigger: next })}
        />
        <Problems list={partProblems('trigger')} />
      </Card>
      <Card title="Only if">
        {conditions.length === 0 && <p className="text-sm text-on-surface-variant">Every time.</p>}
        {conditions.map((c, i) => (
          <Surface
            key={i}
            pad="sm"
            gap="sm"
            radius="lg"
            tone="lowest"
            border
            data-automation-condition
          >
            <Row gap="xs" wrap>
              <p className="grow text-sm font-medium">{specOf(CONDITIONS, c).label}</p>
              <IconButton
                icon={Trash2}
                label="Remove condition"
                place="ml-auto"
                disabled={!editable}
                onClick={() => set({ conditions: removed(conditions, i) })}
              />
            </Row>
            <ItemFields
              spec={specOf(CONDITIONS, c)}
              item={c}
              picks={picks}
              onChange={next => set({ conditions: replaced(conditions, i, next) })}
            />
            <Problems list={partProblems(`conditions.${i}`)} />
          </Surface>
        ))}
        <AddPick
          label="Add condition"
          offers={offers.conditions}
          disabled={!editable}
          onPick={(spec, fit) => setDraft(d => fitted(d, 'conditions', spec, fit))}
        />
      </Card>
      <Card title="Do">
        {actions.map((a, i) => {
          const spec = specOf(ACTIONS, a)
          return (
            <Surface
              key={String(a.aid ?? i)}
              pad="sm"
              gap="sm"
              radius="lg"
              tone="lowest"
              border
              data-automation-action
            >
              <Row gap="xs" wrap>
                <p className="grow text-sm font-medium">
                  {i + 1}. {spec.label}
                </p>
                <OrderControls
                  kind="action"
                  entries={actions}
                  index={i}
                  disabled={!editable}
                  change={actions => set({ actions })}
                />
              </Row>
              <ItemFields
                spec={spec}
                item={a}
                picks={picks}
                onChange={next => set({ actions: replaced(actions, i, next) })}
              />
              <ItemFields
                spec={{
                  ...spec,
                  fields: [
                    { key: 'after', label: 'Wait first', kind: 'seconds' },
                    ...(guard
                      ? [
                          {
                            key: 'after_post',
                            label: 'Run after the message posts',
                            kind: 'bool' as const,
                          },
                        ]
                      : []),
                  ],
                }}
                item={a}
                picks={picks}
                onChange={next => set({ actions: replaced(actions, i, next) })}
              />
              {grantsPermissions(a, roles) && (
                <p className="text-sm text-on-surface-variant">
                  {ownerTrigger(trigger)
                    ? 'This role has permissions beyond Mention everyone. Members cannot get it by triggering this automation themselves. A staff member can trigger the grant.'
                    : 'This role has permissions beyond Mention everyone. Members cannot give it to themselves.'}
                </p>
              )}
              <Problems list={partProblems(`actions.${i}`)} />
            </Surface>
          )
        })}
        <AddPick
          label="Add action"
          offers={offers.actions}
          disabled={!editable}
          onPick={(spec, fit) => setDraft(d => fitted(d, 'actions', spec, fit, offers.here))}
        />
      </Card>
      {kit && (
        <Card title={kit.spec.label}>
          <ItemFields
            spec={kit.spec}
            item={kit.kit}
            picks={picks}
            onChange={next => set({ kit: next })}
          />
          <Problems list={partProblems('kit')} />
        </Card>
      )}
      <Stack gap="none">
        <SettingSwitch
          label="On"
          value={draft.enabled !== false}
          disabled={!editable}
          onChange={enabled => set({ enabled })}
        />
        <SettingSwitch
          label="Also run on posts from other automations"
          value={options.react_to_automations === true}
          disabled={!editable}
          onChange={react_to_automations => setOptions({ react_to_automations })}
        />
        {(locks || locked) && (
          <SettingSwitch
            label="Only the server creator can change this"
            value={options.locked === true}
            disabled={!editable || !locks}
            onChange={locked => setOptions({ locked })}
          />
        )}
      </Stack>
      <Inset pad={ROW_INSET.pad} inset="sides" gap="xs">
        <p className="text-sm">
          Runs as <Name of={runsAs} />. It can do only what they can do.
        </p>
        {at.side === 'p2p' && (
          <p className="text-xs text-on-surface-variant">
            Members of this server can read its automations.
            {safety &&
              ' Quarantine needs the Member role in Onboarding. The runner must outrank the moderator and be able to remove their roles and any admin permissions.'}
          </p>
        )}
        <FieldError message={error} />
      </Inset>
      {trying && <TryPanel at={at} draft={draft} picks={picks} labelOf={labelOf} />}
      {row && <Runs at={at} id={row.id} labelOf={labelOf} />}
      {row && editable && (
        <Row gap="sm" wrap>
          {removing ? (
            <>
              <Button variant="danger" onClick={remove}>
                Delete for good
              </Button>
              <Button onClick={() => setRemoving(false)}>Keep it</Button>
            </>
          ) : (
            <Button icon={Trash2} onClick={() => setRemoving(true)}>
              Delete
            </Button>
          )}
        </Row>
      )}
    </Stack>
  )
}
