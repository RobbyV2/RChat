import { useId, useState } from 'react'
import {
  allowedChoices,
  dmShortcuts,
  limitRange,
  matchesOption,
  optionLock,
  optionText,
  optionTitle,
  type AccessOption,
  type Values,
} from '../../lib/admin/access'
import { isSocialControl, socialNote } from '../../lib/admin/social'
import { notAName } from '../../lib/label'
import { Button, CheckRow, Select, TextField } from '../controls'
import { Grid, Row, Stack } from '../layout'
import { useControl } from './config_state'

function display(option: AccessOption, value: unknown) {
  if (option.class === 'floor') return value ? 'Required' : 'Not required'
  return option.zero_unlimited && value === 0 ? 'Unlimited' : optionText(value)
}

export function PolicyOptions({
  options,
  values,
  change,
  editingDefault = false,
  inherited = {},
  disabled = false,
}: {
  options: AccessOption[]
  values: Values
  change: (values: Values) => void
  editingDefault?: boolean
  inherited?: Values
  disabled?: boolean
}) {
  const [query, setQuery] = useState('')
  const [changedOnly, setChangedOnly] = useState(false)
  const [socialOnly, setSocialOnly] = useState(false)
  const hasSocial = options.some(o => isSocialControl(o.key))
  const filterSocial = hasSocial && socialOnly
  const noteId = useId()
  const twoFactor = useControl('two_factor')?.value
  const totpScope = useControl('protection_totp')?.value
  const backupScope = useControl('protection_backup_phrase')?.value
  const baseOf = (o: AccessOption) =>
    inherited[o.key] ?? (editingDefault ? o.site_value : o.default_value)
  const matching = options.filter(option => {
    if (filterSocial && !isSocialControl(option.key)) return false
    if (
      changedOnly &&
      (!Object.hasOwn(values, option.key) || values[option.key] === baseOf(option))
    )
      return false
    return matchesOption(option, query)
  })
  const set = (key: string, value: unknown) => {
    const next = { ...values }
    if (value == null || value === '') delete next[key]
    else next[key] = value
    change(next)
  }
  const backup = options.find(o => o.key === 'backup_phrase')
  const backupOff = backup && (values.backup_phrase ?? baseOf(backup)) === false
  const shortcuts = filterSocial ? [] : dmShortcuts(options, values, inherited, editingDefault)
  return (
    <Stack gap="md">
      <Row gap="sm" wrap align="end">
        <Stack gap="xs" place="min-w-0 grow basis-48">
          <TextField
            type="search"
            label="Find a setting"
            value={query}
            onChange={e => setQuery(e.target.value)}
          />
        </Stack>
        <CheckRow
          label="Show changed only"
          checked={changedOnly}
          onChange={setChangedOnly}
          place="w-fit"
        />
        {hasSocial && (
          <CheckRow
            label="Posts and feeds only"
            checked={socialOnly}
            onChange={setSocialOnly}
            place="w-fit"
          />
        )}
      </Row>
      {shortcuts.length > 0 && (
        <Row gap="sm" wrap>
          {shortcuts.map(o => (
            <Button key={o.key} onClick={() => set(o.key, false)} disabled={disabled}>
              Also turn off {o.key === 'p2p' ? 'P2P' : 'Letters'}
            </Button>
          ))}
        </Row>
      )}
      {!matching.length && <p className="text-sm text-on-surface-variant">No settings to show.</p>}
      <Grid cols={{ base: 1, sm: 2 }} gap="md" align="start">
        {matching.map(option => {
          const key = option.key
          const label = notAName(optionTitle(key))
          const note = socialNote(key)
          const reason = optionLock(option, editingDefault)
          const base = baseOf(option)
          const value = reason ? option.site_value : values[key]
          const source =
            key in inherited
              ? 'Profile'
              : option.kind === 'number'
                ? 'Server limit'
                : editingDefault
                  ? 'Instance'
                  : 'Default'
          const inheritedText = source + ' (' + display(option, base) + ')'
          const off =
            key === 'require_backup_phrase' && backupOff
              ? 'Backup phrases are off for these accounts.'
              : key === 'require_totp' && twoFactor === 'off'
                ? 'Two-factor authentication is off site-wide.'
                : null
          const admins =
            (key === 'require_totp' && totpScope === 'admins') ||
            (key === 'require_backup_phrase' && backupScope === 'admins')
          const choices = option.kind === 'choice' ? allowedChoices(option) : ['true', 'false']
          const choose = (v: string) =>
            set(key, !v ? null : option.kind === 'boolean' ? v === 'true' : v)
          return (
            <Stack key={key} gap="2xs" place="min-w-0" data-profile-option={key}>
              {option.kind === 'number' ? (
                <TextField
                  type="number"
                  label={label}
                  {...limitRange(option)}
                  disabled={disabled || !!reason}
                  value={typeof value === 'number' ? value : ''}
                  placeholder={notAName(inheritedText)}
                  onChange={e => set(key, e.target.value === '' ? null : Number(e.target.value))}
                />
              ) : (
                <Select
                  label={label}
                  aria-describedby={note ? noteId + key : undefined}
                  disabled={disabled || !!reason}
                  value={value == null ? '' : String(value)}
                  onChange={e => choose(e.target.value)}
                >
                  <option value="">{inheritedText}</option>
                  {choices.map(v => (
                    <option key={v} value={v} disabled={v === 'true' && !!off}>
                      {display(option, option.kind === 'boolean' ? v === 'true' : v)}
                    </option>
                  ))}
                </Select>
              )}
              {note && (
                <span id={noteId + key} className="text-xs text-on-surface-variant">
                  {note}
                </span>
              )}
              {reason && <span className="text-xs text-on-surface-variant">{reason}</span>}
              {off && (
                <span className="text-xs text-on-surface-variant">Can't be required. {off}</span>
              )}
              {admins && (
                <span className="text-xs text-on-surface-variant">
                  Required for all site admins.
                </span>
              )}
            </Stack>
          )
        })}
      </Grid>
    </Stack>
  )
}
