'use client'

import { useEffect, useState, useSyncExternalStore } from 'react'
import { BookOpen, ChevronDown, FileX, FileArchive, Pause, Play, Trash2 } from 'lucide-react'
import { fmtSize, plural } from '../lib/bytes'
import { useAccount, useStore } from '../lib/client/react'
import { labelWith } from '../lib/names'
import { displayed, type Download, type Destination } from '../lib/offline/download'
import { readableArchive, type MessageChoice, type ReadableOrigin } from '../lib/offline/readable'
import type { ViewedHistory } from '../lib/offline/viewed'
import { sharing } from '../lib/platform'
import { requestPersistence, storageStatus } from '../lib/platform/offline_status'
import { saveStream, startFile } from '../lib/platform/save_stream'
import { Button, ListRow } from './controls'
import { DownloadedForum } from './forum/downloaded'
import { ActionGrid, Row, Stack } from './layout'
import { useNameLabels } from './name'
import {
  copyName,
  downloadBlock,
  downloadBytes,
  downloadSummary,
  fileBytes,
  hasContent,
  queueDownloads,
  running,
} from './offline_copy'
import { DownloadPicker } from './offline_picker'
import { DownloadedMessages } from './offline_reader'
import { DownloadedRoomEvents } from './room/downloaded_room_events'
import { Dialog, FieldError, Note } from './ui'

type Run = (task: () => Promise<unknown>) => Promise<void>

export function Downloads({ history }: { history: ViewedHistory }) {
  const account = useAccount()
  const { downloads } = history
  account.viewing.useViewing(s => s.revision)
  const revision = useSyncExternalStore(history.subscribe, history.snapshot, history.snapshot)
  const [rows, setRows] = useState<Download[] | null>(null)
  const [failed, setFailed] = useState(false)
  const [retry, setRetry] = useState(0)
  const [error, setError] = useState<string | null>(null)
  const [busy, setBusy] = useState(false)
  const [adding, setAdding] = useState<{
    controller: AbortController
    targets: Destination[]
  } | null>(null)
  const [visible, setVisible] = useState(10)
  const block = useStore(downloadBlock)
  useEffect(() => {
    let live = true
    void downloads.list().then(
      list => {
        if (!live) return
        setFailed(false)
        setRows(previous => {
          // An update elsewhere should not restart a reader's search.
          const prior = new Map(previous?.map(row => [row.revision, row]))
          return list.map(row => prior.get(row.revision) ?? row)
        })
      },
      () => {
        if (live) setFailed(true)
      }
    )
    return () => {
      live = false
    }
  }, [downloads, revision, retry])

  async function run(work: () => Promise<unknown>) {
    setBusy(true)
    setError(null)
    try {
      await work()
    } catch (e) {
      setError(e instanceof Error ? e.message : 'Could not change this download.')
    } finally {
      setBusy(false)
    }
  }
  const start = (targets: Destination[], limit: number) =>
    void run(async () => {
      const controller = new AbortController()
      setAdding({ controller, targets })
      try {
        await queueDownloads(downloads, account.store.getState, targets, limit, controller.signal)
      } finally {
        setAdding(null)
      }
    })

  const active = rows?.filter(row => running(downloads.state(row.scope))) ?? []
  const pauseAll = () => {
    adding?.controller.abort()
    for (const { scope } of [...active, ...(adding?.targets ?? [])])
      if (running(downloads.state(scope))) downloads.pause(scope)
  }
  const bytes = rows?.reduce((n, row) => n + downloadBytes(row), 0) ?? 0
  const rank = (row: Download) => {
    const state = downloads.state(row.scope)
    return state === 'Downloading' ? 3 : state === 'Queued' ? 2 : row.pending ? 1 : 0
  }
  const sorted = rows
    ?.slice()
    .sort((a, b) => rank(b) - rank(a) || displayed(b).started - displayed(a).started)
  return (
    <Stack gap="md" look="wrap-anywhere">
      {failed ? (
        <>
          <FieldError message="Could not read offline downloads." />
          <Button onClick={() => setRetry(n => n + 1)}>Try again</Button>
        </>
      ) : !rows ? (
        <p role="status">Checking downloads…</p>
      ) : (
        <>
          {block ? (
            <p role="status" className="text-sm text-on-surface-variant">
              {block}
            </p>
          ) : (
            <DownloadPicker downloads={downloads} rows={rows} busy={busy} start={start} />
          )}
          <Stack gap="xs">
            <Row gap="sm" wrap>
              <Stack gap="3xs" place="grow basis-48">
                <h3 className="text-sm font-medium">On this device</h3>
                <span role="status" className="text-xs text-on-surface-variant tabular-nums">
                  {adding
                    ? `Preparing ${plural(adding.targets.length, 'download')}…`
                    : rows.length
                      ? `${plural(rows.length, 'download')} · ${fmtSize(bytes)}`
                      : 'No downloads yet'}
                  {!!active.length && ` · ${active.length} active or queued`}
                </span>
              </Stack>
              {(active.length > 1 || (adding && adding.targets.length > 1)) && (
                <Button icon={Pause} onClick={pauseAll}>
                  Pause all
                </Button>
              )}
            </Row>
            <Note>
              Anyone using this browser profile can read saved copies. Signing out removes them.
            </Note>
            <FieldError message={error} />
            {downloads.problem && (
              <FieldError message="Some downloads could not be updated. Reopen the conversation to check access." />
            )}
            {sorted?.slice(0, visible).map(row => (
              <DownloadRow
                key={row.scope}
                history={history}
                row={row}
                canStart={!block}
                busy={busy}
                run={run}
                start={start}
              />
            ))}
            {rows.length > visible && (
              <Button onClick={() => setVisible(visible + 20)}>Show more downloads</Button>
            )}
          </Stack>
        </>
      )}
      <StorageDetails bytes={bytes} />
    </Stack>
  )
}

