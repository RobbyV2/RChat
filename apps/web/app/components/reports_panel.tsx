'use client'

import { featureAt, isUnsupported } from '../lib/place/feature'
import type { ModerationPlace } from '../lib/place/moderation'
import { reports as reportsFeature, type Reports, type ShownReport } from '../lib/place/reports'
import { useLive } from '../lib/place/react'
import { REPORT_STATUSES, STATUS_LABEL } from '../lib/reports'
import { useStore } from '../lib/store'
import { Loaded, useRefreshWhen, useSource } from './loaded'
import { Chip } from './controls'
import { Row, Stack, Surface } from './layout'
import { Name } from './name'
import { Dialog } from './ui'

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
  return <Panel reports={here} onClose={onClose} />
}

function Panel({ reports, onClose }: { reports: Reports; onClose: () => void }) {
  const state = useLive(reports.state)
  const [load, source] = useSource(() => reports.load(), [reports])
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
                <ReportRow key={r.id} reports={reports} report={r} />
              ))}
            </Stack>
          )}
        </Loaded>
      )}
    </Dialog>
  )
}

function ReportRow({ reports, report: r }: { reports: Reports; report: ShownReport }) {
  return (
    <Surface tone="low" pad="sm" radius="md" data-report={r.id} data-status={r.status}>
      <Stack gap="xs">
        <Row gap="xs" wrap>
          <span className="text-xs font-medium text-on-surface">{ABOUT[r.about]}</span>
          {r.targetName && <Name of={r.targetName} look="text-xs text-on-surface" />}
          <span className="text-xs text-on-surface-variant">· {r.reason}</span>
        </Row>
        {r.excerpt && <p className="text-sm break-words text-on-surface">{r.excerpt}</p>}
        {r.note && <p className="text-sm break-words text-on-surface-variant">{r.note}</p>}
        {r.fromName && (
          <span className="text-xs text-on-surface-variant">
            From <Name of={r.fromName} look="text-xs" />
          </span>
        )}
        <Row role="radiogroup" aria-label="Status" gap="xs" wrap>
          {REPORT_STATUSES.map(s => (
            <Chip key={s} radio on={r.status === s} onClick={() => void reports.setStatus(r.id, s)}>
              {STATUS_LABEL[s]}
            </Chip>
          ))}
        </Row>
      </Stack>
    </Surface>
  )
}
