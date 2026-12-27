'use client'

import { useState } from 'react'
import { Download, LockKeyhole } from 'lucide-react'
import { Button, TextArea } from '../controls'
import { Row, Stack, Surface } from '../layout'
import { useAction } from '../loaded'
import { ReportReceipt } from '../reports/remote'
import { useForwardOptions } from '../reports/forwarding'
import { parseQualified } from '../../lib/qualified'
import { FieldError, Masked } from '../ui'
import { useStore } from '../../lib/client/react'
import { sharing } from '../../lib/platform'
import type { SealedMail } from '../../lib/letters/sealed_mail'
import type { LetterNode } from '../../lib/letters/types'

export function LetterKeySetup({ mail, retry }: { mail: SealedMail; retry?: () => void }) {
  const state = useStore(s => s.e2ee)
  const show = useStore(s => s.e2eeDialog)
  const [done, setDone] = useState('')
  const [rotate, setRotate] = useState(false)
  const { busy, error, run } = useAction()
  const ready =
    state.device?.state === 'active' && state.holdsKey && state.backup.held && !state.keyAlarm
  const missingBackup = state.device?.state === 'active' && state.backup.live && !state.backup.held
  const setup = () =>
    void run(async () => {
      if (!ready) {
        if (state.keyAlarm)
          throw new Error('Check the changed encryption identity in Settings before continuing.')
        if (state.backup.off) throw new Error('Encrypted history backups are turned off.')
        if (missingBackup)
          throw new Error(
            'This device lacks the current backup key. Use your backup phrase to approve a new device and restore the existing backup.'
          )
        show({
          kind: !state.device
            ? 'setup'
            : state.device.state === 'pending'
              ? state.backup.live
                ? 'phrase_approve'
                : 'ask'
              : 'backup',
        })
        return
      }
      if (retry) {
        // Reading tries the backup item named by this copy's wrap, including
        // rotated keys. Publishing a new key cannot recover a locked copy.
        retry()
        return
      }
      await mail.recover(rotate)
      setDone(
        rotate
          ? 'Letter key replaced. Older keys remain in the backup.'
          : 'Letter key ready on this device.'
      )
      setRotate(false)
    })
  return (
    <Stack gap="2xs">
      <Row gap="xs" wrap>
        <Button type="button" icon={LockKeyhole} busy={busy} onClick={setup}>
          {rotate
            ? 'Confirm new key'
            : !state.device
              ? 'Set up encryption'
              : state.device.state === 'pending'
                ? 'Approve this device'
                : !ready
                  ? missingBackup
                    ? 'How to restore the backup'
                    : 'Set up encrypted backup'
                  : retry
                    ? 'Retry opening from backup'
                    : 'Set up or restore Letter key'}
        </Button>
        {ready && !retry && done && (
          <Button type="button" disabled={busy} onClick={() => setRotate(!rotate)}>
            {rotate ? 'Cancel' : 'Replace Letter key'}
          </Button>
        )}
      </Row>
      {rotate && (
        <p className="text-xs">
          New sealed letters will use a new key. Devices need the current backup to open them.
        </p>
      )}
      {done && (
        <span role="status" className="text-xs">
          {done}
        </span>
      )}
      <FieldError message={error} />
    </Stack>
  )
}

export function SealedActions({
  node,
  mail,
  retry,
}: {
  node: LetterNode
  mail: SealedMail
  retry?: () => void
}) {
  const [reporting, setReporting] = useState(false)
  const [receipt, setReceipt] = useState<number | null>(null)
  const forwarding = useForwardOptions(reporting ? parseQualified(node.author).host : null, node)
  const [sent, setSent] = useState(false)
  const [note, setNote] = useState('')
  const { busy, error, run } = useAction()
  const msg = node.opened
  if (!msg) return <LetterKeySetup mail={mail} retry={retry} />
  const download = (name: string, ord: number) => (
    <Button
      key={ord}
      icon={Download}
      disabled={busy}
      onClick={() =>
        void run(async () => {
          const blob = await mail.file(msg, ord)
          if (!sharing().saveBlob(name, blob)) throw new Error('Could not save the file.')
        })
      }
    >
      <Masked text={name} by={node.author} />
    </Button>
  )
  return (
    <Stack gap="xs">
      {!node.request && msg.forwarded && (
        <Surface tone="secondary" pad="sm" gap="xs">
          <span className="text-xs">
            Forwarded by <Masked text={node.author} by={node.author} />. Written by{' '}
            <Masked text={msg.forwarded.author} by={node.author} />, as the forwarder had it.
          </span>
          <p className="wrap-anywhere whitespace-pre-wrap">
            <Masked text={msg.forwarded.subject} by={node.author} />
          </p>
          <p className="wrap-anywhere whitespace-pre-wrap">
            <Masked text={msg.forwarded.body} by={node.author} />
          </p>
          {msg.forwarded.files.length ? (
            msg.forwarded.files.map((f, i) => download(f.name, msg.core.files.length + i))
          ) : (
            <span className="text-xs">No files included in this snapshot.</span>
          )}
        </Surface>
      )}
      {!node.request && msg.content.files.map((f, ord) => download(f.name, ord))}
      {sent ? (
        <>
          <span role="status">Report sent to instance moderators.</span>
          {receipt !== null && <ReportReceipt id={receipt} />}
        </>
      ) : (
        node.via !== 'author' &&
        (reporting ? (
          <Surface pad="sm" gap="xs" tone="secondary">
            <p className="text-sm">
              This shares the message key with your instance moderators. They can read the full
              message, its files, and earlier messages shared with it.
            </p>
            <TextArea
              label="Reason for reporting"
              rows={3}
              value={note}
              maxLength={1000}
              onChange={e => setNote(e.target.value)}
            />
            {forwarding.fields}
            <Row gap="xs" wrap>
              <Button
                disabled={busy}
                onClick={() => {
                  forwarding.reset()
                  setReporting(false)
                }}
              >
                Cancel
              </Button>
              <Button
                variant="danger"
                disabled={!note.trim()}
                busy={busy}
                onClick={() =>
                  void run(async () => {
                    const created = await mail.report(msg, note, forwarding.selected)
                    if (forwarding.selected) setReceipt(created.id)
                    setReporting(false)
                    setSent(true)
                  })
                }
              >
                Share key and report
              </Button>
            </Row>
          </Surface>
        ) : (
          <Button place="self-start" onClick={() => setReporting(true)}>
            Report sealed message
          </Button>
        ))
      )}
      <FieldError message={error} />
    </Stack>
  )
}
