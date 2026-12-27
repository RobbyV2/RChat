'use client'

import { useId, useState } from 'react'
import { KeyRound, ShieldX } from 'lucide-react'
import { ctxFor } from '../../lib/actions/ctx'
import { appliesTo } from '../../lib/actions/fed'
import { openActionMenu } from '../../lib/actions/menu'
import { runAction } from '../../lib/actions/registry'
import { useAccount, useClock, useStore } from '../../lib/client/react'
import {
  keyAction,
  keyConfirmation,
  keyLabel,
  shortKid,
  trustChoices,
  trustConfirm,
  type HostKey,
  type HostRow,
  type KeyAction,
} from '../../lib/fed/admin'
import type { KeyChange } from '../../lib/fed/requests'
import { hostParts } from '../../lib/invite'
import { instanceAddress } from '../../lib/names'
import { fullTimeOf, STAMP_MAX } from '../../lib/timestamps'
import type { ReAuthBody } from '../../lib/types'
import { ReAuthPrompt } from '../backup_phrase/reauth_prompt'
import { longPress } from '../context_menu'
import { Button, RadioRow } from '../controls'
import { Row, Stack, Surface } from '../layout'
import { Name, useNameLabel } from '../name'
import { SignInLinks } from '../sso/sign_in_methods'
import { useConfirmation } from '../sso/use_confirmation'
import { Dialog, Note } from '../ui'

const seen = (at: number) => (at > 0 && at <= STAMP_MAX ? fullTimeOf(at) : 'unknown')

function Fingerprint({ entry }: { entry: HostKey }) {
  return (
    <Stack as="span" gap="2xs" place="min-w-0">
      <code className="select-all text-sm break-all">{entry.kid}</code>
      <span className="text-xs text-on-surface-variant">
        {keyLabel(entry)}
        {entry.call_key && ' · Call key'}
        {entry.proven && ' · Proven'}
        {entry.was === 'retired' && ' · Previously retired'}
        {entry.was === 'seal_only' && ' · Previously for old seals only'}
        {entry.retired_at !== null && ' · Retired ' + seen(entry.retired_at)}
      </span>
      <span className="text-xs text-on-surface-variant">
        First seen {seen(entry.first_seen)} · Last seen {seen(entry.last_seen)}
      </span>
      {entry.state === 'pending' && (
        <span className="text-xs text-on-surface-variant">
          {entry.proven_hello_at === null
            ? 'No checked Hello signed with this key yet.'
            : 'Signed a checked Hello ' + seen(entry.proven_hello_at)}
        </span>
      )}
    </Stack>
  )
}

export function FedKeys({ row, busy }: { row: HostRow; busy: boolean }) {
  const account = useAccount()
  const settings = useStore(s => s.settings)
  return (
    <Surface pad="md" tone="base" gap="sm">
      <h2 className="font-medium">Signing keys</h2>
      {!row.keys.length && <Note>No keys recorded yet.</Note>}
      {row.keys.map(entry => {
        const action = keyAction(entry)
        const target = { kind: 'fed_host' as const, host: row.host, kid: entry.kid }
        const available = action && appliesTo(action, row, settings, entry.kid)
        return (
          <Surface
            key={entry.kid}
            pad="sm"
            tone="low"
            gap="sm"
            radius="lg"
            {...(available ? longPress((x, y) => openActionMenu(x, y, target, {}, account)) : {})}
          >
            <Fingerprint entry={entry} />
            {available && (
              <Button
                variant="danger"
                icon={action === 'trust' ? KeyRound : ShieldX}
                place="self-start"
                disabled={busy}
                onClick={() => {
                  const ctx = ctxFor(account.store.getState(), target, 'button', account)
                  void runAction('fed.' + action, ctx)
                }}
              >
                {action === 'trust' ? 'Trust new key' : 'Distrust key'}
              </Button>
            )}
          </Surface>
        )
      })}
    </Surface>
  )
}

