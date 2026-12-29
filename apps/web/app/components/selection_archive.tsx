'use client'

import { useEffect, useRef, useState } from 'react'
import { useAccount, useStore } from '../lib/client/react'
import { accountLabel, instanceAddress, p2pKey } from '../lib/names'
import { bindArchive } from '../lib/offline/export_request'
import { archiveSelection } from '../lib/offline/selection_archive'
import { samePicks } from '../lib/selection_pages'
import type { Selection } from '../lib/selection'
import { Button, CheckRow } from './controls'
import { Row, Stack } from './layout'
import { Name } from './name'
import { Dialog, FieldError } from './ui'

type Request = NonNullable<ReturnType<typeof archiveSelection>>

export function SelectionArchive({ scope }: { scope: string }) {
  const account = useAccount()
  const [open, setOpen] = useState<{ selection: Selection; request: Request } | null>(null)
  const allowed = useStore(
    s => open && !s.guest && !s.streamer && samePicks(open.selection, s.selection)
  )
  useEffect(
    () =>
      bindArchive(account, scope, selection => {
        const request = archiveSelection(account, selection)
        if (request) setOpen({ selection, request })
        else
          account.store.getState().setError('Open the conversation again to export these messages.')
      }),
    [account, scope]
  )
  useEffect(() => {
    if (open && (!allowed || open.selection.scope !== scope)) setOpen(null)
  }, [open, allowed, scope])
  if (!allowed || !open || open.selection.scope !== scope) return null
  return <ExportDialog request={open.request} close={() => setOpen(null)} />
}

function ExportDialog({ request, close }: { request: Request; close(): void }) {
  const { origin, loaded } = request
  const c = origin.conversation
  const [encrypted, setEncrypted] = useState(false)
  const [history, setHistory] = useState(false)
  const [progress, setProgress] = useState('')
  const [error, setError] = useState<string | null>(null)
  const [done, setDone] = useState(false)
  const cancel = useRef<AbortController | null>(null)
  const busy = !!progress && !done
  const stop = () => {
    cancel.current?.abort()
    close()
  }
  useEffect(() => () => cancel.current?.abort(), [])
  const save = async () => {
    if (cancel.current) return
    const task = new AbortController()
    cancel.current = task
    setError(null)
    setProgress('Preparing your file…')
    const describe = (n: number, skipped: number) =>
      n.toLocaleString() +
      (n === 1 ? ' message' : ' messages') +
      (skipped ? ' · ' + skipped.toLocaleString() + ' skipped' : '')
    try {
      const result = await request.save({
        encrypted,
        history,
        signal: task.signal,
        progress: (n, skipped) => {
          if (!task.signal.aborted) setProgress('Writing ' + describe(n, skipped))
        },
      })
      if (task.signal.aborted) return
      setProgress(result ? 'Export ready · ' + describe(result.count, result.omitted) : '')
      setDone(result !== null)
    } catch (e) {
      if (task.signal.aborted) return
      setProgress('')
      if (!(e instanceof DOMException && e.name === 'AbortError'))
        setError(e instanceof Error ? e.message : 'Could not export these messages.')
    } finally {
      cancel.current = null
    }
  }
  return (
    <Dialog full top title="Export selected messages" onClose={stop}>
      <Stack gap="md" look="wrap-anywhere">
        <Row gap="sm" lineGap="3xs" align="baseline" wrap>
          <Name of={accountLabel('@' + origin.username)} fit />
          <Name of={instanceAddress(origin.host)} fit />
          {c.kind === 'peer' && <Name of={p2pKey(c.identity.slice(0, 12))} fit />}
        </Row>
        {done ? (
          <p className="text-sm text-on-surface">
            Extract the ZIP file and open index.html to read it offline.
          </p>
        ) : (
          <>
            <p className="text-sm text-on-surface">
              Anyone with the ZIP file can read the messages and names without your display filters.
              It contains HTML and JSON Lines.
            </p>
            <p className="text-sm text-on-surface-variant">
              {loaded.toLocaleString()} selected here. Disappearing messages, forwarded copies,
              quoted previews and attachment contents stay out.
            </p>
            {request.history && (
              <CheckRow
                checked={history}
                disabled={busy}
                onChange={setHistory}
                label="Include selected messages outside this view"
                line="Reads up to 100,000 messages from the server. Keep this conversation open."
              />
            )}
            {c.kind !== 'channel' && (
              <CheckRow
                checked={encrypted}
                disabled={busy}
                onChange={setEncrypted}
                label="Include encrypted messages as readable text"
                line={
                  c.kind === 'peer'
                    ? 'Required for P2P. Includes messages loaded here and public identity keys.'
                    : 'Only messages already opened on this device can be included.'
                }
              />
            )}
          </>
        )}
        <p role="status" className="text-sm text-on-surface-variant tabular-nums">
          {progress}
        </p>
        <FieldError message={error} />
        <Row gap="sm" justify="end" wrap>
          <Button onClick={stop}>{done ? 'Done' : 'Cancel'}</Button>
          {!done && (
            <Button
              variant="filled"
              onClick={() => void save()}
              disabled={busy || (!loaded && !history) || (c.kind === 'peer' && !encrypted)}
            >
              Export ZIP
            </Button>
          )}
        </Row>
      </Stack>
    </Dialog>
  )
}
