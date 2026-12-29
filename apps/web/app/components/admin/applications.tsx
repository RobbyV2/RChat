'use client'

import { useState } from 'react'
import type { AdminApplication, ApplicationReview, ModerateApplication } from '../../lib/api/gen'
import { adminRow, APPLICATION_CONTROLS } from '../../lib/admin_rows'
import { ask, ops, sendTo } from '../../lib/asks'
import { useAccount, useStore } from '../../lib/client/react'
import { ADMIN_NOTE, scopeDef } from '../../lib/identity/consent'
import { ROW_INSET } from '../../lib/layout'
import { handleName, serverCalled } from '../../lib/names'
import { errorText } from '../../lib/slices/ctx'
import { Button, Select, TextField } from '../controls'
import { Covered } from '../covered'
import { Grid, Inset, Row, Stack, Surface } from '../layout'
import { Loaded, useAccountSource, useAction, useRefreshOn } from '../loaded'
import { Name, NameInput } from '../name'
import { PageGroups } from '../settings_page'
import { useConfirmation } from '../sso/use_confirmation'
import { Dialog, FieldError, Masked, fieldCls } from '../ui'
import { ControlRows } from './features'
import { ProxyApps } from './proxy_apps'

const filters = [
  ['', 'All applications'],
  ['pending', 'Awaiting review'],
  ['paused', 'Paused'],
  ['unowned', 'No active owner'],
  ['verified', 'Verified'],
  ['metadata', 'Metadata documents'],
  ['proxy', 'Proxy applications'],
]

function Identity({ app }: { app: AdminApplication }) {
  return (
    <Stack gap="xs" place="min-w-0 flex-1">
      <h3 className="font-medium break-words">
        <Masked text={app.name} />
      </h3>
      <p className="break-all text-xs text-on-surface-variant">
        <Covered what="address">{app.id}</Covered>
      </p>
      <p className="text-sm">
        {app.verified ? 'Verified' : 'Unverified'} · {app.grants}{' '}
        {app.grants === 1 ? 'grant' : 'grants'}
        {app.paused && ' · Paused'}
        {app.admin_requested && ' · Awaiting review'}
        {app.may_ask_admin && ' · May ask for site administration'}
      </p>
    </Stack>
  )
}

function ApplicationList({ q, filter }: { q: string; filter: string }) {
  const openAdmin = useStore(s => s.openAdmin)
  const [cursors, setCursors] = useState<string[]>([])
  const after = cursors.at(-1)
  const [load, source] = useAccountSource(
    () => ask.call(ops.admin_list_applications, { query: { q, filter, after } }),
    [q, filter, after]
  )
  useRefreshOn(source, { front: true })
  return (
    <Stack gap="sm">
      <Loaded load={load} hold={false} what="applications" empty="No applications found.">
        {items => (
          <>
            {!items.length && <p>No applications found.</p>}
            {items.map(app => (
              <Inset key={app.id} {...ROW_INSET} border="bottom">
                <Row gap="sm" wrap>
                  <Identity app={app} />
                  <Button onClick={() => openAdmin('applications', app.id)}>Review</Button>
                </Row>
              </Inset>
            ))}
            {items.length === 50 && (
              <Button onClick={() => setCursors([...cursors, items[items.length - 1].id])}>
                Next page
              </Button>
            )}
          </>
        )}
      </Loaded>
      {after && <Button onClick={() => setCursors(cursors.slice(0, -1))}>Previous page</Button>}
    </Stack>
  )
}

export function ApplicationsSection() {
  const supported = useStore(s => s.settings.oauth_provider && s.settings.proxy_apps === 'admins')
  const [filter, setFilter] = useState('')
  const [q, setQuery] = useState('')
  const [search, setSearch] = useState('')
  return (
    <Stack gap="md">
      <Grid
        as="form"
        cols="cards"
        align="end"
        gap="sm"
        onSubmit={e => {
          e.preventDefault()
          setSearch(q.trim())
        }}
      >
        <TextField
          type="search"
          label="Search by application name or client ID"
          value={q}
          onChange={e => setQuery(e.target.value)}
        />
        <Row gap="sm" wrap align="end">
          <Select
            label="Filter applications"
            value={filter}
            onChange={e => setFilter(e.target.value)}
          >
            {filters.map(([value, label]) => (
              <option key={value} value={value}>
                {label}
              </option>
            ))}
          </Select>
          <Button type="submit" variant="filled">
            Search
          </Button>
        </Row>
      </Grid>
      {supported && <ProxyApps />}
      <ApplicationList key={JSON.stringify([search, filter])} q={search} filter={filter} />
      <PageGroups
        groups={APPLICATION_CONTROLS.map(key => {
          const row = adminRow(key)
          return row ? { label: row.label, body: <ControlRows row={row} /> } : null
        })}
      />
    </Stack>
  )
}

