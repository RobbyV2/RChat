'use client'

import { useEffect, useState } from 'react'
import { Plus } from 'lucide-react'
import { ask, ops, sendTo } from '../../lib/asks'
import { useAccount, useStore } from '../../lib/client/react'
import type { AccessOption, AccessProfile } from '../../lib/admin/access'
import {
  mostOpen,
  optionTitle,
  optionText,
  profileChanges,
  profileList,
} from '../../lib/admin/access'
import { isSocialControl } from '../../lib/admin/social'
import { listOf } from '../../lib/admin_servers'
import { useAction, useAccountSource, useRefreshOn, useRefreshWhen, Loaded } from '../loaded'
import { Button, CheckRow, Chip, Pill, Select } from '../controls'
import { ROW_INSET } from '../../lib/layout'
import { Inset, Row, Stack, Surface } from '../layout'
import { FieldError } from '../ui'
import { Covered } from '../covered'
import { NameInput } from '../name'
import { useConfirmation } from '../sso/use_confirmation'
import { AccessServers } from './access_fields'
import { PolicyOptions } from './policy_options'
import { ProfileJobs, ProfileMembers } from './profile_moves'
import { SignOnRules } from './sso_rules'
import { RegistrationCodesSection } from './registration_codes'
import { useConfigStore, useControl } from './config_state'
import { useAccountChanges } from './account_state'

