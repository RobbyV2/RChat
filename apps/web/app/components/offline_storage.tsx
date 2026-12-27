'use client'

import { policyOf } from '../lib/policy'
import { useEffect, useState, useSyncExternalStore } from 'react'
import { FileX, HardDrive, MessagesSquare, Pause, Play, Server, Trash2 } from 'lucide-react'
import { fmtSize, plural } from '../lib/bytes'
import { useAccount, useStore } from '../lib/client/react'
import { accountLabel, instanceAddress, personName, serverCalled } from '../lib/names'
import { asAccount } from '../lib/people'
import { useServerLooks } from '../lib/place/use_looks'
import { useWatch } from '../lib/place/react'
import type { Message } from '../lib/types'
import type { Scope } from '../lib/offline/copy_layout'
import { viewedHistory, viewedPart, type ViewedHistory } from '../lib/offline/viewed'
import type { OfflineWindow, StoredScope } from '../lib/platform/offline_store'
import type { Download } from '../lib/offline/download'
import { requestPersistence, storageStatus } from '../lib/platform/offline_status'
import { sharing } from '../lib/platform'
import { saveStream, startFile } from '../lib/platform/save_stream'
import { readableArchive, type MessageChoice, type ReadableOrigin } from '../lib/offline/readable'
import { replaceSpoilers } from '../lib/spoilers'
import { readBackup, writeBackup, type BackupSource } from '../lib/offline/backup'
import { CHOICES, MIB, type Retention } from '../lib/offline/retention'
import { Button, IconButton, ListRow, Select } from './controls'
import { Row, Stack } from './layout'
import { Covered } from './covered'
import { Name } from './name'
import { SettingSwitch } from './settings_fields'
import { Dialog, FieldError, Masked } from './ui'
import { OfflineLetters } from './letters/offline'
import { DownloadedForum } from './forum/downloaded'
import { DownloadedRoomEvents, savedCount } from './room/downloaded_room_events'

export function OfflineStorage() {
  const account = useAccount()
  const blocked = useStore(s => s.guest || s.streamer)
  const device = useStore(s => (s.guest || s.streamer ? null : s.e2ee.device))
  const username = useStore(s => s.me?.username)
  const instance = useStore(s => s.instance)
  const encryptionEnabled = useStore(s => s.instance?.e2ee === true && s.settings.e2ee === true)
  const [open, setOpen] = useState(false)
  const [history, setHistory] = useState<ViewedHistory | null>(null)
  useEffect(() => {
    setOpen(false)
    setHistory(viewedHistory(account))
  }, [account, device, username, instance])
  // Personal accounts on instances with E2EE disabled still have a valid local
  // offline owner. In that mode no E2EE device is provisioned, so allow the
  // fallback owner while continuing to exclude guests, streamers, and shared
  // devices.
  const deviceEligible = device
    ? device.state === 'active' && device.shared === false
    : !encryptionEnabled
  if (blocked || !deviceEligible || !username || !instance || !history) return null
  return (
    <>
      <ListRow
        icon={HardDrive}
        label="Offline storage"
        description="Recently viewed messages on this device"
        onClick={() => setOpen(true)}
        chevron
      />
      {open && (
        <Dialog top full title="Offline storage" onClose={() => setOpen(false)}>
          <Stack gap="md">
            <Row gap="sm" wrap>
              <Name of={accountLabel('@' + username)} fit />
              <Name of={instanceAddress(instance.host)} fit />
            </Row>
            <OfflineLetters />
            <Downloads history={history} />
            <Copies history={history} />
          </Stack>
        </Dialog>
      )}
    </>
  )
}

const FILE_LIMITS = [0, MIB, 4 * MIB, 16 * MIB] as const

function fileLimitLabel(value: number) {
  return value === 0 ? 'No attachments' : `${fmtSize(value)} per download`
}

function retentionChoice(value: number) {
  return value === Infinity ? null : value
}

function retentionLabel(value: number, unit: string) {
  return value === Infinity ? `Unlimited ${unit}` : `${value.toLocaleString()} ${unit}`
}

