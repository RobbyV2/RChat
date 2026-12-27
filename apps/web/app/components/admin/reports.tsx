'use client'
import { useState } from 'react'
import { ask, ops, sendTo } from '../../lib/asks'
import type { ReportDetail, ReportRow, SnapMessage } from '../../lib/api/gen'
import { useAccount } from '../../lib/client/react'
import { personCalled } from '../../lib/names'
import { shownRow } from '../../lib/place/reports'
import { proofMark, rowAbout, type ReportStatus } from '../../lib/reports'
import { errorText, useStore } from '../../lib/store'
import { Button, Pill } from '../controls'
import { Row, Stack, Surface } from '../layout'
import { Loaded, More, useAccountPages, useAccountSource, useRefreshWhen } from '../loaded'
import { Chips, Masked } from '../ui'
import { IncomingReports } from '../reports/incoming'
import { Name } from '../name'
import { ReportStatuses, ReportSummary } from '../reports_panel'

const when = (at: number) => new Date(at * 1000).toLocaleString()

export function ReportsSection() {
  const [source, setSource] = useState('local')
  return (
    <Stack gap="md">
      <Chips
        label="Report source"
        value={source}
        onChange={setSource}
        options={[
          { value: 'local', label: 'Local reports' },
          { value: 'fed', label: 'From other instances' },
        ]}
      />
      {source === 'fed' ? <IncomingReports /> : <LocalReports />}
    </Stack>
  )
}

// The reports sent to the instance, newest first, 50 a page.
function LocalReports() {
  const rev = useStore(s => s.reportsRev[''] ?? 0)
  const [load, source] = useAccountPages(
    cursor => ask.call(ops.admin_list_reports, { query: { cursor, limit: 50 } }),
    (r: ReportRow) => r.id,
    []
  )
  useRefreshWhen(source, rev)
  return (
    <Loaded load={load} empty="No reports." what="the reports">
      {pages => (
        <Stack gap="sm" data-reports={pages.items.length}>
          {pages.items.map(r => (
            <ReportItem key={r.id} row={r} />
          ))}
          <More pages={pages} />
        </Stack>
      )}
    </Loaded>
  )
}

function ReportItem({ row }: { row: ReportRow }) {
  const openAdmin = useStore(s => s.openAdmin)
  const shown = shownRow(row)
  return (
    <Surface tone="base" radius="lg" pad="md" data-report={row.id} data-status={row.status}>
      <Stack gap="xs">
        <ReportSummary about={rowAbout(row)} report={shown} />
        <Row gap="sm" wrap align="center">
          <span className="min-w-0 flex-1 text-xs text-on-surface-variant">
            {when(row.created_at)}
          </span>
          <Button size="sm" onClick={() => openAdmin('reports', String(row.id))}>
            Open
          </Button>
        </Row>
      </Stack>
    </Surface>
  )
}

// One report to the instance: what was reported as it was when it was sent, with the check of
// an encrypted message's reveal, and its status.
export function ReportPage({ id }: { id: string }) {
  const rev = useStore(s => s.reportsRev[''] ?? 0)
  const [load, source] = useAccountSource(
    () => ask.call(ops.get_report, { path: { id: Number(id) } }),
    [id]
  )
  useRefreshWhen(source, rev)
  return (
    <Loaded load={load} what="the report">
      {detail => <Report detail={detail} onChanged={() => source.refresh()} />}
    </Loaded>
  )
}

function Report({ detail, onChanged }: { detail: ReportDetail; onChanged: () => void }) {
  const account = useAccount()
  const setError = useStore(s => s.setError)
  const openAdmin = useStore(s => s.openAdmin)
  const { report, snapshot } = detail
  const shown = shownRow(report)
  const pick = (status: ReportStatus) =>
    void sendTo(account, ask.setReportStatus(report.id, status)).then(onChanged, (e: unknown) =>
      setError(errorText(e))
    )
  return (
    <Stack gap="md">
      <Surface tone="base" radius="lg" pad="md">
        <Stack gap="xs">
          <ReportSummary about={rowAbout(report)} report={{ ...shown, note: detail.note ?? '' }} />
          <span className="text-xs text-on-surface-variant">
            {snapshot.message?.kind === 'letter'
              ? `In a letter · ${when(report.created_at)}`
              : report.server === null && report.target_kind === 'message'
                ? `In a direct message · ${when(report.created_at)}`
                : when(report.created_at)}
          </span>
        </Stack>
      </Surface>
      {report.target_kind === 'application' && report.target_key.startsWith('a:') && (
        <Surface tone="low" radius="md" pad="md" gap="sm">
          <h3 className="font-medium">Reported application</h3>
          {snapshot.application && (
            <p className="break-words">
              <Masked text={snapshot.application} />
            </p>
          )}
          <Button
            place="self-start"
            onClick={() => openAdmin('applications', report.target_key.slice(2))}
          >
            Review application
          </Button>
        </Surface>
      )}
      {snapshot.message && (
        <Stack gap="xs">
          <span className="text-xs font-medium text-on-surface-variant">Reported message</span>
          <Reported m={snapshot.message} />
        </Stack>
      )}
      {snapshot.context && snapshot.context.length > 0 && (
        <Stack gap="xs">
          <span className="text-xs font-medium text-on-surface-variant">Earlier messages</span>
          {snapshot.context.map(m => (
            <Reported key={m.id} m={m} />
          ))}
        </Stack>
      )}
      <ReportStatuses status={report.status} onPick={pick} />
    </Stack>
  )
}

export function Reported({ m }: { m: SnapMessage }) {
  const mark = proofMark(m.franked)
  const author = m.author?.username
    ? personCalled(m.author.display_name || m.author.username, m.author.username)
    : null
  return (
    <Surface tone="low" radius="md" pad="sm" data-message={m.id} data-proof={mark?.label ?? ''}>
      <Stack gap="xs">
        <Row gap="xs" wrap align="center">
          {author ? (
            <Name of={author} look="text-xs font-medium text-on-surface" />
          ) : (
            <span className="text-xs font-medium text-on-surface">{m.webhook ?? 'Unknown'}</span>
          )}
          <span className="text-xs text-on-surface-variant">{when(m.created_at)}</span>
          {mark && (
            <Pill tone={mark.tone} title={mark.line}>
              {mark.label}
            </Pill>
          )}
        </Row>
        {m.content && <p className="text-sm break-words whitespace-pre-wrap">{m.content}</p>}
        {mark && <p className="text-xs text-on-surface-variant">{mark.line}</p>}
      </Stack>
    </Surface>
  )
}