export function FedKeyDialog({
  row,
  action,
  kid,
  submit,
  close,
}: {
  row: HostRow
  action: KeyAction
  kid?: string
  submit(change: KeyChange): Promise<unknown>
  close(): void
}) {
  const account = useAccount()
  const current = useConfirmation()
  const page = useStore(s => s.adminPage)
  const host = useNameLabel(instanceAddress(row.host), 'this host')
  const name = useId()
  const trust = action === 'trust'
  const choices = trustChoices(row.keys, Math.floor(useClock().now() / 1000))
  const eligible = trust
    ? choices.map(choice => row.keys.find(entry => entry.kid === choice.kid)!)
    : row.keys.filter(entry => keyAction(entry) === 'distrust')
  const [selected, select] = useState(kid ?? eligible[0]?.kid)
  const [confirming, setConfirming] = useState(false)
  const [busy, setBusy] = useState(false)
  const entry = eligible.find(key => key.kid === selected)
  const choice = trust ? choices.find(key => key.kid === selected) : null
  const confirm = choice && trustConfirm(row.host, choice)
  const dismiss = () => {
    if (!busy) close()
  }
  const apply = async (reauth: ReAuthBody) => {
    const state = account.store.getState()
    if (
      !current() ||
      !entry ||
      !confirming ||
      busy ||
      state.guest ||
      !state.me?.is_site_admin ||
      page !== state.adminPage ||
      page?.section !== 'fed' ||
      !appliesTo(action, row, state.settings, entry.kid)
    )
      return
    setBusy(true)
    try {
      await submit({ action, kid: entry.kid, reauth })
      if (current()) close()
    } finally {
      if (current()) setBusy(false)
    }
  }
  return (
    <Dialog
      title={trust ? `Trust the new key of ${host}?` : `Distrust a key of ${host}?`}
      layer="confirm"
      onClose={dismiss}
    >
      <Stack gap="md">
        <p className="text-sm wrap-anywhere">
          <Name of={instanceAddress(row.host)} look="font-semibold" />{' '}
          {trust
            ? 'is using an unrecognized key. A reinstall or a takeover can cause this. Check the full fingerprint with its operator through a separate channel.'
            : 'will no longer be recognized by the selected key. If it uses the key again, communication will stop for review.'}
        </p>
        {!confirming && eligible.length > 1 ? (
          <Stack as="fieldset" gap="sm" place="min-w-0">
            <legend>Choose one key</legend>
            {eligible.map(key => (
              <RadioRow
                key={key.kid}
                name={name}
                checked={key.kid === selected}
                onChange={() => select(key.kid)}
                label={<Fingerprint entry={key} />}
              />
            ))}
          </Stack>
        ) : (
          entry && <Fingerprint entry={entry} />
        )}
        {confirm && (
          <Surface tone={choice?.kind === 'new' ? 'low' : 'error'} pad="md" gap="xs">
            <p className="text-sm wrap-anywhere">
              {hostParts(confirm.line, row.host).map((p, i) =>
                p.host ? <Name key={i} of={instanceAddress(row.host)} /> : p.text
              )}
            </p>
            <p className="text-sm">
              RChat will ask for a fresh Hello and trust only the selected key if it signs that
              answer.
            </p>
          </Surface>
        )}
        {!entry ? (
          <Note>That key is no longer available. Close and refresh the list.</Note>
        ) : confirming ? (
          <SignInLinks>
            {(links, list) => (
              <>
                {list.notice}
                <ReAuthPrompt
                  key={entry.kid}
                  {...keyConfirmation(action, row.host, entry.kid)}
                  links={links ?? []}
                  onBody={apply}
                />
              </>
            )}
          </SignInLinks>
        ) : null}
        <Row gap="sm" wrap justify="end">
          <Button disabled={busy} onClick={dismiss}>
            Cancel
          </Button>
          {entry && !confirming && (
            <Button variant="danger" onClick={() => setConfirming(true)}>
              {!trust ? 'Distrust' : choice?.kind === 'new' ? 'Trust' : 'Re-admit'}{' '}
              {shortKid(entry.kid)}
            </Button>
          )}
        </Row>
      </Stack>
    </Dialog>
  )
}
