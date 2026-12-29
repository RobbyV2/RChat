'use client'

import { useState } from 'react'
import { ask, ops, sendTo } from '../../lib/asks'
import type { AppRecord, InstalledApp } from '../../lib/apps/installed'
import { grantMember, recordViewer } from '../../lib/apps/record_tools'
import { useAccount, useStore } from '../../lib/client/react'
import { Button, Select, TextField } from '../controls'
import { Covered } from '../covered'
import { Row, Stack, Surface } from '../layout'
import { Loaded, useAccountSource, useAction } from '../loaded'
import { NameInput } from '../name'
import { CopyButton } from '../share_code'
import { useConfirmation } from '../sso/use_confirmation'
import { Masked } from '../ui'
import { Author } from './records_fields'
import { appSummary } from './view_layout'

type Props = { app: InstalledApp; record: AppRecord }

export function ClaimAccess({ app, refresh }: { app: InstalledApp; refresh: () => void }) {
  const account = useAccount()
  const session = account.lifetime.sessionMark()
  const current = useConfirmation()
  const [code, input] = useState('')
  const [notice, show] = useState('')
  const { busy, error, run } = useAction()
  if (app.dm != null || !app.definition.privileges?.length) return null
  return (
    <details
      onToggle={e => {
        if (!e.currentTarget.open) {
          input('')
          show('')
        }
      }}
    >
      <summary className={appSummary}>Use a record invitation</summary>
      <Stack
        gap="sm"
        as="form"
        look="wrap-anywhere"
        autoComplete="off"
        onSubmit={event => {
          event.preventDefault()
          void run(async () => {
            if (!current() || !recordViewer(account.store.getState(), app, account.time.now()))
              return
            const grant = await sendTo(
              account,
              ask.call(ops.app_claim_share_link, {
                path: { app: app.id },
                body: { code: code.trim() },
                signal: session,
              })
            )
            if (!current() || session.aborted) return
            input('')
            show('Claimed ' + grant.priv + ' on record ' + grant.scope + '.')
            refresh()
          })
        }}
      >
        <TextField
          label="Invitation code"
          type="password"
          value={code}
          maxLength={256}
          required
          disabled={busy}
          onChange={e => input(e.target.value)}
        />
        <Button type="submit" size="md" disabled={busy || !code.trim()}>
          Claim access
        </Button>
        {notice && (
          <p role="status">
            <Masked text={notice} />
          </p>
        )}
        {error && (
          <p role="alert" className="text-sm text-error">
            {error}
          </p>
        )}
      </Stack>
    </details>
  )
}

export function ShareRecord({ app, record }: Props) {
  const [open, expand] = useState(false)
  const account = useAccount()
  const viewer = useStore(s => recordViewer(s, app, account.time.now()))
  if (!viewer || app.dm != null || !app.definition.privileges?.length) return null
  return (
    <Stack gap="sm">
      <Button size="md" place="self-start" aria-expanded={open} onClick={() => expand(!open)}>
        {open ? 'Close sharing' : 'Share this record'}
      </Button>
      {open && (
        <Share
          key={JSON.stringify([
            account.renderKey,
            viewer,
            app.id,
            app.revision,
            record.id,
            record.version,
          ])}
          app={app}
          record={record}
          viewer={viewer}
        />
      )}
    </Stack>
  )
}

function Share({ app, record, viewer }: Props & { viewer: string }) {
  const [load] = useAccountSource(
    signal =>
      ask.call(ops.app_grants, { path: { app: app.id }, query: { scope: record.id }, signal }),
    [app.id, record.id],
    { everyMs: 30000 }
  )
  return (
    <Loaded load={load} what="permission to share this record">
      {page => {
        const available = (app.definition.privileges ?? []).filter(
          priv =>
            app.can_manage ||
            page.grants.some(
              g =>
                g.scope === record.id &&
                grantMember(g.who) === viewer &&
                g.priv === priv.name &&
                g.can_regrant
            )
        )
        return available.length ? (
          <Links app={app} record={record} choices={available.map(p => p.name)} viewer={viewer} />
        ) : (
          <p>You cannot pass on access to this record.</p>
        )
      }}
    </Loaded>
  )
}

