'use client'

import { useState, type ReactNode } from 'react'
import { featureAt, isUnsupported } from '../lib/place/feature'
import { reports as reportsFeature, type ReportPlace, type Sent } from '../lib/place/reports'
import { REPORT_NOTE_MAX, formFor, reasonsOf, type ReportAbout } from '../lib/reports'
import type { ReportForms } from '../lib/api/gen'
import { useStore } from '../lib/store'
import { useSource, Loaded } from './loaded'
import { Button, CheckRow, TextArea } from './controls'
import { Stack } from './layout'
import { Chips, Dialog, DialogActions, FieldError } from './ui'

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
      title={TITLE[about.kind]}
      kind={about.kind}
      notice={here.notice(about)}
      forms={here.forms}
      submit={(reason, note, context) => here.send(about, reason, note, context)}
      context={place.kind === 'hostedServer' || place.kind === 'hostedDm'}
      onSent={line => {
        place.account.store.getState().showToast(line)
        onClose()
      }}
      onClose={onClose}
    />
  )
}

export function ReportForm({
  title,
  layer,
  kind,
  notice,
  forms,
  submit,
  context: offersContext,
  onSent,
  onClose,
}: {
  title: string
  layer?: 'dialog' | 'confirm'
  kind: ReportAbout['kind']
  notice: ReactNode
  forms: () => Promise<ReportForms>
  submit: (reason: string, note: string, context: boolean) => Promise<Sent>
  context: boolean
  onSent: (line: string) => void
  onClose: () => void
}) {
  const [load] = useSource(forms, [forms])
  const [reason, setReason] = useState<string | null>(null)
  const [note, setNote] = useState('')
  const [context, setContext] = useState(false)
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const send = async () => {
    if (!reason || busy) return
    setBusy(true)
    setError(null)
    const sent = await submit(reason, note, context)
    setBusy(false)
    if (sent.ok) onSent(sent.line)
    else setError(sent.error)
  }
  return (
    <Dialog compact title={title} layer={layer} onClose={onClose}>
      <Loaded load={load} what="the report form">
        {forms => {
          const form = formFor(forms, kind)
          if (!form)
            return (
              <p className="text-sm text-on-surface-variant">
                Reports like this are turned off here.
              </p>
            )
          const reasons = reasonsOf(form)
          const withContext =
            offersContext && kind === 'message' && !!form.fields?.some(f => f.id === 'context')
          return (
            <Stack gap="lg" data-report-form={form.id}>
              <Stack gap="sm">
                <p className={heading}>What&apos;s wrong</p>
                <Chips
                  automatic
                  label="What's wrong"
                  value={reason ?? undefined}
                  options={reasons.map(r => ({ value: r.id, label: r.label }))}
                  onChange={setReason}
                />
              </Stack>
              <Stack as="label" gap="xs">
                <span className={heading}>Note</span>
                <TextArea
                  resize="none"
                  value={note}
                  maxLength={REPORT_NOTE_MAX}
                  rows={3}
                  onChange={e => setNote(e.target.value)}
                  placeholder="Optional, shown to moderators"
                  named="outside"
                />
              </Stack>
              {withContext && (
                <CheckRow
                  checked={context}
                  onChange={setContext}
                  label="Include up to 10 earlier messages"
                />
              )}
              {notice && <p className="text-sm text-on-surface-variant">{notice}</p>}
              <FieldError message={error} />
              <DialogActions onCancel={onClose} size="md">
                <Button
                  variant="filled"
                  size="md"
                  disabled={!reason || busy}
                  onClick={() => void send()}
                >
                  {busy ? 'Sending…' : 'Send report'}
                </Button>
              </DialogActions>
            </Stack>
          )
        }}
      </Loaded>
    </Dialog>
  )
}
