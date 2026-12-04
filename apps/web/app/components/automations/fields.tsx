'use client'

import { useState, type ReactNode } from 'react'
import { Plus, Trash2 } from 'lucide-react'
import {
  CONDITIONS,
  DAYS,
  REPEATS,
  UNITS,
  freshSchedule,
  inUnits,
  recsOf,
  removed,
  replaced,
  retyped,
  scopeOf,
  scopeView,
  specOf,
  toSeconds,
  type Field,
  type Rec,
  type Repeat,
  type ScopeMode,
  type Spec,
  type Unit,
} from '../../lib/automation_builder'
import type { Named, PlaceChannel } from '../../lib/place/automations'
import { time } from '../../lib/platform/time'
import { anything, parseJson } from '../../lib/schema'
import { IconButton } from '../controls'
import { Row, Stack, Surface } from '../layout'
import { FieldError, fieldCls } from '../ui'

// What the field editors pick from: the place's channels and roles, and how its ids are held.
export interface Picks {
  channels: PlaceChannel[]
  categories: Named[]
  roles: Named[]
  wireId: (id: string) => string | number
  // Posts may go where the event happened.
  here: boolean
  disabled: boolean
}

const num = (x: unknown, or = 0) => (typeof x === 'number' && Number.isFinite(x) ? x : or)
const text = (x: unknown) => (typeof x === 'string' ? x : '')
const idOf = (x: unknown) => (x === 0 || x === null || x === undefined ? '' : String(x))
const isRec = (x: unknown): x is Rec => typeof x === 'object' && x !== null && !Array.isArray(x)

function Labelled({ label, children }: { label: string; children: ReactNode }) {
  return (
    <Stack as="label" gap="2xs" text="sm">
      {label}
      {children}
    </Stack>
  )
}

function Check({
  label,
  checked,
  disabled,
  onChange,
}: {
  label: string
  checked: boolean
  disabled: boolean
  onChange: (on: boolean) => void
}) {
  return (
    <Row as="label" gap="xs" text="sm">
      <input
        type="checkbox"
        checked={checked}
        disabled={disabled}
        onChange={e => onChange(e.target.checked)}
      />
      {label}
    </Row>
  )
}

function Seconds({
  label,
  value,
  disabled,
  onChange,
}: {
  label: string
  value: number
  disabled: boolean
  onChange: (seconds: number) => void
}) {
  const [unit, setUnit] = useState<Unit>(inUnits(value).unit)
  const amount = value / (UNITS.find(([u]) => u === unit)?.[1] ?? 1)
  return (
    <Labelled label={label}>
      <Row gap="xs">
        <input
          type="number"
          min={0}
          aria-label={label}
          className={`${fieldCls} max-w-28`}
          value={Number.isInteger(amount) ? amount : Number(amount.toFixed(2))}
          disabled={disabled}
          onChange={e => onChange(toSeconds(Number(e.target.value) || 0, unit))}
        />
        <select
          aria-label={`${label}, unit`}
          className={`${fieldCls} max-w-32`}
          value={unit}
          disabled={disabled}
          onChange={e => {
            const next = e.target.value as Unit
            setUnit(next)
            onChange(toSeconds(amount, next))
          }}
        >
          {[...UNITS].reverse().map(([u]) => (
            <option key={u} value={u}>
              {u}
            </option>
          ))}
        </select>
      </Row>
    </Labelled>
  )
}

function Json({
  label,
  value,
  disabled,
  onChange,
}: {
  label: string
  value: unknown
  disabled: boolean
  onChange: (v: unknown) => void
}) {
  const shown = value === undefined ? '' : JSON.stringify(value, null, 2)
  const [draft, setDraft] = useState(shown)
  const [bad, setBad] = useState(false)
  return (
    <Labelled label={label}>
      <textarea
        aria-label={label}
        className={`${fieldCls} font-mono`}
        rows={Math.min(8, Math.max(2, draft.split('\n').length))}
        value={draft}
        disabled={disabled}
        aria-invalid={bad || undefined}
        onChange={e => {
          setDraft(e.target.value)
          if (!e.target.value.trim()) {
            setBad(false)
            onChange(undefined)
            return
          }
          const read = parseJson(e.target.value, anything)
          setBad(!read.ok)
          if (read.ok) onChange(read.value)
        }}
      />
      <FieldError message={bad ? 'Not valid JSON yet' : null} />
    </Labelled>
  )
}

