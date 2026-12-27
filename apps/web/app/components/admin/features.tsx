'use client'
import { siteDefaults } from '../../lib/policy'
import { Covered } from '../covered'
import { NameInput } from '../name'

import { useId, useState, type ReactNode } from 'react'
import { X } from 'lucide-react'
import { securityControl } from '../../lib/admin/security'
import { isSocialControl } from '../../lib/admin/social'
import { controlOf, locked, saveWarning, shownValue } from '../../lib/admin_config'
import {
  ADMIN_GROUPS,
  applicationControl,
  groupRows,
  registrationOptions,
  rowsUnder,
  settingOf,
  type AdminRow,
  type RowOption,
} from '../../lib/admin_rows'
import {
  P2P_KEYS,
  addCodePattern,
  addCreator,
  listOf,
  p2pAll,
  removeEntry,
} from '../../lib/admin_servers'
import {
  PROFANITY_TARGETS,
  profanityTargetLocked,
  profanityTargetOn,
  strictFileNamesLocked,
} from '../../lib/rules'
import { errorText, useStore } from '../../lib/store'
import { ask, ops, sendTo } from '../../lib/asks'
import { useAccount } from '../../lib/client/react'
import type { SiteSettings, SiteSettingsPatch } from '../../lib/types'
import { PageGroups, PageRow } from '../settings_page'
import { SettingNotes, SettingRow, SettingSwitch } from '../settings_fields'
import { Button, CheckRow, IconButton, RadioRow, TextField } from '../controls'
import { Grid, Row, Stack, Surface } from '../layout'
import { Chips, FieldError, fieldCls } from '../ui'
import { ConfigTrouble, useConfigStore, useControl, usePinned } from './config_state'
import { SourceNote } from './source'
import { ServerPolicies } from './fed_policies'
import { notAName } from '../../lib/names'

type ChoiceRow = Extract<AdminRow, { kind: 'choice' }>
type NumberRow = Extract<AdminRow, { kind: 'number' }>
type SwitchRow = Extract<AdminRow, { kind: 'switch' }>

const patchOf = (key: string, value: unknown) => ({ [key]: value }) as SiteSettingsPatch

// A line under a switch, inset like the switch's own text.
function Note({ children }: { children: ReactNode }) {
  return (
    <SettingNotes>
      <p className="text-xs text-on-surface-variant">{children}</p>
    </SettingNotes>
  )
}

function Line({ children }: { children: ReactNode }) {
  return <p className="text-xs break-words text-on-surface-variant">{children}</p>
}

const optionsOf = (row: ChoiceRow, settings: SiteSettings, providers: boolean): RowOption[] =>
  row.key === 'registration' ? registrationOptions(settings.registration, providers) : row.options

// Discovery advertises the protocol only for a configured public HTTPS address.
// The browser's own URL can be HTTPS even when PUBLIC_URL is unset.
const useFederationInactive = (row: AdminRow) =>
  useStore(s => {
    if (row.key !== 'fed' && row.under !== 'fed') return false
    const { instance } = s
    if (!instance || !('fed' in instance) || !instance.fed) return true
    return row.under === 'fed' && !siteDefaults(s).fed
  })

function ChoiceControl({ row }: { row: ChoiceRow }) {
  const settings = useStore(siteDefaults)
  const updateSettings = useStore(s => s.updateSettings)
  const name = useId()
  const pinned = usePinned(row.key)
  const inactive = useFederationInactive(row)
  const value = String(settingOf(settings, row.key) ?? '')
  const providers = useStore(s => !!s.instance?.auth?.providers.length)
  const openAdmin = useStore(s => s.openAdmin)
  const options = optionsOf(row, settings, providers)
  const set = (v: string) => void updateSettings(patchOf(row.key, v))
  const note = row.note ? <Line>{row.note}</Line> : undefined
  if (row.list)
    return (
      <SettingRow
        title={row.label}
        line={row.line}
        rows={
          <Stack role="radiogroup" aria-label={row.label} gap="none">
            {options.map(o => (
              <RadioRow
                key={o.value}
                name={name}
                checked={value === o.value}
                disabled={pinned || inactive}
                onChange={() => set(o.value)}
                label={o.label}
                line={o.line}
              />
            ))}
          </Stack>
        }
        notes={
          row.key === 'registration' ? (
            <Stack gap="xs">
              {note}
              <Button place="self-start" onClick={() => openAdmin('registration_codes')}>
                Manage registration codes
              </Button>
            </Stack>
          ) : (
            note
          )
        }
      />
    )
  return (
    <SettingRow
      title={row.label}
      line={row.line}
      control={
        <Chips
          label={row.label}
          value={value}
          options={options}
          onChange={set}
          disabled={pinned || inactive}
        />
      }
      notes={
        <>
          <Line>{options.find(o => o.value === value)?.line}</Line>
          {note}
        </>
      }
    />
  )
}