export function ApplicationPage({ id }: { id: string }) {
  const [load, source] = useAccountSource(
    () => ask.call(ops.admin_review_application, { path: { id } }),
    [id]
  )
  useRefreshOn(source, { front: true })
  return (
    <Loaded load={load} what="the application">
      {review => <ApplicationReviewPanel review={review} refresh={() => source.refresh()} />}
    </Loaded>
  )
}

type Action = ModerateApplication | { action: 'allow_admin' | 'decline_admin' | 'withdraw_admin' }
type Decision = { change: Action; title: string; body: string }

function Confirm({
  app,
  decision,
  close,
  refresh,
}: {
  app: AdminApplication
  decision: Decision
  close(): void
  refresh(): void
}) {
  const current = useConfirmation()
  const account = useAccount()
  const openAdmin = useStore(s => s.openAdmin)
  const { busy, error, run } = useAction()
  const { change, title, body } = decision
  const path = { id: app.id }
  const apply = () =>
    void run(
      async () => {
        if (!current()) return
        switch (change.action) {
          case 'allow_admin':
            await sendTo(account, ask.call(ops.admin_allow_admin_scope, { path }))
            break
          case 'decline_admin':
          case 'withdraw_admin':
            await sendTo(account, ask.call(ops.admin_disallow_admin_scope, { path }))
            break
          default:
            await sendTo(account, ask.call(ops.admin_moderate_application, { path, body: change }))
        }
        if (!current()) return
        close()
        if (change.action === 'delete') openAdmin('applications')
        else refresh()
      },
      { text: errorText }
    )
  return (
    <Dialog
      layer="confirm"
      title={title}
      onClose={() => {
        if (!busy) close()
      }}
    >
      <Stack gap="md">
        <Identity app={app} />
        {change.action === 'assign_owner' && <Name of={handleName(change.username)} />}
        {change.action === 'permission' && (
          <strong>{scopeDef(change.scope)?.line ?? change.scope}</strong>
        )}
        <p>{body}</p>
        <FieldError message={error} />
        <Row gap="sm" wrap justify="end">
          <Button onClick={close} disabled={busy}>
            Cancel
          </Button>
          <Button
            onClick={apply}
            disabled={busy}
            variant={change.action === 'delete' ? 'danger' : 'filled'}
          >
            {title}
          </Button>
        </Row>
      </Stack>
    </Dialog>
  )
}

const when = (at: number) => new Date(at * 1000).toLocaleString()