export function ProfileEditor({
  profile,
  copy,
  defaultListed = [],
  catalog,
  close,
  saved,
}: {
  profile: AccessProfile | null
  copy?: AccessProfile
  defaultListed?: string[]
  catalog: AccessOption[]
  close: () => void
  saved: () => void
}) {
  const account = useAccount()
  const current = useConfirmation()
  const [tab, setTab] = useState<'Settings' | 'Members' | 'Codes'>('Settings')
  const original = profile ?? copy
  const limit = useConfigStore(
    s => s.config?.limits.find(l => l.env === 'PROFILE_SERVERS_MAX')?.value ?? 200
  )
  const [name, setName] = useState(profile?.name ?? '')
  const [label, setLabel] = useState(original?.label ?? '')
  const [message, setMessage] = useState(original?.message ?? '')
  const [values, setValues] = useState<Record<string, unknown>>(original?.values ?? {})
  const [listed, setListed] = useState(() => profileList(original, 'listed'))
  const [auto, setAuto] = useState(() => profileList(original, 'auto_join'))
  const allowed = listed ?? (profile?.is_default ? [] : defaultListed)
  const defaults = listOf(useControl('default_servers')?.value)
  const [apply, setApply] = useState<'now' | 'new_only'>('new_only')
  const [remove, setRemove] = useState(false)
  const { busy, error, run } = useAction()
  const readonly = profile?.source === 'file'
  const disabled = busy || readonly
  const scope = catalog.find(o => o.key === 'servers_scope')
  const listedOnly =
    (values.servers_scope ?? (profile?.is_default ? scope?.site_value : scope?.default_value)) ===
    'listed'
  const joins = auto ?? (listedOnly ? defaults.filter(key => allowed.includes(key)) : defaults)
  const outside = listedOnly && auto?.some(key => !allowed.includes(key))
  const limitExceeded = (listed?.length ?? 0) > limit || (auto?.length ?? 0) > limit
  const invalid = outside || limitExceeded
  const save = () => {
    if (!name.trim() || disabled || invalid || !current()) return
    const body = {
      name: name.trim(),
      label: label.trim(),
      message: message.trim(),
      ...profileChanges(profile, values, listed, auto),
      apply,
      remove_from_servers: listedOnly && apply === 'now' && remove,
    }
    void run(async () => {
      if (profile)
        await sendTo(
          account,
          ask.call(ops.admin_profile_update, {
            path: { id: profile.id },
            body: { ...body, rev: profile.rev },
          })
        )
      else await sendTo(account, ask.call(ops.admin_profile_create, { body }))
      if (current()) saved()
    })
  }
  return (
    <Stack gap="lg" data-access-profile-editor>
      <Row gap="md" wrap>
        <Button disabled={busy} onClick={close}>
          Back to profiles
        </Button>
        <h3 className="min-w-0 font-medium wrap-anywhere">
          {profile ? <Covered what="value">{profile.name}</Covered> : 'New access profile'}
        </h3>
      </Row>
      {profile && (
        <Row gap="xs" wrap role="group" aria-label="Profile details">
          {(['Settings', 'Members', 'Codes'] as const).map(t => (
            <Chip key={t} on={tab === t} disabled={busy} onClick={() => setTab(t)}>
              {t}
            </Chip>
          ))}
        </Row>
      )}
      {tab === 'Members' && profile ? (
        <ProfileMembers profile={profile} />
      ) : tab === 'Codes' && profile ? (
        <RegistrationCodesSection fixedProfile={profile} />
      ) : (
        <Stack
          as="form"
          gap="lg"
          onSubmit={e => {
            e.preventDefault()
            save()
          }}
        >
          {readonly && <p className="text-sm">Set in the config file.</p>}
          <Stack gap="xs" as="label" text="sm">
            Profile name
            <NameInput
              maxLength={40}
              required
              disabled={disabled || profile?.is_default}
              value={name}
              onChange={e => setName(e.target.value)}
            />
          </Stack>
          <Surface pad="md" gap="sm" radius="lg">
            <p className="text-sm">Only the label and message appear in account settings.</p>
            <Stack as="label" gap="xs" text="sm">
              Public label (optional)
              <NameInput
                disabled={disabled}
                maxLength={40}
                value={label}
                onChange={e => setLabel(e.target.value)}
              />
            </Stack>
            <Stack as="label" gap="xs" text="sm">
              Public message (optional)
              <NameInput
                disabled={disabled}
                maxLength={200}
                value={message}
                onChange={e => setMessage(e.target.value)}
              />
            </Stack>
          </Surface>
          <Stack gap="md">
            <Row gap="xs" wrap justify="between">
              <h3 className="font-medium">Restrictions</h3>
              {!profile?.is_default && !readonly && (
                <Button
                  variant="tonal"
                  disabled={busy}
                  onClick={() => setValues(mostOpen(catalog, values))}
                >
                  Most open
                </Button>
              )}
            </Row>
            {!profile?.is_default && !readonly && catalog.some(o => isSocialControl(o.key)) && (
              <p className="text-sm text-on-surface-variant">
                Most open leaves posts, feeds and ActivityPub unchanged. Choose those permissions
                individually.
              </p>
            )}
            <PolicyOptions
              options={catalog}
              values={values}
              change={setValues}
              editingDefault={profile?.is_default}
              disabled={disabled}
            />
          </Stack>
          {(listedOnly || listed !== null) && (
            <Stack gap="sm">
              {!profile?.is_default && (
                <CheckRow
                  label="Use Default’s list of allowed servers"
                  checked={listed === null}
                  disabled={disabled}
                  onChange={inherit => setListed(inherit ? null : defaultListed)}
                />
              )}
              <AccessServers
                label="Listed servers"
                servers={allowed}
                change={setListed}
                limit={limit}
                disabled={disabled || (!profile?.is_default && listed === null)}
              />
            </Stack>
          )}
          {!profile?.is_default && (
            <Stack gap="sm">
              <CheckRow
                label="Use Default’s automatic joins"
                checked={auto === null}
                disabled={disabled}
                onChange={inherit => setAuto(inherit ? null : joins)}
              />
              <AccessServers
                label="Join automatically"
                servers={joins}
                change={keys => {
                  setAuto(keys)
                  if (listedOnly && listed) setListed([...new Set([...listed, ...keys])])
                }}
                allowed={listedOnly && listed === null ? allowed : null}
                limit={limit}
                disabled={disabled || auto === null}
              />
            </Stack>
          )}
          {outside && (
            <p role="alert" className="text-sm text-error">
              List every server that accounts join automatically, or remove it from automatic joins.
            </p>
          )}
          {limitExceeded && (
            <p role="alert" className="text-sm text-error">
              Each list can contain up to {limit} servers.
            </p>
          )}
          {!!profile?.members && !readonly && (
            <Stack gap="sm">
              <p className="text-sm text-on-surface-variant">
                Account permissions change when you save. Choose how to apply server memberships.
              </p>
              <Select
                label="Server memberships"
                value={apply}
                disabled={disabled}
                onChange={e => setApply(e.target.value === 'now' ? 'now' : 'new_only')}
              >
                <option value="new_only">New accounts only</option>
                <option value="now">Apply to existing accounts too</option>
              </Select>
              {apply === 'now' && listedOnly && (
                <CheckRow
                  checked={remove}
                  disabled={disabled}
                  onChange={setRemove}
                  label="Also remove memberships outside this list"
                />
              )}
            </Stack>
          )}
          <FieldError message={error} />
          <Row gap="sm" wrap justify="end">
            <Button disabled={busy} onClick={close}>
              Cancel
            </Button>
            {!readonly && (
              <Button variant="filled" type="submit" busy={busy} disabled={!name.trim() || invalid}>
                {profile ? 'Save profile' : 'Create profile'}
              </Button>
            )}
          </Row>
        </Stack>
      )}
    </Stack>
  )
}

