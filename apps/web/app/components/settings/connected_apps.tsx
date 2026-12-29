'use client'
import { Ellipsis } from 'lucide-react'
import { useState } from 'react'
import { openActionMenu } from '../../lib/actions/menu'
import type { ConnectedApplication } from '../../lib/api/gen'
import { apiBaseOf, ask, ops, sendTo } from '../../lib/asks'
import { useAccount, useStore } from '../../lib/client/react'
import {
  canUncheck,
  changePermission,
  grantLabels,
  capabilities,
  devicesLine,
  narrower,
  type Access,
  type GrantAction,
} from '../../lib/identity/grants'
import { personCalled, serverCalled } from '../../lib/names'
import { errorText } from '../../lib/slices/ctx'
import { Covered } from '../covered'
import { longPress } from '../context_menu'
import { Button, CheckRow, IconButton } from '../controls'
import { Inset, Row, Stack, Surface } from '../layout'
import { Loaded, useAccountSource, useAction, useRefreshWhen } from '../loaded'
import { Name } from '../name'
import { ReportApplication } from '../oauth/report_application'
import { ScopePicker } from '../oauth/scope_picker'
import { ServerIcon } from '../server_about'
import { useConfirmation } from '../sso/use_confirmation'
import { Dialog, FieldError, Masked } from '../ui'
import { GrantHistory } from './grant_activity'
import { EncryptedGrantDialog } from './encrypted_grant'

function ChangeAccess({
  grant,
  edit,
  set,
}: {
  grant: ConnectedApplication
  edit: Access
  set(edit: Access): void
}) {
  return (
    <Stack gap="md">
      <p>Turn off access you no longer want. Adding it back will need a new approval.</p>
      <ScopePicker
        available={grant.scopes}
        selected={edit.scopes}
        optional={key =>
          canUncheck(key) && (key !== 'encrypted.send' || edit.scopes.includes('encrypted.read'))
        }
        isAdmin={grant.scopes.includes('admin')}
        change={(key, on) =>
          set({ ...edit, scopes: changePermission(grant.scopes, edit.scopes, key, on) })
        }
      />
      {(['servers', 'joins'] as const).map(key => {
        const list = edit[key]
        const join = key === 'joins'
        if (!edit.scopes.includes(join ? 'servers.join' : 'servers') || !grant[key].length)
          return null
        return (
          <Stack as="fieldset" key={key} gap="xs">
            <legend className="text-sm font-medium">
              {join ? 'Servers it can join or leave' : 'Servers it can use'}
            </legend>
            {grant[key].map(server => (
              <CheckRow
                key={server}
                checked={list.includes(server)}
                label={<Name of={serverCalled(server)} />}
                onChange={on =>
                  set({
                    ...edit,
                    [key]: on ? [...list, server] : list.filter(name => name !== server),
                  })
                }
              />
            ))}
            {join && !list.length && (
              <p role="status">Saving will remove permission to join or leave servers.</p>
            )}
          </Stack>
        )
      })}
    </Stack>
  )
}