export function DownloadRow({
  history,
  row,
  canStart,
  busy,
  run,
  start,
}: {
  history: ViewedHistory
  row: Download
  canStart: boolean
  busy: boolean
  run: Run
  start(targets: Destination[], limit: number): void
}) {
  const { downloads } = history
  const account = useAccount()
  const ask = useStore(s => s.askConfirm)
  const say = useNameLabels()
  const [expanded, setExpanded] = useState(false)
  const [open, setOpen] = useState(false)
  const state = downloads.state(row.scope)
  const active = running(state)
  const copy = displayed(row)
  const name = copyName(say, row)
  const target = useStore(() => !!downloads.target(row.scope, row.server))
  const allowed = useStore(() => downloads.available(row.server))
  const roomEvents = useStore(s => s.settings.room_events)
  const schedule = useStore(
    s =>
      !!row.server &&
      s.servers[row.server]?.channels.some(
        c => c.id === Number(row.scope.slice(2)) && c.kind === 'voice'
      )
  )
  const readable = target && !row.denied && (!copy.schedule || roomEvents) && hasContent(copy)
  const retry = state?.startsWith('Interrupted') === true
  const resume = () => {
    const destination = downloads.target(row.scope, row.server)
    if (destination && row.pending && !row.denied) start([destination], row.pending.fileLimit)
  }
  async function exportCopy() {
    const { instance, me } = account.store.getState()
    if (!instance || !me) throw new Error('Sign in to export this download')
    const signal = account.lifetime.sessionMark()
    const id = Number(row.scope.slice(2))
    const conversation: ReadableOrigin['conversation'] = row.server
      ? { kind: 'channel', server: row.server, channel: id, thread: null }
      : { kind: 'dm', dm: id, thread: null }
    const out = await startFile(
      sharing(account),
      'rchat-offline-' + row.scope.replace(':', '-') + '.zip',
      'application/zip'
    )
    if (!out) return
    await saveStream(out, signal, write =>
      readableArchive(write, {
        origin: {
          origin: account.conn.origin,
          host: instance.host,
          instance: instance.id,
          username: me.username,
          conversation,
        },
        now: account.time.now(),
        title: row.label,
        encrypted: false,
        rows: (async function* (): AsyncGenerator<MessageChoice> {
          for await (const page of downloads.scan(row))
            for (const message of page) yield { id: message.id, message }
        })(),
      })
    )
  }
  const remove = (filesOnly: boolean) =>
    ask({
      title: filesOnly ? 'Remove downloaded files?' : 'Remove offline download?',
      body: filesOnly
        ? `Remove ${fmtSize(fileBytes(row))} of files from ${name} on this device? Saved messages stay. Any unfinished download will pause. Resuming it saves text only.`
        : `Remove ${name} from this device, including saved files and any unfinished download? Original messages and automatically saved text stay intact.`,
      confirm: filesOnly ? 'Remove files' : 'Remove download',
      action: () => void run(() => (filesOnly ? downloads.clearFiles(row) : downloads.remove(row))),
    })
  return (
    <Stack gap="xs">
      <Row gap="xs" wrap>
        <Stack gap="none" place="grow basis-56">
          <ListRow
            label={name}
            description={
              <span className="whitespace-pre-line tabular-nums">
                {downloadSummary(row, state, readable, !!schedule)}
              </span>
            }
            wrap
            aria-expanded={expanded}
            onClick={() => setExpanded(!expanded)}
            trailing={
              <ChevronDown
                aria-hidden
                size={16}
                className={expanded ? 'shrink-0 rotate-180' : 'shrink-0'}
              />
            }
          />
        </Stack>
        {active ? (
          <Button
            icon={Pause}
            label={labelWith`Pause ${name}`}
            onClick={() => downloads.pause(row.scope)}
          >
            Pause
          </Button>
        ) : (
          row.pending &&
          !row.denied &&
          canStart &&
          allowed &&
          target && (
            <Button
              icon={Play}
              label={retry ? labelWith`Retry ${name}` : labelWith`Resume ${name}`}
              disabled={busy}
              onClick={resume}
            >
              {retry ? 'Retry' : 'Resume'}
            </Button>
          )
        )}
      </Row>
      {expanded && (
        <>
          {!row.denied && !target && <Note>Open this conversation to check access.</Note>}
          {row.pending && canStart && !allowed && <Note>Downloads are off here.</Note>}
          {row.saved && !row.denied && (
            <Note>
              Saved {new Date(row.saved.synced * 1000).toLocaleString()}. Newer changes may be
              missing.
            </Note>
          )}
          {row.pending && !row.denied && (
            <Note>
              {schedule
                ? 'Schedule only.'
                : row.pending.fileLimit
                  ? `Files up to ${fmtSize(row.pending.fileLimit)} each.`
                  : 'Text only.'}
              {row.saved &&
                readable &&
                ' The previous copy stays available until the update finishes.'}
            </Note>
          )}
          <ActionGrid label="Download actions" mixedTones>
            {readable && (
              <Button icon={BookOpen} variant="tonal" onClick={() => setOpen(true)}>
                Open copy
              </Button>
            )}
            {readable && !copy.schedule && (
              <Button
                icon={FileArchive}
                variant="tonal"
                disabled={busy || active}
                onClick={() => void run(exportCopy)}
              >
                Export text (ZIP)
              </Button>
            )}
            {!!fileBytes(row) && (
              <Button icon={FileX} variant="danger" disabled={busy} onClick={() => remove(true)}>
                Remove files
              </Button>
            )}
            <Button icon={Trash2} variant="danger" disabled={busy} onClick={() => remove(false)}>
              Remove download
            </Button>
          </ActionGrid>
        </>
      )}
      {readable && open && (
        <Dialog top full title={name} onClose={() => setOpen(false)}>
          {copy.schedule ? (
            <DownloadedRoomEvents copy={copy} />
          ) : copy.forum ? (
            <DownloadedForum reader={downloads} copy={row} />
          ) : (
            <DownloadedMessages download={row} source={downloads} />
          )}
        </Dialog>
      )}
    </Stack>
  )
}