function RetentionControls({ history, disabled }: { history: ViewedHistory; disabled?: boolean }) {
  const [policy, setPolicy] = useState<Retention>(() => history.retention())
  const [error, setError] = useState<string | null>(null)
  useEffect(() => setPolicy(history.retention()), [history])
  async function update(next: Retention) {
    setPolicy(next)
    setError(null)
    try {
      await history.setRetention(next)
    } catch (e) {
      setError(e instanceof Error ? e.message : 'Could not save retention settings.')
      setPolicy(history.retention())
    }
  }
  const options = (values: readonly number[], unit: string) =>
    values.map(value => (
      <option key={String(value)} value={String(value === Infinity ? '' : value)}>
        {retentionLabel(value, unit)}
      </option>
    ))
  return (
    <Stack gap="sm">
      <p className="text-sm font-medium text-on-surface">Automatic text retention</p>
      <p className="text-xs text-on-surface-variant">
        These limits apply to messages opened in conversations. Manual downloads below are kept
        until you remove them.
      </p>
      <Row gap="sm" wrap>
        <Select
          label="Channel messages"
          value={String(retentionChoice(policy.channels.count) ?? '')}
          disabled={disabled}
          onChange={event =>
            void update({
              ...policy,
              channels: {
                ...policy.channels,
                count: event.currentTarget.value ? Number(event.currentTarget.value) : Infinity,
              },
            })
          }
        >
          {options(CHOICES.channelCount, 'messages')}
        </Select>
        <Select
          label="Channel age"
          value={String(retentionChoice(policy.channels.days) ?? '')}
          disabled={disabled}
          onChange={event =>
            void update({
              ...policy,
              channels: {
                ...policy.channels,
                days: event.currentTarget.value ? Number(event.currentTarget.value) : Infinity,
              },
            })
          }
        >
          {options(CHOICES.channelDays, 'days')}
        </Select>
      </Row>
      <Row gap="sm" wrap>
        <Select
          label="Direct messages"
          value={String(retentionChoice(policy.dms.count) ?? '')}
          disabled={disabled}
          onChange={event =>
            void update({
              ...policy,
              dms: {
                ...policy.dms,
                count: event.currentTarget.value ? Number(event.currentTarget.value) : Infinity,
              },
            })
          }
        >
          {options(CHOICES.dmCount, 'messages')}
        </Select>
        <Select
          label="Direct message age"
          value={String(retentionChoice(policy.dms.days) ?? '')}
          disabled={disabled}
          onChange={event =>
            void update({
              ...policy,
              dms: {
                ...policy.dms,
                days: event.currentTarget.value ? Number(event.currentTarget.value) : Infinity,
              },
            })
          }
        >
          {options(CHOICES.dmDays, 'days')}
        </Select>
      </Row>
      <FieldError message={error} />
    </Stack>
  )
}