type Choice = { action: GrantAction; grant: ConnectedApplication }
function GrantDialog({
  choice,
  close,
  refresh,
}: {
  choice: Choice
  close(): void
  refresh(): void
}) {
  const { action, grant } = choice
  const [webhooks, setWebhooks] = useState(true)
  const account = useAccount()
  const current = useConfirmation()
  const { busy, error, run } = useAction()
  const [edit, set] = useState<Access>(grant)
  if (action === 'encrypted')
    return <EncryptedGrantDialog grant={grant} close={close} refresh={refresh} />
  const path = { id: grant.id }
  const confirm = () =>
    void run(
      async () => {
        if (!current()) return
        switch (action) {
          case 'change':
            await sendTo(account, ask.call(ops.narrow_grant, { path, body: narrower(grant, edit) }))
            break
          case 'sign_out':
            await sendTo(account, ask.call(ops.sign_out_application, { path }))
            break
          case 'remove':
            await sendTo(account, ask.call(ops.remove_connection, { path, query: { webhooks } }))
            break
          case 'activity':
            return
        }
        if (current()) {
          refresh()
          close()
        }
      },
      { text: errorText }
    )
  return (
    <Dialog
      layer="confirm"
      title={grantLabels[action]}
      onClose={() => {
        if (!busy) close()
      }}
    >
      <Stack gap="md" look="wrap-anywhere">
        <strong>
          <Masked text={grant.application.name} />
        </strong>
        {action === 'activity' && <GrantHistory id={grant.id} />}
        {action === 'change' && (
          <Stack as="fieldset" gap="md" disabled={busy}>
            <ChangeAccess grant={grant} edit={edit} set={set} />
          </Stack>
        )}
        {action === 'sign_out' && (
          <p>
            This ends the application’s sessions on every device. Your permissions stay in place for
            the next sign-in.
          </p>
        )}
        {action === 'remove' && (
          <p>
            This signs the application out everywhere and removes its access to your account. It may
            keep data it already copied. Messages it sent stay in their conversations.
          </p>
        )}
        {action === 'remove' && (
          <CheckRow
            label="Also delete the webhooks it added"
            checked={webhooks}
            onChange={setWebhooks}
            disabled={busy}
          />
        )}
        {error && <FieldError message={error} />}
        <Row gap="sm" wrap justify="end">
          <Button onClick={close} disabled={busy}>
            {action === 'activity' ? 'Done' : 'Cancel'}
          </Button>
          {action !== 'activity' && (
            <Button
              variant={action === 'change' ? 'filled' : 'danger'}
              onClick={confirm}
              disabled={busy}
            >
              {action === 'change' ? 'Save changes' : grantLabels[action]}
            </Button>
          )}
        </Row>
      </Stack>
    </Dialog>
  )
}