function NumberControl({ row }: { row: NumberRow }) {
  const privateControl = useControl(row.key)
  const stored = useStore(s =>
    Number(settingOf(siteDefaults(s), row.key) ?? privateControl?.value ?? 0)
  )
  const updateSettings = useStore(s => s.updateSettings)
  const askConfirm = useStore(s => s.askConfirm)
  const [text, setText] = useState(String(stored))
  const [seen, setSeen] = useState(stored)
  const [error, setError] = useState<string | null>(null)
  const pinned = usePinned(row.key)
  const id = useId()
  if (seen !== stored) {
    setSeen(stored)
    setText(String(stored))
  }
  const value = Number(text)
  const valid =
    text.trim() !== '' && Number.isInteger(value) && value >= row.min && value <= row.max
  return (
    <form
      onSubmit={e => {
        e.preventDefault()
        if (!valid) return setError(`Enter ${row.min} to ${row.max} ${row.unit}.`)
        setError(null)
        const save = () => void updateSettings(patchOf(row.key, value))
        const warning = saveWarning(row.key, String(stored), String(value))
        if (warning === null) return save()
        askConfirm({ title: 'Lower the Limit', body: warning, confirm: 'Save', action: save })
      }}
    >
      <SettingRow
        title={row.label}
        line={row.line}
        htmlFor={id}
        control={
          <Row as="span" gap="sm">
            <TextField
              maxWidth={24}
              grow={false}
              id={id}
              type="number"
              inputMode="numeric"
              min={row.min}
              max={row.max}
              value={text}
              disabled={pinned}
              onChange={e => setText(e.target.value)}
              named="outside"
            />
            <span className="text-sm text-on-surface-variant">{row.unit}</span>
            <Button
              type="submit"
              variant="filled"
              size="md"
              disabled={pinned || !valid || value === stored}
            >
              Save
            </Button>
          </Row>
        }
        notes={<FieldError message={error} />}
      />
    </form>
  )
}

function TargetChecks({ row }: { row: AdminRow }) {
  const settings = useStore(siteDefaults)
  const updateSettings = useStore(s => s.updateSettings)
  const pinned = usePinned(row.key)
  return (
    <SettingNotes>
      <fieldset
        aria-label={row.label}
        className={settings.profanity_filter ? undefined : 'opacity-60'}
      >
        <Surface tone="base" radius="lg" pad="2xs">
          <Grid cols={2} gap="none">
            {PROFANITY_TARGETS.map(({ key, label }) => (
              <CheckRow
                key={key}
                title={label}
                checked={profanityTargetOn(settings, key)}
                disabled={pinned || profanityTargetLocked(settings, key)}
                onChange={on => void updateSettings({ profanity_targets: { [key]: on } })}
                label={label}
              />
            ))}
          </Grid>
        </Surface>
      </fieldset>
    </SettingNotes>
  )
}