function ChannelPick({
  label,
  value,
  picks,
  voice = false,
  here,
  onChange,
}: {
  label: string
  value: unknown
  picks: Picks
  voice?: boolean
  here?: boolean
  onChange: (v: unknown) => void
}) {
  const place = here !== undefined
  const current =
    place && value === 'here' ? 'here' : idOf(place && isRec(value) ? value.channel : value)
  const kind = voice ? 'voice' : 'text'
  return (
    <Labelled label={label}>
      <select
        aria-label={label}
        className={`${fieldCls} max-w-72`}
        value={current}
        disabled={picks.disabled}
        onChange={e => {
          const v = e.target.value
          const id = v === '' ? 0 : picks.wireId(v)
          onChange(place ? (v === 'here' ? 'here' : { channel: id }) : id)
        }}
      >
        {current === '' && <option value="">Pick a channel</option>}
        {place && (here || current === 'here') && <option value="here">Where it happened</option>}
        {picks.channels
          .filter(c => c.kind === kind)
          .map(c => (
            <option key={c.id} value={c.id}>
              #{c.name}
            </option>
          ))}
        {current !== '' && current !== 'here' && !picks.channels.some(c => c.id === current) && (
          <option value={current}>A channel you can&apos;t see</option>
        )}
      </select>
    </Labelled>
  )
}

function Ticks({
  label,
  options,
  chosen,
  disabled,
  onChange,
}: {
  label: string
  options: readonly { id: string; name: string }[]
  chosen: string[]
  disabled: boolean
  onChange: (ids: string[]) => void
}) {
  return (
    <Stack as="fieldset" gap="2xs" text="sm">
      <legend>{label}</legend>
      <Row gap="md" wrap>
        {options.map(o => (
          <Check
            key={o.id}
            label={o.name}
            checked={chosen.includes(o.id)}
            disabled={disabled}
            onChange={on => onChange(on ? [...chosen, o.id] : chosen.filter(id => id !== o.id))}
          />
        ))}
        {options.length === 0 && <span className="text-on-surface-variant">None yet</span>}
      </Row>
    </Stack>
  )
}

function ScopePick({
  label,
  value,
  picks,
  voice,
  onChange,
}: {
  label: string
  value: unknown
  picks: Picks
  voice: boolean
  onChange: (v: unknown) => void
}) {
  const view = scopeView(value)
  const kind = voice ? 'voice' : 'text'
  return (
    <Stack gap="xs">
      <Labelled label={label}>
        <select
          aria-label={label}
          className={`${fieldCls} max-w-72`}
          value={view.mode}
          disabled={picks.disabled}
          onChange={e =>
            onChange(scopeOf({ ...view, mode: e.target.value as ScopeMode }, picks.wireId))
          }
        >
          <option value="all">All channels</option>
          <option value="only">Only some channels</option>
          <option value="except">All but some channels</option>
        </select>
      </Labelled>
      {view.mode !== 'all' && (
        <>
          <Ticks
            label="Channels"
            options={picks.channels
              .filter(c => c.kind === kind)
              .map(c => ({ ...c, name: `#${c.name}` }))}
            chosen={view.channels}
            disabled={picks.disabled}
            onChange={channels => onChange(scopeOf({ ...view, channels }, picks.wireId))}
          />
          {picks.categories.length > 0 && (
            <Ticks
              label="Categories, with channels added later"
              options={picks.categories}
              chosen={view.categories}
              disabled={picks.disabled}
              onChange={categories => onChange(scopeOf({ ...view, categories }, picks.wireId))}
            />
          )}
        </>
      )}
    </Stack>
  )
}

