'use client'
import { Banner, BannerAction } from '../banner'
import { useState } from 'react'
import { useStore } from '../../lib/client/react'
import { FULL, MISMATCH, NO_BACKUP, NO_PHRASE, restoringText } from '../../lib/e2ee/backup'
import { backupOffered } from '../../lib/slices/e2ee'
import { PhraseInput } from '../backup_phrase/phrase_input'
import { Button } from '../controls'
import { Row, Stack } from '../layout'
import { ViewActorTag } from '../view_actor'
import { Dialog, DialogActions, DialogDone, FieldError } from '../ui'
import { useAction } from '../loaded'

// Turning the key backup on: the backup phrase seals the account's key and history keys.
export function BackupOn({ onClose }: { onClose: () => void }) {
  const on = useStore(s => s.e2eeBackupOn)
  const [words, setWords] = useState<string[] | null>(null)
  const { busy, error, run } = useAction()
  const save = () =>
    words &&
    run(async () => {
      await on(words)
      onClose()
    })
  return (
    <Dialog title="Back up encryption keys" onClose={onClose} layer="confirm">
      <Stack gap="lg">
        <p className="text-sm text-on-surface">
          Your backup phrase keeps your encryption key and history keys on the server, sealed. With
          it, a new device reads your earlier messages.
        </p>
        <PhraseInput label="Backup phrase" onWords={setWords} />
        <FieldError message={error} />
        <DialogActions onCancel={onClose} busy={busy}>
          <Button variant="filled" onClick={() => void save()} disabled={busy || !words}>
            Back up
          </Button>
        </DialogActions>
      </Stack>
    </Dialog>
  )
}

// Approving this pending device with the backup phrase.
export function PhraseApprove({ onClose }: { onClose: () => void }) {
  const approve = useStore(s => s.e2eePhraseApprove)
  const pending = useStore(s => s.e2ee.device?.state === 'pending')
  const [words, setWords] = useState<string[] | null>(null)
  const { busy, error, run, fail } = useAction()
  const [done, setDone] = useState(false)
  const approveNow = async () => {
    if (!words) return
    const out = await run(() => approve(words))
    if (out === 'approved') setDone(true)
    else if (out !== undefined) fail(out === 'no_backup' ? NO_BACKUP : MISMATCH)
  }
  return (
    <Dialog title="Approve with backup phrase" onClose={onClose} layer="confirm">
      <Stack gap="lg">
        {done || !pending ? (
          <DialogDone onClose={onClose}>This device is approved.</DialogDone>
        ) : (
          <>
            <p className="text-sm text-on-surface">
              Enter your backup phrase to approve this device and restore your encrypted history.
            </p>
            <PhraseInput label="Backup phrase" onWords={setWords} />
            <FieldError message={error} />
            <DialogActions onCancel={onClose} busy={busy}>
              <Button variant="filled" onClick={() => void approveNow()} disabled={busy || !words}>
                Approve
              </Button>
            </DialogActions>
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
        <Banner tone="neutral" data={{ 'data-e2ee-restoring': '' }} actor={<ViewActorTag />}>
          {restoringText(restoring)}
        </Banner>
      )}
      {offered && (
        <Banner
          tone="neutral"
          data={{ 'data-e2ee-backup-offer': '' }}
          actor={<ViewActorTag />}
          actions={
            <>
              <BannerAction onClick={() => openE2ee({ kind: 'backup' })}>Back up</BannerAction>
              <BannerAction onClick={notNow}>Not now</BannerAction>
            </>
          }
        >
          Back up your encryption keys with your backup phrase
        </Banner>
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
