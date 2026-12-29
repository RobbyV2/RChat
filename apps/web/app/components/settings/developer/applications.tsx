'use client'

import { useState } from 'react'
import type { ApplicationInvitation, ApplicationSummary } from '../../../lib/api/gen'
import { ask, ops, sendTo } from '../../../lib/asks'
import { useAccount, useStore } from '../../../lib/client/react'
import { Secret } from '../../../lib/secret'
import { errorText } from '../../../lib/slices/ctx'
import { Covered } from '../../covered'
import { Button, Select, TextField } from '../../controls'
import { Grid, Inset, Row, Stack, Surface } from '../../layout'
import { Loaded, useAccountSource, useAction, useRefreshWhen } from '../../loaded'
import { PageHeading } from '../../settings_page'
import { useConfirmation } from '../../sso/use_confirmation'
import { FieldError, Masked } from '../../ui'
import { SaveSecret } from './credentials'
import { ApplicationEditor } from './editor'
import { ServiceDescription } from './metadata'

export function OwnerNotice() {
  return (
    <p className="text-sm text-on-surface-variant">
      Your display name will appear on this application’s public page and sign-in screen as one of
      its owners.
    </p>
  )
}

function Register({ created }: { created(id: string, secret: string | null): void }) {
  const account = useAccount()
  const current = useConfirmation()
  const { busy, error, run } = useAction()
  const [name, setName] = useState('')
  const [redirect, setRedirect] = useState('')
  const [type, setType] = useState('confidential')
  const register = () =>
    void run(
      async () => {
        if (!current()) return
        const result = await sendTo(
          account,
          ask.call(ops.register_application, {
            body: {
              name: name.trim(),
              kind: 'oauth',
              client_type: type,
              redirect_uris: redirect.trim() ? [redirect.trim()] : [],
            },
          })
        )
        if (current()) created(result.client_id, result.client_secret)
      },
      { text: errorText }
    )
  return (
    <Inset
      as="form"
      pad="md"
      inset="sides"
      gap="sm"
      look="@container"
      onSubmit={event => {
        event.preventDefault()
        register()
      }}
    >
      <h2 className="text-sm font-medium">New application</h2>
      <OwnerNotice />
      <Grid cols={1} gap="sm" align="end" look="@xl:grid-cols-2">
        <TextField
          label="Application name"
          required
          value={name}
          maxLength={32}
          onChange={e => setName(e.target.value)}
        />
        <Select label="Client type" fill value={type} onChange={e => setType(e.target.value)}>
          <option value="confidential">Confidential · runs on a server</option>
          <option value="public">Public · runs on someone’s device</option>
        </Select>
      </Grid>
      <TextField
        label="Sign-in redirect address (optional)"
        value={redirect}
        placeholder="https://example.com/callback"
        onChange={e => setRedirect(e.target.value)}
      />
      <FieldError message={error} />
      <Button type="submit" variant="filled" place="self-start" disabled={busy || !name.trim()}>
        Register application
      </Button>
    </Inset>
  )
}

function Invitation({ invite, refresh }: { invite: ApplicationInvitation; refresh(): void }) {
  const account = useAccount()
  const current = useConfirmation()
  const { busy, error, run } = useAction()
  const answer = (accept: boolean) =>
    void run(
      async () => {
        if (!current()) return
        await sendTo(
          account,
          ask.call(ops.answer_application_invitation, { path: { id: invite.id }, body: { accept } })
        )
        if (current()) refresh()
      },
      { text: errorText }
    )
  return (
    <Surface tone="low" pad="md" gap="sm" radius="lg">
      <strong className="wrap-anywhere">
        <Covered what="value">
          <Masked text={invite.name} />
        </Covered>
      </strong>
      <p>
        Invited as {invite.role} · Expires {new Date(invite.expires_at * 1000).toLocaleString()}
      </p>
      {invite.role === 'owner' && <OwnerNotice />}
      <Row gap="sm" wrap>
        <Button disabled={busy} variant="filled" onClick={() => answer(true)}>
          Accept
        </Button>
        <Button disabled={busy} onClick={() => answer(false)}>
          Decline
        </Button>
      </Row>
      <FieldError message={error} />
    </Surface>
  )
}

export function ApplicationTile({ app, open }: { app: ApplicationSummary; open(): void }) {
  return (
    <Surface tone="low" pad="md" radius="lg">
      <Row gap="sm" wrap>
        <Stack gap="2xs" place="grow basis-40" look="wrap-anywhere">
          <strong>
            <Covered what="value">
              <Masked text={app.name} />
            </Covered>
          </strong>
          <p className="text-sm text-on-surface-variant">
            {app.role}
            {app.verified && ' · Verified'}
            {app.paused && ' · Paused'}
          </p>
        </Stack>
        <Button onClick={open}>Open</Button>
      </Row>
    </Surface>
  )
}

function Directory({ select }: { select(id: string, secret?: string | null): void }) {
  const canRegister = useStore(s => s.settings.application_registration !== 'nobody')
  const metadata = useStore(s => s.settings.application_metadata_documents === true)
  const revision = useStore(s => s.applicationsRevision)
  const [apps, list] = useAccountSource(() => ask.call(ops.list_applications, {}), [])
  const [invitations, inbox] = useAccountSource(() => ask.call(ops.application_invitations, {}), [])
  useRefreshWhen(list, revision)
  useRefreshWhen(inbox, revision)
  const refresh = () => {
    inbox.refresh()
    list.refresh()
  }
  return (
    <Stack gap="lg" look="wrap-anywhere">
      <Stack as="section" gap="sm">
        <PageHeading>Your applications</PageHeading>
        <Loaded load={apps} what="your applications" empty="No applications yet.">
          {items =>
            items.length ? (
              items.map(app => (
                <ApplicationTile app={app} key={app.id} open={() => select(app.id)} />
              ))
            ) : (
              <Inset as="p" pad="md" inset="sides" text="sm" ink="muted">
                No applications yet.
              </Inset>
            )
          }
        </Loaded>
      </Stack>
      <Stack as="section" gap="sm">
        <PageHeading>Invitations</PageHeading>
        <Loaded load={invitations} what="your invitations" empty="No invitations.">
          {items =>
            items.length ? (
              items.map(invite => <Invitation invite={invite} key={invite.id} refresh={refresh} />)
            ) : (
              <Inset as="p" pad="md" inset="sides" text="sm" ink="muted">
                No invitations.
              </Inset>
            )
          }
        </Loaded>
      </Stack>
      {canRegister ? (
        <Register created={select} />
      ) : (
        <Inset as="p" pad="md" inset="sides" text="sm" ink="muted">
          Registration of new applications is turned off on this site.
        </Inset>
      )}
      {canRegister && metadata && <ServiceDescription onAdopt={refresh} />}
    </Stack>
  )
}

export function DeveloperApps() {
  const [id, open] = useState<string | null>(null)
  const [secret, setSecret] = useState<Secret<string> | null>(null)
  return (
    <>
      {id ? (
        <ApplicationEditor id={id} key={id} back={() => open(null)} />
      ) : (
        <Directory
          select={(id, issued) => {
            if (issued) setSecret(Secret.of(issued))
            open(id)
          }}
        />
      )}
      {secret && <SaveSecret secret={secret} done={() => setSecret(null)} />}
    </>
  )
}
