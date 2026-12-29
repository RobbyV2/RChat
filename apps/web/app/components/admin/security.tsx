'use client'

import { siteDefaults } from '../../lib/policy'
import { useState } from 'react'
import type {
  AdminAccount,
  AdminProtections,
  ReAuthBody,
  RequiredProtection,
} from '../../lib/api/gen'
import { adminRow } from '../../lib/admin_rows'
import {
  maxDeadline,
  mayExtend,
  newDeadline,
  PROTECTION_STATES,
  scopeLabel,
  SECURITY_GROUPS,
  stateLabel,
} from '../../lib/admin/security'
import { ask, asked, ops, sendTo } from '../../lib/asks'
import { orMissing } from '../../lib/api_errors'
import { useAccount } from '../../lib/client/react'
import { ROW_INSET } from '../../lib/layout'
import { setupRequired } from '../../lib/identity/protections'
import { handleName, notAName } from '../../lib/names'
import { time } from '../../lib/platform/time'
import { localInput } from '../../lib/scheduled'
import { useStore } from '../../lib/store'
import { ReAuthPrompt } from '../backup_phrase/reauth_prompt'
import { Button, Pill, TextField } from '../controls'
import { Inset, Row, Stack, Surface } from '../layout'
import { Loaded, useAccountSource, useRefreshOn, useRefreshWhen } from '../loaded'
import { Name } from '../name'
import { PageGroups } from '../settings_page'
import { SignInLinks } from '../sso/sign_in_methods'
import { useConfirmation } from '../sso/use_confirmation'
import { Dialog, FieldError } from '../ui'
import { useAccountChanges } from './account_state'
import { ConfigTrouble } from './config_state'
import { ControlRows } from './features'

const now = () => Math.floor(time().now() / 1000)

export function ProtectionOverview({ summary }: { summary: AdminProtections }) {
  const openAdmin = useStore(s => s.openAdmin)
  const restricted = useStore(s => setupRequired(s.me))
  return (
    <Stack gap="none" divided>
      {summary.no_usable_admin && (
        <Surface tone="base" radius="lg" pad="md">
          <p role="alert" className="text-sm text-error">
            No site admin can sign in and meet all requirements. Change the requirements below or
            run <code>rchat-server user clear-protections &lt;name&gt;</code> on the host.
          </p>
        </Surface>
      )}
      {summary.keys.map(key => {
        const group = SECURITY_GROUPS.find(g => g.key === key.key)
        if (!group) return null
        return (
          <Inset key={key.key} {...ROW_INSET} gap="2xs">
            <Row wrap gap="sm" lineGap="3xs" justify="between" align="baseline">
              <h3 className="text-sm font-medium">{group.label}</h3>
              <span className="text-xs text-on-surface-variant">
                {key.scope === 'off'
                  ? 'Optional'
                  : `Required for ${scopeLabel(key.scope).toLowerCase()}`}
              </span>
            </Row>
            {key.scope !== 'off' && (
              <Row gap="xs" wrap>
                {PROTECTION_STATES.map(({ id, label }) => (
                  <Button
                    key={id}
                    label={notAName(`${group.label}, ${label}, ${key[id]}`)}
                    disabled={restricted}
                    onClick={() => openAdmin('users', null, `${key.key}:${id}`)}
                  >
                    {label} <span className="tabular-nums">{key[id].toLocaleString()}</span>
                  </Button>
                ))}
              </Row>
            )}
          </Inset>
        )
      })}
    </Stack>
  )
}

export function SecuritySection() {
  const settings = useStore(siteDefaults)
  const restricted = useStore(s => setupRequired(s.me))
  const rev = useAccountChanges(s => s.rev)
  const [load, source] = useAccountSource(
    () =>
      asked(
        ask.call(ops.admin_protections, {}),
        result => result as AdminProtections | null,
        orMissing(null)
      ),
    []
  )
  useRefreshWhen(source, settings)
  useRefreshWhen(source, rev)
  useRefreshOn(source, { front: true })
  return (
    <Stack gap="md">
      <ConfigTrouble />
      <Loaded load={load} what="the protection counts">
        {summary =>
          summary ? (
            <ProtectionOverview summary={summary} />
          ) : (
            <p>Protection counts are unavailable on this server version.</p>
          )
        }
      </Loaded>
      <PageGroups
        groups={SECURITY_GROUPS.map(group => {
          const row = adminRow(group.control)
          if (!row || (restricted && group.key === 'new_password')) return null
          return {
            label: group.label,
            body: <ControlRows row={row} repair={restricted} />,
          }
        })}
      />
    </Stack>
  )
}

