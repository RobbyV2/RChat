'use client'

import { useState } from 'react'
import type { ApplicationDetail, ApplicationEdit, ApplicationOutcome } from '../../../lib/api/gen'
import { apiOriginOf, ask, ops, sendTo } from '../../../lib/asks'
import { useAccount, useStore } from '../../../lib/client/react'
import { serviceHost } from '../../../lib/identity/metadata'
import { errorText } from '../../../lib/slices/ctx'
import { Button, TextArea, TextField } from '../../controls'
import { Row, Stack, Surface } from '../../layout'
import { Loaded, useAccountSource, useAction, useRefreshWhen } from '../../loaded'
import { ApplicationIdentity } from '../../oauth/application_permissions'
import { ReportApplication } from '../../oauth/report_application'
import { useConfirmation } from '../../sso/use_confirmation'
import { Chips, Dialog, FieldError, Masked } from '../../ui'
import { ConfirmSecret, CopyValue, type CredentialAction } from './credentials'
import { AppPeople, Proposals } from './people'
import { SignIn, SignInLink } from './sign_in'
import { TrySignIn } from './try_sign_in'
import { Deliveries } from './deliveries'

const tabs = [
  'Overview',
  'Sign-in',
  'Sign-in link',
  'People',
  'Proposals',
  'Audit',
  'Deliveries',
] as const
type Tab = (typeof tabs)[number]

type Action = () => Promise<ApplicationOutcome | void>
export type Editor = {
  detail: ApplicationDetail
  owner: boolean
  saveLabel: string
  revision: number
  refresh(): void
  edit(value: ApplicationEdit): void
  apply(action: Action): void
  credential(action: CredentialAction): void
  confirm(title: string, line: string, action: Action): void
}

function Audit({ id, revision }: { id: string; revision: number }) {
  const [load, source] = useAccountSource(
    () => ask.call(ops.application_audit, { path: { id } }),
    [id]
  )
  useRefreshWhen(source, revision)
  return (
    <Loaded load={load} what="application activity" empty="No changes yet.">
      {entries => (
        <Stack gap="sm">
          {entries.map(entry => (
            <Row key={entry.id} gap="sm" wrap justify="between">
              <span className="min-w-0 grow basis-40 wrap-anywhere">
                {entry.action.startsWith('site.')
                  ? entry.action.slice(5).replaceAll('_', ' ') + ' by the site'
                  : entry.action}
              </span>
              <span className="text-sm text-on-surface-variant">
                {new Date(entry.at * 1000).toLocaleString()}
              </span>
            </Row>
          ))}
        </Stack>
      )}
    </Loaded>
  )
}

function PublicCard({ id, revision }: { id: string; revision: number }) {
  const [load, source] = useAccountSource(
    () => ask.call(ops.application_card, { path: { id } }),
    [id]
  )
  useRefreshWhen(source, revision)
  return (
    <Loaded load={load} what="the public application card">
      {card => (
        <Stack gap="sm">
          <ApplicationIdentity application={card} />
          <ReportApplication application={card} />
        </Stack>
      )}
    </Loaded>
  )
}

