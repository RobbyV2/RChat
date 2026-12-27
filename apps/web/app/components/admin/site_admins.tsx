'use client'

import { useState } from 'react'
import { ask, ops, sendTo } from '../../lib/asks'
import { adminRemoval, type SiteAdmins } from '../../lib/admin/access'
import { useAccount, useStore } from '../../lib/client/react'
import { handleName, instanceAddress, personCalled } from '../../lib/names'
import type { IssuedPassword, ReAuthBody } from '../../lib/types'
import { ReAuthPrompt } from '../backup_phrase/reauth_prompt'
import { Button, CheckRow } from '../controls'
import { Row, Stack, Surface } from '../layout'
import { Loaded, useAccountSource, useRefreshOn, useAction } from '../loaded'
import { Name, NameInput } from '../name'
import { SignInLinks } from '../sso/sign_in_methods'
import { useConfirmation } from '../sso/use_confirmation'
import { Dialog } from '../ui'
import { PasswordReveal } from './accounts'
import { useAccountChanges } from './account_state'

const accountActions = {
  temp_password: {
    label: 'New temporary password',
    warning:
      'Their old password will stop working and all their sessions will end. Their backup phrase will stay.',
  },
  sign_out: {
    label: 'Sign out everywhere',
    warning: 'All their sessions will end. Their password will stay the same.',
  },
  ban: {
    label: 'Ban site-wide',
    warning: 'This deletes the account and its messages and permanently blocks the username.',
  },
  delete: {
    label: 'Delete account',
    warning:
      'This permanently deletes the account and its messages. Its servers stay, and the username becomes available again.',
  },
} as const

type Change = { uid: number; username: string } & (
  | { action: 'grant' }
  | { action: 'revoke'; last: boolean }
  | { action: keyof typeof accountActions }
)

