'use client'

import { featureAt, isUnsupported } from '../lib/place/feature'
import { openBan, openTimeout, type ModerationPlace } from '../lib/place/moderation'
import {
  reports as reportsFeature,
  type ReportRights,
  type Reports,
  type ShownReport,
} from '../lib/place/reports'
import { useLive } from '../lib/place/react'
import { REPORT_STATUSES, STATUS_LABEL, type ReportStatus } from '../lib/reports'
import { useStore } from '../lib/store'
import { Loaded, useRefreshWhen, useSource } from './loaded'
import { Button } from './controls'
import { Row, Stack, Surface } from './layout'
import { Name } from './name'
import { Chips, Dialog } from './ui'

const ABOUT: Record<ShownReport['about'], string> = {
  message: 'Message',
  member: 'Member',
  server: 'Server',
}

// Shows the reports of a hosted server or a P2P room to those who handle them.
export default function ReportsPanelHost() {
  const dialog = useStore(s => s.activeDialog)
  const close = useStore(s => s.closeDialog)
  return dialog?.kind === 'reports' ? (
    <ReportsPanel key={dialog.place.id} place={dialog.place} onClose={close} />
  ) : null
}

export function ReportsPanel({ place, onClose }: { place: ModerationPlace; onClose: () => void }) {
  const here = featureAt(reportsFeature, place)
  if (isUnsupported(here)) return null
  return <Panel place={place} reports={here} onClose={onClose} />
}

function Panel({
  place,
  reports,
  onClose,
}: {
  place: ModerationPlace
  reports: Reports
  onClose: () => void
}) {
  const state = useLive(reports.state)
  const [load, source] = useSource(() => reports.load(), [reports], {
    empty: items => items.length === 0,
  })
  useRefreshWhen(source, state.rev)
  return (
    <Dialog title="Reports" onClose={onClose}>
      {!state.canManage ? (
        <p className="text-sm text-on-surface-variant">Only members who handle reports see them.</p>
      ) : (
        <Loaded load={load} what="the reports" empty="No reports.">
          {items => (
            <Stack gap="sm" data-reports={items.length}>
              {items.map(r => (
                <ReportRow
                  key={r.id}
                  place={place}
                  reports={reports}
                  rights={state.rights}
                  report={r}
                />
              ))}
            </Stack>
          )}
        </Loaded>
      )}
    </Dialog>
  )
}

function ReportRow({
  place,
  reports,
  rights,
  report: r,
}: {
  place: ModerationPlace
  reports: Reports
  rights: ReportRights
  report: ShownReport
}) {
  const store = place.account.store.getState()
  const said = (refused: string | null, done: string) =>
    refused ? store.setError(refused) : store.showToast(done)
  const who = r.target
  return (
    <Surface tone="low" pad="sm" radius="md" data-report={r.id} data-status={r.status}>
      <Stack gap="xs">
        <ReportSummary about={ABOUT[r.about]} report={r} />
        <Row gap="xs" wrap>
          {who && rights.ban && (
            <Button size="sm" variant="danger" onClick={() => openBan(place, who)}>
              Ban
            </Button>
          )}
          {who && rights.timeout && (
            <Button size="sm" onClick={() => openTimeout(place, who)}>
              Time Out
            </Button>
          )}
          {r.about === 'message' && rights.remove && (
            <Button
              size="sm"
              variant="danger"
              onClick={() =>
                store.askConfirm({
                  title: 'Delete Message',
                  body: 'Delete the reported message? The report is marked resolved.',
                  confirm: 'Delete',
                  action: () => void reports.remove(r).then(e => said(e, 'Message deleted')),
                })
              }
            >
              Delete Message
            </Button>
          )}
          {r.from && rights.mute && (
            <Button
              size="sm"
              onClick={() =>
                store.askConfirm({
                  title: 'Mute Reporter',
                  body: 'Their next reports in this server are not kept.',
                  confirm: 'Mute',
                  action: () => void reports.muteReporter(r).then(e => said(e, 'Reporter muted')),
                })
              }
            >
              Mute Reporter
            </Button>
          )}
          {rights.escalate && (
            <Button
              size="sm"
              onClick={() =>
                store.askConfirm({
                  title: 'Pass to Site',
                  body: 'Send a copy of this report to the site’s moderators.',
                  confirm: 'Send',
                  reason: true,
                  action: (_c, note) =>
                    void reports.escalate(r, note ?? '').then(e => said(e, 'Report passed on')),
                })
              }
            >
              Pass to Site
            </Button>
          )}
          {rights.notes && (
            <Button
              size="sm"
              onClick={() =>
                store.askConfirm({
                  title: 'Add Note',
                  body: 'Only the moderators who handle this report see it.',
                  confirm: 'Add',
                  reason: true,
                  action: (_c, text) => {
                    if (text?.trim()) void reports.addNote(r, text).then(e => said(e, 'Note added'))
                  },
                })
              }
            >
              Add Note
            </Button>
          )}
        </Row>
        <ReportStatuses status={r.status} onPick={s => void reports.setStatus(r.id, s)} />
      </Stack>
    </Surface>
  )
}

// What a report is about, why, the reporter's note and who sent it: the part every list of
// reports shows the same way.
export function ReportSummary({
  about,
  report: r,
}: {
  about: string
  report: Pick<
    ShownReport,
    'targetName' | 'reason' | 'excerpt' | 'note' | 'fromName' | 'automation'
  >
}) {
  return (
    <>
      <Row gap="xs" wrap>
        <span className="text-xs font-medium text-on-surface">{about}</span>
        {r.targetName && <Name of={r.targetName} look="text-xs text-on-surface" />}
        <span className="text-xs text-on-surface-variant">· {r.reason}</span>
      </Row>
      {r.excerpt && <p className="text-sm break-words text-on-surface">{r.excerpt}</p>}
      {r.note && <p className="text-sm break-words text-on-surface-variant">{r.note}</p>}
      {r.automation && (
        <span className="text-xs text-on-surface-variant">
          Reported by Automation {r.automation}
        </span>
      )}
      {r.fromName && (
        <span className="text-xs text-on-surface-variant">
          From <Name of={r.fromName} look="text-xs" />
        </span>
      )}
    </>
  )
}

// The status a report is in, to pick another.
export function ReportStatuses({
  status,
  onPick,
}: {
  status: ReportStatus
  onPick: (s: ReportStatus) => void
}) {
  return (
    <Chips
      compact
      label="Status"
      value={status}
      options={REPORT_STATUSES.map(value => ({ value, label: STATUS_LABEL[value] }))}
      onChange={onPick}
    />
  )
}
