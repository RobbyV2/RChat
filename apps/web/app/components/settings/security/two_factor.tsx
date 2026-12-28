'use client'
import { SecurityGroup } from './group'
import { hasAuthenticator } from '../../../lib/identity/protections'
import { useMemo, useRef, useState, type FormEvent } from 'react'
import type { LinkedProvider, ReAuthBody, TotpEnrolment } from '../../../lib/api/gen'
import { ask, ops, sendTo } from '../../../lib/asks'
import { authenticatorQr, recoverySheet } from '../../../lib/backup_qr'
import { useAccount, useStore } from '../../../lib/client/react'
import { rememberedDevice } from '../../../lib/identity/sign_in'
import {
  cleanCode,
  groupKeyText,
  issuerLabel,
  recoveryFileName,
  recoveryLeftLine,
  recoveryLine,
  recoveryText,
} from '../../../lib/identity/totp_display'
import { handleName } from '../../../lib/names'
import { sharing } from '../../../lib/platform'
import { errorText } from '../../../lib/slices/ctx'
import { ReAuthPrompt } from '../../backup_phrase/reauth_prompt'
import { Button, CheckRow } from '../../controls'
import { Grid, Row, Stack } from '../../layout'
import { Loaded, useAccountSource } from '../../loaded'
import { Name } from '../../name'
import { useConfirmation } from '../../sso/use_confirmation'
import { Dialog, FieldError } from '../../ui'
import { AuthenticatorField } from './code_field'

type Action = 'totp_on' | 'totp_off' | 'recovery_codes'
const title = {
  totp_on: 'Set up an authenticator app',
  totp_off: 'Turn off two-factor',
  recovery_codes: 'Get new recovery codes',
}

export function RecoveryList({ codes, done }: { codes: string[]; done(): void }) {
  const account = useAccount()
  const current = useConfirmation()
  const { host } = account.conn
  const share = sharing(account, current)
  const [saved, setSaved] = useState(false)
  const [note, setNote] = useState('')
  const action = async (result: boolean | Promise<boolean>, success: string, failure: string) => {
    const ok = await result
    if (current()) setNote(ok ? success : failure)
  }
  return (
    <Stack gap="md" look="@container">
      <p>
        Each code works once when you can’t use your authenticator app. Save them now. You won’t see
        this list again.
      </p>
      <Grid as="ol" cols={1} gap="sm" lineGap="2xs" look="@sm:grid-cols-2 wrap-anywhere">
        {codes.map((code, i) => (
          <li key={i} aria-label={recoveryLine(i, codes.length, code)}>
            <code className="select-all">{code}</code>
          </li>
        ))}
      </Grid>
      <Row gap="sm" wrap>
        <Button
          onClick={() =>
            void action(share.copyText(recoveryText(codes)), 'Copied', 'Could not copy codes')
          }
        >
          Copy
        </Button>
        <Button
          onClick={() =>
            void action(
              share.saveFile(recoveryFileName(host), recoveryText(codes), 'text/plain'),
              '',
              'Could not save codes'
            )
          }
        >
          Download
        </Button>
        {share.canPrint() && (
          <Button
            onClick={() =>
              void action(share.print(recoverySheet(host, codes)), '', 'Could not open printing')
            }
          >
            Print
          </Button>
        )}
      </Row>
      {note && <p role="status">{note}</p>}
      <CheckRow label="I saved them somewhere safe" checked={saved} onChange={setSaved} />
      <Button variant="filled" disabled={!saved} onClick={done}>
        Done
      </Button>
    </Stack>
  )
}

function Enrol({
  setup,
  finish,
  cancel,
  busy,
  setBusy,
}: {
  setup: TotpEnrolment
  finish(codes: string[]): void
  cancel(): void
  busy: boolean
  setBusy(value: boolean): void
}) {
  const account = useAccount()
  const current = useConfirmation()
  const username = useStore(s => s.me?.username)
  const issuer = useStore(s => s.instance?.name ?? account.conn.host)
  const [input, setInput] = useState('')
  const [endOthers, setEndOthers] = useState(true)
  const [note, setNote] = useState('')
  const [error, setError] = useState<string | null>(null)
  const sending = useRef(false)
  const code = cleanCode(input)
  const qr = useMemo(() => authenticatorQr(setup.uri), [setup.uri])
  const submit = async (e: FormEvent) => {
    e.preventDefault()
    if (!code || sending.current || !current()) return
    sending.current = true
    setBusy(true)
    setError(null)
    try {
      const response = await sendTo(
        account,
        ask.call(ops.two_factor_confirm, {
          body: { enrolment: setup.enrolment, code, sign_out_others: endOthers },
        })
      )
      if (current()) finish(response.recovery_codes)
    } catch (e) {
      if (current()) {
        setInput('')
        setError(errorText(e))
      }
    } finally {
      sending.current = false
      if (current()) setBusy(false)
    }
  }
  return (
    <Stack as="form" gap="md" onSubmit={submit}>
      <p>Scan this QR code with your authenticator app or enter the setup key.</p>
      <Row gap="md" wrap>
        <svg
          role="img"
          aria-label="Authenticator setup QR code"
          className="max-w-full shrink-0"
          width={220}
          height={220}
          viewBox={`0 0 ${qr.size} ${qr.size}`}
        >
          <rect fill="white" width={qr.size} height={qr.size} />
          <path fill="black" shapeRendering="crispEdges" d={qr.path} />
        </svg>
        <Stack gap="sm" place="grow basis-40" look="wrap-anywhere">
          {setup.uri.startsWith('otpauth://totp/') && (
            <a className="md:hidden text-primary underline" href={setup.uri} rel="noreferrer">
              Open in authenticator app
            </a>
          )}
          <code className="select-all break-words">{groupKeyText(setup.key)}</code>
          <Button
            place="self-start"
            onClick={async () => {
              const ok = await sharing(account, current).copyText(setup.key.replace(/\s/g, ''))
              if (current()) setNote(ok ? 'Copied' : 'Could not copy key')
            }}
          >
            Copy setup key
          </Button>
          {note && <p role="status">{note}</p>}
          <p className="text-sm text-on-surface-variant">
            {username && <Name of={handleName(username, true)} />} ·{' '}
            {issuerLabel(issuer, account.conn.host)} · Time based, 6 digits
          </p>
        </Stack>
      </Row>
      <p>
        With codes on, your backup phrase alone can’t sign you in. Keep your recovery codes too.
      </p>
      <AuthenticatorField input={input} change={setInput} />
      <FieldError message={error} />
      <CheckRow label="Sign out my other sessions" checked={endOthers} onChange={setEndOthers} />
      <Row gap="sm" wrap justify="end">
        <Button disabled={busy} onClick={cancel}>
          Cancel
        </Button>
        <Button variant="filled" type="submit" disabled={!code} busy={busy}>
          Turn on
        </Button>
      </Row>
    </Stack>
  )
}

