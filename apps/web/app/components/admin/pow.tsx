'use client'

import { useId, useState } from 'react'
import { ChevronDown, ChevronRight } from 'lucide-react'
import {
  changedValues,
  classEditor,
  GROUPS,
  hourTotals,
  powRow,
  workHint,
  type PowRow,
} from '../../lib/admin_pow'
import type { PowAdmin, PowStats } from '../../lib/api/gen'
import { ask, ops, sendTo } from '../../lib/asks'
import { useAccount } from '../../lib/client/react'
import { notAName } from '../../lib/names'
import { errorText, useStore } from '../../lib/store'
import { useMedia } from '../../lib/use_media'
import { Button, CheckRow, RadioRow, Slider, TextArea, TextField } from '../controls'
import { Grid, Row, Stack, Surface } from '../layout'
import { Loaded, useAccountSource, useAction, useRefreshOn } from '../loaded'
import { SettingNotes, SettingRow, SettingSwitch } from '../settings_fields'
import { PageGroups, PageRow } from '../settings_page'
import { FieldError } from '../ui'
import { NetworkCheck } from './network_check'
import { useConfigStore } from './config_state'
import { FileLock } from './source'

type Field = { value: string; disabled: boolean; change: (value: string) => void }

function ClassRates({ value, disabled, change }: Field) {
  const [invalid, setInvalid] = useState<Record<string, string | undefined>>({})
  const edit = classEditor(value)
  if (!edit) return <FieldError message="The server returned unreadable action classes." />
  return (
    <Stack gap="sm">
      {edit.rows.map(({ key, label, rate }) => (
        <Surface key={key} tone="base" radius="lg" pad="md" gap="xs">
          <Row align="center" justify="between" gap="sm" wrap>
            <h3 className="text-sm font-medium">{label}</h3>
            <TextField
              type="number"
              inputMode="numeric"
              maxWidth={24}
              grow={false}
              min={0}
              max={10000}
              required
              disabled={disabled}
              label={notAName(label + (key === 'bulk' ? ' multiplier' : ' cost'))}
              labelShown={false}
              value={invalid[key] ?? rate.cost}
              onChange={e => {
                const { value, validity, valueAsNumber } = e.currentTarget
                const pending = validity.valid ? undefined : value
                setInvalid(old => ({ ...old, [key]: pending }))
                if (validity.valid) change(edit.update(key, { cost: valueAsNumber }))
              }}
            />
          </Row>
          {key === 'bulk' && (
            <p className="text-xs text-on-surface-variant">
              Multiplies the units for each request.
            </p>
          )}
          {key === 'signin' && (
            <p className="text-xs text-on-surface-variant">
              Attempts per sign-in. Registration uses all remaining attempts.
            </p>
          )}
          <Grid cols={{ base: 1, sm: 2 }} gap="xs">
            {key !== 'create' && key !== 'upload' && (
              <CheckRow
                label="Without an account"
                checked={rate.guests}
                disabled={disabled}
                onChange={guests => change(edit.update(key, { guests }))}
              />
            )}
            {key !== 'media' && (
              <CheckRow
                label="Accounts"
                checked={rate.accounts}
                disabled={disabled}
                onChange={accounts => change(edit.update(key, { accounts }))}
              />
            )}
          </Grid>
        </Surface>
      ))}
    </Stack>
  )
}

