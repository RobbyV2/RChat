'use client'

import { useState } from 'react'
import type { FedReport, ReportPatch } from '../../lib/api/gen'
import { ask, asked, ops, sendTo } from '../../lib/asks'
import { useAccount, useStore } from '../../lib/client/react'
import { instanceAddress, personCalled } from '../../lib/names'
import { Button, Pill } from '../controls'
import { Row, Stack, Surface } from '../layout'
import {
  Loaded,
  More,
  useAccountPages,
  useAccountSource,
  useAction,
  useRefreshWhen,
} from '../loaded'
import { Name } from '../name'
import { Chips, FieldError, Masked } from '../ui'

const statuses = [
  { value: 'open', label: 'Open' },
  { value: 'resolved', label: 'Resolved' },
  { value: 'dismissed', label: 'Dismissed' },
  { value: 'all', label: 'All' },
]

const kinds: Record<string, string> = {
  letter: 'Letter',
  profile: 'Profile',
  p2p_badge: 'P2P badge',
}

function Summary({ report }: { report: FedReport }) {
  return (
    <Stack gap="xs">
      <Row gap="xs" wrap>
        <Name of={personCalled(report.username)} look="font-semibold wrap-anywhere" />
        <Pill>{kinds[report.kind] ?? 'Report'}</Pill>
        <Pill>{statuses.find(s => s.value === report.status)?.label ?? report.status}</Pill>
      </Row>
      <Row gap="xs" wrap text="xs" ink="muted">
        <span>From</span>
        <Name of={instanceAddress(report.host)} look="wrap-anywhere" />
        <span>· {new Date(report.created_at * 1000).toLocaleString()}</span>
      </Row>
      <p className="text-sm capitalize">{report.reason}</p>
      {report.assignee && (
        <Row gap="xs" text="xs">
          Assigned to <Name of={personCalled(report.assignee)} />
        </Row>
      )}
    </Stack>
  )
}

export function CaseReview({
  report,
  busy,
  change,
}: {
  report: FedReport
  busy: boolean
  change: (patch: ReportPatch) => void
}) {
  const openAdmin = useStore(s => s.openAdmin)
  const me = useStore(s => s.me?.username)
  return (
    <Surface tone="base" radius="lg" pad="md" gap="md" data-fed-report={report.id}>
      <Summary report={report} />
      {report.note && (
        <Stack gap="xs">
          <span className="text-xs font-medium text-on-surface-variant">Reporter’s note</span>
          <p className="text-sm wrap-anywhere whitespace-pre-wrap">
            <Masked text={report.note} />
          </p>
        </Stack>
      )}
      {report.evidence.map((item, index) => (
        <Surface key={index} tone="low" radius="md" pad="sm" gap="xs">
          <Row gap="sm" wrap>
            <span className="text-sm">
              {item.kind === 'annotation'
                ? 'Annotation'
                : item.kind === 'p2p_event'
                  ? 'Server event'
                  : 'Message'}
            </span>
            <Pill tone={item.state === 'checked' ? 'primary' : 'outline'}>
              {item.state === 'checked'
                ? 'Checked'
                : item.state === 'not_delivered_to_you'
                  ? 'Not delivered to you'
                  : 'Not found'}
            </Pill>
          </Row>
          {item.state === 'checked' && (
            <p className="text-sm wrap-anywhere whitespace-pre-wrap">
              {item.content ? (
                <Masked text={item.content} by={report.username} />
              ) : (
                'The original content is unavailable.'
              )}
            </p>
          )}
        </Surface>
      ))}
      {report.kind === 'profile' && (
        <p className="text-sm">
          Profile reports include no message evidence. Review the account’s current profile.
        </p>
      )}
      <p className="text-xs wrap-anywhere text-on-surface-variant">Reference {report.reference}</p>
      <Row gap="sm" wrap>
        <Button disabled={busy} onClick={() => openAdmin('users', report.username)}>
          View account
        </Button>
        {me && (
          <Button
            disabled={busy}
            onClick={() => change({ assignee: report.assignee === me ? null : me })}
          >
            {report.assignee === me ? 'Unassign' : 'Assign to me'}
          </Button>
        )}
        {report.status !== 'resolved' && (
          <Button disabled={busy} variant="filled" onClick={() => change({ status: 'resolved' })}>
            Resolve
          </Button>
        )}
        {report.status !== 'dismissed' && (
          <Button disabled={busy} onClick={() => change({ status: 'dismissed' })}>
            Dismiss
          </Button>
        )}
        {report.status !== 'open' && (
          <Button disabled={busy} onClick={() => change({ status: 'open' })}>
            Reopen
          </Button>
        )}
      </Row>
    </Surface>
  )
}

function Detail({ id, refresh }: { id: number; refresh: () => void }) {
  const account = useAccount()
  const rev = useStore(s => s.reportsRev[''] ?? 0)
  const [load, source] = useAccountSource(
    signal => ask.call(ops.fed_report, { path: { id }, signal }),
    [id]
  )
  useRefreshWhen(source, rev)
  const { run, busy, error } = useAction()
  const change = (body: ReportPatch) =>
    void run(async () => {
      const signal = account.lifetime.sessionMark()
      await sendTo(account, ask.call(ops.patch_fed_report, { path: { id }, body, signal }))
      if (!signal.aborted) {
        source.refresh()
        refresh()
      }
    })
  return (
    <Stack gap="xs">
      <FieldError message={error} />
      <Loaded load={load} what="the report">
        {report => <CaseReview report={report} busy={busy} change={change} />}
      </Loaded>
    </Stack>
  )
}

export function IncomingReports() {
  const [status, setStatus] = useState('open')
  const [selected, select] = useState<number | null>(null)
  const rev = useStore(s => s.reportsRev[''] ?? 0)
  const [load, source] = useAccountPages<FedReport>(
    (cursor, signal) =>
      asked(
        ask.call(ops.fed_reports, {
          query: { status, cursor: cursor ? Number(cursor) : null },
          signal,
        }),
        page => ({ items: page.items, next: page.next == null ? null : String(page.next) })
      ),
    item => item.id,
    [status]
  )
  useRefreshWhen(source, rev)
  if (selected !== null)
    return (
      <Stack gap="md">
        <Button place="self-start" onClick={() => select(null)}>
          Back to reports
        </Button>
        <Detail key={selected} id={selected} refresh={source.refresh} />
      </Stack>
    )
  return (
    <Stack gap="md">
      <Chips label="Case status" value={status} options={statuses} onChange={setStatus} />
      <Loaded
        load={load}
        empty="No reports from other instances."
        what="reports from other instances"
      >
        {pages => (
          <Stack gap="sm">
            {pages.items.map(report => (
              <Surface key={report.id} tone="base" radius="lg" pad="md" gap="sm">
                <Summary report={report} />
                <Button place="self-start" onClick={() => select(report.id)}>
                  Review
                </Button>
              </Surface>
            ))}
            <More pages={pages} />
          </Stack>
        )}
      </Loaded>
    </Stack>
  )
}