function SwitchControl({ row }: { row: SwitchRow }) {
  const account = useAccount()
  const askConfirm = useStore(s => s.askConfirm)
  const [checking, setChecking] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const settings = useStore(siteDefaults)
  const updateSettings = useStore(s => s.updateSettings)
  const pinned = usePinned(row.key)
  const inactive = useFederationInactive(row)
  const privateControl = useControl(row.key)
  // Compatibility defaults on older instances do not imply a writable site switch.
  const unavailable = isSocialControl(row.key) && !privateControl
  const on = (settingOf(settings, row.key) ?? privateControl?.value === 'on') === true
  const toggle = async (value: boolean) => {
    const save = () => void updateSettings(patchOf(row.key, value))
    const warning = saveWarning(row.key, on ? 'on' : 'off', value ? 'on' : 'off')
    if (warning) {
      const mark = account.lifetime.sessionMark()
      return askConfirm({
        title: `Enable ${row.label}?`,
        body: warning,
        confirm: 'Enable',
        action: () => {
          const control = controlOf(account.adminConfig.getState().config, row.key)
          if (mark === account.lifetime.sessionMark() && control && !locked(control)) save()
        },
      })
    }
    if (row.key !== 'server_onboarding' || value) return save()
    setError(null)
    setChecking(true)
    try {
      const { pending, held, rules_locked } = await sendTo(account, ask.call(ops.gated_counts, {}))
      askConfirm({
        title: 'Turn off server onboarding?',
        body: `Across all servers, ${pending} pending ${pending === 1 ? 'member' : 'members'} will be let in and ${rules_locked} ${rules_locked === 1 ? 'rules lock' : 'rules locks'} will be lifted until onboarding is turned back on. ${held} ${held === 1 ? 'member will stay on hold' : 'members will stay on hold'}. All setups will be kept.`,
        confirm: 'Turn off',
        action: save,
      })
    } catch (e) {
      setError(errorText(e))
    } finally {
      setChecking(false)
    }
  }
  const textOnly =
    row.key === 'p2p_attachments' && !settings.asset_uploads && !settings.p2p_attachments
  return (
    <>
      <SettingSwitch
        label={notAName(row.label)}
        hint={notAName(
          row.key === 'social_ranking' && on
            ? row.line + ' Chronological order is the default.'
            : row.line
        )}
        value={on}
        disabled={
          checking ||
          pinned ||
          unavailable ||
          inactive ||
          (row.key === 'profanity_strict_file_names' && strictFileNamesLocked(settings))
        }
        onChange={v => void toggle(v)}
      />
      {error && <FieldError message={error} />}
      {row.key === 'fed' && inactive && (
        <Note>Other instances need a public HTTPS address (PUBLIC_URL).</Note>
      )}
      {!inactive && !on && row.off && <Note>Off: {row.off}</Note>}
      {textOnly && <Note>Text only: no attachments, in P2P conversations too.</Note>}
    </>
  )
}

// A list of usernames and server:role entries, which only the config view carries.
function NamesControl({ row }: { row: AdminRow }) {
  const codes = row.key === 'vanity_codes_blocked'
  const control = useControl(row.key)
  const updateSettings = useStore(s => s.updateSettings)
  const [text, setText] = useState('')
  const [error, setError] = useState<string | null>(null)
  const pinned = locked(control)
  const list = listOf(control?.value)
  const save = (next: string[]) => {
    setError(null)
    void updateSettings(patchOf(row.key, next))
  }
  return (
    <SettingRow
      title={row.label}
      line={row.line}
      control={
        control === null ? (
          <Line>Loading</Line>
        ) : (
          <Stack gap="sm">
            {list.length === 0 ? (
              <Line>{codes ? 'No codes are blocked.' : 'Nobody is on the list.'}</Line>
            ) : (
              <Row as="ul" gap="xs" wrap>
                {list.map((entry, i) => (
                  <Surface
                    key={entry}
                    as="li"
                    row
                    pad="md"
                    inset="sides"
                    gap="2xs"
                    tone="plain"
                    radius="full"
                    border
                    text="sm"
                    place="max-w-full min-w-0"
                  >
                    <Covered what="value" look="min-w-0 break-all">
                      {entry}
                    </Covered>
                    <IconButton
                      icon={X}
                      label="Remove from the list"
                      size="sm"
                      data-icon-only
                      disabled={pinned}
                      onClick={() => save(removeEntry(list, i))}
                    />
                  </Surface>
                ))}
              </Row>
            )}
            <Row
              as="form"
              gap="sm"
              onSubmit={e => {
                e.preventDefault()
                const edit = codes ? addCodePattern(list, text) : addCreator(list, text)
                setError(edit.error)
                if (edit.error !== null) return
                setText('')
                save(edit.list)
              }}
            >
              <NameInput
                value={text}
                disabled={pinned}
                onChange={e => {
                  setError(null)
                  setText(e.target.value)
                }}
                placeholder={codes ? 'Code or prefix*' : 'Username or server:role'}
                aria-label={codes ? 'Add a blocked invite code' : 'Add a person or role'}
                className={`${fieldCls} disabled:opacity-50`}
              />
              <Button type="submit" disabled={pinned} place="shrink-0">
                Add
              </Button>
            </Row>
          </Stack>
        )
      }
      notes={<FieldError message={error} />}
    />
  )
}

type LinkRow = Extract<AdminRow, { kind: 'link' }>

function LinkControl({ row }: { row: LinkRow }) {
  const openAdmin = useStore(s => s.openAdmin)
  return (
    <SettingRow
      title={row.label}
      line={row.line}
      end={
        <Button onClick={() => openAdmin(row.to, null, row.key)} place="shrink-0">
          {row.action}
        </Button>
      }
    />
  )
}

