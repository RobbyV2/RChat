'use client'

import { useState } from 'react'
import type { ApplicationCard, WebhookPick } from '../../lib/api/gen'
import { apiBaseOf, ask, ops } from '../../lib/asks'
import { useAccount, useStore } from '../../lib/client/react'
import { serviceHost } from '../../lib/identity/metadata'
import { toggle } from '../../lib/identity/consent'
import type { PermissionChoice } from '../../lib/identity/device'
import { personCalled, serverName, serverCalled } from '../../lib/names'
import { hasPerm, Perm } from '../../lib/perm_bits'
import { Button, CheckRow, RadioRow } from '../controls'
import { Row, Stack, Surface } from '../layout'
import { Loaded, useAccountRequest } from '../loaded'
import { Name } from '../name'
import { Masked } from '../ui'
import { Covered } from '../covered'
import { ServerIcon } from '../server_about'
import { ScopePicker } from './scope_picker'

function WebhookChannels({
  server,
  pick,
  change,
}: {
  server: string
  pick: WebhookPick | null
  change(value: WebhookPick): void
}) {
  const load = useAccountRequest(
    () => ask.call(ops.get_server, { path: { name: server } }),
    [server]
  )
  return (
    <Loaded load={load} what="channels">
      {detail => {
        const available = detail.channels.filter(channel => {
          const rights = channel.my_perms ?? detail.my_perms
          return (
            channel.kind === 'text' &&
            (hasPerm(rights, Perm.ManageWebhooks) || hasPerm(rights, Perm.ManageChannels))
          )
        })
        if (!available.length)
          return <p>You can’t manage webhooks in any of this server’s channels.</p>
        return (
          <Stack gap="xs">
            {available.map(channel => (
              <RadioRow
                key={channel.id}
                name="webhook-channel"
                label={<Masked text={'#' + channel.name} />}
                checked={pick?.server === server && pick.channel === channel.id}
                onChange={() => change({ server, channel: channel.id })}
              />
            ))}
          </Stack>
        )
      }}
    </Loaded>
  )
}

function WebhookChoice({
  pick,
  change,
}: {
  pick: WebhookPick | null
  change(value: WebhookPick | null): void
}) {
  const servers = useStore(s => s.me?.servers)
  const [server, setServer] = useState(pick?.server)
  return (
    <Stack as="fieldset" gap="sm">
      <legend className="text-sm font-medium">Choose a webhook channel</legend>
      {servers?.map(s => (
        <RadioRow
          key={s.name}
          name="webhook-server"
          label={<Name of={serverName(s)} />}
          checked={server === s.name}
          onChange={() => {
            setServer(s.name)
            change(null)
          }}
        />
      ))}
      {server && <WebhookChannels key={server} server={server} pick={pick} change={change} />}
    </Stack>
  )
}

export function ApplicationIdentity({ application: app }: { application: ApplicationCard }) {
  const account = useAccount()
  const host = serviceHost(app.id)
  return (
    <Surface tone="low" radius="lg" pad="md" gap="xs">
      <Row gap="sm" wrap>
        <Covered what="value" place="size-10 shrink-0" look="overflow-hidden rounded-lg">
          {app.icon_kind === 'png' ? (
            <img
              src={
                apiBaseOf(account) +
                '/applications/' +
                encodeURIComponent(app.id) +
                '/icon?rev=' +
                app.rev
              }
              alt=""
              className="size-full"
            />
          ) : (
            <ServerIcon seed={app.id} name={app.name} kind="identicon" color={app.icon_color} />
          )}
        </Covered>
        {host ? (
          <Stack gap="xs">
            <strong className="break-all text-lg">
              <Masked text={host} />
            </strong>
            <span className="break-words text-sm">
              <Masked text={app.name} />
            </span>
          </Stack>
        ) : (
          <strong className="break-words">
            <Masked text={app.name} />
          </strong>
        )}
        <span className="text-sm">
          {app.verified ? 'Verified by this site' : 'Unverified application'}
        </span>
      </Row>
      {app.description && (
        <p className="break-words text-sm">
          <Masked text={app.description} />
        </p>
      )}
      <p className="text-sm text-on-surface-variant">
        Registered {new Date(app.created_at * 1000).toLocaleDateString()}
      </p>
      {app.run_with && (
        <Row gap="xs" wrap>
          <span className="text-sm">Run with</span>
          <Name of={serverCalled(app.run_with)} />
        </Row>
      )}
      {app.endorsed_by?.map(server => (
        <Row key={server} gap="xs" wrap>
          <span className="text-sm">Endorsed by</span>
          <Name of={serverCalled(server)} />
        </Row>
      ))}
      {app.run_by && (
        <p className="text-sm">
          Run by <Masked text={app.run_by} />
        </p>
      )}
      {app.owners.length > 0 && (
        <Row gap="xs" wrap>
          <span className="text-sm">Owned by</span>
          {app.owners.map((name, i) => (
            <Name key={i} of={personCalled(name)} />
          ))}
        </Row>
      )}
    </Surface>
  )
}

export function ApplicationPermissions({
  available,
  optional,
  choice,
  change,
  isAdmin = false,
}: {
  available: string[]
  optional: string[]
  choice: PermissionChoice
  change(value: PermissionChoice): void
  isAdmin?: boolean
}) {
  const servers = useStore(s => s.me?.servers)
  const rules = { allowed: available, optional }
  const picks = choice.servers
  return (
    <Stack gap="md">
      <ScopePicker
        available={available}
        selected={choice.scopes}
        picks={choice.scopes.includes('servers') ? choice.servers : []}
        isAdmin={isAdmin}
        optional={scope => optional.includes(scope)}
        change={(key, on) => change({ ...choice, scopes: toggle(choice.scopes, key, on, rules) })}
      />
      {choice.scopes.includes('servers') && (
        <Stack as="fieldset" gap="xs">
          <legend className="text-sm font-medium">
            Choose the servers this application can use
          </legend>
          {!servers?.length && <p>No joined servers available.</p>}
          {servers?.map(s => (
            <CheckRow
              key={s.name}
              label={<Name of={serverName(s)} />}
              checked={picks.includes(s.name)}
              onChange={on =>
                change({
                  ...choice,
                  servers: on ? [...picks, s.name] : picks.filter(v => v !== s.name),
                })
              }
            />
          ))}
          {picks.length > 0 && (
            <Button size="sm" place="self-start" onClick={() => change({ ...choice, servers: [] })}>
              Clear selection
            </Button>
          )}
        </Stack>
      )}
      {choice.scopes.includes('webhook.incoming') && (
        <WebhookChoice pick={choice.webhook} change={webhook => change({ ...choice, webhook })} />
      )}
    </Stack>
  )
}