export function ApplicationReviewPanel({
  review,
  refresh,
}: {
  review: ApplicationReview
  refresh(): void
}) {
  const app = review.application
  const [decision, setDecision] = useState<Decision | null>(null)
  const [username, setUsername] = useState('')
  const confirm = (change: Action, title: string, body: string) => () =>
    setDecision({ change, title, body })
  const openAdmin = useStore(s => s.openAdmin)
  const scopes = [...new Set([...review.scopes, ...review.scopes_off])]
  if (review.kind === 'proxy')
    return (
      <Stack gap="lg">
        <Button place="self-start" onClick={() => openAdmin('applications')}>
          Back to applications
        </Button>
        <ProxyApps id={app.id} />
      </Stack>
    )
  return (
    <Stack gap="lg">
      <Button place="self-start" onClick={() => openAdmin('applications')}>
        Back to applications
      </Button>
      <Surface tone="low" radius="lg" pad="md" gap="sm">
        <Identity app={app} />
        <p className="text-sm">
          {review.kind} · {review.source} ·{' '}
          {review.last_used_at ? 'Last used ' + when(review.last_used_at) : 'Never used'} ·{' '}
          {review.reports} {review.reports === 1 ? 'report' : 'reports'}
        </p>
        <Row gap="sm" wrap>
          {review.paused_by === 'site' ? (
            <Button
              onClick={confirm(
                { action: 'resume' },
                'Resume',
                'Allow this application to sign people in again.'
              )}
            >
              Resume
            </Button>
          ) : (
            <Button
              onClick={confirm(
                { action: 'pause' },
                'Pause',
                'Prevent sign-ins and block access until the site resumes this application.'
              )}
            >
              Pause
            </Button>
          )}
          {app.verified ? (
            <Button
              onClick={confirm(
                { action: 'unverify' },
                'Unverify',
                'Remove the verification mark from this application.'
              )}
            >
              Unverify
            </Button>
          ) : (
            <Button
              onClick={confirm(
                { action: 'verify' },
                'Verify',
                'Confirm that you checked who operates this application and its sign-in destinations.'
              )}
            >
              Verify
            </Button>
          )}
        </Row>
      </Surface>
      <Stack gap="sm">
        <h3 className="font-medium">Owners</h3>
        {!review.owners.length && <p>No owners.</p>}
        {review.owners.map(owner => (
          <Row key={owner.uid} gap="sm" wrap>
            {owner.seat ? (
              <Name of={serverCalled(owner.seat)} />
            ) : owner.username ? (
              <Name of={handleName(owner.username)} />
            ) : (
              <span>Deleted account</span>
            )}
            <span className="text-sm text-on-surface-variant">{owner.state}</span>
            {!owner.seat && owner.state === 'lapsed' && (
              <Button
                onClick={confirm(
                  { action: 'remove_lapsed_owner', uid: owner.uid },
                  'Remove lapsed owner',
                  'The site will notify this person and remove their ownership. This clears verification.'
                )}
              >
                Remove lapsed owner
              </Button>
            )}
          </Row>
        ))}
        <Stack as="label" gap="xs">
          <span className="text-sm">New owner’s username</span>
          <NameInput
            value={username}
            onChange={e => setUsername(e.target.value)}
            className={fieldCls}
            autoComplete="off"
          />
        </Stack>
        <Button
          place="self-start"
          disabled={!username.trim()}
          onClick={confirm(
            { action: 'assign_owner', username: username.trim() },
            'Assign owner',
            'Give this person equal ownership. This clears verification and closes open proposals.'
          )}
        >
          Assign owner
        </Button>
      </Stack>
      <Stack gap="sm">
        <h3 className="font-medium">Sign-in destinations</h3>
        {!review.redirect_uris.length && <p>No redirect addresses.</p>}
        {review.redirect_uris.map(uri => (
          <p key={uri} className="break-all text-sm">
            <Covered what="address">{uri}</Covered>
          </p>
        ))}
      </Stack>
      <Stack gap="sm">
        <h3 className="font-medium">May ask for site administration</h3>
        <p className="text-sm">{ADMIN_NOTE}</p>
        {app.admin_requested ? (
          <Row gap="sm" wrap>
            <Button
              onClick={confirm(
                { action: 'allow_admin' },
                'Approve request',
                'The application can ask for site administration. Each administrator must still grant it.'
              )}
            >
              Approve request
            </Button>
            <Button
              onClick={confirm(
                { action: 'decline_admin' },
                'Decline request',
                'The owners will see that the site declined their request.'
              )}
            >
              Decline request
            </Button>
          </Row>
        ) : app.may_ask_admin ? (
          <Button
            place="self-start"
            onClick={confirm(
              { action: 'withdraw_admin' },
              'Withdraw approval',
              'Existing grants immediately lose site administration access.'
            )}
          >
            Withdraw approval
          </Button>
        ) : (
          <p className="text-sm">No pending request from the owners.</p>
        )}
      </Stack>
      <Stack gap="sm">
        <h3 className="font-medium">Permissions</h3>
        {!scopes.length && <p>No permissions requested.</p>}
        {scopes.map(scope => {
          const off = review.scopes_off.includes(scope)
          const title = off ? 'Turn on' : 'Turn off'
          return (
            <Row gap="md" key={scope} wrap>
              <span className="min-w-0 flex-1 text-sm">
                {scopeDef(scope)?.line ?? scope}
                {off && ' · Off'}
              </span>
              <Button
                onClick={confirm(
                  { action: 'permission', scope, enabled: off },
                  title,
                  off
                    ? 'The application can ask again. Existing grants stay unchanged.'
                    : 'Existing grants lose this permission immediately.'
                )}
              >
                {title}
              </Button>
            </Row>
          )
        })}
      </Stack>
      <Stack gap="sm">
        <h3 className="font-medium">Recent changes</h3>
        {!review.audit.length && <p>No recent changes.</p>}
        {review.audit.map(entry => (
          <Row key={entry.id} gap="sm" wrap justify="between">
            <span className="text-sm">{entry.action}</span>
            <span className="text-xs text-on-surface-variant">{when(entry.at)}</span>
          </Row>
        ))}
      </Stack>
      <Button
        place="self-start"
        variant="danger"
        onClick={confirm(
          { action: 'delete' },
          'Delete application',
          'End every connection and permanently delete this application. This cannot be undone.'
        )}
      >
        Delete application
      </Button>
      {decision && (
        <Confirm
          app={app}
          decision={decision}
          close={() => setDecision(null)}
          refresh={() => {
            setUsername('')
            refresh()
          }}
        />
      )}
    </Stack>
  )
}
