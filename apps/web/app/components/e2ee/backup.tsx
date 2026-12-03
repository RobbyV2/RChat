'use client'
import { useState } from 'react'
import { useStore } from '../../lib/client/react'
import { FULL, MISMATCH, NO_BACKUP, NO_PHRASE, restoringText } from '../../lib/e2ee/backup'
import { backupOffered } from '../../lib/slices/e2ee'
import { errorText } from '../../lib/slices/ctx'
import { bannerLook } from '../../lib/controls'
import { PhraseInput } from '../backup_phrase/phrase_input'
import { Button, LinkButton } from '../controls'
import { Row, Stack } from '../layout'
import { ViewActorTag } from '../view_actor'
import { Dialog, FieldError } from '../ui'

// Turning the key backup on: the backup phrase seals the account's key and history keys.
export function BackupOn({ onClose }: { onClose: () => void }) {
  const on = useStore(s => s.e2eeBackupOn)
  const [words, setWords] = useState<string[] | null>(null)
  const [error, setError] = useState<string | null>(null)
  const [busy, setBusy] = useState(false)
  const save = async () => {
    if (!words) return
    setBusy(true)
    setError(null)
    try {
      await on(words)
      onClose()
    } catch (e) {
      setError(errorText(e))
    } finally {
      setBusy(false)
    }
  }
  return (
    <Dialog title="Back up encryption keys" onClose={onClose} layer="confirm">
      <Stack gap="lg">
        <p className="text-sm text-on-surface">
          Your backup phrase keeps your encryption key and history keys on the server, sealed. With
          it, a new device reads your earlier messages.
        </p>
        <PhraseInput label="Backup phrase" onWords={setWords} />
        <FieldError message={error} />
        <Row gap="sm" justify="end">
          <Button onClick={onClose} disabled={busy}>
            Cancel
          </Button>
          <Button variant="filled" onClick={() => void save()} disabled={busy || !words}>
            Back up
          </Button>
        </Row>
      </Stack>
    </Dialog>
  )
}

// Approving this pending device with the backup phrase.
export function PhraseApprove({ onClose }: { onClose: () => void }) {
  const approve = useStore(s => s.e2eePhraseApprove)
  const pending = useStore(s => s.e2ee.device?.state === 'pending')
  const [words, setWords] = useState<string[] | null>(null)
  const [error, setError] = useState<string | null>(null)
  const [busy, setBusy] = useState(false)
  const [done, setDone] = useState(false)
  const run = async () => {
    if (!words) return
    setBusy(true)
    setError(null)
    try {
      const out = await approve(words)
      if (out === 'approved') setDone(true)
      else setError(out === 'no_backup' ? NO_BACKUP : MISMATCH)
    } catch (e) {
      setError(errorText(e))
    } finally {
      setBusy(false)
    }
  }
  return (
    <Dialog title="Approve with backup phrase" onClose={onClose} layer="confirm">
      <Stack gap="lg">
        {done || !pending ? (
          <>
            <p role="status" className="text-sm text-on-surface">
              This device is approved.
            </p>
            <Row gap="sm" justify="end">
              <Button onClick={onClose}>Done</Button>
            </Row>
          </>
        ) : (
          <>
            <p className="text-sm text-on-surface">
              Enter your backup phrase to approve this device and restore your encrypted history.
            </p>
            <PhraseInput label="Backup phrase" onWords={setWords} />
            <FieldError message={error} />
            <Row gap="sm" justify="end">
              <Button onClick={onClose} disabled={busy}>
                Cancel
              </Button>
              <Button variant="filled" onClick={() => void run()} disabled={busy || !words}>
                Approve
              </Button>
            </Row>
          </>
        )}
      </Stack>
    </Dialog>
  )
}

// The offer to turn the key backup on, and how far restoring history got.
export function BackupBanners() {
  const offered = useStore(backupOffered)
  const restoring = useStore(s => s.e2ee.restoring)
  const openE2ee = useStore(s => s.e2eeDialog)
  const notNow = useStore(s => s.e2eeBackupNotNow)
  return (
    <>
      {restoring && (
        <div
          role="status"
          data-e2ee-restoring
          className={`${bannerLook} bg-secondary-container text-on-secondary-container`}
        >
          <Row gap="md" lineGap="2xs" wrap justify="center">
            <ViewActorTag />
            <span className="min-w-0">{restoringText(restoring)}</span>
          </Row>
        </div>
      )}
      {offered && (
        <div
          role="status"
          data-e2ee-backup-offer
          className={`${bannerLook} bg-secondary-container text-on-secondary-container`}
        >
          <Row gap="md" lineGap="2xs" wrap justify="center">
            <ViewActorTag />
            <span className="min-w-0">Back up your encryption keys with your backup phrase</span>
            <LinkButton onClick={() => openE2ee({ kind: 'backup' })} tone="inherit" underlined>
              Back up
            </LinkButton>
            <LinkButton onClick={notNow} tone="inherit" underlined>
              Not now
            </LinkButton>
          </Row>
        </div>
      )}
    </>
  )
}

// The key backup's state in the device list: on, full, off, or what turns it on.
export function BackupStatus() {
  const b = useStore(s => s.e2ee.backup)
  const canSeal = useStore(s => s.e2ee.device?.state === 'active' && s.e2ee.holdsKey)
  const openE2ee = useStore(s => s.e2eeDialog)
  if (b.off || b.phrase === null) return null
  const text = !b.phrase
    ? NO_PHRASE
    : b.full
      ? FULL
      : b.live
        ? 'Your encryption keys are backed up with your backup phrase.'
        : 'Your encryption keys aren’t backed up.'
  return (
    <Row gap="md" wrap data-e2ee-backup={b.live ? 'on' : 'off'}>
      <p className={`text-sm ${b.full ? 'text-error' : 'text-on-surface-variant'}`}>{text}</p>
      {b.phrase && !b.live && canSeal && (
        <Button onClick={() => openE2ee({ kind: 'backup' })}>Back up keys</Button>
      )}
    </Row>
  )
}