function StorageDetails({ bytes }: { bytes: number }) {
  const [status, setStatus] = useState<Awaited<ReturnType<typeof storageStatus>> | null>(null)
  const [busy, setBusy] = useState(false)
  const [failed, setFailed] = useState(false)
  useEffect(() => {
    let live = true
    void storageStatus().then(next => {
      if (live) setStatus(next)
    })
    return () => {
      live = false
    }
  }, [bytes])
  const persist = async () => {
    setBusy(true)
    try {
      const granted = await requestPersistence()
      setFailed(!granted)
      setStatus(await storageStatus())
    } catch {
      setFailed(true)
    } finally {
      setBusy(false)
    }
  }
  return (
    <details>
      <summary className="app-target cursor-pointer text-sm font-medium text-primary">
        Browser storage
      </summary>
      <Stack gap="sm">
        <Note>
          {status?.usage !== undefined && status.quota !== undefined
            ? `This site uses about ${fmtSize(status.usage)} of its ${fmtSize(status.quota)} allowance.`
            : 'Storage size is unavailable.'}
          {status?.persistent
            ? ' Persistent storage is on.'
            : ' Your browser may clear downloads when space runs low.'}
        </Note>
        {!status?.persistent && status?.canRequest && (
          <Button busy={busy} onClick={() => void persist()}>
            Request persistent storage
          </Button>
        )}
        <FieldError message={failed ? 'The browser did not grant persistent storage.' : null} />
      </Stack>
    </details>
  )
}