function SchedulePick({
  value,
  disabled,
  onChange,
}: {
  value: unknown
  disabled: boolean
  onChange: (v: unknown) => void
}) {
  const s = isRec(value) ? value : {}
  const kind = (REPEATS.find(([k]) => k === s.kind)?.[0] ?? 'daily') as Repeat
  const set = (patch: Rec) => onChange({ ...s, ...patch })
  const at = (
    <Labelled label="At">
      <input
        type="time"
        aria-label="At"
        className={`${fieldCls} max-w-36`}
        value={text(s.at)}
        disabled={disabled}
        onChange={e => set({ at: e.target.value })}
      />
    </Labelled>
  )
  const count = (key: string, label: string, min: number, max: number) => (
    <Labelled label={label}>
      <input
        type="number"
        aria-label={label}
        min={min}
        max={max}
        className={`${fieldCls} max-w-28`}
        value={num(s[key], min)}
        disabled={disabled}
        onChange={e => set({ [key]: Number(e.target.value) || 0 })}
      />
    </Labelled>
  )
  const onceAt = num(s.at, 0)
  const local = onceAt
    ? new Date(onceAt * 1000 - new Date(onceAt * 1000).getTimezoneOffset() * 60000)
        .toISOString()
        .slice(0, 16)
    : ''
  return (
    <Stack gap="xs">
      <Labelled label="Repeat">
        <select
          aria-label="Repeat"
          className={`${fieldCls} max-w-72`}
          value={kind}
          disabled={disabled}
          onChange={e =>
            onChange(freshSchedule(e.target.value as Repeat, s, Math.floor(time().now() / 1000)))
          }
        >
          {REPEATS.map(([k, label]) => (
            <option key={k} value={k}>
              {label}
            </option>
          ))}
        </select>
      </Labelled>
      <Row gap="md" wrap>
        {kind === 'once' && (
          <Labelled label="On">
            <input
              type="datetime-local"
              aria-label="On"
              className={`${fieldCls} max-w-60`}
              value={local}
              disabled={disabled}
              onChange={e => {
                const t = new Date(e.target.value).getTime()
                if (Number.isFinite(t)) set({ at: Math.floor(t / 1000) })
              }}
            />
          </Labelled>
        )}
        {kind === 'every' && count('minutes', 'Every (minutes)', 1, 525600)}
        {kind === 'hourly' && (
          <>
            {count('every', 'Every (hours)', 1, 24)}
            {count('minute', 'At minute', 0, 59)}
          </>
        )}
        {kind === 'daily' && (
          <>
            {count('every', 'Every (days)', 1, 366)}
            {at}
          </>
        )}
        {kind === 'weekly' && at}
        {kind === 'monthly' && (
          <>
            {count('day', 'Day of the month', 1, 31)}
            {at}
          </>
        )}
      </Row>
      {kind === 'weekly' && (
        <Ticks
          label="Days"
          options={DAYS.map(([id, name]) => ({ id, name }))}
          chosen={Array.isArray(s.days) ? s.days.map(String) : []}
          disabled={disabled}
          onChange={days => set({ days })}
        />
      )}
    </Stack>
  )
}

// One condition, its kind picked from every condition the rules know.
export function NestedCondition({
  item,
  picks,
  onChange,
}: {
  item: Rec
  picks: Picks
  onChange: (next: Rec) => void
}) {
  const spec = specOf(CONDITIONS, item)
  return (
    <Surface pad="sm" gap="xs" tone="lowest" border>
      <select
        aria-label="Condition"
        className={`${fieldCls} max-w-72`}
        value={spec.type}
        disabled={picks.disabled}
        onChange={e => {
          const next = CONDITIONS.find(c => c.type === e.target.value)
          if (next) onChange(retyped({}, next))
        }}
      >
        {CONDITIONS.map(c => (
          <option key={c.type} value={c.type}>
            {c.label}
          </option>
        ))}
      </select>
      <ItemFields spec={spec} item={item} picks={picks} onChange={onChange} />
    </Surface>
  )
}

