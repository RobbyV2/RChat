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
import { replaceSpoilers } from '../lib/spoilers'
import { Button, IconButton, ListRow } from './controls'
import { Row, Stack } from './layout'
import { Covered } from './covered'
import { Name } from './name'
import { SettingSwitch } from './settings_fields'
import { Dialog, FieldError, Masked } from './ui'

export function OfflineStorage() {
  const account = useAccount()
  const device = useStore(s => (s.guest || s.streamer ? null : s.e2ee.device))
  const username = useStore(s => s.me?.username)
  const instance = useStore(s => s.instance)
  const [open, setOpen] = useState(false)
  const [history, setHistory] = useState<ViewedHistory | null>(null)
  useEffect(() => {
    setOpen(false)
    setHistory(viewedHistory(account))
  }, [account, device, username, instance])
  if (!device || !username || !instance || !history || device.shared !== false) return null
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
            <Copies history={history} />
          </Stack>
        </Dialog>
      )}
    </>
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
    } catch {
      setError('The storage change failed. Check the space available on this device.')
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
        Saves plain text you open, up to 300 messages per channel and 2,000 per direct message.
        Anyone with access to this browser profile may read it. Signing out removes it.
      </p>
      <p className="text-sm text-on-surface-variant">
        Encrypted and disappearing messages, forwards, attachments and P2P stay out. Open a
        conversation first to read its saved text here.
      </p>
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