type Recovery = { kind: 'reset' } | { kind: 'extend'; step: RequiredProtection }

function ConfirmRecovery({
  username,
  action,
  close,
}: {
  username: string
  action: Recovery
  close: () => void
}) {
  const owner = useAccount()
  const changed = useAccountChanges(s => s.changed)
  const current = useConfirmation()
  const [date, setDate] = useState('')
  const at = now()
  const step = action.kind === 'extend' ? action.step : null
  const until = newDeadline(date, step?.deadline, at)
  async function confirm(reauth: ReAuthBody) {
    if (!current()) return
    if (step) {
      if (until === null) return
      await sendTo(
        owner,
        ask.call(ops.admin_more_time, {
          path: { username },
          body: { key: step.key, until, reauth },
        })
      )
    } else {
      await sendTo(
        owner,
        ask.call(ops.admin_reset_two_factor, {
          path: { username },
          body: { reauth },
        })
      )
    }
    if (current()) {
      changed()
      close()
    }
  }
  return (
    <Dialog
      compact
      layer="confirm"
      title={step ? 'Give more time' : 'Reset two-factor?'}
      onClose={close}
    >
      <Stack gap="md">
        <Name of={handleName(username)} look="break-words font-medium" />
        {step ? (
          <>
            <p className="text-sm text-on-surface-variant">
              Give this account up to 30 days from today to finish setting up. Dates use your local
              time.
            </p>
            <TextField
              type="datetime-local"
              label={notAName(`New deadline for ${step.label.toLowerCase()}`)}
              value={date}
              min={localInput((Math.max(at, step.deadline ?? 0) + 60) * 1000)}
              max={localInput(maxDeadline(at) * 1000)}
              onChange={e => setDate(e.target.value)}
            />
            <FieldError
              message={date && until === null ? 'Choose a later deadline within 30 days.' : null}
            />
          </>
        ) : (
          <p className="text-sm text-on-surface-variant">
            This signs the account out everywhere, removes its authenticator, recovery codes and
            remembered devices, and tells the account about the reset. Its backup phrase stays in
            place.
          </p>
        )}
        {(!step || until !== null) && (
          <SignInLinks>
            {(links, list) => (
              <>
                {list.notice}
                <ReAuthPrompt
                  key={until}
                  purpose={step ? 'admin_more_time' : 'admin_two_factor'}
                  context={step ? `${username}:${step.key}:${until}` : username}
                  links={links ?? []}
                  onBody={confirm}
                />
              </>
            )}
          </SignInLinks>
        )}
      </Stack>
    </Dialog>
  )
}

export function AccountProtections({ account, mine }: { account: AdminAccount; mine: boolean }) {
  const steps = account.protections ?? []
  const reset = !mine && account.two_factor === 'on'
  const askedToReset = useStore(
    s => s.adminPage?.item === account.user.username && s.adminPage.row === 'reset_two_factor'
  )
  const openAdmin = useStore(s => s.openAdmin)
  const [action, setAction] = useState<Recovery | null>(
    reset && askedToReset ? { kind: 'reset' } : null
  )
  if (!steps.length && !reset) return null
  return (
    <Surface tone="base" radius="lg" pad="md" gap="md">
      {steps.map(step => (
        <Row key={step.key} gap="sm" wrap>
          <Stack gap="2xs" place="min-w-40 flex-1">
            <span className="text-sm">{step.label}</span>
            {step.deadline != null && (
              <span className="text-xs text-on-surface-variant">
                Due {new Date(step.deadline * 1000).toLocaleString()}
              </span>
            )}
          </Stack>
          <Pill tone={step.state === 'overdue' ? 'danger' : 'outline'}>
            {stateLabel(step.state)}
          </Pill>
          {mayExtend(step, now()) && (
            <Button onClick={() => setAction({ kind: 'extend', step })}>Give more time</Button>
          )}
        </Row>
      ))}
      {reset && (
        <Button place="self-start" variant="danger" onClick={() => setAction({ kind: 'reset' })}>
          Reset two-factor
        </Button>
      )}
      {action && (
        <ConfirmRecovery
          username={account.user.username}
          action={action}
          close={() => {
            setAction(null)
            if (askedToReset) openAdmin('users', account.user.username)
          }}
        />
      )}
    </Surface>
  )
}