function Downloads({ history }: { history: ViewedHistory }) {
  const disabled = useStore(s => policyOf(s)?.values.bulk === false)
  const account = useAccount()
  const revision = useSyncExternalStore(history.subscribe, history.snapshot, history.snapshot)
  const [rows, setRows] = useState<Download[] | null>(null)
  const [status, setStatus] = useState<{
    usage?: number
    quota?: number
    persistent?: boolean
    canRequest?: boolean
  } | null>(null)
  const [error, setError] = useState<string | null>(null)
  const [busy, setBusy] = useState<string | null>(null)
  const [fileLimit, setFileLimit] = useState<number>(4 * MIB)
  const view = useStore(s => s.view)
  const servers = useStore(s => s.servers)
  const instance = useStore(s => s.instance)
  const me = useStore(s => s.me)
  const serverNames = Object.keys(servers)
  const currentServer = view?.kind === 'channel' ? view.server : null
  const [selectedServer, setSelectedServer] = useState('')
  const [opened, setOpened] = useState<Scope | null>(null)
  const eventsEnabled = useStore(s => s.settings.room_events)
  const schedule =
    currentServer &&
    view?.kind === 'channel' &&
    eventsEnabled &&
    servers[currentServer]?.channels.some(c => c.id === view.channelId && c.kind === 'voice')
  const target = (() => {
    if (!view) return null
    if (view.kind === 'channel') return history.downloads.target(`c:${view.channelId}`, view.server)
    if (view.kind === 'dm') return history.downloads.target(`d:${view.dmId}`, null)
    return null
  })()
  const current = target && rows?.find(row => row.scope === target.scope)
  const currentState = current ? history.downloads.state(current.scope) : null
  const downloadServer =
    (selectedServer && serverNames.includes(selectedServer) ? selectedServer : null) ||
    (currentServer && serverNames.includes(currentServer) ? currentServer : null) ||
    serverNames[0] ||
    null
  const serverTargets = downloadServer ? history.downloads.server(downloadServer) : []

  useEffect(() => {
    if (currentServer) setSelectedServer(currentServer)
  }, [currentServer])

  useEffect(() => {
    let live = true
    void Promise.all([history.downloads.list(), storageStatus()]).then(
      ([list, next]) => {
        if (!live) return
        setRows(list)
        setStatus(next)
      },
      () => live && setError('Could not read offline downloads.')
    )
    return () => {
      live = false
    }
  }, [history, revision])

  async function run(key: string, work: () => Promise<unknown>) {
    setBusy(key)
    setError(null)
    try {
      await work()
    } catch (e) {
      setError(e instanceof Error ? e.message : 'Could not change the offline download.')
    } finally {
      setBusy(null)
    }
  }
  async function refresh() {
    setRows(await history.downloads.list())
    setStatus(await storageStatus())
  }
  async function exportCopy(download: Download) {
    if (!instance || !me) throw new Error('Sign in to export this download')
    const id = Number(download.scope.slice(2))
    const conversation: ReadableOrigin['conversation'] = download.server
      ? { kind: 'channel', server: download.server, channel: id, thread: null }
      : { kind: 'dm', dm: id, thread: null }
    const origin: ReadableOrigin = {
      origin: account.conn.origin,
      host: instance.host,
      instance: instance.id,
      username: me.username,
      conversation,
    }
    const out = await startFile(
      sharing(account),
      'rchat-offline-' + download.scope.replace(':', '-') + '.zip',
      'application/zip'
    )
    if (!out) return
    await saveStream(out, account.lifetime.sessionMark(), write =>
      readableArchive(write, {
        origin,
        now: account.time.now(),
        title: download.label,
        encrypted: false,
        rows: (async function* (): AsyncGenerator<MessageChoice> {
          for await (const page of history.downloads.scan(download))
            for (const message of page) yield { id: message.id, message }
        })(),
      })
    )
  }

  return (
    <Stack gap="sm">
      <p className="text-sm font-medium text-on-surface">Conversation downloads</p>
      {disabled && (
        <p role="status" className="text-sm text-on-surface-variant">
          New downloads are off for your account. You can still remove saved copies.
        </p>
      )}
      <p className="text-sm text-on-surface-variant">
        Manual downloads are kept until you remove them. Downloads stop on metered connections.
        Automatic text storage is separate.
      </p>
      {status && (
        <p className="text-xs text-on-surface-variant" role="status">
          {status.usage !== undefined && status.quota !== undefined
            ? `${fmtSize(status.usage)} used of ${fmtSize(status.quota)} available`
            : 'Storage size is unavailable'}
          {status.persistent === true ? ' · persistent storage' : ''}
        </p>
      )}
      {status && status.persistent !== true && status.canRequest && (
        <Button
          onClick={() =>
            void run('persist', async () => {
              await requestPersistence()
              await refresh()
            })
          }
          disabled={busy !== null}
        >
          Keep offline data on this device
        </Button>
      )}
      <FieldError message={error} />
      <Select
        label="Attachment limit"
        value={String(fileLimit)}
        disabled={busy !== null}
        onChange={event => setFileLimit(Number(event.currentTarget.value))}
      >
        {FILE_LIMITS.map(limit => (
          <option key={limit} value={limit}>
            {fileLimitLabel(limit)}
          </option>
        ))}
      </Select>
      {downloadServer && (
        <Select
          label="Server to download"
          value={downloadServer}
          disabled={busy !== null}
          onChange={event => setSelectedServer(event.currentTarget.value)}
        >
          {serverNames.map(server => (
            <option key={server} value={server}>
              {server}
            </option>
          ))}
        </Select>
      )}
      <Row gap="sm" wrap>
        {downloadServer && (
          <Button
            disabled={
              busy !== null || !serverTargets.length || !history.downloads.available(downloadServer)
            }
            onClick={() =>
              void run(`server:${downloadServer}`, async () => {
                await history.downloads.enqueue(serverTargets, fileLimit, true)
                await refresh()
              })
            }
          >
            <Server aria-hidden size={16} /> Download this server
          </Button>
        )}
        <Button
          disabled={busy !== null || !history.downloads.available(null)}
          onClick={() =>
            void run('all-dms', async () => {
              const targets = await history.downloads.allDms()
              await history.downloads.enqueue(targets, fileLimit, true)
              await refresh()
            })
          }
        >
          <MessagesSquare aria-hidden size={16} /> Download all direct messages
        </Button>
      </Row>
      {target && (
        <Row gap="sm" wrap>
          <Button
            disabled={busy !== null || !history.downloads.available(target.server)}
            onClick={() =>
              void run(target.scope, async () => {
                await history.downloads.enqueue([target], fileLimit, true)
                await refresh()
              })
            }
          >
            {schedule
              ? current?.saved
                ? 'Refresh room schedule'
                : 'Download room schedule'
              : current
                ? 'Resume this conversation'
                : 'Download this conversation'}
          </Button>
          {current &&
            currentState &&
            (currentState === 'Downloading' || currentState === 'Queued') && (
              <Button
                disabled={busy !== null}
                onClick={() =>
                  void run(target.scope, async () => {
                    history.downloads.pause(target.scope)
                    await refresh()
                  })
                }
              >
                <Pause aria-hidden size={16} /> Pause
              </Button>
            )}
        </Row>
      )}
      {!rows?.length && <p className="text-sm text-on-surface-variant">No manual downloads yet.</p>}
      {rows?.map(download => {
        const copy = download.saved ?? download.pending
        if (!copy) return null
        const state = history.downloads.state(download.scope)
        const readable =
          (!!copy.forum || (!!copy.schedule && eventsEnabled)) &&
          !download.denied &&
          !!history.downloads.target(download.scope, download.server)
        return (
          <Row key={download.scope} gap="xs" align="center">
            <ListRow
              label={download.label}
              description={`${savedCount(copy)} · ${fmtSize(copy.bytes)} · ${
                state ??
                (download.pending
                  ? 'paused or incomplete'
                  : copy.schedule
                    ? 'saved copy'
                    : 'up to date')
              }`}
              disabled={!readable}
              onClick={() => setOpened(download.scope)}
              place="min-w-0 flex-1"
            />
            {readable && opened === download.scope && (
              <Dialog top full title={download.label} onClose={() => setOpened(null)}>
                {copy.schedule ? (
                  <DownloadedRoomEvents copy={copy} />
                ) : (
                  <DownloadedForum reader={history.downloads} copy={download} />
                )}
              </Dialog>
            )}
            {download.pending && (
              <IconButton
                icon={state === 'Downloading' || state === 'Queued' ? Pause : Play}
                label={
                  state === 'Downloading' || state === 'Queued'
                    ? 'Pause download'
                    : 'Resume download'
                }
                disabled={
                  busy !== null || (disabled && state !== 'Downloading' && state !== 'Queued')
                }
                onClick={() =>
                  void run(download.scope, async () => {
                    if (state === 'Downloading' || state === 'Queued')
                      history.downloads.pause(download.scope)
                    else {
                      const target = history.downloads.target(download.scope, download.server)
                      if (!target) throw new Error('Conversation is no longer available')
                      await history.downloads.enqueue([target], copy.fileLimit, true)
                    }
                    await refresh()
                  })
                }
              />
            )}
            {!copy.schedule && (
              <IconButton
                icon={HardDrive}
                label="Export offline download"
                disabled={busy !== null}
                onClick={() => void run(download.scope, () => exportCopy(download))}
              />
            )}
            {!!copy.files && (
              <IconButton
                icon={FileX}
                label="Remove downloaded attachments"
                disabled={busy !== null}
                onClick={() =>
                  void run(download.scope, async () => {
                    await history.downloads.clearFiles(download)
                    await refresh()
                  })
                }
              />
            )}
            <IconButton
              icon={Trash2}
              label="Delete offline download"
              disabled={busy !== null}
              onClick={() =>
                void run(download.scope, async () => {
                  await history.downloads.remove(download)
                  await refresh()
                })
              }
            />
          </Row>
        )
      })}
    </Stack>
  )
}