function Links({ app, record, choices, viewer }: Props & { choices: string[]; viewer: string }) {
  const account = useAccount()
  const session = account.lifetime.sessionMark()
  const current = useConfirmation()
  const [priv, setPriv] = useState(choices[0])
  const [member, target] = useState('')
  const [uses, limit] = useState('1')
  const [code, received] = useState<{ id: number; text: string }>()
  const [message, notice] = useState('')
  const [after, cursor] = useState<number>()
  const { run, busy, error } = useAction()
  const path = { app: app.id }
  const scope = record.id
  const [load, source] = useAccountSource(
    signal => ask.call(ops.app_share_links, { path, query: { scope, after }, signal }),
    [app.id, scope, after]
  )
  const active = () =>
    current() &&
    !session.aborted &&
    recordViewer(account.store.getState(), app, account.time.now()) === viewer
  const share = () =>
    void run(async () => {
      if (!active() || !choices.includes(priv)) return
      received(undefined)
      notice('')
      if (member.trim()) {
        const who = 'u:' + member.trim()
        if (!grantMember(who)) throw new Error('Enter a local username without @.')
        await sendTo(
          account,
          ask.call(ops.app_grant, {
            path,
            body: { who, scope, priv, can_regrant: false },
            signal: session,
          })
        )
        if (active()) {
          target('')
          notice('Record access granted.')
        }
        return
      }
      const max_uses = Number(uses)
      if (!Number.isInteger(max_uses) || max_uses < 1 || max_uses > 4096)
        throw new Error('Choose 1 to 4096 uses.')
      const link = await sendTo(
        account,
        ask.call(ops.app_share_link, { path, body: { scope, priv, max_uses }, signal: session })
      )
      if (active()) {
        received({ id: link.id, text: link.code })
        cursor(undefined)
        source.refresh()
      }
    })
  const end = (id: number) =>
    void run(async () => {
      if (!active()) return
      await sendTo(
        account,
        ask.call(ops.app_end_share_link, { path: { ...path, id }, signal: session })
      )
      if (active()) {
        if (code?.id === id) received(undefined)
        notice('Invitation ended. Claimed grants remain in place.')
        source.refresh()
      }
    })
  return (
    <Surface pad="md" border gap="sm" look="wrap-anywhere">
      <p>Only existing members can claim access. A shared link ends if your authority ends.</p>
      <Stack as="fieldset" disabled={busy} place="min-w-0" gap="sm">
        <Select label="Privilege to share" value={priv} onChange={e => setPriv(e.target.value)}>
          {choices.map(name => (
            <option value={name} key={name}>
              {name}
            </option>
          ))}
        </Select>
        <Stack as="label" gap="xs">
          Give to a member, or leave empty to create a code
          <NameInput value={member} onChange={e => target(e.target.value)} />
        </Stack>
        {!member.trim() && (
          <TextField
            label="Maximum claims"
            inputMode="numeric"
            value={uses}
            onChange={e => limit(e.target.value)}
          />
        )}
        <Button size="md" disabled={!choices.includes(priv)} onClick={share}>
          {member.trim() ? 'Grant access' : 'Create invitation code'}
        </Button>
      </Stack>
      {code && (
        <Stack gap="xs">
          <p>Copy this private code now. It is shown once.</p>
          <Covered what="value">
            <code className="break-all">{code.text}</code>
          </Covered>
          <Row gap="xs" wrap>
            <CopyButton text={code.text} label="Copy invitation code" />
            <Button size="md" onClick={() => received(undefined)}>
              Hide code
            </Button>
          </Row>
        </Stack>
      )}
      {message && <p role="status">{message}</p>}
      {error && (
        <p role="alert" className="text-sm text-error">
          {error}
        </p>
      )}
      <Loaded load={load} what="active invitations">
        {page => (
          <Stack gap="sm">
            {page.links
              .filter(link => link.scope === scope)
              .map(link => (
                <Row key={link.id} gap="sm" wrap>
                  <Stack gap="2xs" place="grow basis-40">
                    <Author author={link.maker} />
                    <span className="text-sm tabular-nums text-on-surface-variant">
                      <Masked text={link.priv} /> · {link.uses} of {link.max_uses ?? 'unlimited'}{' '}
                      used
                    </span>
                  </Stack>
                  <Button size="md" variant="danger" disabled={busy} onClick={() => end(link.id)}>
                    End invitation
                  </Button>
                </Row>
              ))}
            <Row gap="xs" wrap>
              {after !== undefined && (
                <Button size="md" onClick={() => cursor(undefined)}>
                  First invitations
                </Button>
              )}
              {page.links.length === 50 && (
                <Button size="md" onClick={() => cursor(page.links.at(-1)?.id)}>
                  More invitations
                </Button>
              )}
            </Row>
          </Stack>
        )}
      </Loaded>
    </Surface>
  )
}
