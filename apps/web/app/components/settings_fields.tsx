'use client'

import { createContext, useContext, useEffect, useId, useState, type ReactNode } from 'react'
import { useAccount } from '../lib/client/react'
import {
  editSettingText,
  saveSettingText,
  settingText,
  syncSettingText,
} from '../lib/settings_text'
import type { ChoiceProps } from '../lib/choice_keys'
import { SLOWMODE_MAX } from '../lib/rules'
import { CUSTOM, SLOWMODE_PRESETS, customSeconds, isPreset, slowLabel } from '../lib/slowmode'
import { restrictionItems, type RestrictKey } from '../lib/channel_access'
import { hasBit } from '../lib/perms'
import { ROW_INSET, type Space } from '../lib/layout'
import { Button, SwitchRow, CheckRow, ColorInput, TextField, Select } from './controls'
import { Inset, Row, RowText, Stack } from './layout'
import { Chips, FieldError } from './ui'
import { type Said } from '../lib/names'

// Settings controls shared across the app: an on or off row, permission checks, a role's color,
// name and creation, slow mode, and a channel's restrictions. Callers pass their own actions.

export function SettingSwitch<const L extends string, const H extends string = never>({
  label,
  hint,
  value,
  onChange,
  disabled = false,
}: {
  label: Said<L>
  hint?: Said<H>
  value: boolean
  onChange: (value: boolean) => void
  disabled?: boolean
}) {
  return (
    <SwitchRow
      checked={value}
      label={label}
      hint={hint}
      disabled={disabled}
      onClick={() => onChange(!value)}
    />
  )
}

// What sits under a setting (its notes, a choice), set in like the setting's label: in a box with
// a switch row's own inset. A control with its own label (a slider) sits in one too.
export function SettingNotes({ gap = 'sm', children }: { gap?: Space; children: ReactNode }) {
  return <Keyline gap={gap}>{children}</Keyline>
}

// Whether a box is already set in to the line the titles of a page start on.
const OnKeyline = createContext(false)

// Sets its children in like a switch row's text, once: inside another such box it adds no room,
// so a setting placed in the notes of another lines up with them. Optional notes (such as an
// error) that render nothing leave no padding or gap behind.
function Keyline({ gap, children }: { gap: Space; children: ReactNode }) {
  const on = useContext(OnKeyline)
  return (
    <OnKeyline value>
      {on ? (
        <Stack gap={gap} look="empty:hidden">
          {children}
        </Stack>
      ) : (
        <Inset {...ROW_INSET} gap={gap} look="empty:hidden">
          {children}
        </Inset>
      )}
    </OnKeyline>
  )
}

// One setting as a row, inset like a switch row so that the titles of a page start on one line:
// its title and the line under it (`end` beside them, a button), then its `control` (chips, a
// field) and its `notes`, one step of the scale apart. `rows` are controls that are rows
// themselves (radios, checks), under the title at their own inset, with the notes under them.
// `htmlFor` makes the title the label of the field it names.
export function SettingRow({
  title,
  line,
  htmlFor,
  end,
  control,
  rows,
  notes,
}: {
  title: ReactNode
  line?: ReactNode
  htmlFor?: string
  end?: ReactNode
  control?: ReactNode
  rows?: ReactNode
  notes?: ReactNode
}) {
  const named = (
    <RowText
      label={<span className="text-sm font-medium text-on-surface">{title}</span>}
      line={line}
      htmlFor={htmlFor}
      layout={end ? 'wrap' : 'column'}
    />
  )
  return (
    <Stack gap="none">
      <Keyline gap="sm">
        {end ? (
          <Row gap="sm" wrap>
            {named}
            {end}
          </Row>
        ) : (
          named
        )}
        {control}
        {rows === undefined && notes}
      </Keyline>
      {rows}
      {rows !== undefined && notes && <Keyline gap="sm">{notes}</Keyline>}
    </Stack>
  )
}

