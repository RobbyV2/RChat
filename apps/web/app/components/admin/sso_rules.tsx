'use client'

import { ArrowDown, ArrowUp, Plus, Trash2 } from 'lucide-react'
import { useRef, useState } from 'react'
import { ask, ops, sendTo } from '../../lib/asks'
import { locked } from '../../lib/admin_config'
import { adminRow } from '../../lib/admin_rows'
import {
  moveRule,
  profileChoice,
  signOnChanges,
  unmatchedChoices,
  type SignOnSettings,
} from '../../lib/admin/sso_rules'
import { useAccount } from '../../lib/client/react'
import { handleName } from '../../lib/names'
import { Button, IconButton } from '../controls'
import { Covered } from '../covered'
import { Row, Stack, Surface } from '../layout'
import { Loaded, useAccountSource, useAction, useRefreshOn, useRefreshWhen } from '../loaded'
import { Name, NameInput, NameSelect } from '../name'
import { PageRow } from '../settings_page'
import { useConfirmation } from '../sso/use_confirmation'
import { FieldError } from '../ui'
import { loadConfig, useConfigStore, useControl } from './config_state'
import { FileLock, SourceNote } from './source'

const groupsKey = 'sso_group_profiles'
const unmatchedKey = 'sso_unmatched'

function ProfileChoice({
  profiles,
  value,
  change,
  disabled,
  fallback = false,
}: {
  profiles: SignOnSettings['profiles']
  value: string
  change: (value: string) => void
  disabled: boolean
  fallback?: boolean
}) {
  const refuse = fallback && value === 'refuse'
  const options = fallback ? unmatchedChoices(profiles) : profiles
  const selected = refuse ? undefined : profileChoice(options, value)
  return (
    <Stack as="label" gap="xs" text="sm" place="min-w-0 flex-1">
      {fallback ? 'When no group matches' : 'Access profile'}
      <NameSelect
        required
        disabled={disabled}
        value={selected?.key ?? value}
        onChange={e => change(e.target.value)}
      >
        {fallback && <option value="refuse">Refuse sign-in</option>}
        {!refuse && !selected && (
          <option value={value} disabled>
            {value ? value + ' (unavailable)' : 'Choose a profile'}
          </option>
        )}
        {options.map(p => (
          <option key={p.key} value={p.key}>
            {p.name}
          </option>
        ))}
      </NameSelect>
    </Stack>
  )
}

const entries = (data: SignOnSettings) => data.group_profiles.map((r, id) => ({ ...r, id }))

