'use client'

import { useLayoutEffect, useRef, useState } from 'react'
import type { InstalledApp } from '../../lib/apps/installed'
import {
  accessChange,
  remoteAccess,
  type AccessChange,
  type RemoteAccess,
} from '../../lib/apps/remote_owner'
import { remoteOwner, remoteViewer } from '../../lib/apps/remote_scope'
import { useAccount, useStore } from '../../lib/client/react'
import { handleName, instanceAddress } from '../../lib/names'
import { Button, CheckRow } from '../controls'
import { Grid, Row, Stack, Surface } from '../layout'
import { useAction } from '../loaded'
import { Name, NameInput } from '../name'
import { FieldError, Masked, Note } from '../ui'

export function RemoteOwner({ app }: { app: InstalledApp }) {
  const owner = useAccount()
  const viewer = useStore(s => remoteOwner(s, app, owner.time.now()))
  const enabled = useStore(s => !!remoteViewer(s))
  const [open, toggle] = useState(false)
  if (!viewer || owner.mode !== 'shown') return null
  return (
    <Stack gap="sm">
      <Button place="self-start" size="md" aria-expanded={open} onClick={() => toggle(!open)}>
        {open ? 'Hide remote access' : 'Remote member access'}
      </Button>
      {open && (
        <Panel
          key={JSON.stringify([owner.renderKey, viewer, app.id, app.server, app.revision, enabled])}
          app={app}
        />
      )}
    </Stack>
  )
}

function Panel({ app }: { app: InstalledApp }) {
  const owner = useAccount()
  const [client] = useState(() => remoteAccess(owner, app))
  const [data, show] = useState<RemoteAccess>()
  const [gone, withdraw] = useState(false)
  const pending = useRef<AbortController | null>(null)
  const { busy, error, run } = useAction()
  const request = (change?: AccessChange) =>
    void run(async () => {
      const op = new AbortController()
      pending.current = op
      try {
        const next =
          change && data
            ? await client.change(data, change, op.signal)
            : await client.read(op.signal)
        if (!op.signal.aborted && client.scope.allowed()) show(next)
      } catch {
        if (op.signal.aborted) return
        show(undefined)
        throw new Error(
          change
            ? 'Could not confirm the change. Refresh access before trying again.'
            : 'Could not load remote access for this server.'
        )
      }
    })
  useLayoutEffect(() => {
    const stop = client.scope.watch(() => {
      pending.current?.abort()
      show(undefined)
      withdraw(true)
    })
    let mounted = true
    queueMicrotask(() => {
      if (mounted && client.scope.allowed()) request()
    })
    return () => {
      mounted = false
      stop()
      pending.current?.abort()
    }
  }, [client])
  if (gone || !client.scope.allowed()) return null
  return (
    <Surface pad="md" gap="sm" border look="@container wrap-anywhere">
      <h4 className="font-medium">Access from other instances</h4>
      <p className="text-sm wrap-anywhere">
        Installation #{app.id} on https://
        <Name of={instanceAddress(client.scope.local)} />
      </p>
      {data && (
        <Review
          key={data.revision}
          app={app}
          local={client.scope.local}
          data={data}
          busy={busy}
          send={request}
        />
      )}
      <FieldError message={error} />
      <Button place="self-start" busy={busy} onClick={() => request()}>
        Refresh access
      </Button>
    </Surface>
  )
}