function Editor({ row, start, ...field }: Field & { row: PowRow; start: PowAdmin['start'] }) {
  const { value, disabled, change } = field
  const id = useId()
  switch (row.kind) {
    case 'choice':
      return (
        <SettingRow
          title={row.label}
          line={row.line}
          rows={
            <Stack role="radiogroup" aria-label={row.label} gap="none">
              {row.options.map(option => (
                <RadioRow
                  key={option.value}
                  name={id}
                  label={option.label}
                  line={option.line}
                  checked={value === option.value}
                  disabled={disabled}
                  onChange={() => change(option.value)}
                />
              ))}
            </Stack>
          }
          notes={<p className="text-xs text-on-surface-variant">{row.note}</p>}
        />
      )
    case 'switch':
      return (
        <SettingSwitch
          label={notAName(row.label)}
          hint={notAName(row.line)}
          value={value === 'on'}
          onChange={v => change(v ? 'on' : 'off')}
          disabled={disabled}
        />
      )
    case 'text':
      if (row.key === 'pow_classes')
        return (
          <SettingNotes>
            <p className="text-sm">{row.line}</p>
            <ClassRates {...field} />
          </SettingNotes>
        )
      return (
        <SettingRow
          title={row.label}
          line={row.line}
          htmlFor={id}
          control={
            <TextArea
              id={id}
              named="outside"
              value={value}
              rows={2}
              maxLength={row.max}
              placeholder={row.placeholder}
              disabled={disabled}
              onChange={e => change(e.target.value)}
            />
          }
        />
      )
    case 'number': {
      const strength = row.key.startsWith('pow_work_')
      const max = strength ? Math.min(start.ceiling, row.max) : row.max
      const work = Math.max(row.min, Math.min(max, Number(value) || row.min))
      const exact = (
        <TextField
          type="number"
          inputMode="numeric"
          label={notAName(row.label + ' in ' + row.unit)}
          labelShown={false}
          maxWidth={40}
          grow={false}
          min={row.min}
          max={max}
          required
          disabled={disabled}
          value={value}
          onChange={e => change(e.target.value)}
        />
      )
      if (!strength)
        return (
          <SettingRow
            title={row.label}
            line={row.line}
            end={exact}
            notes={
              <span className="text-xs text-on-surface-variant">
                {row.min.toLocaleString()}–{row.max.toLocaleString()} {row.unit}
              </span>
            }
          />
        )
      return (
        <SettingNotes>
          <Slider
            label={notAName(row.label)}
            shown={work.toLocaleString() + ' tries'}
            hint={notAName(row.line)}
            value={Math.log2(work)}
            min={Math.log2(row.min)}
            max={Math.ceil(Math.log2(max))}
            step={1}
            disabled={disabled}
            onChange={v => change(String(Math.min(max, 2 ** v)))}
          />
          <Row align="center" gap="sm" wrap>
            {exact}
            <span className="text-xs text-on-surface-variant">
              Up to {max.toLocaleString()} tries
            </span>
          </Row>
          <p className="text-xs text-on-surface-variant">{workHint(work, start.slow_rate)}</p>
        </SettingNotes>
      )
    }
  }
}

type EditProps = { saved: PowAdmin; save: (body: Record<string, string>) => Promise<void> }

function Group({ saved, save, group }: EditProps & { group: (typeof GROUPS)[number] }) {
  const config = useConfigStore(s => s.config)
  const small = useMedia('(max-width: 767px)')
  const target = useStore(s => s.adminPage?.row)
  const selected = target && group.keys.includes(target) ? target : null
  const [focus, setFocus] = useState(selected)
  const [open, setOpen] = useState(group === GROUPS[0] || !!selected)
  if (focus !== selected) {
    setFocus(selected)
    if (selected) setOpen(true)
  }
  const [draft, setDraft] = useState<Record<string, string>>({})
  const [reset, setReset] = useState(0)
  const action = useAction()
  const changes = changedValues(saved, draft)
  const dirty = Object.keys(changes).length > 0
  const expanded = !small || open
  const submit = () =>
    action.run(
      async () => {
        await save(changes)
        setDraft({})
      },
      { text: errorText }
    )
  const content = (
    <form
      onSubmit={e => {
        e.preventDefault()
        if (dirty) void submit()
      }}
    >
      <Stack gap="sm">
        {group.keys.map(key => {
          const row = powRow(key)
          if (!row || !(key in saved.values)) return null
          const file = config?.controls.some(c => c.key === key && c.source === 'file')
          const pinned = file || saved.pinned.includes(key)
          return (
            <PageRow key={key} id={key}>
              <Editor
                key={reset}
                row={row}
                start={saved.start}
                disabled={pinned || action.busy}
                value={pinned ? saved.values[key] : (draft[key] ?? saved.values[key])}
                change={v => {
                  setDraft(old => ({ ...old, [key]: v }))
                  action.fail(null)
                }}
              />
              {pinned && (
                <SettingNotes>
                  <p className="text-xs text-on-surface-variant">
                    {file ? (
                      <FileLock />
                    ) : (
                      <>
                        Set in the server config (<code>{row.env}</code>)
                      </>
                    )}
                  </p>
                </SettingNotes>
              )}
            </PageRow>
          )
        })}
        {dirty && (
          <SettingNotes>
            <FieldError message={action.error} />
            <Row gap="sm" justify="end" wrap>
              <Button
                disabled={action.busy}
                onClick={() => {
                  setDraft({})
                  setReset(n => n + 1)
                  action.fail(null)
                }}
              >
                Cancel
              </Button>
              <Button
                type="submit"
                variant="filled"
                busy={action.busy}
                label={notAName('Save ' + group.label)}
              >
                Save
              </Button>
            </Row>
          </SettingNotes>
        )}
      </Stack>
    </form>
  )
  if (!small) return <PageGroups groups={[{ label: group.label, body: content }]} />
  return (
    <Surface tone="base" radius="lg" pad="sm" gap="sm">
      <Button
        align="start"
        aria-expanded={expanded}
        icon={expanded ? ChevronDown : ChevronRight}
        onClick={() => setOpen(!expanded)}
      >
        {group.label}
        {dirty ? ' •' : ''}
      </Button>
      {expanded && content}
    </Surface>
  )
}

