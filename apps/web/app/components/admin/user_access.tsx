'use client'
import { useEffect, useState } from 'react'
import { ask, ops, sendTo } from '../../lib/asks'
import { useAccount, useStore } from '../../lib/client/react'
import {
  changedOptions,
  serverValues,
  optionText,
  optionTitle,
  type UserAccess,
  type AccessOption,
  type AccessProfile,
} from '../../lib/admin/access'
import { refusalOf } from '../../lib/api_errors'
import type { ReAuthBody } from '../../lib/types'
import { handleName } from '../../lib/names'
import { ReAuthPrompt } from '../backup_phrase/reauth_prompt'
import { Button, CheckRow } from '../controls'
import { Row, Stack, Surface } from '../layout'
import { Dialog, FieldError } from '../ui'
import { Loaded, useAccountWork, useAction } from '../loaded'
import { Name } from '../name'
import { Covered } from '../covered'
import { useConfirmation } from '../sso/use_confirmation'
import { SignInLinks } from '../sso/sign_in_methods'
import { AccessServers, ProfilePick } from './access_fields'
import { PageRow } from '../settings_page'
import { useConfigStore } from './config_state'
import { PolicyOptions } from './policy_options'

type Request = 'profile' | 'exceptions' | 'sign_on'
export function EditUserAccess({
  username,
  policy,
  profiles,
  options,
  refresh,
}: {
  username: string
  policy: UserAccess
  profiles: AccessProfile[]
  options: AccessOption[]
  refresh: () => void
}) {
  const account = useAccount()
  const current = useConfirmation()
  const sso = useConfigStore(s => s.config?.sso_rules_enabled === true)
  const [target, setTarget] = useState(policy.profile_id ?? null)
  const [values, setValues] = useState<Record<string, unknown>>(policy.exceptions)
  const [keep, setKeep] = useState(true)
  const [confirm, setConfirm] = useState<Request | null>(null)
  const check = useStore(s => s.adminPage?.row === 'check_access')
  const [expand, setExpand] = useState<'effective' | 'exceptions' | null>(
    check ? 'effective' : null
  )
  useEffect(() => {
    if (check) setExpand('effective')
  }, [check])
  const { busy, run, error } = useAction()
  const dirty = target !== (policy.profile_id ?? null)
  const changes = changedOptions(policy.exceptions, values)
  const editing = Object.keys(changes).length > 0
  const blocked = policy.locked || busy || !!confirm
  const updateList = (key: string, items: string[]) => {
    const next = { ...values }
    if (items.length) next[key] = items
    else delete next[key]
    setValues(next)
  }
  const selected = profiles.find(
    p => p.id === policy.profile_id || (p.is_default && policy.profile_id == null)
  )
  const pinned = policy.source === 'site' || policy.source === 'file'
  async function update(which: Request, reauth?: ReAuthBody) {
    if (!current() || policy.locked) return
    const path = { username }
    try {
      if (which !== 'exceptions')
        await sendTo(
          account,
          ask.call(ops.admin_user_profile, {
            path,
            body: {
              ...(which === 'sign_on' ? { sign_on: true } : { profile_id: target }),
              keep_current: which === 'sign_on' || !dirty || keep,
              reauth,
            },
          })
        )
      else
        await sendTo(
          account,
          ask.call(ops.admin_user_policy_update, { path, body: { values: changes, reauth } })
        )
      if (!current()) return
      setConfirm(null)
      refresh()
      if (account.store.getState().me?.username === username)
        await account.store.getState().checkSession()
    } catch (e) {
      if (!reauth && refusalOf(e).fields.includes('reauth') && current()) {
        setConfirm(which)
        return
      }
      throw e
    }
  }
  return (
    <Stack gap="sm">
      <p className="text-xs text-on-surface-variant">
        Account #{policy.uid}
        {policy.registered_with != null ? ' · Registered with code #' + policy.registered_with : ''}
      </p>
      {policy.locked && <p className="text-sm">Set in the config file.</p>}
      <ProfilePick
        profiles={profiles}
        value={target}
        change={setTarget}
        disabled={blocked || editing}
        showJoins={dirty}
      />
      {policy.source && (
        <p className="text-sm text-on-surface-variant">Assigned by {optionTitle(policy.source)}</p>
      )}
      {policy.scim_profile && (
        <p className="text-sm text-on-surface-variant">
          SCIM requested the <Covered what="value">{policy.scim_profile}</Covered> profile. The
          current assignment takes priority.
        </p>
      )}
      {sso && !dirty && !policy.locked && (pinned || (selected && !selected.archived)) && (
        <Stack gap="xs">
          <p className="text-sm text-on-surface-variant">
            {pinned
              ? 'Sign-on rules cannot change this assignment.'
              : 'Sign-on rules can change this assignment.'}
          </p>
          <Button
            place="self-start"
            disabled={blocked || editing}
            onClick={() => void run(() => update(pinned ? 'sign_on' : 'profile'))}
          >
            {pinned ? 'Let sign-on decide' : 'Keep this profile at sign-in'}
          </Button>
        </Stack>
      )}
      {dirty && (
        <Stack gap="xs">
          <CheckRow
            label="Keep existing server memberships"
            checked={keep}
            onChange={setKeep}
            disabled={busy || !!confirm}
          />
          {!keep && (
            <p className="text-sm text-error">
              This can remove memberships outside the new profile’s list.
            </p>
          )}
          <Button variant="filled" busy={busy} onClick={() => void run(() => update('profile'))}>
            Assign profile
          </Button>
        </Stack>
      )}
      <Row gap="sm" wrap>
        <Button
          aria-expanded={expand === 'effective'}
          onClick={() => setExpand(expand === 'effective' ? null : 'effective')}
        >
          Check access
        </Button>
        <Button
          aria-expanded={expand === 'exceptions'}
          onClick={() => setExpand(expand === 'exceptions' ? null : 'exceptions')}
        >
          Exceptions ({Object.keys(policy.exceptions).length})
        </Button>
      </Row>
      {expand === 'effective' && (
        <Stack gap="sm" place="overflow-x-auto">
          <table className="w-full text-left text-sm">
            <caption>Effective permissions and limits</caption>
            <thead>
              <tr>
                <th>Setting</th>
                <th>Value</th>
                <th>Source</th>
              </tr>
            </thead>
            <tbody>
              {Object.entries(policy.values).map(([key, value]) => (
                <tr key={key}>
                  <th scope="row" className="font-normal">
                    {optionTitle(key)}
                  </th>
                  <td>
                    <Covered what="value" on={Array.isArray(value)}>
                      {optionText(value)}
                    </Covered>
                  </td>
                  <td>
                    {optionTitle(policy.origins[key] ?? 'default')}
                    {policy.capped.includes(key) ? ' · Instance cap' : ''}
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </Stack>
      )}
      {expand === 'exceptions' && (
        <Stack
          as="form"
          onSubmit={e => {
            e.preventDefault()
            if (!blocked && !dirty && editing) void run(() => update('exceptions'))
          }}
          gap="md"
        >
          <p className="text-sm text-on-surface-variant">
            Exceptions apply only to this account. Clear a choice to inherit the profile.
          </p>
          <PolicyOptions
            options={options}
            values={values}
            change={setValues}
            inherited={selected?.values}
            disabled={blocked || dirty}
          />
          <AccessServers
            label="Additional allowed servers"
            servers={serverValues(values.servers_listed)}
            change={keys => updateList('servers_listed', keys)}
            limit={50}
            disabled={blocked || dirty}
          />
          <AccessServers
            label="Additional automatic joins"
            servers={serverValues(values.servers_auto_join)}
            change={keys => updateList('servers_auto_join', keys)}
            limit={50}
            disabled={blocked || dirty}
          />
          {!policy.locked && (
            <Row wrap gap="xs" justify="end">
              <Button disabled={blocked || !editing} onClick={() => setValues(policy.exceptions)}>
                Discard changes
              </Button>
              <Button variant="filled" type="submit" disabled={dirty || !editing} busy={busy}>
                Save exceptions
              </Button>
            </Row>
          )}
        </Stack>
      )}
      <FieldError message={error} />
      {confirm && (
        <Dialog
          layer="confirm"
          compact
          title="Confirm access change"
          onClose={() => setConfirm(null)}
        >
          <Stack gap="sm">
            <p>
              You are changing permissions for <Name of={handleName(username)} />.
            </p>
            <SignInLinks>
              {(links, list) => (
                <>
                  {list.notice}
                  <ReAuthPrompt
                    purpose="site_admins"
                    context={String(policy.uid)}
                    links={links ?? []}
                    onBody={reauth => update(confirm, reauth)}
                  />
                </>
              )}
            </SignInLinks>
            <Button onClick={() => setConfirm(null)}>Cancel</Button>
          </Stack>
        </Dialog>
      )}
    </Stack>
  )
}

function UserAccessDetails({ username }: { username: string }) {
  const [version, change] = useState(0)
  const [load] = useAccountWork(
    async (account, signal) => {
      const [policy, options, profiles] = await Promise.all([
        sendTo(account, ask.call(ops.admin_user_policy, { path: { username }, signal })),
        sendTo(account, ask.call(ops.admin_profile_catalog, { signal })),
        sendTo(account, ask.call(ops.admin_profiles, { query: { archived: 1 }, signal })),
      ])
      return { policy, options, profiles }
    },
    [username, version]
  )
  return (
    <Loaded load={load} what="account access">
      {data => (
        <EditUserAccess
          key={data.policy.uid + '/' + version}
          username={username}
          {...data}
          refresh={() => change(v => v + 1)}
        />
      )}
    </Loaded>
  )
}

export function UserAccessSection({ username }: { username: string }) {
  const target = useStore(s => s.adminPage?.row)
  const linked = target === 'account_access' || target === 'check_access'
  const [open, setOpen] = useState(linked)
  useEffect(() => {
    if (linked) setOpen(true)
  }, [linked, target])
  return (
    <PageRow id={target === 'check_access' ? 'check_access' : 'account_access'}>
      <Surface pad="md" gap="sm" radius="lg" tone="base">
        <Row gap="sm" wrap justify="between">
          <h3 className="font-medium">Access profile and exceptions</h3>
          <Button aria-expanded={open} onClick={() => setOpen(!open)}>
            {open ? 'Close' : 'Review access'}
          </Button>
        </Row>
        {open && <UserAccessDetails username={username} />}
      </Surface>
    </PageRow>
  )
}