export function ProfilesSection() {
  const account = useAccount()
  const current = useConfirmation()
  const [selected, setSelected] = useState<AccessProfile | 'create' | null>(null)
  const [copy, setCopy] = useState<AccessProfile>()
  const page = useStore(s => s.adminPage)
  useEffect(() => {
    if (page?.section === 'profiles' && page.row === 'create_profile') setSelected('create')
  }, [page])
  const [notice, setNotice] = useState('')
  const { busy, error, run } = useAction()
  const [load, source] = useAccountSource(
    signal => ask.call(ops.admin_profiles, { query: { archived: 1 }, signal }),
    []
  )
  const [catalog, catalogSource] = useAccountSource(
    signal => ask.call(ops.admin_profile_catalog, { signal }),
    []
  )
  const confirm = useStore(s => s.askConfirm)
  useRefreshOn(source, { front: true })
  useRefreshWhen(
    source,
    useAccountChanges(s => s.rev)
  )
  useRefreshOn(catalogSource, { front: true })
  const back = () => {
    setSelected(null)
    setCopy(undefined)
  }
  const completed = (message: string) => {
    if (!current()) return
    back()
    catalogSource.refresh()
    setNotice(message)
    source.refresh()
  }
  function alter(profile: AccessProfile, remove = false) {
    const path = { id: profile.id }
    const action = () =>
      void run(async () => {
        if (!current()) return
        if (remove) await sendTo(account, ask.call(ops.admin_profile_delete, { path }))
        else if (profile.archived)
          await sendTo(account, ask.call(ops.admin_profile_unarchive, { path }))
        else await sendTo(account, ask.call(ops.admin_profile_archive, { path }))
        completed(
          remove ? 'Profile deleted.' : profile.archived ? 'Profile restored.' : 'Profile archived.'
        )
      })
    if (remove)
      confirm({
        title: 'Delete this access profile?',
        body: 'You can only delete an unused profile. To keep its assignments, archive it instead.',
        confirm: 'Delete',
        action,
      })
    else action()
  }
  if (selected)
    return (
      <Loaded load={catalog} what="access settings">
        {options => (
          <Loaded load={load} what="access profiles">
            {items => (
              <ProfileEditor
                copy={copy}
                defaultListed={items.find(p => p.is_default)?.listed}
                key={selected === 'create' ? 'create' : selected.id}
                profile={selected === 'create' ? null : selected}
                catalog={options}
                close={back}
                saved={() => completed('Profile saved.')}
              />
            )}
          </Loaded>
        )}
      </Loaded>
    )
  return (
    <Stack gap="md">
      <Row gap="sm" wrap>
        <p className="min-w-0 flex-1 text-sm text-on-surface-variant">
          Choose what groups of accounts can do. Assign a profile in Users or when creating a
          registration code.
        </p>
        <Button icon={Plus} disabled={busy} variant="filled" onClick={() => setSelected('create')}>
          New profile
        </Button>
      </Row>
      <ProfileJobs />
      <SignOnRules />
      <FieldError message={error} />
      {notice && (
        <p role="status" className="text-sm">
          {notice}
        </p>
      )}
      <Loaded load={load} what="access profiles" empty="No access profiles.">
        {items => (
          <Stack gap="none" as="ul" divided aria-label="Access profiles">
            {items.map(profile => (
              <Inset key={profile.id} as="li" {...ROW_INSET} gap="xs">
                <Row gap="sm" wrap>
                  <Covered what="value" as="h3" look="min-w-0 flex-1 font-medium wrap-anywhere">
                    {profile.name}
                  </Covered>
                  <span className="text-sm text-on-surface-variant">
                    {profile.members} accounts
                  </span>
                </Row>
                <Row gap="xs" wrap look="empty:hidden">
                  {Object.entries(profile.values)
                    .slice(0, 6)
                    .map(([key, value]) => (
                      <Pill key={key} tone="outline">
                        {optionTitle(key)} · {optionText(value)}
                      </Pill>
                    ))}
                  {Object.keys(profile.values).length > 6 && (
                    <span className="text-xs">+{Object.keys(profile.values).length - 6} more</span>
                  )}
                </Row>
                {profile.archived && <span className="text-sm">Archived</span>}
                <Row gap="xs" wrap>
                  <Button variant="tonal" disabled={busy} onClick={() => setSelected(profile)}>
                    {profile.source === 'file' ? 'View' : 'Edit'}
                  </Button>
                  <Button
                    disabled={busy}
                    onClick={() => {
                      setCopy(profile)
                      setSelected('create')
                    }}
                  >
                    Duplicate
                  </Button>
                  {!profile.is_default && profile.source !== 'file' && (
                    <>
                      <Button disabled={busy} onClick={() => alter(profile)}>
                        {profile.archived ? 'Unarchive' : 'Archive'}
                      </Button>
                      {profile.members === 0 && (
                        <Button
                          variant="danger"
                          disabled={busy}
                          onClick={() => alter(profile, true)}
                        >
                          Delete
                        </Button>
                      )}
                    </>
                  )}
                </Row>
              </Inset>
            ))}
          </Stack>
        )}
      </Loaded>
    </Stack>
  )
}