export function PowEditor(props: EditProps) {
  return (
    <Stack gap="lg">
      <SettingNotes>
        <p className="text-sm">
          Proof of work is {props.saved.values.pow === 'on' ? 'on' : 'off'}. Change the proof of
          work and page check switches in Features.
        </p>
      </SettingNotes>
      {GROUPS.map(group => (
        <Group key={group.label} {...props} group={group} />
      ))}
    </Stack>
  )
}

export function LastHour({ stats }: { stats: PowStats }) {
  return (
    <Stack gap="sm">
      {stats.scope === 'copy' && (
        <p className="text-xs text-on-surface-variant">Counts from this server process only.</p>
      )}
      <Grid cols={{ base: 2, md: 3 }} gap="sm">
        {hourTotals(stats).map(([name, value]) => (
          <Surface key={name} tone="base" radius="lg" pad="md" gap="2xs">
            <span className="text-xs text-on-surface-variant">{name}</span>
            <span className="text-sm font-medium tabular-nums">{value}</span>
          </Surface>
        ))}
      </Grid>
    </Stack>
  )
}

export function PowSection() {
  const account = useAccount()
  const askConfirm = useStore(s => s.askConfirm)
  const rotate = useAction()
  const [load, source] = useAccountSource(() => ask.call(ops.admin_pow, {}), [])
  const [stats, counters] = useAccountSource(() => ask.call(ops.admin_pow_stats, {}), [], {
    everyMs: 60_000,
  })
  useRefreshOn(source, { front: true })
  useRefreshOn(counters, { front: true })
  const save = async (body: Record<string, string>) => {
    const updated = await sendTo(account, ask.call(ops.admin_pow_patch, { body }))
    source.change(() => updated)
    source.refresh()
  }
  const end = () =>
    askConfirm({
      title: 'End all trust tokens?',
      body: 'Every app will need to solve again. Other server copies may take up to a minute to apply this change.',
      confirm: 'End all tokens',
      action: () =>
        void rotate.run(
          async () => {
            await sendTo(account, ask.call(ops.admin_pow_rotate, {}))
            source.refresh()
          },
          { text: errorText }
        ),
    })
  return (
    <Stack gap="xl">
      <Loaded load={load} what="proof of work settings">
        {saved => <PowEditor saved={saved} save={save} />}
      </Loaded>
      <PageGroups
        groups={[
          {
            label: 'Last hour',
            body: (
              <PageRow id="pow_stats">
                <SettingNotes>
                  <Loaded load={stats} what="proof of work statistics">
                    {data => <LastHour stats={data} />}
                  </Loaded>
                </SettingNotes>
              </PageRow>
            ),
          },
          {
            label: 'Network check',
            body: (
              <PageRow id="network_check">
                <NetworkCheck />
              </PageRow>
            ),
          },
          {
            label: 'Trust keys',
            body: (
              <PageRow id="pow_rotate">
                <SettingNotes>
                  <Loaded load={load} what="trust keys">
                    {saved => (
                      <p className="text-sm text-on-surface-variant">
                        {saved.keys.length} {saved.keys.length === 1 ? 'key' : 'keys'} · Rotation
                        every {saved.start.key_days} days
                      </p>
                    )}
                  </Loaded>
                  <Row gap="sm" wrap>
                    <Button variant="danger" onClick={end} busy={rotate.busy}>
                      End all trust tokens
                    </Button>
                  </Row>
                  <FieldError message={rotate.error} />
                </SettingNotes>
              </PageRow>
            ),
          },
        ]}
      />
    </Stack>
  )
}