function ConfirmAdmin({
  change,
  close,
  done,
}: {
  change: Change
  close: () => void
  done: () => void
}) {
  const account = useAccount()
  const current = useConfirmation()
  const changed = useAccountChanges(s => s.changed)
  const [confirmed, setConfirmed] = useState(false)
  const [busy, setBusy] = useState(false)
  const [issued, setIssued] = useState<IssuedPassword | null>(null)
  const { username, action } = change
  const mine = useStore(s => s.me?.username === username)
  const last = change.action === 'revoke' && change.last
  const irreversible = action === 'delete' || action === 'ban'
  const needsCheck = last || irreversible
  const dismiss = () => {
    if (!busy) close()
  }
  const confirm = async (reauth: ReAuthBody) => {
    if (!current() || busy || (needsCheck && !confirmed)) return
    setBusy(true)
    try {
      if (action === 'revoke')
        await sendTo(
          account,
          ask.call(ops.revoke_site_admin, {
            path: { username },
            body: { reauth, confirm_last: confirmed },
          })
        )
      else if (action === 'grant')
        await sendTo(account, ask.call(ops.grant_site_admin, { body: { username, reauth } }))
      else {
        const result = await sendTo(
          account,
          ask.call(ops.admin_site_action, { path: { username }, body: { action, reauth } })
        )
        if (!current()) return
        changed()
        if (result.password) {
          setIssued(result.password)
          return
        }
      }
      if (!current()) return
      if (action === 'revoke' && mine) {
        const state = account.store.getState()
        state.closeAdmin()
        if (state.me) account.store.setState({ me: { ...state.me, is_site_admin: false } })
        await state.checkSession()
      } else done()
    } finally {
      if (current()) setBusy(false)
    }
  }
  if (issued)
    return (
      <Dialog title="New temporary password" layer="confirm" onClose={done}>
        <PasswordReveal username={username} issued={issued} onDone={done} />
      </Dialog>
    )
  const title =
    action === 'grant'
      ? 'Add a site admin?'
      : action === 'revoke'
        ? mine
          ? 'Stop being a site admin?'
          : 'Revoke site administration?'
        : accountActions[action].label + '?'
  const warning =
    action === 'grant' ? (
      <>
        They will have full control over{' '}
        <Name of={instanceAddress(account.conn.host)} look="wrap-anywhere" />, including accounts,
        settings and other site admins.
      </>
    ) : action === 'revoke' ? (
      'They will lose site administration access.'
    ) : (
      accountActions[action].warning
    )
  return (
    <Dialog title={title} layer="confirm" compact onClose={dismiss}>
      <Stack gap="md">
        <p>
          Account <Name of={handleName(username)} look="font-medium break-all" /> (#{change.uid})
        </p>
        <p>{warning}</p>
        {needsCheck && (
          <Surface tone="error" pad="md" gap="sm">
            {last && (
              <p>
                This would leave no site admin able to sign in. You will need access to the server
                to restore administration.
              </p>
            )}
            <CheckRow
              label={
                last
                  ? 'I can restore administration from the server'
                  : action === 'ban'
                    ? 'Ban this account site-wide'
                    : 'Permanently delete this account'
              }
              checked={confirmed}
              disabled={busy}
              onChange={setConfirmed}
            />
          </Surface>
        )}
        {(!needsCheck || confirmed) && (
          <SignInLinks>
            {(links, list) => (
              <>
                {list.notice}
                <ReAuthPrompt
                  purpose="site_admins"
                  context={String(change.uid)}
                  links={links ?? []}
                  onBody={confirm}
                />
              </>
            )}
          </SignInLinks>
        )}
        <Button place="self-end" onClick={dismiss} disabled={busy}>
          Cancel
        </Button>
      </Stack>
    </Dialog>
  )
}

export function SiteAdminsSection() {
  const revision = useStore(s => s.siteAdminsRevision)
  const [load, source] = useAccountSource(
    signal => ask.call(ops.site_admins, { signal }),
    [revision]
  )
  useRefreshOn(source, { front: true })
  return (
    <Loaded load={load} what="site admins">
      {site => <AdminRoster site={site} refresh={() => source.refresh()} />}
    </Loaded>
  )
}

export function AdminRoster({ site, refresh }: { site: SiteAdmins; refresh: () => void }) {
  const me = useStore(s => s.me?.username)
  const adding = useStore(s => s.adminPage?.row === 'add_site_admin')
  const account = useAccount()
  const current = useConfirmation()
  const { busy, run, error } = useAction()
  const [name, setName] = useState('')
  const [change, setChange] = useState<Change | null>(null)
  const username = name.trim().toLowerCase()
  const existing = site.admins.some(a => a.username === username)
  return (
    <Stack gap="lg">
      <p className="text-sm text-on-surface-variant">
        Site admins have full control over the instance. Only site admins can see this list.
      </p>
      <Row gap="sm" wrap>
        <span className="min-w-0 flex-1 text-sm">
          {site.admins.filter(a => a.usable).length} can sign in · Minimum {site.minimum}
        </span>
        <Button onClick={refresh}>Refresh</Button>
      </Row>
      {site.exclusive ? (
        <p className="text-sm">The config file controls who can be a site admin.</p>
      ) : (
        <Row
          as="form"
          wrap
          gap="sm"
          align="end"
          onSubmit={e => {
            e.preventDefault()
            if (username && !existing && current())
              void run(async () => {
                const target = await sendTo(
                  account,
                  ask.call(ops.admin_get_account, { path: { username } })
                )
                if (!current()) return
                if (!target.uid) throw new Error('Could not verify the account ID.')
                setChange({
                  uid: target.uid,
                  username: target.user.username,
                  action: 'grant',
                })
              })
          }}
        >
          <Stack as="label" gap="xs" text="sm" place="min-w-0 flex-1">
            Username
            <NameInput
              autoFocus={adding}
              value={name}
              onChange={e => setName(e.target.value)}
              disabled={busy}
              autoComplete="off"
              autoCapitalize="none"
              spellCheck={false}
              required
            />
          </Stack>
          <Button variant="filled" type="submit" busy={busy} disabled={!username || existing}>
            Add site admin
          </Button>
        </Row>
      )}
      {error && (
        <p role="alert" className="text-sm text-error">
          {error}
        </p>
      )}
      {existing && (
        <p role="status" className="text-sm">
          This account is already a site admin.
        </p>
      )}
      <Stack gap="sm">
        {site.admins.map(admin => {
          const { reason, last } = adminRemoval(site, admin)
          return (
            <Surface key={admin.uid} pad="md" radius="lg" gap="sm">
              <Row gap="sm" wrap>
                <Stack gap="2xs" place="min-w-0 flex-1">
                  <Name
                    of={personCalled(admin.display_name, admin.username)}
                    look="font-medium wrap-anywhere"
                  />
                  <Name
                    of={handleName(admin.username)}
                    look="text-sm text-on-surface-variant wrap-anywhere"
                  />
                </Stack>
                <Button
                  variant="danger"
                  disabled={!!reason}
                  onClick={() =>
                    setChange({ uid: admin.uid, username: admin.username, action: 'revoke', last })
                  }
                >
                  {me === admin.username ? 'Stop being a site admin' : 'Revoke'}
                </Button>
              </Row>
              <p className="text-xs text-on-surface-variant">
                {admin.usable ? 'Can sign in' : 'Cannot sign in or needs account setup'} · Since{' '}
                {new Date(admin.since * 1000).toLocaleDateString()}
                {admin.added_by ? (
                  <>
                    {' '}
                    · Added by <Name of={handleName(admin.added_by)} />
                  </>
                ) : admin.source === 'console' ? (
                  ' · Added on the server'
                ) : null}
              </p>
              {reason && <p className="text-sm text-on-surface-variant">{reason}</p>}
              {me !== admin.username && (
                <details>
                  <summary className="cursor-pointer min-h-11 leading-11 text-sm font-medium">
                    Account actions
                  </summary>
                  <Row gap="xs" wrap>
                    {(Object.keys(accountActions) as (keyof typeof accountActions)[]).map(
                      action => (
                        <Button
                          key={action}
                          variant="danger"
                          disabled={!!reason && (action === 'delete' || action === 'ban')}
                          onClick={() =>
                            setChange({ uid: admin.uid, username: admin.username, action })
                          }
                        >
                          {accountActions[action].label}
                        </Button>
                      )
                    )}
                  </Row>
                </details>
              )}
            </Surface>
          )
        })}
      </Stack>
      {change && (
        <ConfirmAdmin
          change={change}
          close={() => setChange(null)}
          done={() => {
            setChange(null)
            setName('')
            refresh()
          }}
        />
      )}
    </Stack>
  )
}