function InfoControl({ row }: { row: AdminRow }) {
  const control = useControl(row.key)
  return (
    <SettingRow
      title={row.label}
      line={row.line}
      notes={control && <Line>Now: {shownValue(control.value)}</Line>}
    />
  )
}

// Peer-to-peer, P2P attachments and P2P backups in one change.
function P2pAll() {
  const settings = useStore(siteDefaults)
  const updateSettings = useStore(s => s.updateSettings)
  const askConfirm = useStore(s => s.askConfirm)
  const pinned = useConfigStore(s => P2P_KEYS.some(k => locked(controlOf(s.config, k))))
  const { label, patch } = p2pAll(settings)
  return (
    <PageRow id="p2p_all">
      <SettingRow
        title="All of P2P"
        line="Peer-to-peer, P2P attachments and P2P backups in one change."
        end={
          <Button
            disabled={pinned}
            onClick={() =>
              askConfirm({
                title: patch.p2p ? 'Turn On All P2P' : 'Turn Off All P2P',
                body: patch.p2p
                  ? 'Turn on Peer-to-peer, P2P attachments and P2P backups?'
                  : 'Turn off Peer-to-peer, P2P attachments and P2P backups? The app hides P2P and stops P2P signaling. Data stays on devices.',
                confirm: patch.p2p ? 'Turn on' : 'Turn off',
                action: () => void updateSettings(patch),
              })
            }
            place="shrink-0"
          >
            {label}
          </Button>
        }
      />
    </PageRow>
  )
}

function SiteTextControl({ row }: { row: Extract<AdminRow, { kind: 'text' }> }) {
  const control = useControl(row.key)
  const save = useStore(s => s.updateSettings)
  const [draft, setDraft] = useState<string | null>(null)
  const id = useId()
  const off = !control || locked(control)
  return (
    <form
      onSubmit={e => {
        e.preventDefault()
        if (draft !== null) void save(patchOf(row.key, draft)).then(() => setDraft(null))
      }}
    >
      <SettingRow
        title={row.label}
        line={row.line}
        htmlFor={id}
        control={
          <Row gap="sm">
            <TextField
              id={id}
              named="outside"
              value={draft ?? control?.value ?? ''}
              placeholder={row.placeholder}
              minLength={row.min}
              maxLength={row.max}
              onChange={e => setDraft(e.target.value)}
              disabled={off}
            />
            <Button type="submit" disabled={off || draft === null} place="shrink-0">
              Save
            </Button>
          </Row>
        }
      />
    </form>
  )
}

function RowControl({ row }: { row: AdminRow }) {
  switch (row.kind) {
    case 'switch':
      return <SwitchControl row={row} />
    case 'choice':
      return <ChoiceControl row={row} />
    case 'number':
      return <NumberControl row={row} />
    case 'text':
      return <SiteTextControl row={row} />
    case 'targets':
      return <TargetChecks row={row} />
    case 'names':
      return <NamesControl row={row} />
    case 'link':
      return <LinkControl row={row} />
    case 'info':
      return <InfoControl row={row} />
  }
}

// A feature and the controls that belong to it share the same source annotations in both sections.
export function ControlRows({ row, repair = false }: { row: AdminRow; repair?: boolean }) {
  return (
    <>
      {[row, ...rowsUnder(row.key)]
        .filter(r => !repair || r.key.startsWith('protection_'))
        .map(r => (
          <PageRow key={r.key} id={r.key}>
            <RowControl row={r} />
            <SourceNote row={r} />
            {r.key === 'fed_servers_in' && <ServerPolicies service="servers.in" />}
            {r.key === 'fed_servers_out' && <ServerPolicies service="servers.out" />}
            {r.key === 'fed_servers_hold' && <ServerPolicies service="servers.hold" />}
          </PageRow>
        ))}
    </>
  )
}

// Every switch and choice of the instance, in groups.
export function FeaturesSection() {
  const signOn = useConfigStore(s => s.config?.sso_rules_enabled === true)
  return (
    <Stack gap="xl">
      <ConfigTrouble />
      <PageGroups
        groups={ADMIN_GROUPS.map(group => {
          const rows = groupRows(group).filter(
            row =>
              !securityControl(row) &&
              !applicationControl(row) &&
              (row.kind !== 'link' || row.to !== 'profiles' || signOn)
          )
          return (
            rows.length > 0 && {
              label: group,
              body: (
                <>
                  {group === 'P2P' && <P2pAll />}
                  {rows.map(row => (
                    <ControlRows key={row.key} row={row} />
                  ))}
                </>
              ),
            }
          )
        })}
      />
    </Stack>
  )
}
