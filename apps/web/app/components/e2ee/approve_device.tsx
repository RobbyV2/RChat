'use client'
import { useState } from 'react'
import { useStore } from '../../lib/client/react'
import { parseApproveQr, type ApproveQr, type Checked } from '../../lib/e2ee/devices'
import { errorText } from '../../lib/slices/ctx'
import { ReAuthPrompt } from '../backup_phrase/reauth_prompt'
import { Button } from '../controls'
import { Row, Stack } from '../layout'
import { QrScan } from '../p2p/qr_scan'
import { QrCode } from '../share_controls'
import { SignInLinks } from '../sso/sign_in_methods'
import { Dialog, FieldError, fieldCls } from '../ui'

const dateOf = (secs: number) =>
  new Intl.DateTimeFormat(undefined, { dateStyle: 'medium', timeStyle: 'short' }).format(
    secs * 1000
  )

// Making the account's encryption key from this device, once you confirm it's you.
function SetUpKey({ onClose }: { onClose: () => void }) {
  const setUp = useStore(s => s.e2eeSetUp)
  return (
    <Dialog title="Set up encryption" onClose={onClose}>
      <Stack gap="lg">
        <p className="text-sm text-on-surface">
          Confirm it&apos;s you to make this account&apos;s encryption key on this device.
        </p>
        <SignInLinks>
          {(links, list) => (
            <>
              {list.notice}
              <ReAuthPrompt
                purpose="rotate_e2ee_identity"
                ways={['password', 'idp']}
                links={links ?? []}
                onBody={async reauth => {
                  await setUp(reauth)
                  onClose()
                }}
              />
            </>
          )}
        </SignInLinks>
      </Stack>
    </Dialog>
  )
}

// The code this pending device shows, for an approved device of the account to scan.
function ShowCode({ onClose }: { onClose: () => void }) {
  const text = useStore(s => s.e2ee.ask)
  const pending = useStore(s => s.e2ee.device?.state === 'pending')
  return (
    <Dialog title="Approve this device" onClose={onClose}>
      <Stack gap="lg" align="center">
        {pending && text ? (
          <>
            <p className="text-sm text-on-surface">
              On a device where you already use encryption, open Approve a device and scan this
              code.
            </p>
            <QrCode text={text} label="Approval code" size="lg" />
          </>
        ) : (
          <p className="text-sm text-on-surface">This device is approved.</p>
        )}
      </Stack>
    </Dialog>
  )
}

const SCAN_TEXT: Record<Exclude<Checked['kind'], 'ok'>, string> = {
  mismatch: "That code isn't from a new device of this account.",
  not_pending: "That device isn't waiting for approval.",
}

// Scanning a new device's code on an approved device, then approving it once you confirm it's
// the one you expect.
function Scan({ onClose }: { onClose: () => void }) {
  const check = useStore(s => s.e2eeCheckScan)
  const approve = useStore(s => s.e2eeApprove)
  const [found, setFound] = useState<{ q: ApproveQr; label: string; at: number } | null>(null)
  const [pasted, setPasted] = useState('')
  const [error, setError] = useState<string | null>(null)
  const [busy, setBusy] = useState(false)
  const [done, setDone] = useState(false)
  const read = async (text: string) => {
    setError(null)
    const q = parseApproveQr(text)
    if (!q) return setError("That isn't a device approval code.")
    setBusy(true)
    try {
      const c = await check(q)
      if (c.kind !== 'ok') return setError(SCAN_TEXT[c.kind])
      setFound({ q, label: c.device.label ?? 'Unnamed device', at: c.device.created_at })
    } catch (e) {
      setError(errorText(e))
    } finally {
      setBusy(false)
    }
  }
  const confirm = async () => {
    if (!found) return
    setBusy(true)
    setError(null)
    try {
      const out = await approve(found.q)
      if (out === 'approved') setDone(true)
      else setError(SCAN_TEXT[out])
    } catch (e) {
      setError(errorText(e))
    } finally {
      setBusy(false)
    }
  }
  return (
    <Dialog title="Approve a device" onClose={onClose}>
      <Stack gap="lg">
        {done ? (
          <>
            <p role="status" className="text-sm text-on-surface">
              {found?.label} can now read your encrypted messages.
            </p>
            <Row gap="sm" justify="end">
              <Button onClick={onClose}>Done</Button>
            </Row>
          </>
        ) : found ? (
          <>
            <p className="text-sm text-on-surface">
              Approve {found.label}, added {dateOf(found.at)}? It will read your encrypted messages
              from now on.
            </p>
            <FieldError message={error} />
            <Row gap="sm" justify="end">
              <Button onClick={() => setFound(null)} disabled={busy}>
                Back
              </Button>
              <Button variant="filled" onClick={() => void confirm()} disabled={busy}>
                Approve
              </Button>
            </Row>
          </>
        ) : (
          <>
            <p className="text-sm text-on-surface">
              Scan the code the new device shows, or paste it.
            </p>
            <QrScan label="Scan the new device's code" onCode={text => void read(text)} />
            <Stack as="form" gap="sm" onSubmit={e => (e.preventDefault(), void read(pasted))}>
              <input
                aria-label="Approval code"
                placeholder="rchat-approve:..."
                className={fieldCls}
                value={pasted}
                onChange={e => setPasted(e.target.value)}
              />
              <FieldError message={error} />
              <Row gap="sm" justify="end">
                <Button type="submit" variant="filled" disabled={busy || !pasted.trim()}>
                  Continue
                </Button>
              </Row>
            </Stack>
          </>
        )}
      </Stack>
    </Dialog>
  )
}

export function E2eeDialogs() {
  const kind = useStore(s => s.activeDialog?.kind)
  const closeDialog = useStore(s => s.closeDialog)
  if (kind === 'e2ee_setup') return <SetUpKey onClose={closeDialog} />
  if (kind === 'e2ee_ask') return <ShowCode onClose={closeDialog} />
  if (kind === 'e2ee_scan') return <Scan onClose={closeDialog} />
  return null
}