export function SignOnEditor({
  data,
  saved,
  refresh,
}: {
  data: SignOnSettings
  saved: (value: SignOnSettings) => void
  refresh?: () => void
}) {
  const account = useAccount()
  const current = useConfirmation()
  const { busy, error, run } = useAction()
  const groups = useControl(groupsKey)
  const fallback = useControl(unmatchedKey)
  const groupsLocked = !groups || locked(groups)
  const fallbackLocked = !fallback || locked(fallback)
  const [draft, setDraft] = useState<ReturnType<typeof entries> | null>(null)
  const nextId = useRef(0)
  const [choice, setChoice] = useState<string | null>(null)
  const [notice, setNotice] = useState(false)
  const rules = (!groupsLocked && draft) || entries(data)
  const unmatched = (!fallbackLocked && choice) || data.unmatched
  const { dirty, invalid, body } = signOnChanges(
    data,
    rules,
    unmatched,
    groupsLocked,
    fallbackLocked
  )
  const groupsRow = adminRow(groupsKey)
  const fallbackRow = adminRow(unmatchedKey)
  const pinned = data.pinned_profiles ?? []
  const reset = () => {
    setDraft(null)
    setChoice(null)
  }
  const save = () => {
    if (!dirty || invalid || !current()) return
    void run(async () => {
      const value = await sendTo(account, ask.call(ops.admin_sso_rules_update, { body }))
      if (!current()) return
      saved(value)
      reset()
      setNotice(true)
      loadConfig(account)
    })
  }
  if (!data.enabled) return null
  return (
    <Surface pad="md" gap="md" radius="lg">
      <Stack
        as="form"
        gap="md"
        onSubmit={e => {
          e.preventDefault()
          save()
        }}
      >
        <PageRow id={groupsKey}>
          <Stack gap="sm">
            <Row gap="sm" justify="between" wrap>
              <h3 className="font-medium">Sign-on rules</h3>
              {refresh && (
                <Button disabled={busy || dirty} onClick={refresh}>
                  Refresh
                </Button>
              )}
            </Row>
            <p className="text-sm text-on-surface-variant">
              The first matching group sets the access profile. Enter the exact group name or SCIM
              external ID, including capitals and spaces. Profiles set by an admin or the config
              file stay in place.
            </p>
            {groupsRow && <SourceNote row={groupsRow} flush />}
            {rules.length > 0 ? (
              <Stack as="ol" gap="sm" aria-label="Group rules in priority order">
                {rules.map((rule, index) => {
                  const change = (field: 'group' | 'profile', value: string) =>
                    setDraft(rules.map(r => (r.id === rule.id ? { ...r, [field]: value } : r)))
                  return (
                    <Surface key={rule.id} as="li" tone="base" pad="sm" gap="xs" radius="lg">
                      <Row gap="xs" justify="between" wrap>
                        <span className="text-sm font-medium">Rule {index + 1}</span>
                        {!groupsLocked && (
                          <Row gap="2xs">
                            <IconButton
                              label="Move rule up"
                              icon={ArrowUp}
                              disabled={busy || index === 0}
                              onClick={() => setDraft(moveRule(rules, index, -1))}
                            />
                            <IconButton
                              label="Move rule down"
                              icon={ArrowDown}
                              disabled={busy || index === rules.length - 1}
                              onClick={() => setDraft(moveRule(rules, index, 1))}
                            />
                            <IconButton
                              label="Remove rule"
                              icon={Trash2}
                              disabled={busy}
                              onClick={() => setDraft(rules.filter(r => r.id !== rule.id))}
                            />
                          </Row>
                        )}
                      </Row>
                      <Stack gap="sm" rowFrom="sm">
                        <Stack as="label" gap="xs" text="sm" place="min-w-0 flex-1">
                          Group
                          <NameInput
                            required
                            autoComplete="off"
                            spellCheck={false}
                            disabled={busy || groupsLocked}
                            value={rule.group}
                            onChange={e => change('group', e.target.value)}
                          />
                        </Stack>
                        <ProfileChoice
                          profiles={data.profiles}
                          value={rule.profile}
                          change={profile => change('profile', profile)}
                          disabled={busy || groupsLocked}
                        />
                      </Stack>
                    </Surface>
                  )
                })}
              </Stack>
            ) : (
              <p className="text-sm">No group rules.</p>
            )}
            {!groupsLocked && (
              <Button
                variant="tonal"
                icon={Plus}
                place="self-start"
                disabled={busy}
                onClick={() =>
                  setDraft([...rules, { id: --nextId.current, group: '', profile: '' }])
                }
              >
                Add rule
              </Button>
            )}
          </Stack>
        </PageRow>
        <PageRow id={unmatchedKey}>
          <Stack gap="xs">
            <ProfileChoice
              profiles={data.profiles}
              fallback
              value={unmatched}
              change={setChoice}
              disabled={busy || fallbackLocked}
            />
            <p className="text-xs text-on-surface-variant">
              Applies when group rules are configured. If the provider omits the group list or
              reports too many groups to send, existing accounts keep their profile. New accounts
              follow the choice above.
            </p>
            {fallbackRow && <SourceNote row={fallbackRow} flush />}
          </Stack>
        </PageRow>
        {pinned.length > 0 && (
          <Stack gap="xs">
            <h4 className="text-sm font-medium">SCIM requests blocked by a pinned profile</h4>
            <p className="text-xs text-on-surface-variant">
              Showing up to 50 recent requests. To release an admin assignment, open the account in
              Users and choose Let sign-on decide. File assignments must be changed in the config
              file.
            </p>
            <Stack as="ul" gap="sm" text="sm" aria-label="Pinned profiles">
              {pinned.map(pin => (
                <li key={pin.username} className="wrap-anywhere">
                  <Name of={handleName(pin.username)} /> kept{' '}
                  <Covered what="value">{pin.kept}</Covered>. SCIM requested{' '}
                  <Covered what="value">{pin.requested}</Covered>.
                  <Row gap="xs" text="xs" ink="muted" wrap>
                    {pin.file ? <FileLock /> : 'Set by a site admin'}
                  </Row>
                </li>
              ))}
            </Stack>
          </Stack>
        )}
        {data.warnings.length > 0 && (
          <Stack as="ul" gap="xs" aria-label="Missing group lists in the last day" text="sm">
            {data.warnings.map(w => (
              <li key={w.username} className="wrap-anywhere">
                <Name of={handleName(w.username)} />
                &apos;s sign-in had no group list (<Covered what="value">{w.provider}</Covered>).
                Kept{' '}
                {w.profile ? <Covered what="value">{w.profile}</Covered> : 'their current profile'}.
              </li>
            ))}
          </Stack>
        )}
        <FieldError message={error} />
        {invalid && (
          <p role="alert" className="text-sm text-error">
            Enter a group and choose an active profile for each rule.
          </p>
        )}
        {dirty ? (
          <Row gap="sm" wrap justify="end">
            <Button
              disabled={busy}
              onClick={() => {
                reset()
                setNotice(false)
              }}
            >
              Discard changes
            </Button>
            <Button type="submit" variant="filled" busy={busy} disabled={invalid}>
              Save sign-on rules
            </Button>
          </Row>
        ) : (
          notice && (
            <p role="status" className="text-sm">
              Sign-on rules saved.
            </p>
          )
        )}
      </Stack>
    </Surface>
  )
}

function RulesSource() {
  const [load, source] = useAccountSource(signal => ask.call(ops.admin_sso_rules, { signal }), [])
  useRefreshOn(source, { front: true })
  useRefreshWhen(
    source,
    useConfigStore(s => s.config)
  )
  return (
    <Loaded load={load} what="sign-on rules">
      {data => (
        <SignOnEditor
          data={data}
          saved={next => source.change(() => next)}
          refresh={() => source.refresh()}
        />
      )}
    </Loaded>
  )
}

export function SignOnRules() {
  const enabled = useConfigStore(s => s.config?.sso_rules_enabled)
  return enabled ? <RulesSource /> : null
}