// A setting with a small set of values. An undefined value is still loading.
// A supplied explanation stays with the options and names their description.
export function Choice<T extends string | number | null>({
  note,
  ...choice
}: ChoiceProps<T> & { note?: ReactNode }) {
  const id = useId()
  const described = note != null && note !== false
  return (
    <SettingRow
      title={choice.label}
      control={
        choice.options.length > 0 && (
          <Chips
            {...choice}
            disabled={choice.value === undefined}
            describedBy={described ? id : undefined}
          />
        )
      }
      notes={
        described && (
          <p id={id} className="text-xs text-on-surface-variant">
            {note}
          </p>
        )
      }
    />
  )
}

export const GRANT_NOTE = 'You can only give permissions you have.'

export interface PermItem {
  label: string
  bit: bigint
  hint?: string
}

// `allowed(v)`: whether the permissions may become `v` (a toggle away from `value`).
export function PermChecks({
  items,
  value,
  onChange,
  allowed,
  locked,
}: {
  items: PermItem[]
  value: bigint
  onChange: (v: bigint) => void
  allowed?: (v: bigint) => boolean
  locked?: string | null
}) {
  return (
    <Row gap="none" wrap>
      {items.map(({ label, bit, hint }) => {
        const off = !!locked || (allowed !== undefined && !allowed(value ^ bit))
        return (
          <CheckRow
            key={bit}
            title={off ? (locked ?? GRANT_NOTE) : hint}
            checked={hasBit(value, bit)}
            disabled={off}
            onChange={() => onChange(value ^ bit)}
            label={label}
            place="w-fit"
          />
        )
      })}
    </Row>
  )
}

// A role's color: committed when the picker closes.
export function ColorSwatch({
  initial,
  onCommit,
  locked,
}: {
  initial: string
  onCommit: (color: string) => void
  locked?: string | null
}) {
  const [color, setColor] = useState(initial)
  useEffect(() => setColor(initial), [initial])
  return (
    <ColorInput
      square
      value={color}
      title={locked ?? 'Role color'}
      label="Role color"
      disabled={!!locked}
      onChange={setColor}
      onBlur={() => {
        if (color !== initial) onCommit(color)
      }}
    />
  )
}

export function useSettingText(saved: string, awaitingChange = false) {
  const session = useAccount().lifetime.sessionMark()
  const [field, setField] = useState(() => settingText(session))
  const synced = syncSettingText(field, session, saved, awaitingChange)
  if (field !== synced) setField(synced)
  const text = field.draft ?? saved
  const edit = (draft: string | null) => setField(current => editSettingText(current, draft))
  const save = (write: (text: string) => Promise<string | null>, invalid: string | null = null) =>
    saveSettingText(field, setField, write, invalid)
  return { text, edit, save, busy: !!field.pending, error: field.error, done: field.done }
}

// A role's name with a Rename button; `onRename` gets a changed, non-empty name.
export function RoleNameForm({
  initial,
  onRename,
  locked,
  maxLength,
}: {
  initial: string
  onRename: (name: string) => void
  locked?: string | null
  maxLength?: number
}) {
  // A rename is confirmed by a change to the role, without a return value from onRename.
  const [renamingFrom, setRenamingFrom] = useState<string | null>(null)
  if (renamingFrom !== null && renamingFrom !== initial) setRenamingFrom(null)
  const { text: name, edit } = useSettingText(initial, renamingFrom === initial)
  return (
    <Row
      as="form"
      gap="sm"
      align="stretch"
      wrap
      onSubmit={e => {
        e.preventDefault()
        const trimmed = name.trim()
        if (!locked && trimmed && trimmed !== initial) {
          setRenamingFrom(initial)
          edit(trimmed)
          onRename(trimmed)
        }
      }}
      title={locked ?? undefined}
      place="grow basis-28"
    >
      <TextField
        basis={28}
        value={name}
        onChange={e => edit(e.target.value)}
        placeholder="Role name"
        label="Role name"
        labelShown={false}
        maxLength={maxLength}
        disabled={!!locked}
      />
      <Button type="submit" disabled={!!locked}>
        Rename
      </Button>
    </Row>
  )
}