type Removal = { kind: 'one'; copy: StoredScope } | { kind: 'clear' | 'off' }

function Copies({ history }: { history: ViewedHistory }) {
  const account = useAccount()
  const revision = useSyncExternalStore(history.subscribe, history.snapshot, history.snapshot)
  const [after, setAfter] = useState<Scope[]>([])
  const [rows, setRows] = useState<StoredScope[] | null>(null)
  const [remove, setRemove] = useState<Removal | null>(null)
  const [error, setError] = useState<string | null>(null)
  const [busy, setBusy] = useState(false)
  const [reading, setReading] = useState<Scope | null>(null)
  const [restore, setRestore] = useState<BackupSource | null>(null)
  const scope = useStore(() => viewedPart(account)?.scope)
  const on = history.enabled()
  useEffect(() => {
    let live = true
    void history.list(after.at(-1)).then(
      entries => {
        if (live) setRows(entries)
      },
      () => {
        if (live) setError('Could not read saved messages. Try reopening Storage.')
      }
    )
    return () => {
      live = false
    }
  }, [history, revision, after])
  async function run(task: () => Promise<void>) {
    setBusy(true)
    setError(null)
    try {
      await task()
      setAfter([])
      setRemove(null)
      setReading(null)
      setRestore(null)
    } catch (e) {
      setError(
        e instanceof Error
          ? e.message
          : 'The storage change failed. Check the space available on this device.'
      )
    } finally {
      setBusy(false)
    }
  }
  if (remove)
    return (
      <Stack gap="md">
        <p className="text-sm text-on-surface">
          {remove.kind === 'one' ? (
            <>
              Remove the saved text for <ScopeTitle copy={remove.copy} />?
            </>
          ) : remove.kind === 'off' ? (
            'Turn off automatic keeping and remove the saved text for this account?'
          ) : (
            'Remove all saved text for this account?'
          )}{' '}
          The server keeps its messages.
        </p>
        <FieldError message={error} />
        <Row gap="sm" justify="end">
          <Button disabled={busy} onClick={() => setRemove(null)}>
            Cancel
          </Button>
          <Button
            variant="danger"
            disabled={busy}
            onClick={() =>
              void run(async () => {
                if (remove.kind === 'one') await history.remove(remove.copy.scope)
                else if (remove.kind === 'off') await history.enable(false)
                else await history.clear()
              })
            }
          >
            Remove
          </Button>
        </Row>
      </Stack>
    )
  if (restore)
    return (
      <Stack gap="md">
        <p className="text-sm text-on-surface">
          Restore {restore.scopes.length} saved conversation{restore.scopes.length === 1 ? '' : 's'}
          with {restore.scopes
            .reduce((count, row) => count + row.rows.length, 0)
            .toLocaleString()}{' '}
          message
          {restore.scopes.reduce((count, row) => count + row.rows.length, 0) === 1 ? '' : 's'}?
        </p>
        <p className="text-sm text-on-surface-variant">
          This replaces the saved text currently stored for this account on this device. The archive
          has already passed its checksum and account-origin checks. Manual downloads and
          attachments are unchanged.
        </p>
        {restore.scopes.some(row => row.sensitive) && (
          <p className="text-sm text-on-surface-variant">
            The archive includes conversations marked sensitive. Keep this device private.
          </p>
        )}
        <Row gap="sm" justify="end">
          <Button disabled={busy} onClick={() => setRestore(null)}>
            Cancel
          </Button>
          <Button
            disabled={busy || !on}
            onClick={() => void run(() => history.restoreSource(restore))}
          >
            Restore saved text
          </Button>
        </Row>
      </Stack>
    )
  if (reading && reading === scope && on)
    return <Reader key={reading} history={history} scope={scope} back={() => setReading(null)} />
  return (
    <Stack gap="md">
      <SettingSwitch
        label="Keep recent text on this device"
        value={on}
        disabled={busy}
        onChange={next =>
          next ? void run(() => history.enable(true)) : setRemove({ kind: 'off' })
        }
      />
      <p className="text-sm text-on-surface-variant">
        Saves plain text you open according to the retention limits below. Anyone with access to
        this browser profile may read it. Signing out removes it.
      </p>
      <p className="text-sm text-on-surface-variant">
        Encrypted and disappearing messages, forwards, attachments and P2P stay out. Open a
        conversation first to read its saved text here.
      </p>
      <p className="text-sm text-on-surface-variant">
        Backups contain saved plain text for this account and never include private keys or
        attachments. Keep the archive somewhere private.
      </p>
      <RetentionControls history={history} disabled={busy || !on} />
      <Row gap="sm" wrap>
        <Button
          disabled={busy || !on}
          onClick={() =>
            void run(async () => {
              const out = await startFile(
                sharing(account),
                'rchat-offline-backup-' +
                  new Date(account.time.now()).toISOString().slice(0, 10) +
                  '.zip',
                'application/zip'
              )
              if (!out) return
              const source = await history.backupSource()
              await saveStream(out, account.lifetime.sessionMark(), write =>
                writeBackup(write, source)
              )
            })
          }
        >
          Back up saved text
        </Button>
        <Button
          disabled={busy || !on}
          onClick={() => {
            const input = document.createElement('input')
            input.type = 'file'
            input.accept = '.zip,application/zip'
            input.onchange = () => {
              const file = input.files?.[0]
              if (!file) return
              setBusy(true)
              setError(null)
              void readBackup(file).then(
                source => {
                  try {
                    history.checkBackup(source)
                    setRestore(source)
                  } catch (e) {
                    setError(e instanceof Error ? e.message : 'This backup cannot be restored.')
                  } finally {
                    setBusy(false)
                  }
                },
                e => {
                  setError(e instanceof Error ? e.message : 'This backup cannot be read.')
                  setBusy(false)
                }
              )
            }
            input.click()
          }}
        >
          Restore backup
        </Button>
      </Row>
      <FieldError
        message={error ?? (history.problem() ? 'Some messages could not be saved.' : null)}
      />
      {on && (
        <>
          {rows === null ? (
            <p role="status">Loading saved text…</p>
          ) : (
            !rows.length && (
              <p role="status">{after.length ? 'No more copies.' : 'No messages saved yet.'}</p>
            )
          )}
          {rows?.map(copy => (
            <Row key={copy.scope} gap="xs">
              <ListRow
                label={<ScopeTitle copy={copy} />}
                description={plural(copy.held, 'message') + ' · ' + fmtSize(copy.bytes)}
                disabled={scope !== copy.scope}
                place="min-w-0 flex-1"
                onClick={() => setReading(copy.scope)}
                chevron={scope === copy.scope}
              />
              <IconButton
                icon={Trash2}
                label="Remove saved text"
                onClick={() => setRemove({ kind: 'one', copy })}
              />
            </Row>
          ))}
          <Row gap="sm" wrap>
            {!!after.length && (
              <Button onClick={() => setAfter(after.slice(0, -1))}>Previous</Button>
            )}
            {rows?.length === 50 && (
              <Button onClick={() => setAfter([...after, rows[49].scope])}>More copies</Button>
            )}
          </Row>
        </>
      )}
      {((on && !!rows?.length) || history.problem()) && (
        <Button variant="danger" onClick={() => setRemove({ kind: 'clear' })}>
          Remove all saved text
        </Button>
      )}
    </Stack>
  )
}