function Overview({ editor, back }: { editor: Editor; back(): void }) {
  const account = useAccount()
  const { detail, owner, saveLabel, edit, credential, confirm, apply } = editor
  const { application: app, settings, secrets } = detail
  const { id } = app
  const [name, setName] = useState(settings.name)
  const [description, setDescription] = useState(settings.description ?? '')
  const [homepage, home] = useState(settings.homepage_url ?? '')
  const [privacy, policy] = useState(settings.privacy_url ?? '')
  const [terms, setTerms] = useState(settings.terms_url ?? '')
  return (
    <Stack gap="lg">
      <Stack gap="md">
        <h3 className="font-medium">Public application card</h3>
        <PublicCard id={id} revision={editor.revision} />
        <CopyValue text={id} label="Client ID" />
        <p>Client type · {settings.client_type}</p>
        <CopyValue
          text={apiOriginOf(account) + '/.well-known/openid-configuration'}
          label="Discovery URL"
        />
      </Stack>
      <TrySignIn detail={detail} />
      {app.role !== 'viewer' && (
        <Stack gap="sm">
          <TextArea
            label="Description"
            value={description}
            rows={3}
            maxLength={500}
            onChange={e => setDescription(e.target.value)}
          />
          <Button
            place="self-start"
            disabled={description === (settings.description ?? '')}
            onClick={() => edit({ change: 'description', description: description.trim() || null })}
          >
            Save description
          </Button>
        </Stack>
      )}
      {owner && !serviceHost(id) && (
        <>
          <Stack gap="sm">
            <TextField
              label="Application name"
              maxLength={32}
              value={name}
              onChange={e => setName(e.target.value)}
            />
            <Button
              place="self-start"
              disabled={!name.trim() || name === settings.name}
              onClick={() => edit({ change: 'name', name: name.trim() })}
            >
              {saveLabel} name
            </Button>
            <Stack as="label" gap="xs">
              <span className="text-sm">
                Application icon · PNG, 64 to 512 pixels square, up to 256 KiB
              </span>
              <TextField
                type="file"
                named="outside"
                accept="image/png"
                onChange={e => {
                  const file = e.target.files?.[0]
                  e.currentTarget.value = ''
                  if (file)
                    apply(() =>
                      sendTo(
                        account,
                        ask.call(ops.set_application_icon, { path: { id }, body: file })
                      )
                    )
                }}
              />
            </Stack>
            {app.icon_kind === 'png' && (
              <Button
                place="self-start"
                onClick={() =>
                  apply(() =>
                    sendTo(account, ask.call(ops.reset_application_icon, { path: { id } }))
                  )
                }
              >
                Reset icon
              </Button>
            )}
          </Stack>
          <Stack gap="sm">
            <TextField label="Website" value={homepage} onChange={e => home(e.target.value)} />
            <TextField
              label="Privacy policy"
              value={privacy}
              onChange={e => policy(e.target.value)}
            />
            <TextField label="Terms" value={terms} onChange={e => setTerms(e.target.value)} />
            <Button
              place="self-start"
              onClick={() =>
                edit({
                  change: 'links',
                  homepage_url: homepage.trim() || null,
                  privacy_url: privacy.trim() || null,
                  terms_url: terms.trim() || null,
                })
              }
            >
              {saveLabel} links
            </Button>
          </Stack>
          {settings.client_type === 'confidential' && (
            <Stack gap="sm">
              <h3 className="font-medium">Client secrets</h3>
              {!secrets.length && <p>No active secrets.</p>}
              {secrets.map(secret => (
                <Surface key={secret.id} tone="low" radius="md" pad="md" gap="xs">
                  <span className="break-all text-sm">
                    <Masked text={secret.id} />
                  </span>
                  <p className="text-sm">
                    Issued {new Date(secret.created_at * 1000).toLocaleDateString()} ·{' '}
                    {secret.last_used_at
                      ? 'Last used ' + new Date(secret.last_used_at * 1000).toLocaleString()
                      : 'Never used'}
                  </p>
                  <Button
                    variant="danger"
                    place="self-start"
                    onClick={() => credential({ kind: 'revoke', key: secret.id })}
                  >
                    Revoke secret
                  </Button>
                </Surface>
              ))}
              <Button place="self-start" onClick={() => credential({ kind: 'issue' })}>
                Issue client secret
              </Button>
            </Stack>
          )}
        </>
      )}
      {owner && (
        <Row gap="sm" wrap>
          {app.paused ? (
            <Button onClick={() => edit({ change: 'resume' })}>Resume application</Button>
          ) : (
            <Button
              onClick={() =>
                confirm(
                  'Pause application',
                  'This immediately stops sign-ins and access through this application.',
                  () =>
                    sendTo(
                      account,
                      ask.call(ops.edit_application, { path: { id }, body: { change: 'pause' } })
                    )
                )
              }
            >
              Pause application
            </Button>
          )}
          <Button
            variant="danger"
            onClick={() =>
              confirm(
                'Delete application',
                'Deleting ends every connection. Other owners must agree. This cannot be undone.',
                async () => {
                  const result = await sendTo(
                    account,
                    ask.call(ops.delete_application, { path: { id } })
                  )
                  if (result.status === 'applied') back()
                  return result
                }
              )
            }
          >
            Delete application
          </Button>
        </Row>
      )}
    </Stack>
  )
}

