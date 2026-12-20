'use client'

import { useState } from 'react'
import { ask, ops, sendTo } from '../lib/asks'
import { useAccount, useStore } from '../lib/client/react'
import { hasAuthenticator } from '../lib/identity/protections'
import { handleName, serverName } from '../lib/names'
import { serverAdminPerms } from '../lib/selectors'
import { errorText } from '../lib/store'
import { hasPerm, Perm, type ServerDetail } from '../lib/types'
import { Button, SwitchRow } from './controls'
import { Row, Stack, Surface } from './layout'
import { Loaded, useAccountSource, useRefreshOn } from './loaded'
import { Name } from './name'
import { FieldError, Masked } from './ui'

export function SetUpCodes() {
  const open = useStore(s => s.openDialog)
  const available = useStore(s => s.settings.two_factor === true)
  return available ? (
    <Button
      place="self-start"
      onClick={() => open({ kind: 'settings', section: 'security', focus: 'totp_on' })}
    >
      Set up two-factor
    </Button>
  ) : (
    <p className="text-sm text-on-surface-variant">
      Ask a site admin to enable authenticator setup.
    </p>
  )
}

export function ModeratorReminders() {
  const servers = useStore(s => s.servers)
  const affected = Object.values(servers).filter(s => (s.moderation_masked ?? 0n) !== 0n)
  if (!affected.length) return null
  return (
    <Surface pad="md" gap="sm" radius="lg" tone="base">
      {affected.map(server => (
        <p key={server.name} className="text-sm">
          <Name of={serverName(server)} /> needs two-factor for your role. Your moderator tools
          there are off until you set it up.
        </p>
      ))}
      <SetUpCodes />
    </Surface>
  )
}

function WithoutCodes({ detail }: { detail: ServerDetail }) {
  const [shown, setShown] = useState(false)
  const [load, source] = useAccountSource(
    () => ask.call(ops.moderators_without_two_factor, { path: { name: detail.name } }),
    [detail.name, detail.mod_totp, detail.roles]
  )
  useRefreshOn(source, { front: true })
  return (
    <Loaded load={load} what="moderators without two-factor">
      {names => (
        <Surface pad="md" gap="sm" radius="lg" tone="base">
          <Row wrap justify="between" gap="sm">
            <h3 className="text-sm font-medium">Moderators without two-factor: {names.length}</h3>
            <Row gap="xs">
              {names.length > 0 && (
                <Button aria-expanded={shown} onClick={() => setShown(!shown)}>
                  {shown ? 'Hide' : 'Show'}
                </Button>
              )}
              <Button onClick={() => source.refresh()}>Refresh</Button>
            </Row>
          </Row>
          <p className="text-xs text-on-surface-variant">
            Only people with Manage admins can see this list. A sign-in provider may cover an
            individual session.
          </p>
          {shown && names.length > 0 && (
            <ul className="text-sm">
              {names.map(username => (
                <li key={username}>
                  <Name of={handleName(username)} />
                </li>
              ))}
            </ul>
          )}
        </Surface>
      )}
    </Loaded>
  )
}

export function ServerSafety({ detail }: { detail: ServerDetail }) {
  const account = useAccount()
  const me = useStore(s => s.me)
  const perms = useStore(s => serverAdminPerms(s, detail.name))
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const on = !!detail.mod_totp
  const owner = !!me && detail.creator === me.username
  const manage = hasPerm(perms, Perm.ManageServer)
  const needsCodes = !on && !hasAuthenticator(me)
  const save = async (next: boolean) => {
    if (busy) return
    const live = account.lifetime.sessionMark()
    setBusy(true)
    setError(null)
    try {
      await sendTo(
        account,
        ask.call(ops.update_server, { path: { name: detail.name }, body: { mod_totp: next } })
      )
      if (account.lifetime.sessionMark() === live)
        await account.store.getState().discoverChannels(detail.name, true)
    } catch (e) {
      if (account.lifetime.sessionMark() === live) setError(errorText(e))
    } finally {
      setBusy(false)
    }
  }
  return (
    <Stack gap="lg">
      {manage || (owner && on) ? (
        <Surface pad="md" gap="sm" radius="lg" tone="base">
          <SwitchRow
            label="Require two-factor for moderators"
            checked={on}
            disabled={busy || needsCodes}
            onClick={() => void save(!on)}
            hint="Applies immediately to moderators and server admins. They keep their membership and can still read and write."
          />
          {needsCodes && (
            <>
              <p className="text-sm">Turn on two-factor for your own account first.</p>
              <SetUpCodes />
            </>
          )}
          <FieldError message={error} />
        </Surface>
      ) : null}
      {owner &&
        !hasPerm(perms, Perm.ManageRoles) &&
        detail.roles
          .filter(r => r.requires_totp)
          .map(role => (
            <Row key={role.id} gap="md" wrap justify="between">
              <Masked text={role.name} own />
              <Button
                onClick={() =>
                  void account.store
                    .getState()
                    .updateRole(detail.name, role.id, { requires_totp: false })
                }
              >
                Remove two-factor requirement
              </Button>
            </Row>
          ))}
      {hasPerm(perms, Perm.ManageAdmins) && <WithoutCodes detail={detail} />}
    </Stack>
  )
}