function Review({
  app,
  local,
  data,
  busy,
  send,
}: {
  app: InstalledApp
  local: string
  data: RemoteAccess
  busy: boolean
  send: (change: AccessChange) => void
}) {
  const [pending, confirm] = useState<AccessChange>()
  const [address, enter] = useState('')
  const [roles, select] = useState<string[]>([])
  const [error, fail] = useState<string | null>(null)
  const available = useStore(s => !!remoteViewer(s))
  const grant = () => {
    const change: AccessChange = { op: 'grant', member: address.trim(), roles }
    try {
      accessChange(app, local, data, change)
      fail(null)
      confirm(change)
    } catch (e) {
      fail(e instanceof Error ? e.message : 'Check the member address.')
    }
  }
  return (
    <Stack gap="sm">
      <p>
        Remote access is {data.enabled ? 'on' : 'off'} for this server. This app’s grants apply only
        to this installation.
      </p>
      {data.pending > 0 && (
        <p role="status">Revocations awaiting acknowledgement · {data.pending}</p>
      )}
      {!available && <Note>Remote apps are turned off. You can still clear server access.</Note>}
      {pending && (available || pending.op === 'disable') ? (
        <Surface pad="sm" gap="sm" tone="highest">
          {pending.op === 'enable' && (
            <p>
              Let people from other instances use apps on this server? You choose who can open each
              app. Their account instance will relay their identity, records and edits.
            </p>
          )}
          {pending.op === 'disable' && (
            <p>
              Turn off remote access and clear remote grants for every app on this server? Turning
              it back on will not restore the grants.
            </p>
          )}
          {pending.op === 'revoke' && (
            <p>
              Revoke access to this app for <Name of={handleName(pending.member)} />?
            </p>
          )}
          {pending.op === 'grant' && (
            <p className="wrap-anywhere">
              {data.members.some(m => m.member === pending.member)
                ? 'Replace the roles of'
                : 'Grant access to'}{' '}
              <Name of={handleName(pending.member)} />? App roles ·{' '}
              <Masked text={pending.roles.join(', ') || 'None'} />. App rules decide which records
              this person can see or change.
            </p>
          )}
          <Row gap="xs" wrap>
            <Button disabled={busy} onClick={() => confirm(undefined)}>
              Cancel
            </Button>
            <Button
              disabled={busy}
              variant={
                pending.op === 'disable' || pending.op === 'revoke' ? 'filled-danger' : 'filled'
              }
              onClick={() => send(pending)}
            >
              {pending.op === 'enable'
                ? 'Enable for this server'
                : pending.op === 'disable'
                  ? 'Disable and clear all grants'
                  : pending.op === 'revoke'
                    ? 'Confirm revocation'
                    : 'Confirm grant'}
            </Button>
          </Row>
        </Surface>
      ) : (
        <>
          <Button
            place="self-start"
            disabled={busy || (!data.enabled && !available)}
            variant={data.enabled ? 'danger' : 'tonal'}
            onClick={() => confirm({ op: data.enabled ? 'disable' : 'enable' })}
          >
            {data.enabled
              ? 'Disable remote access for this server'
              : 'Enable remote access for this server'}
          </Button>
          {data.enabled && (
            <>
              {data.members.length === 0 && <Note>No remote members have access to this app.</Note>}
              {data.members.map(row => (
                <Row key={row.member} gap="sm" wrap>
                  <Stack gap="2xs" place="grow basis-40">
                    <Name of={handleName(row.member)} />
                    <span className="text-sm text-on-surface-variant">
                      <Masked text={row.roles.join(', ') || 'No roles'} />
                    </span>
                  </Stack>
                  <Row gap="xs" wrap>
                    <Button
                      disabled={busy || !available}
                      onClick={() => {
                        enter(row.member)
                        select(row.roles)
                        fail(null)
                      }}
                    >
                      Edit roles
                    </Button>
                    <Button
                      variant="danger"
                      disabled={busy || !available}
                      onClick={() => confirm({ op: 'revoke', member: row.member })}
                    >
                      Revoke
                    </Button>
                  </Row>
                </Row>
              ))}
              <Stack as="fieldset" gap="xs" disabled={busy || !available}>
                <Stack as="label" gap="xs" text="sm">
                  Remote member
                  <NameInput
                    autoComplete="off"
                    value={address}
                    placeholder="alice@chat.example"
                    onChange={e => {
                      enter(e.currentTarget.value)
                      select([])
                      fail(null)
                    }}
                  />
                </Stack>
                <Grid cols={1} gap="xs" lineGap="none" look="@sm:grid-cols-2 empty:hidden">
                  {app.definition.roles?.map(role => (
                    <CheckRow
                      key={role.name}
                      checked={roles.includes(role.name)}
                      label={
                        <Masked
                          text={role.label ? role.label + ' (' + role.name + ')' : role.name}
                        />
                      }
                      onChange={checked =>
                        select(checked ? [...roles, role.name] : roles.filter(r => r !== role.name))
                      }
                    />
                  ))}
                </Grid>
                <FieldError message={error} />
                <Button place="self-start" disabled={!address.trim()} onClick={grant}>
                  Review access
                </Button>
              </Stack>
            </>
          )}
        </>
      )}
    </Stack>
  )
}
