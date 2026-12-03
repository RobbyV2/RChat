'use client'

import { useState } from 'react'
import { featureAt, isUnsupported } from '../lib/place/feature'
import { reports as reportsFeature, type ReportPlace, type Reports } from '../lib/place/reports'
import { REPORT_NOTE_MAX, formFor, reasonsOf, type ReportAbout } from '../lib/reports'
import { useStore } from '../lib/store'
import { useSource, Loaded } from './loaded'
import { Button, Chip } from './controls'
import { Row, Stack } from './layout'
import { Dialog, FieldError, fieldCls } from './ui'

const heading = 'text-xs font-medium tracking-wide text-on-surface-variant uppercase'

const TITLE: Record<ReportAbout['kind'], string> = {
  message: 'Report Message',
  member: 'Report Member',
  server: 'Report Server',
}

// Shows the report dialog for a message, member or server of a hosted server or a P2P room, or
// for a message of a hosted DM.
export default function ReportDialogHost() {
  const dialog = useStore(s => s.activeDialog)
  const close = useStore(s => s.closeDialog)
  return dialog?.kind === 'report' ? (
    <ReportDialog
      key={`${dialog.place.id}\n${JSON.stringify(dialog.about)}`}
      place={dialog.place}
      about={dialog.about}
      onClose={close}
    />
  ) : null
}

export function ReportDialog({
  place,
  about,
  onClose,
}: {
  place: ReportPlace
  about: ReportAbout
  onClose: () => void
}) {
  const here = featureAt(reportsFeature, place)
  if (isUnsupported(here)) return null
  return (
    <ReportForm
      reports={here}
      about={about}
      context={place.kind === 'hostedServer' || place.kind === 'hostedDm'}
      onSent={line => {
        place.account.store.getState().showToast(line)
        onClose()
      }}
      onClose={onClose}
    />
  )
}

function ReportForm({
  reports,
  about,
  context: offersContext,
  onSent,
  onClose,
}: {
  reports: Reports
  about: ReportAbout
  context: boolean
  onSent: (line: string) => void
  onClose: () => void
}) {
  const [load] = useSource(() => reports.forms(), [reports])
  const [reason, setReason] = useState<string | null>(null)
  const [note, setNote] = useState('')
  const [context, setContext] = useState(false)
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const notice = reports.notice(about)
  const send = async () => {
    if (!reason || busy) return
    setBusy(true)
    setError(null)
    const sent = await reports.send(about, reason, note, context)
    setBusy(false)
    if (sent.ok) onSent(sent.line)
    else setError(sent.error)
  }
  return (
    <Dialog compact title={TITLE[about.kind]} onClose={onClose}>
      <Loaded load={load} what="the report form">
        {forms => {
          const form = formFor(forms, about.kind)
          if (!form)
            return (
              <p className="text-sm text-on-surface-variant">
                Reports like this are turned off here.
              </p>
            )
          const reasons = reasonsOf(form)
          const withContext =
            offersContext &&
            about.kind === 'message' &&
            !!form.fields?.some(f => f.id === 'context')
          return (
            <Stack gap="lg" data-report-form={form.id}>
              <Stack gap="sm">
                <p className={heading}>What&apos;s wrong</p>
                <Row role="radiogroup" aria-label="What's wrong" gap="sm" wrap>
                  {reasons.map(r => (
                    <Chip key={r.id} radio on={reason === r.id} onClick={() => setReason(r.id)}>
                      {r.label}
                    </Chip>
                  ))}
                </Row>
              </Stack>
              <Stack as="label" gap="xs">
                <span className={heading}>Note</span>
                <textarea
                  value={note}
                  maxLength={REPORT_NOTE_MAX}
                  rows={3}
                  onChange={e => setNote(e.target.value)}
                  placeholder="Optional, shown to moderators"
                  className={`${fieldCls} w-full resize-none text-on-surface`}
                />
              </Stack>
              {withContext && (
                <label className="flex cursor-pointer text-sm text-on-surface">
                  <Row as="span" gap="sm">
                    <input
                      type="checkbox"
                      checked={context}
                      onChange={e => setContext(e.target.checked)}
                      className="accent-primary"
                    />
                    <span>Include up to 10 earlier messages</span>
                  </Row>
                </label>
              )}
              {notice && <p className="text-sm text-on-surface-variant">{notice}</p>}
              <FieldError message={error} />
              <Row gap="sm" justify="end">
                <Button size="md" onClick={onClose}>
                  Cancel
                </Button>
                <Button
                  variant="filled"
                  size="md"
                  disabled={!reason || busy}
                  onClick={() => void send()}
                >
                  {busy ? 'Sending…' : 'Send report'}
                </Button>
              </Row>
            </Stack>
          )
        }}
      </Loaded>
    </Dialog>
  )
}
