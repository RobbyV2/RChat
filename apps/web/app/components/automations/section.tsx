'use client'

import { useCallback, useEffect, useState } from 'react'
import { LayoutGrid, Plus } from 'lucide-react'
import { presets, ready, type Preset } from '../../lib/automation'
import {
  TRIGGERS,
  blankAutomation,
  groupsOf,
  specOf,
  triggerOf,
  unfilled,
  type Group,
  type Rec,
} from '../../lib/automation_builder'
import type { AutomationRow, AutomationState } from '../../lib/automation_source'
import { ROW_INSET } from '../../lib/layout'
import {
  automationsOf,
  clearRequestedAutomation,
  requestedAutomation,
  type AutomationsAt,
  type AutomationsPlace,
} from '../../lib/place/automations'
import { useLive } from '../../lib/place/react'
import { time } from '../../lib/platform/time'
import { whenText } from '../../lib/scheduled'
import { errorText } from '../../lib/store'
import { Button, ListRow, Tick, TextField } from '../controls'
import { Grid, Inset, Row, Stack, Surface } from '../layout'
import { Name } from '../name'
import { SettingNotes, SettingSwitch } from '../settings_fields'
import { Chips, FieldError } from '../ui'
import { useAction } from '../loaded'
import { AutomationBuilder } from './builder'

type Editing = {
  row: AutomationRow | null
  start: Rec
  // The rest of a preset's automations, set up after this one.
  next: Rec[]
  step: string | null
}

type View = { kind: 'list' } | { kind: 'presets' } | ({ kind: 'edit' } & Editing)

const FILTERS = [
  { value: 'all', label: 'All' },
  { value: 'moderation', label: 'Moderation' },
  { value: 'roles', label: 'Roles' },
  { value: 'messages', label: 'Messages' },
] as const

type Filter = (typeof FILTERS)[number]['value']

// A preset's automation as the builder starts it: on once saved.
const fromPreset = (body: Rec): Rec => ({ ...body, enabled: true })

function AutomationLine({
  at,
  row,
  manages,
  onEdit,
  onChanged,
}: {
  at: AutomationsAt
  row: AutomationRow
  manages: boolean
  onEdit: () => void
  onChanged: () => void
}) {
  const { busy, error, fail: setError, run: runAction } = useAction()
  const act = (go: () => Promise<unknown>) => {
    void runAction(() =>
      go().then(r => {
        if (r && typeof r === 'object' && 'problems' in r)
          setError('Fix this automation in the builder first.')
        onChanged()
      })
    )
  }
  const locks = useLive(at.locks)
  const editable =
    manages && (locks || (!row.locked && triggerOf(row.body).type !== 'staff_action_rate'))
  const trigger = specOf(TRIGGERS, triggerOf(row.body)).label
  const paused = row.status !== 'ok'
  const ran =
    row.runs === null
      ? null
      : row.runs === 0
        ? 'No runs yet'
        : `${row.runs} ${row.runs === 1 ? 'run' : 'runs'}${
            row.lastRunAt ? `, last ${whenText(row.lastRunAt * 1000, time().now())}` : ''
          }`
  return (
    <Stack gap="2xs" as="li" data-automation-row={row.id}>
      <Row gap="none" align="start" wrap>
        <Tick
          row
          checked={row.enabled}
          label="On"
          disabled={!editable || busy}
          onClick={() => act(() => at.source.setEnabled(row.id, !row.enabled))}
        />
        <Stack gap="none" place="grow basis-40">
          <ListRow
            label={row.name || 'Automation'}
            description={
              <>
                {trigger}.{' '}
                {row.owner && (
                  <>
                    Runs as <Name of={at.ownerName(row.owner)} />.{' '}
                  </>
                )}
                {ran}
              </>
            }
            wrap
            chevron
            onClick={onEdit}
          />
        </Stack>
      </Row>
      {paused && (
        <Row gap="sm" wrap text="xs" ink="error">
          <span>Paused: {row.statusDetail ?? row.status.replaceAll('_', ' ')}</span>
          {editable && (
            <Button busy={busy} onClick={() => act(() => at.source.takeover(row.id))}>
              Take over
            </Button>
          )}
        </Row>
      )}
      <FieldError message={error} />
    </Stack>
  )
}

