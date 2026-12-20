'use client'

import { useState } from 'react'
import type { ApplicationInvitation, ApplicationSummary } from '../../../lib/api/gen'
import { ask, ops, sendTo } from '../../../lib/asks'
import { useAccount, useStore } from '../../../lib/client/react'
import { Secret } from '../../../lib/secret'
import { errorText } from '../../../lib/slices/ctx'
import { Covered } from '../../covered'
import { Button, Select, TextField } from '../../controls'
import { Row, Stack, Surface } from '../../layout'
import { Loaded, useAccountSource, useAction, useRefreshWhen } from '../../loaded'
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
    <Stack
      as="form"
      gap="md"
      onSubmit={event => {
        event.preventDefault()
        register()
      }}
    >
      <h3 className="font-medium">New application</h3>
      <OwnerNotice />
      <TextField
        label="Application name"
        required
        value={name}
        maxLength={32}
        onChange={e => setName(e.target.value)}
      />
      <Select label="Client type" value={type} onChange={e => setType(e.target.value)}>
        <option value="confidential">Confidential · runs on a server</option>
        <option value="public">Public · runs on someone’s device</option>
      </Select>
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
    </Stack>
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
      <strong className="break-words">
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
        <Stack gap="xs" place="min-w-0 flex-1">
          <strong className="break-words">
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
    <Stack gap="xl">
      <Stack as="section" gap="sm">
        <h3 className="font-medium">Your applications</h3>
        <Loaded load={apps} what="your applications" empty="No applications yet.">
          {items =>
            items.length ? (
              items.map(app => (
                <ApplicationTile app={app} key={app.id} open={() => select(app.id)} />
              ))
            ) : (
              <p>No applications yet.</p>
            )
          }
        </Loaded>
      </Stack>
      <Stack as="section" gap="sm">
        <h3 className="font-medium">Invitations</h3>
        <Loaded load={invitations} what="your invitations" empty="No invitations.">
          {items =>
            items.length ? (
              items.map(invite => <Invitation invite={invite} key={invite.id} refresh={refresh} />)
            ) : (
              <p>No invitations.</p>
            )
          }
        </Loaded>
      </Stack>
      {canRegister ? (
        <Register created={select} />
      ) : (
        <p>Registration of new applications is turned off on this site.</p>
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
