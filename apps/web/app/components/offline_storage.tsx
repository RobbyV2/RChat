'use client'

import { useEffect, useState, useSyncExternalStore } from 'react'
import { HardDrive, Trash2 } from 'lucide-react'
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
import { ownerOf } from '../lib/offline/owner'
import { sharing } from '../lib/platform'
import { saveStream, startFile } from '../lib/platform/save_stream'
import { replaceSpoilers } from '../lib/spoilers'
import { readBackup, writeBackup, type BackupSource } from '../lib/offline/backup'
import { CHOICES, type Retention } from '../lib/offline/retention'
import { Button, IconButton, ListRow, Select } from './controls'
import { ActionGrid, Grid, Row, Stack } from './layout'
import { Covered } from './covered'
import { Name } from './name'
import { SettingSwitch } from './settings_fields'
import { Dialog, FieldError, Masked } from './ui'
import { OfflineLetters } from './letters/offline'
import { Downloads } from './offline_downloads'

export function OfflineStorage() {
  const account = useAccount()
  const blocked = useStore(s => s.guest || s.streamer || s.signedOut || s.authExpired)
  const device = useStore(s => (s.guest || s.streamer ? null : s.e2ee.device))
  const username = useStore(s => s.me?.username)
  const instance = useStore(s => s.instance)
  const encryptionEnabled = useStore(s => s.instance?.e2ee === true && s.settings.e2ee === true)
  const [open, setOpen] = useState(false)
  const [history, setHistory] = useState<ViewedHistory | null>(null)
  useEffect(() => {
    setOpen(false)
    setHistory(blocked ? null : viewedHistory(account))
  }, [account, blocked, device, username, instance, encryptionEnabled])
  const binding = !blocked && ownerOf(account)
  if (!binding || !username || !instance || !history?.matches(binding.key, binding.device))
    return null
  return (
    <>
      <ListRow
        icon={HardDrive}
        label="Offline storage"
        description="Download conversations and manage saved text on this device."
        wrap
        onClick={() => setOpen(true)}
        chevron
      />
      {open && (
        <Dialog top full title="Offline storage" onClose={() => setOpen(false)}>
          <Stack gap="md" look="wrap-anywhere">
            <Row gap="sm" lineGap="3xs" align="baseline" wrap>
              <Name of={accountLabel('@' + username)} />
              <Name of={instanceAddress(instance.host)} />
            </Row>
            <Downloads history={history} />
            <Copies history={history} />
            <OfflineLetters />
          </Stack>
        </Dialog>
      )}
    </>
  )
}

function retentionChoice(value: number) {
  return value === Infinity ? null : value
}

function retentionLabel(value: number, unit: string) {
  return value === Infinity ? `Unlimited ${unit}` : `${value.toLocaleString()} ${unit}`
}

export function RetentionControls({
  history,
  disabled,
}: {
  history: ViewedHistory
  disabled?: boolean
}) {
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
    <Stack gap="sm" look="@container">
      <p className="text-sm font-medium text-on-surface">Automatic text retention</p>
      <p className="text-xs text-on-surface-variant">
        These limits apply only to recently viewed text. Downloads are separate.
      </p>
      <Grid cols={1} gap="sm" align="end" look="@md:grid-cols-2">
        <Select
          label="Channel messages"
          fill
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
          fill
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
        <Select
          label="Direct messages"
          fill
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
          fill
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
      </Grid>
      <FieldError message={error} />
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
  const [managing, setManaging] = useState(false)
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
            'Stop saving recent text and remove it from this device?'
          ) : (
            'Remove all saved text for this account?'
          )}{' '}
          Your downloads and the original messages stay intact.
        </p>
        <FieldError message={error} />
        <Row gap="sm" justify="end" wrap>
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
          Restore {restore.scopes.length} saved conversation{restore.scopes.length === 1 ? '' : 's'}{' '}
          with {restore.scopes.reduce((count, row) => count + row.rows.length, 0).toLocaleString()}{' '}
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
        <FieldError message={error} />
        <Row gap="sm" justify="end" wrap>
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
        hint="Automatically saves messages you open as plain text. This is separate from downloads."
        value={on}
        disabled={busy}
        onChange={next =>
          next ? void run(() => history.enable(true)) : setRemove({ kind: 'off' })
        }
      />
      {on && (
        <details open={managing} onToggle={event => setManaging(event.currentTarget.open)}>
          <summary className="app-target cursor-pointer text-sm font-medium wrap-anywhere text-primary">
            Recent text, limits and backups
          </summary>
          <Stack gap="sm">
            <p className="text-xs text-on-surface-variant">
              Open a conversation to read its saved text here. Encrypted and disappearing messages,
              forwards, attachments and P2P are excluded. Backups contain only saved text for this
              account. Keep the ZIP file private.
            </p>
            <RetentionControls history={history} disabled={busy} />
            <ActionGrid label="Saved text backups">
              <Button
                disabled={busy}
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
                disabled={busy}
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
                          setError(
                            e instanceof Error ? e.message : 'This backup cannot be restored.'
                          )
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
            </ActionGrid>
            {rows === null ? (
              <p role="status">Loading saved text…</p>
            ) : (
              !rows.length && (
                <p role="status">{after.length ? 'No more copies.' : 'No messages saved yet.'}</p>
              )
            )}
            {rows?.map(copy => (
              <Row key={copy.scope} gap="xs" lineGap="none" wrap>
                <Stack gap="none" place="grow basis-56">
                  <ListRow
                    label={<ScopeTitle copy={copy} />}
                    description={plural(copy.held, 'message') + ' · ' + fmtSize(copy.bytes)}
                    disabled={scope !== copy.scope}
                    onClick={() => setReading(copy.scope)}
                    chevron={scope === copy.scope}
                    wrap
                  />
                </Stack>
                <IconButton
                  place="ml-auto"
                  icon={Trash2}
                  label="Remove saved text"
                  onClick={() => setRemove({ kind: 'one', copy })}
                />
              </Row>
            ))}
            <Row gap="sm" wrap look="empty:hidden">
              {!!after.length && (
                <Button onClick={() => setAfter(after.slice(0, -1))}>Previous</Button>
              )}
              {rows?.length === 50 && (
                <Button onClick={() => setAfter([...after, rows[49].scope])}>More copies</Button>
              )}
            </Row>
            {!!rows?.length && (
              <Button variant="danger" disabled={busy} onClick={() => setRemove({ kind: 'clear' })}>
                Remove all saved text
              </Button>
            )}
          </Stack>
        </details>
      )}
      <FieldError
        message={error ?? (history.problem() ? 'Some messages could not be saved.' : null)}
      />
      {(!on || !rows?.length) && history.problem() && (
        <Button variant="danger" disabled={busy} onClick={() => setRemove({ kind: 'clear' })}>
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
          <Row gap="sm" lineGap="3xs" align="baseline" wrap>
            <SavedAuthor message={m} />
            <span className="text-xs text-on-surface-variant tabular-nums">
              {new Date(m.created_at * 1000).toLocaleString()}
            </span>
          </Row>
          <Covered
            what="preview"
            as="p"
            dir="auto"
            look="whitespace-pre-wrap wrap-anywhere text-sm text-on-surface"
          >
            <Masked text={replaceSpoilers(m.content, () => '[spoiler]')} by={m.author.username} />
          </Covered>
        </Stack>
      ))}
    </Stack>
  )
}