function PresetGallery({
  at,
  onBack,
  onPick,
}: {
  at: AutomationsAt
  onBack: () => void
  onPick: (p: Preset) => void
}) {
  const canSetUpSafety = useLive(at.locks)
  const [all, setAll] = useState<Preset[] | null>(null)
  const [error, setError] = useState<string | null>(null)
  useEffect(() => {
    let live = true
    ready().then(
      () =>
        live &&
        setAll(presets().filter(p => !p.gated || (p.id === 'staff_safety' && canSetUpSafety))),
      (e: unknown) => live && setError(errorText(e))
    )
    return () => {
      live = false
    }
  }, [canSetUpSafety])
  const manages = useLive(at.manages)
  return (
    <Stack gap="md" look="wrap-anywhere" data-automation-presets>
      <Inset pad={ROW_INSET.pad} inset="sides" gap="sm">
        <Row gap="sm" wrap justify="end">
          <h2 className="grow font-medium">Presets</h2>
          <Button onClick={onBack}>Back</Button>
        </Row>
        <FieldError message={error} />
        {all === null && !error && <p className="text-sm text-on-surface-variant">Loading…</p>}
      </Inset>
      {all && (
        <Grid cols="cards" gap="sm">
          {all.map(p => (
            <Surface key={p.id} pad="md" gap="xs" tone="low" data-preset={p.id}>
              <h3 className="font-medium">{p.name}</h3>
              <p className="text-sm text-on-surface-variant">{p.summary}</p>
              {p.needs.length > 0 && (
                <p className="text-xs text-on-surface-variant">Needs: {p.needs.join(', ')}</p>
              )}
              {p.automations.length > 1 && (
                <p className="text-xs text-on-surface-variant">
                  Sets up {p.automations.length} automations
                </p>
              )}
              <Button
                variant="tonal"
                place="mt-auto self-end"
                disabled={!manages}
                onClick={() => onPick(p)}
              >
                Set up
              </Button>
            </Surface>
          ))}
        </Grid>
      )}
    </Stack>
  )
}

