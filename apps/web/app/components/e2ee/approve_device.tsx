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
import { VerifyPerson } from './verify_person'
import { HoldSheet, IntroDialog } from './dm_lock'
import { CallConsent } from './call_consent'
import { BackupOn, PhraseApprove } from './backup'
import { ExportKeys, ForgetKeys, ImportKeys } from './keys_file_dialog'
import { PhraseInput } from '../backup_phrase/phrase_input'

const dateOf = (secs: number) =>
  new Intl.DateTimeFormat(undefined, { dateStyle: 'medium', timeStyle: 'short' }).format(
    secs * 1000
  )

// Making the account's encryption key from this device, once you confirm it's you.
function SetUpKey({ onClose }: { onClose: () => void }) {
  const setUp = useStore(s => s.e2eeSetUp)
  return (
    <Dialog title="Set up encryption" onClose={onClose} layer="confirm">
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
  const openE2ee = useStore(s => s.e2eeDialog)
  return (
    <Dialog title="Approve this device" onClose={onClose} layer="confirm">
      <Stack gap="lg" align="center">
        {pending && text ? (
          <>
            <p className="text-sm text-on-surface">
              On a device where you already use encryption, open Approve a device and scan this
              code.
            </p>
            <QrCode text={text} label="Approval code" size="lg" />
            <Button onClick={() => openE2ee({ kind: 'phrase_approve' })}>
              Use backup phrase instead
            </Button>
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
    <Dialog title="Approve a device" onClose={onClose} layer="confirm">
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

// Revoking another device of the account: lost or retired, with a new key by default when lost.
function Revoke({ id, label, onClose }: { id: string; label: string | null; onClose: () => void }) {
  const revoke = useStore(s => s.e2eeRevoke)
  const holdsKey = useStore(s => s.e2ee.holdsKey)
  const openE2ee = useStore(s => s.e2eeDialog)
  const [reason, setReason] = useState<'lost' | 'retired'>('lost')
  const [newKey, setNewKey] = useState(true)
  const [error, setError] = useState<string | null>(null)
  const [busy, setBusy] = useState(false)
  const after = () => (reason === 'lost' && newKey ? openE2ee({ kind: 'new_key' }) : onClose())
  const signed = async () => {
    setBusy(true)
    setError(null)
    try {
      if ((await revoke(id, reason)) === 'revoked') after()
    } catch (e) {
      setError(errorText(e))
    } finally {
      setBusy(false)
    }
  }
  const pick = (value: 'lost' | 'retired', text: string) => (
    <Row
      as="label"
      gap="md"
      text="sm"
      ink="strong"
      look="min-h-11 cursor-pointer"
      place="md:min-h-0"
    >
      <input
        type="radio"
        name="e2ee-revoke-reason"
        checked={reason === value}
        onChange={() => {
          setReason(value)
          setNewKey(value === 'lost')
        }}
      />
      {text}
    </Row>
  )
  return (
    <Dialog title="Revoke device" onClose={onClose} layer="confirm">
      <Stack gap="lg">
        <p className="text-sm text-on-surface">
          Revoke {label ?? 'this device'}? It can&apos;t read new messages after this.
        </p>
        <Stack as="fieldset" gap="2xs">
          <legend className="text-xs text-on-surface-variant">Why</legend>
          {pick('lost', 'Lost or stolen')}
          {pick('retired', 'No longer used')}
        </Stack>
        {reason === 'lost' && (
          <Row
            as="label"
            gap="md"
            text="sm"
            ink="strong"
            look="min-h-11 cursor-pointer"
            place="md:min-h-0"
          >
            <input type="checkbox" checked={newKey} onChange={e => setNewKey(e.target.checked)} />
            Make a new encryption key
          </Row>
        )}
        {holdsKey ? (
          <>
            <FieldError message={error} />
            <Row gap="sm" justify="end">
              <Button onClick={onClose} disabled={busy}>
                Cancel
              </Button>
              <Button variant="danger" onClick={() => void signed()} disabled={busy}>
                Revoke
              </Button>
            </Row>
          </>
        ) : (
          <SignInLinks>
            {(links, list) => (
              <>
                {list.notice}
                <ReAuthPrompt
                  purpose="revoke_device"
                  context={id}
                  links={links ?? []}
                  onBody={async reauth => {
                    if ((await revoke(id, reason, reauth)) === 'revoked') after()
                  }}
                />
              </>
            )}
          </SignInLinks>
        )}
      </Stack>
    </Dialog>
  )
}

// Replacing the account's key with one made here, once you confirm it's you. With the key
// backup on, the backup phrase seals the backup to the new key too.
function NewKey({ onClose }: { onClose: () => void }) {
  const make = useStore(s => s.e2eeNewKey)
  const sealed = useStore(s => s.e2ee.backup.live)
  const [words, setWords] = useState<string[] | null>(null)
  return (
    <Dialog title="Make a new encryption key" onClose={onClose} layer="confirm">
      <Stack gap="lg">
        <p className="text-sm text-on-surface">
          Your approved devices move to the new key. The people you message see that your key
          changed.
        </p>
        {sealed && (
          <>
            <p className="text-sm text-on-surface">
              Your key backup moves to the new key with your backup phrase. Lost it? Set a new
              backup phrase first.
            </p>
            <PhraseInput label="Backup phrase" onWords={setWords} />
          </>
        )}
        {(!sealed || words) && (
          <SignInLinks>
            {(links, list) => (
              <>
                {list.notice}
                <ReAuthPrompt
                  purpose="rotate_e2ee_identity"
                  ways={['password', 'idp']}
                  links={links ?? []}
                  onBody={async reauth => {
                    await make(reauth, sealed && words ? words : undefined)
                    onClose()
                  }}
                />
              </>
            )}
          </SignInLinks>
        )}
      </Stack>
    </Dialog>
  )
}

function Rename({ id, label, onClose }: { id: string; label: string | null; onClose: () => void }) {
  const rename = useStore(s => s.e2eeRename)
  const [text, setText] = useState(label ?? '')
  const [error, setError] = useState<string | null>(null)
  const [busy, setBusy] = useState(false)
  const save = async () => {
    setBusy(true)
    setError(null)
    try {
      await rename(id, text)
      onClose()
    } catch (e) {
      setError(errorText(e))
    } finally {
      setBusy(false)
    }
  }
  return (
    <Dialog title="Rename device" onClose={onClose} layer="confirm">
      <Stack as="form" gap="md" onSubmit={e => (e.preventDefault(), void save())}>
        <input
          aria-label="Device name"
          className={fieldCls}
          maxLength={64}
          value={text}
          onChange={e => setText(e.target.value)}
        />
        <FieldError message={error} />
        <Row gap="sm" justify="end">
          <Button onClick={onClose} disabled={busy}>
            Cancel
          </Button>
          <Button type="submit" variant="filled" disabled={busy || !text.trim()}>
            Save
          </Button>
        </Row>
      </Stack>
    </Dialog>
  )
}

export function E2eeDialogs() {
  return (
    <>
      <E2eeDialog />
      <HoldSheet />
      <IntroDialog />
      <CallConsent />
    </>
  )
}

function E2eeDialog() {
  const d = useStore(s => s.e2ee.dialog)
  const open = useStore(s => s.e2eeDialog)
  const closeDialog = () => open(null)
  switch (d?.kind) {
    case 'setup':
      return <SetUpKey onClose={closeDialog} />
    case 'ask':
      return <ShowCode onClose={closeDialog} />
    case 'scan':
      return <Scan onClose={closeDialog} />
    case 'revoke':
      return <Revoke key={d.id} id={d.id} label={d.label} onClose={closeDialog} />
    case 'rename':
      return <Rename key={d.id} id={d.id} label={d.label} onClose={closeDialog} />
    case 'new_key':
      return <NewKey onClose={closeDialog} />
    case 'verify':
      return <VerifyPerson key={d.user.username} user={d.user} tab={d.tab} onClose={closeDialog} />
    case 'backup':
      return <BackupOn onClose={closeDialog} />
    case 'phrase_approve':
      return <PhraseApprove onClose={closeDialog} />
    case 'export_keys':
      return <ExportKeys onClose={closeDialog} />
    case 'import_keys':
      return <ImportKeys onClose={closeDialog} />
    case 'forget_keys':
      return <ForgetKeys onClose={closeDialog} />
    default:
      return null
  }
}