function ScopeTitle({ copy }: { copy: StoredScope }) {
  const id = Number(copy.scope.slice(2))
  const channel = useStore(s =>
    copy.server ? s.servers[copy.server]?.channels.find(c => c.id === id) : null
  )
  const dm = useStore(s => (!copy.server ? s.dms.find(d => d.id === id && !d.closed) : null))
  if (copy.server && channel)
    return (
      <>
        <Name of={serverCalled(copy.server)} /> ·{' '}
        <Covered what="channel">
          #<Masked text={channel.name} />
        </Covered>
      </>
    )
  return dm ? (
    <Name of={personName(asAccount(dm.other, 'dm'))} />
  ) : (
    <>
      {copy.server ? 'Channel' : 'Direct message'} {id}
    </>
  )
}

function SavedAuthor({ message }: { message: Message }) {
  const server = useStore(s => (s.view?.kind === 'channel' ? s.view.server : null))
  const looks = useServerLooks(server)
  const face = useWatch(() => looks.author(message), [looks, message])
  return <Name of={face.name} fit />
}

function Reader({ history, scope, back }: { history: ViewedHistory; scope: Scope; back(): void }) {
  const account = useAccount()
  const revision = useSyncExternalStore(history.subscribe, history.snapshot, history.snapshot)
  const [before, setBefore] = useState<number[]>([])
  const thread = useStore(s => (s.panel?.kind === 'thread' ? s.panel.root.id : null))
  const [root, setRoot] = useState<number | null>(null)
  const [page, setPage] = useState<OfflineWindow | null>(null)
  const [error, setError] = useState(false)
  useEffect(() => {
    let live = true
    setPage(null)
    setError(false)
    const here = viewedPart(account, root === null ? undefined : 't' + root)
    const edge = before.at(-1)
    if (!here || here.scope !== scope || (root !== null && thread !== root)) {
      setError(true)
      return
    }
    void history.read(here, edge ? { before: edge } : { latest: true }).then(
      value => {
        if (live && value) setPage(value)
        else if (live) setError(true)
      },
      () => {
        if (live) setError(true)
      }
    )
    return () => {
      live = false
    }
  }, [account, scope, history, revision, before, thread, root])
  return (
    <Stack gap="md">
      <Row gap="sm" wrap>
        <Button onClick={back}>All copies</Button>
        {(thread !== null || root !== null) && (
          <Button
            onClick={() => {
              setRoot(root === null ? thread : null)
              setBefore([])
            }}
          >
            {root === null ? 'Open thread' : 'Conversation'}
          </Button>
        )}
        {page?.earlier && page.rows.length > 0 && (
          <Button onClick={() => setBefore([...before, page.rows[0].id])}>Earlier</Button>
        )}
        {!!before.length && <Button onClick={() => setBefore(before.slice(0, -1))}>Later</Button>}
      </Row>
      <p className="text-sm text-on-surface-variant">
        Saved messages only. Some messages, edits or deletions may be missing.
      </p>
      {error ? (
        <FieldError message="Could not open this copy." />
      ) : !page ? (
        <p role="status">Loading…</p>
      ) : (
        !page.rows.length && <p role="status">No messages here.</p>
      )}
      {page?.rows.map(m => (
        <Stack key={m.id} gap="xs">
          <Row gap="sm" wrap>
            <SavedAuthor message={m} />
            <span className="text-xs text-on-surface-variant">
              {new Date(m.created_at * 1000).toLocaleString()}
            </span>
          </Row>
          <Covered
            what="preview"
            as="p"
            dir="auto"
            look="whitespace-pre-wrap break-words text-sm text-on-surface"
          >
            <Masked text={replaceSpoilers(m.content, () => '[spoiler]')} by={m.author.username} />
          </Covered>
        </Stack>
      ))}
    </Stack>
  )
}