type Decision = { title: string; line: string; action: Action }
function Workspace({
  detail,
  back,
  refresh,
  revision,
}: {
  detail: ApplicationDetail
  back(): void
  refresh(): void
  revision: number
}) {
  const account = useAccount()
  const current = useConfirmation()
  const { busy, error, run } = useAction()
  const [tab, pick] = useState<Tab>('Overview')
  const [credential, setCredential] = useState<CredentialAction | null>(null)
  const [decision, decide] = useState<Decision | null>(null)
  const [note, setNote] = useState('')
  const app = detail.application
  const id = app.id
  const [people, roster] = useAccountSource(
    () => ask.call(ops.application_members, { path: { id } }),
    [id]
  )
  useRefreshWhen(roster, revision)
  const apply = (action: Action) =>
    void run(
      async () => {
        if (!current()) return
        setNote('')
        const result = await action()
        if (!current()) return
        setNote(
          result?.status === 'open'
            ? 'Proposal sent. Follow the vote under Proposals.'
            : result && result.status !== 'applied'
              ? 'Proposal ' + result.status + '.'
              : 'Saved.'
        )
        refresh()
      },
      { text: errorText }
    )
  const edit = (body: ApplicationEdit) =>
    apply(() => sendTo(account, ask.call(ops.edit_application, { path: { id }, body })))
  const owner = app.role === 'owner'
  return (
    <Stack gap="md">
      <Row gap="sm" lineGap="2xs" wrap align="baseline">
        <h3 className="min-w-0 font-medium wrap-anywhere">
          <Masked text={app.name} />
        </h3>
        <span className="text-sm text-on-surface-variant">{app.role}</span>
      </Row>
      <Chips
        label="Application pages"
        compact
        automatic
        value={tab}
        options={tabs
          .filter(
            value => app.role !== 'viewer' || (value !== 'Sign-in link' && value !== 'Deliveries')
          )
          .map(value => ({ value, label: value }))}
        onChange={pick}
      />
      <FieldError message={error} />
      {note && <p role="status">{note}</p>}
      <Loaded load={people} what="the application members">
        {members => {
          const count = members.filter(
            m => m.role === 'owner' && (m.state === 'active' || m.state === 'inactive')
          ).length
          const editor: Editor = {
            detail,
            owner,
            revision,
            saveLabel: count > 1 ? 'Propose' : 'Save',
            apply,
            edit,
            credential: setCredential,
            refresh,
            confirm: (title, line, action) => decide({ title, line, action }),
          }
          return (
            <Stack as="fieldset" disabled={busy} gap="md">
              {owner && count > 1 && (
                <p className="text-sm text-on-surface-variant">
                  Most changes need {Math.floor(count / 2) + 1} of {count} owners.
                </p>
              )}
              {tab === 'Overview' && <Overview editor={editor} back={back} />}
              {tab === 'Sign-in' && <SignIn editor={editor} />}
              {tab === 'Sign-in link' && <SignInLink editor={editor} />}
              {tab === 'People' && <AppPeople editor={editor} members={members} back={back} />}
              {tab === 'Proposals' && <Proposals editor={editor} members={members} />}
              {tab === 'Audit' && <Audit id={id} revision={revision} />}
              {tab === 'Deliveries' && app.role !== 'viewer' && <Deliveries id={id} />}
            </Stack>
          )
        }}
      </Loaded>
      {credential && (
        <ConfirmSecret
          id={id}
          action={credential}
          close={() => setCredential(null)}
          refresh={refresh}
        />
      )}
      {decision && (
        <Dialog layer="confirm" title={decision.title} onClose={() => decide(null)}>
          <Stack gap="md">
            <p>{decision.line}</p>
            <Row gap="sm" wrap justify="end">
              <Button onClick={() => decide(null)}>Cancel</Button>
              <Button
                variant="filled-danger"
                onClick={() => {
                  decide(null)
                  apply(decision.action)
                }}
              >
                {decision.title}
              </Button>
            </Row>
          </Stack>
        </Dialog>
      )}
    </Stack>
  )
}

export function ApplicationEditor({ id, back }: { id: string; back(): void }) {
  const [load, source] = useAccountSource(
    () => ask.call(ops.get_application, { path: { id } }),
    [id]
  )
  const revision = useStore(s => s.applicationsRevision)
  const [local, bump] = useState(0)
  const version = revision + local
  useRefreshWhen(source, version)
  return (
    <Stack gap="sm" look="wrap-anywhere">
      <Button place="self-start" onClick={back}>
        Back to applications
      </Button>
      <Loaded load={load} what="the application">
        {detail => (
          <Workspace
            detail={detail}
            back={back}
            refresh={() => bump(n => n + 1)}
            revision={version}
          />
        )}
      </Loaded>
    </Stack>
  )
}