export function FactorDialog({
  action,
  links,
  close,
  changed,
}: {
  action: Action
  links: Pick<LinkedProvider, 'provider' | 'name'>[]
  close(): void
  changed(): void
}) {
  const account = useAccount()
  const current = useConfirmation()
  const [setup, setSetup] = useState<TotpEnrolment | null>(null)
  const [codes, setCodes] = useState<string[] | null>(null)
  const [busy, setBusy] = useState(false)
  const [warn, setWarn] = useState(false)
  const confirm = async (reauth: ReAuthBody) => {
    if (!current() || busy) return
    setBusy(true)
    try {
      const body = { reauth }
      if (action === 'totp_on') {
        const setup = await sendTo(account, ask.call(ops.two_factor_begin, { body }))
        if (current()) setSetup(setup)
      } else if (action === 'recovery_codes') {
        const next = await sendTo(account, ask.call(ops.two_factor_recovery_codes, { body }))
        if (current()) setCodes(next.recovery_codes)
      } else {
        const username = account.store.getState().me?.username
        const device = username && rememberedDevice(account.conn, username)
        await sendTo(account, ask.call(ops.two_factor_off, { body }))
        if (device) device.forget()
        if (current()) changed()
      }
    } finally {
      if (current()) setBusy(false)
    }
  }
  return (
    <Dialog
      layer="confirm"
      title={codes ? 'Save your recovery codes' : title[action]}
      onClose={() => {
        if (codes) setWarn(true)
        else if (!busy) close()
      }}
    >
      {codes ? (
        <Stack gap="sm">
          {warn && <p role="alert">Confirm that you saved the codes before closing.</p>}
          <RecoveryList codes={codes} done={changed} />
        </Stack>
      ) : setup ? (
        <Enrol setup={setup} finish={setCodes} cancel={close} busy={busy} setBusy={setBusy} />
      ) : (
        <Stack gap="md">
          {action === 'totp_off' && (
            <p>
              Turning this off deletes your recovery codes and forgets every remembered device. Your
              moderator tools will turn off in servers that require two-factor.
            </p>
          )}
          {action === 'recovery_codes' && (
            <p>Your old recovery codes will stop working immediately.</p>
          )}
          <ReAuthPrompt links={links} purpose={action} onBody={confirm} />
        </Stack>
      )}
    </Dialog>
  )
}

export function FactorSettings({ links }: { links: Pick<LinkedProvider, 'provider' | 'name'>[] }) {
  const account = useAccount()
  const on = useStore(s => hasAuthenticator(s.me))
  const [load, source] = useAccountSource(() => ask.call(ops.two_factor_status, {}), [on])
  const focus = useStore(s => (s.activeDialog?.kind === 'settings' ? s.activeDialog.focus : null))
  const [action, setAction] = useState<Action | null>(
    focus === 'totp_on' || focus === 'totp_off' || focus === 'recovery_codes' ? focus : null
  )
  return (
    <SecurityGroup title="Two-factor authentication">
      <Loaded load={load} what="authenticator settings">
        {status =>
          status.on ? (
            <>
              <p>
                On
                {status.since ? ' since ' + new Date(status.since * 1000).toLocaleDateString() : ''}
                .{' '}
                {recoveryLeftLine(status.recovery_codes_left) ??
                  status.recovery_codes_left + ' recovery codes left.'}
              </p>
              <Row gap="sm" wrap>
                <Button variant="filled" onClick={() => setAction('recovery_codes')}>
                  Get new recovery codes
                </Button>
                <Button onClick={() => setAction('totp_off')}>Turn off two-factor</Button>
              </Row>
            </>
          ) : (
            <>
              <p className="text-sm text-on-surface-variant">
                {status.two_factor_by ? (
                  <>
                    Two-factor by {status.two_factor_by}. You can also set up an authenticator app
                    for this account.
                  </>
                ) : (
                  'Use a code from your authenticator app when you sign in.'
                )}
              </p>
              <Button place="self-start" variant="filled" onClick={() => setAction('totp_on')}>
                Set up two-factor
              </Button>
            </>
          )
        }
      </Loaded>
      {action && (
        <FactorDialog
          action={action}
          links={links}
          close={() => setAction(null)}
          changed={() => {
            setAction(null)
            source.refresh()
            const state = account.store.getState()
            void state.checkSession()
            for (const server of Object.values(state.servers)) {
              if (server.mod_totp || server.roles.some(role => role.requires_totp))
                void state.discoverChannels(server.name, true).catch(() => {})
            }
          }}
        />
      )}
    </SecurityGroup>
  )
}