const date = (when: number) => new Date(when * 1000).toLocaleDateString()
function GrantRow({
  grant,
  choose,
}: {
  grant: ConnectedApplication
  choose(choice: Choice): void
}) {
  const app = grant.application
  const pending = !grant.e2ee_device_id && !!grant.encrypted_review_until
  const approved = useStore(
    s =>
      s.settings.oauth_provider === true &&
      s.settings.application_encrypted_access === true &&
      s.settings.e2ee === true &&
      s.e2ee.device?.state === 'active' &&
      s.e2ee.holdsKey &&
      !s.e2ee.keyAlarm
  )
  const encrypted = !app.paused && approved && (pending || !!grant.e2ee_device_id)
  const account = useAccount()
  const current = useConfirmation()
  const pick = (action: GrantAction) => {
    if (current()) choose({ action, grant })
  }
  const menu = (x: number, y: number) => {
    if (current())
      openActionMenu(
        x,
        y,
        { kind: 'application_grant', now: current, select: pick, encrypted },
        undefined,
        account
      )
  }
  return (
    <Surface
      as="li"
      tone="low"
      radius="lg"
      pad="md"
      gap="sm"
      look="@container wrap-anywhere"
      {...longPress(menu)}
    >
      <Row gap="sm" wrap justify="between">
        <Covered what="value" place="size-10 shrink-0" look="overflow-hidden rounded-lg">
          {app.icon_kind === 'png' ? (
            <img
              alt=""
              src={
                apiBaseOf(account) +
                '/applications/' +
                encodeURIComponent(app.id) +
                '/icon?rev=' +
                app.rev
              }
              className="size-full"
            />
          ) : (
            <ServerIcon seed={app.id} name={app.name} kind="identicon" color={app.icon_color} />
          )}
        </Covered>
        <Stack gap="2xs" place="flex-1" look="@max-3xs:order-last @max-3xs:basis-full">
          <h3 className="font-medium">
            <Masked text={app.name} />
          </h3>
          <p className="text-sm text-on-surface-variant">
            {app.verified ? 'Verified by this site' : 'Unverified application'}
            {app.paused && ' · Paused'}
          </p>
        </Stack>
        <IconButton
          icon={Ellipsis}
          label="Application actions"
          data-icon-only
          onClick={event => {
            const rect = event.currentTarget.getBoundingClientRect()
            menu(rect.left, rect.bottom)
          }}
        />
      </Row>
      <Stack gap="2xs" text="sm">
        {app.run_by && (
          <p>
            Run by <Masked text={app.run_by} />
          </p>
        )}
        {app.owners.length > 0 && (
          <Row gap="xs" lineGap="2xs" align="baseline" wrap>
            <span>Made by</span>
            {app.owners.map((name, i) => (
              <Name key={i} of={personCalled(name)} />
            ))}
          </Row>
        )}
        <p className="text-on-surface-variant">
          Allowed {date(grant.granted_at)} ·{' '}
          {grant.last_used_at ? 'Last used ' + date(grant.last_used_at) : 'Never used'}
        </p>
        <p>{devicesLine(grant.devices) ?? 'Signed out everywhere'}</p>
      </Stack>
      <Stack gap="2xs" as="ul" text="sm">
        {capabilities(grant.scopes, grant.servers, []).map(group => (
          <li key={group.group} className={group.warning ? 'font-medium text-error' : undefined}>
            {group.lines.map(d => d.line).join(' · ')}
          </li>
        ))}
        {grant.scopes.includes('servers') && (
          <li>
            <Row wrap gap="xs" lineGap="2xs" align="baseline">
              {!grant.servers.length ? 'No servers' : 'Server access'}
              {grant.servers.map(name => (
                <Name key={name} of={serverCalled(name)} />
              ))}
            </Row>
          </li>
        )}
        {grant.scopes.includes('servers.join') && (
          <li>
            <Row wrap gap="xs" lineGap="2xs" align="baseline">
              {!grant.joins.length ? 'Any server you could join' : 'Can join or leave'}
              {grant.joins.map(name => (
                <Name key={name} of={serverCalled(name)} />
              ))}
            </Row>
          </li>
        )}
      </Stack>
      {(pending || grant.e2ee_device_id) && (
        <Stack gap="xs" text="sm">
          {pending && grant.encrypted_review_until && (
            <p>
              <Masked text={app.name} /> asks to read your encrypted chats. Review by{' '}
              {new Date(grant.encrypted_review_until * 1000).toLocaleString()}.
            </p>
          )}
          {encrypted ? (
            <Button size="sm" place="self-start" onClick={() => pick('encrypted')}>
              {pending ? 'Review' : 'Change encrypted access'}
            </Button>
          ) : (
            <p>
              Open Connected applications on an approved encryption device to review these chats.
            </p>
          )}
        </Stack>
      )}
      <Row gap="sm" wrap>
        <Button size="sm" onClick={() => pick('activity')}>
          {grantLabels.activity}
        </Button>
        <Button size="sm" onClick={() => pick('change')}>
          {grantLabels.change}
        </Button>
        <ReportApplication application={app} />
      </Row>
    </Surface>
  )
}

export function ConnectedApps() {
  const [load, source] = useAccountSource(() => ask.call(ops.connected_applications, {}), [])
  const revision = useStore(s => s.grantsRevision)
  const enabled = useStore(s => s.settings.oauth_provider === true)
  const [choice, choose] = useState<Choice | null>(null)
  useRefreshWhen(source, revision)
  return (
    <Stack as="section" gap="sm" look="wrap-anywhere">
      {!enabled && (
        <Inset as="p" pad="md" inset="sides" text="sm">
          Sign-in for other services is turned off on this site.
        </Inset>
      )}
      <Loaded load={load} what="connected applications">
        {items =>
          items.length ? (
            <Stack as="ul" gap="sm">
              {items.map(grant => (
                <GrantRow key={grant.id} grant={grant} choose={choose} />
              ))}
            </Stack>
          ) : (
            <Inset as="p" pad="md" inset="sides" text="sm" ink="muted">
              No applications are connected to this account.
            </Inset>
          )
        }
      </Loaded>
      {choice && (
        <GrantDialog choice={choice} close={() => choose(null)} refresh={() => source.refresh()} />
      )}
    </Stack>
  )
}