// A new role: its color and name. Only the submitted name clears on success.
export function RoleCreateForm({
  onCreate,
  maxLength,
}: {
  onCreate: (name: string, color: string) => Promise<unknown> | void
  maxLength?: number
}) {
  const { text: name, edit, save, busy, error } = useSettingText('')
  const [color, setColor] = useState('#7c4dff')
  return (
    <Row
      as="form"
      gap="sm"
      wrap
      onSubmit={e => {
        e.preventDefault()
        const trimmed = name.trim()
        if (!trimmed) return
        void save(async () => {
          await onCreate(trimmed, color)
          return null
        })
      }}
    >
      <ColorInput
        square
        value={color}
        title="Role color"
        label="New role color"
        onChange={setColor}
      />
      <TextField
        basis={28}
        value={name}
        maxLength={maxLength}
        onChange={e => edit(e.target.value)}
        placeholder="New role"
        label="New role name"
        labelShown={false}
      />
      <Button type="submit" disabled={busy}>
        Add
      </Button>
      <FieldError message={error} />
    </Row>
  )
}

// Slow mode: the presets, or a custom number of seconds. `onApply` gets a changed value.
export function SlowmodeField({
  current,
  onApply,
}: {
  current: number
  onApply: (seconds: number) => void
}) {
  const [custom, setCustom] = useState(!isPreset(current))
  const [text, setText] = useState(isPreset(current) ? '' : String(current))
  const [error, setError] = useState<string | null>(null)
  useEffect(() => {
    setCustom(!isPreset(current))
    setText(isPreset(current) ? '' : String(current))
  }, [current])
  const apply = (n: number) => {
    setError(null)
    if (n !== current) onApply(n)
  }
  return (
    <Row gap="xs" wrap>
      <Row as="label" gap="xs" wrap>
        <span className="text-xs text-on-surface-variant">Slow mode</span>
        <Select
          value={custom ? CUSTOM : String(current)}
          onChange={e => {
            if (e.target.value === CUSTOM) {
              setCustom(true)
              setText(current > 0 ? String(current) : '')
              return
            }
            setCustom(false)
            apply(Number(e.target.value))
          }}
          size="sm"
          place="min-w-0 max-w-full"
          named="outside"
        >
          {SLOWMODE_PRESETS.map(n => (
            <option key={n} value={n}>
              {slowLabel(n)}
            </option>
          ))}
          <option value={CUSTOM}>Custom</option>
        </Select>
      </Row>
      {custom && (
        <Row
          as="form"
          gap="xs"
          wrap
          onSubmit={e => {
            e.preventDefault()
            const n = customSeconds(text)
            if (n === null) setError(`Enter 1 to ${SLOWMODE_MAX} seconds`)
            else apply(n)
          }}
        >
          <TextField
            width={20}
            place="min-w-0 max-w-full"
            value={text}
            onChange={e => setText(e.target.value)}
            inputMode="numeric"
            placeholder="Seconds"
            label="Slow mode seconds"
            labelShown={false}
            title={`1 to ${SLOWMODE_MAX} seconds`}
            size="sm"
            fill={false}
          />
          <Button type="submit">Set</Button>
        </Row>
      )}
      {error && <p className="basis-full text-xs text-error">{error}</p>}
    </Row>
  )
}

// "Require roles to view/send": `send` false leaves the send restriction out (voice channels).
export function RestrictionToggles({
  nobody,
  value,
  onToggle,
  send = true,
}: {
  nobody: string
  value: Partial<Record<RestrictKey, boolean>>
  onToggle: (key: RestrictKey) => void
  send?: boolean
}) {
  return (
    <>
      {restrictionItems(nobody)
        .filter(r => r.key === 'restrict_view' || send)
        .map(r => (
          <CheckRow
            key={r.key}
            checked={!!value[r.key]}
            onChange={() => onToggle(r.key)}
            label={r.label}
            line={r.detail}
          />
        ))}
    </>
  )
}
