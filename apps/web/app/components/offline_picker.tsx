'use client'

import { useEffect, useState } from 'react'
import { Download as DownloadIcon, RefreshCw } from 'lucide-react'
import { fmtSize, plural } from '../lib/bytes'
import { useAccount, useStore } from '../lib/client/react'
import { serverCalled } from '../lib/names'
import type { Destination, Download } from '../lib/offline/download'
import type { Downloader } from '../lib/offline/downloader'
import { MIB } from '../lib/offline/retention'
import { Button, Select } from './controls'
import { Inset, Stack } from './layout'
import { useNameLabels } from './name'
import { copyName, groupPlan, running } from './offline_copy'
import { Chips, FieldError, Note } from './ui'

type Choice = 'current' | 'server' | 'dms'
const files = [
  { value: 0, label: 'Text only' },
  ...[1, 4, 16].map(mb => ({ value: mb * MIB, label: mb + ' MB' })),
]

export function DownloadPicker({
  downloads,
  rows,
  busy,
  start,
}: {
  downloads: Downloader
  rows: Download[]
  busy: boolean
  start(targets: Destination[], limit: number): void
}) {
  const account = useAccount()
  const say = useNameLabels()
  const ask = useStore(s => s.askConfirm)
  const view = useStore(s => (s.home || s.staffShut === s.view ? null : s.view))
  const servers = useStore(s => s.servers)
  const members = useStore(s => s.me?.servers)
  const blocked = useStore(s => s.blocked)
  const dms = useStore(s => s.dms)
  const current =
    !view || account.identities.coversView()
      ? null
      : view.kind === 'channel'
        ? downloads.target(`c:${view.channelId}`, view.server)
        : downloads.target(`d:${view.dmId}`, null)
  const [choice, choose] = useState<Choice | undefined>(current ? 'current' : undefined)
  const [selected, setSelected] = useState(current?.server ?? '')
  const [limit, setLimit] = useState<number>()
  const [direct, setDirect] = useState<Destination[] | null>(null)
  const [failed, setFailed] = useState(false)
  const [retry, setRetry] = useState(0)
  const [preview, setPreview] = useState(false)
  // Only ask for the paginated list on an explicit choice. Never infer the
  // scope of "all" from just the conversations loaded in the sidebar.
  useEffect(() => {
    setDirect(null)
    setFailed(false)
    if (choice !== 'dms' || !downloads.available(null)) return
    let live = true
    void downloads.allDms().then(
      targets => {
        if (live) setDirect(targets)
      },
      () => {
        if (live) setFailed(true)
      }
    )
    return () => {
      live = false
    }
  }, [choice, downloads, blocked, dms, retry])

  const names = members?.map(s => s.name).filter(name => !!servers[name]) ?? []
  const server = names.includes(selected) ? selected : ''
  const targetServer = choice === 'server' ? server : choice === 'current' ? current?.server : null
  const allowed = useStore(() => downloads.available(targetServer || null))
  const targets =
    choice === 'current' && current
      ? [current]
      : choice === 'server' && server && allowed
        ? downloads.server(server)
        : choice === 'dms' && direct
          ? direct
          : []
  const single = choice === 'current' ? current : null
  const existing = single && rows.find(row => row.scope === single.scope)
  const refresh =
    !!existing &&
    existing.server === single?.server &&
    !!existing.saved &&
    !existing.pending &&
    !existing.denied &&
    !running(downloads.state(existing.scope))
  const plan = groupPlan(targets, rows, scope => downloads.state(scope))
  const { resume, unchanged } = plan
  const queue = refresh && single ? [single] : plan.queue
  const schedule = (t: Destination) =>
    !!t.server &&
    servers[t.server]?.channels.some(c => c.id === Number(t.scope.slice(2)) && c.kind === 'voice')
  const schedules = queue.filter(schedule).length
  const scheduleOnly = queue.length > 0 && queue.length === schedules
  const canStart = allowed && queue.length > 0 && !(existing && existing.pending)
  const resuming = new Set(rows.filter(row => row.pending).map(row => row.scope))
  const newFiles = canStart && queue.some(t => !schedule(t) && !resuming.has(t.scope))
  const previousLimit = existing?.saved?.fileLimit
  const fileLimit = newFiles ? (limit ?? previousLimit ?? 4 * MIB) : 0
  const summary = [
    queue.length > schedules &&
      plural(queue.length - schedules, choice === 'server' ? 'channel' : 'direct chat'),
    schedules && plural(schedules, 'room schedule'),
    resume && `${resume} to resume with their original file limits`,
    unchanged && `${unchanged} unchanged`,
  ]
    .filter(Boolean)
    .join(' · ')
  const contents = scheduleOnly
    ? 'Saves event details only.'
    : !newFiles
      ? 'Resumes each chat with its original file limit.'
      : fileLimit
        ? `Saves messages and available files up to ${fmtSize(fileLimit)} each.`
        : 'Saves messages without files.'
  const begin = () => {
    if (!canStart || busy) return
    if (refresh && single) {
      ask({
        title: 'Replace offline copy?',
        body: `The new download replaces the saved copy of ${copyName(say, single)} when it finishes. ${contents}${existing?.saved?.files ? ' Files left out of the new copy will be removed from this device.' : ''}`,
        confirm: 'Replace copy',
        action: () => start(queue, fileLimit),
      })
    } else start(queue, fileLimit)
  }
  return (
    <Stack gap="sm" look="wrap-anywhere">
      <Chips<Choice>
        heading
        compact
        label="What to download"
        value={choice}
        disabled={busy}
        onChange={choose}
        options={[
          ...(current
            ? [{ value: 'current' as const, label: schedule(current) ? 'This room' : 'This chat' }]
            : []),
          { value: 'server', label: 'Server' },
          { value: 'dms', label: 'All DMs' },
        ]}
      />
      {(!choice || (choice === 'current' && !current)) && (
        <Note>Open a conversation to download just that chat, or choose a group above.</Note>
      )}
      {single && <p className="text-sm font-medium">{copyName(say, single)}</p>}
      {choice === 'server' &&
        (names.length ? (
          <Select
            label="Server"
            fill
            value={server}
            disabled={busy}
            onChange={e => setSelected(e.currentTarget.value)}
          >
            <option value="">Choose a server</option>
            {names.map(name => (
              <option key={name} value={name}>
                {say(serverCalled(name))}
              </option>
            ))}
          </Select>
        ) : (
          <Note>Open a server first to load its channels.</Note>
        ))}
      {!allowed && <Note>Downloads are off here.</Note>}
      {choice === 'server' && server && allowed && !targets.length && (
        <Note>No channels are available to download here.</Note>
      )}
      {choice === 'dms' &&
        allowed &&
        (failed ? (
          <>
            <FieldError message="Could not load direct messages." />
            <Button onClick={() => setRetry(n => n + 1)}>Try again</Button>
          </>
        ) : !direct ? (
          <p role="status">Checking direct messages…</p>
        ) : (
          !direct.length && <Note>No open direct messages to download.</Note>
        ))}
      {!single && !!targets.length && !queue.length && (
        <Note>No new downloads. {unchanged} already saved, queued or unavailable.</Note>
      )}
      {!single && !!queue.length && (
        <details onToggle={event => setPreview(event.currentTarget.open)}>
          <summary className="app-target cursor-pointer text-sm font-medium text-primary">
            {summary}
          </summary>
          {preview && (
            <Inset as="ul" pad="xs" inset="ends" gap="2xs" text="sm">
              {queue.map(t => (
                <li key={t.scope}>
                  {copyName(say, t)}
                  {schedule(t) ? ' · Schedule only' : ''}
                </li>
              ))}
            </Inset>
          )}
        </details>
      )}
      {existing && existing.denied && <Note>Access to this download was lost.</Note>}
      {newFiles && (
        <Chips
          heading
          compact
          automatic
          label="Maximum size per file"
          value={fileLimit}
          disabled={busy}
          options={files}
          onChange={setLimit}
        />
      )}
      {canStart && (
        <>
          <Note>
            {contents}{' '}
            {!scheduleOnly && 'Encrypted, disappearing and forwarded messages are skipped. '}
            Downloads pause on metered connections.
          </Note>
          <Button
            variant="filled"
            icon={refresh ? RefreshCw : DownloadIcon}
            disabled={busy}
            onClick={begin}
          >
            {single
              ? scheduleOnly
                ? refresh
                  ? 'Refresh room schedule'
                  : 'Download room schedule'
                : refresh
                  ? 'Refresh this conversation'
                  : 'Download this conversation'
              : resume === queue.length
                ? 'Resume downloads'
                : choice === 'dms'
                  ? 'Download direct messages'
                  : 'Download from server'}
          </Button>
        </>
      )}
    </Stack>
  )
}