function FieldEditor({
  f,
  item,
  picks,
  set,
}: {
  f: Field
  item: Rec
  picks: Picks
  set: (value: unknown) => void
}) {
  const v = item[f.key]
  const off = picks.disabled
  switch (f.kind) {
    case 'text':
    case 'long':
      return (
        <Labelled label={f.label}>
          {f.kind === 'long' ? (
            <textarea
              aria-label={f.label}
              className={fieldCls}
              rows={3}
              value={text(v)}
              disabled={off}
              onChange={e => set(e.target.value)}
            />
          ) : (
            <input
              aria-label={f.label}
              className={`${fieldCls} max-w-96`}
              value={text(v)}
              disabled={off}
              onChange={e => set(e.target.value)}
            />
          )}
        </Labelled>
      )
    case 'number':
      return (
        <Labelled label={f.label}>
          <input
            type="number"
            min={0}
            aria-label={f.label}
            className={`${fieldCls} max-w-28`}
            value={num(v)}
            disabled={off}
            onChange={e => set(Number(e.target.value) || 0)}
          />
        </Labelled>
      )
    case 'seconds':
      return <Seconds label={f.label} value={num(v)} disabled={off} onChange={set} />
    case 'bool':
      return <Check label={f.label} checked={v === true} disabled={off} onChange={set} />
    case 'scope':
      return <ScopePick label={f.label} value={v} picks={picks} voice={!!f.voice} onChange={set} />
    case 'channel':
      return <ChannelPick label={f.label} value={v} picks={picks} voice={f.voice} onChange={set} />
    case 'place':
      return (
        <ChannelPick label={f.label} value={v} picks={picks} here={picks.here} onChange={set} />
      )
    case 'category': {
      const current = idOf(v)
      return (
        <Labelled label={f.label}>
          <select
            aria-label={f.label}
            className={`${fieldCls} max-w-72`}
            value={current}
            disabled={off}
            onChange={e => set(e.target.value === '' ? 0 : picks.wireId(e.target.value))}
          >
            {current === '' && <option value="">Pick a category</option>}
            {picks.categories.map(c => (
              <option key={c.id} value={c.id}>
                {c.name}
              </option>
            ))}
            {current !== '' && !picks.categories.some(c => c.id === current) && (
              <option value={current}>A category that is gone</option>
            )}
          </select>
        </Labelled>
      )
    }
    case 'role': {
      if (isRec(v) && typeof v.arg === 'string')
        return <p className="text-sm text-on-surface-variant">The role picked in the command</p>
      const current = idOf(v)
      return (
        <Labelled label={f.label}>
          <select
            aria-label={f.label}
            className={`${fieldCls} max-w-72`}
            value={current}
            disabled={off}
            onChange={e => set(e.target.value === '' ? 0 : picks.wireId(e.target.value))}
          >
            {current === '' && <option value="">Pick a role</option>}
            {picks.roles.map(r => (
              <option key={r.id} value={r.id}>
                {r.name}
              </option>
            ))}
            {current !== '' && !picks.roles.some(r => r.id === current) && (
              <option value={current}>A role that is gone</option>
            )}
          </select>
        </Labelled>
      )
    }
    case 'roles':
      return (
        <Ticks
          label={f.label}
          options={picks.roles}
          chosen={Array.isArray(v) ? v.map(String) : []}
          disabled={off}
          onChange={ids => set(ids.map(picks.wireId))}
        />
      )
    case 'words':
      return (
        <Labelled label={f.label}>
          <textarea
            aria-label={f.label}
            className={fieldCls}
            rows={3}
            value={Array.isArray(v) ? v.join('\n') : ''}
            disabled={off}
            onChange={e =>
              set(
                e.target.value
                  .split('\n')
                  .map((w, i, all) => (i === all.length - 1 ? w : w.trim()))
                  .filter((w, i, all) => w !== '' || i === all.length - 1)
              )
            }
            onBlur={e =>
              set(
                e.target.value
                  .split('\n')
                  .map(w => w.trim())
                  .filter(Boolean)
              )
            }
          />
        </Labelled>
      )
    case 'choice':
      return (
        <Labelled label={f.label}>
          <select
            aria-label={f.label}
            className={`${fieldCls} max-w-72`}
            value={text(v)}
            disabled={off}
            onChange={e => set(e.target.value)}
          >
            {(f.options ?? []).map(([value, label]) => (
              <option key={value} value={value}>
                {label}
              </option>
            ))}
          </select>
        </Labelled>
      )
    case 'than': {
      const t = isRec(v) ? v : {}
      const side = 'over' in t ? 'over' : 'under'
      return (
        <Row gap="xs" wrap>
          <select
            aria-label={`${f.label}, under or over`}
            className={`${fieldCls} max-w-36`}
            value={side}
            disabled={off}
            onChange={e => set({ [e.target.value]: num(t[side]) })}
          >
            <option value="under">Under</option>
            <option value="over">Over</option>
          </select>
          <input
            type="number"
            min={0}
            aria-label={f.label}
            className={`${fieldCls} max-w-28`}
            value={num(t[side])}
            disabled={off}
            onChange={e => set({ [side]: Number(e.target.value) || 0 })}
          />
          <span className="text-sm">{f.label.toLowerCase()}</span>
        </Row>
      )
    }
    case 'days':
      return (
        <Ticks
          label={f.label}
          options={DAYS.map(([id, name]) => ({ id, name }))}
          chosen={Array.isArray(v) ? v.map(String) : []}
          disabled={off}
          onChange={set}
        />
      )
    case 'clock':
      return (
        <Labelled label={f.label}>
          <input
            type="time"
            aria-label={f.label}
            className={`${fieldCls} max-w-36`}
            value={text(v)}
            disabled={off}
            onChange={e => set(e.target.value)}
          />
        </Labelled>
      )
    case 'schedule':
      return <SchedulePick value={v} disabled={off} onChange={set} />
    case 'condition':
      return (
        <NestedCondition item={isRec(v) ? v : { type: 'is_staff' }} picks={picks} onChange={set} />
      )
    case 'conditions': {
      const list = recsOf(v)
      return (
        <Stack gap="xs">
          {list.map((c, i) => (
            <Row key={i} gap="xs" align="start">
              <Stack gap="none" place="min-w-0 flex-1">
                <NestedCondition
                  item={c}
                  picks={picks}
                  onChange={next => set(replaced(list, i, next))}
                />
              </Stack>
              <IconButton
                icon={Trash2}
                label="Remove condition"
                disabled={off}
                onClick={() => set(removed(list, i))}
              />
            </Row>
          ))}
          <Row gap="none">
            <IconButton
              icon={Plus}
              label="Add a condition to the list"
              disabled={off}
              onClick={() => set([...list, { type: 'is_staff' }])}
            />
          </Row>
        </Stack>
      )
    }
    case 'json':
      return <Json label={f.label} value={v} disabled={off} onChange={set} />
  }
}

// The fields of one trigger, condition or action, as its spec lists them.
export function ItemFields({
  spec,
  item,
  picks,
  onChange,
}: {
  spec: Spec
  item: Rec
  picks: Picks
  onChange: (next: Rec) => void
}) {
  if (spec.fields.length === 0) return null
  return (
    <Stack gap="sm">
      {spec.fields.map(f => (
        <FieldEditor
          key={f.key}
          f={f}
          item={item}
          picks={picks}
          set={value => {
            const next = { ...item }
            if (value === undefined) delete next[f.key]
            else next[f.key] = value
            onChange(next)
          }}
        />
      ))}
    </Stack>
  )
}