// A server's automations: the list with its filters and the switch that pauses them all, the
// presets to start from, and the builder.
export function AutomationsSection({ place }: { place: AutomationsPlace }) {
  const at = automationsOf(place)
  const manages = useLive(at.manages)
  const remembers = useLive(at.remembers)
  const changed = useLive(at.changed)
  const [state, setState] = useState<AutomationState | null>(null)
  const [failed, setFailed] = useState<string | null>(null)
  const [requested, setRequested] = useState(() => requestedAutomation(place))
  useEffect(() => {
    if (requested) clearRequestedAutomation(place, requested)
  }, [place, requested])
  const [view, setView] = useState<View>({ kind: 'list' })
  const [filter, setFilter] = useState<Filter>('all')
  const [query, setQuery] = useState('')
  const [pausing, setPausing] = useState(false)
  const load = useCallback(() => {
    setFailed(null)
    at.source.list().then(setState, (e: unknown) => setFailed(errorText(e)))
  }, [at])
  useEffect(load, [load, changed])
  const edit = (e: Editing) => setView({ kind: 'edit', ...e })
  const pick = (p: Preset) => {
    const [first, ...rest] = p.automations.map(fromPreset)
    if (!first) return
    edit({
      row: null,
      start: first,
      next: rest,
      step: rest.length ? `1 of ${p.automations.length}` : null,
    })
  }
  const linked = requested && state?.automations.find(a => a.id === requested)
  if (linked && manages) {
    setRequested(undefined)
    edit({ row: linked, start: linked.body, next: [], step: null })
  }
  if (view.kind === 'presets')
    return <PresetGallery at={at} onBack={() => setView({ kind: 'list' })} onPick={pick} />
  if (view.kind === 'edit') {
    const back = () => {
      setView({ kind: 'list' })
      load()
    }
    const total = view.step ? Number(view.step.split(' of ')[1]) : 0
    return (
      <AutomationBuilder
        key={`${view.row?.id ?? 'new'}:${view.step ?? ''}`}
        at={at}
        row={view.row}
        start={view.start}
        others={state?.automations}
        step={view.step}
        onBack={back}
        onSaved={saved => {
          const [next, ...rest] = view.next
          if (!next) {
            back()
            return
          }
          void saved
          edit({
            row: null,
            start: next,
            next: rest,
            step: `${total - rest.length} of ${total}`,
          })
        }}
      />
    )
  }
  if (failed)
    return (
      <Row gap="sm" wrap>
        <p className="text-sm text-on-surface-variant">Couldn&apos;t load the automations.</p>
        <Button onClick={load}>Retry</Button>
      </Row>
    )
  if (!state) return <p className="text-sm text-on-surface-variant">Loading…</p>
  const q = query.trim().toLowerCase()
  const shown = state.automations.filter(
    a =>
      (filter === 'all' || groupsOf(a.body).includes(filter as Group)) &&
      (!q || a.name.toLowerCase().includes(q))
  )
  const settle = (go: Promise<void>) => {
    setPausing(true)
    go.then(load, (e: unknown) => setFailed(errorText(e))).finally(() => setPausing(false))
  }
  const setPaused = (paused: boolean) => settle(at.source.setPaused(paused))
  const setMemory = (on: boolean) => settle(at.source.setRoleMemory(on))
  return (
    <Stack gap="sm" look="wrap-anywhere" data-automations-section>
      <Inset pad={ROW_INSET.pad} inset="sides" gap="sm">
        {requested && !linked && (
          <p role="status" className="text-sm text-on-surface-variant">
            This automation is unavailable.
          </p>
        )}
        <Row gap="sm" wrap justify="end">
          <Button icon={LayoutGrid} onClick={() => setView({ kind: 'presets' })}>
            Presets
          </Button>
          <Button
            variant="filled"
            icon={Plus}
            disabled={!manages}
            onClick={() => edit({ row: null, start: blankAutomation(), next: [], step: null })}
          >
            New
          </Button>
        </Row>
        {!manages && (
          <p className="text-sm text-on-surface-variant">
            Only members who manage automations change these.
          </p>
        )}
      </Inset>
      <Stack gap="none">
        <SettingSwitch
          label="Pause all automations"
          hint="Locked ones keep running."
          value={state.paused}
          disabled={!manages || pausing}
          onChange={setPaused}
        />
        <Stack gap="none" data-role-memory>
          <SettingSwitch
            label="Give back roles when people rejoin"
            hint="Roles without permissions come back if they return within 30 days."
            value={state.roleMemory !== null}
            disabled={!remembers || pausing}
            onChange={setMemory}
          />
          {state.roleMemory !== null && (
            <SettingNotes>
              <p className="text-xs text-on-surface-variant">
                Turned on by <Name of={at.ownerName(state.roleMemory)} />. Only roles they may give
                come back.
              </p>
            </SettingNotes>
          )}
        </Stack>
      </Stack>
      {state.automations.length > 0 && (
        <SettingNotes>
          <Row gap="sm" wrap>
            <TextField
              basis={48}
              label="Search automations"
              labelShown={false}
              placeholder="Search"
              value={query}
              onChange={e => setQuery(e.target.value)}
            />
            <Chips label="Show" value={filter} options={FILTERS} onChange={setFilter} />
          </Row>
        </SettingNotes>
      )}
      {shown.length === 0 ? (
        <SettingNotes>
          <p className="text-sm text-on-surface-variant">
            {state.automations.length === 0
              ? 'No automations yet. Start from a preset, or make a new one.'
              : 'None match.'}
          </p>
        </SettingNotes>
      ) : (
        <Stack as="ul" gap="sm" aria-label="Automations">
          {shown.map(row => (
            <AutomationLine
              key={row.id}
              at={at}
              row={row}
              manages={manages}
              onChanged={load}
              onEdit={() => edit({ row, start: row.body, next: [], step: null })}
            />
          ))}
        </Stack>
      )}
      {unfilled(state.automations.map(a => a.body)) > 0 && (
        <SettingNotes>
          <p className="text-xs text-on-surface-variant">
            Some automations name a channel or role still to pick.
          </p>
        </SettingNotes>
      )}
    </Stack>
  )
}
