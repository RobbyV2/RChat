'use client'

import { Calculator, Download, History, Upload } from 'lucide-react'
import { useEffect, useRef, useState, type ReactNode } from 'react'
import type { AppClient, AppRecord, Field } from '../../lib/apps/installed'
import { MAX_TEXT } from '../../lib/apps/office'
import { checkedValues } from '../../lib/apps/office_sheet'
import { useAccount } from '../../lib/client/react'
import { handleName } from '../../lib/names'
import { sharing } from '../../lib/platform'
import { errorText } from '../../lib/store'
import { fullTime } from '../../lib/timestamps'
import { Button, TextField } from '../controls'
import { Row, Stack, Surface } from '../layout'
import { useAction } from '../loaded'
import { Name } from '../name'
import { FieldError, Masked, Note } from '../ui'

type HistoryRows = Awaited<ReturnType<AppClient['docHistory']>>
type Version = Awaited<ReturnType<AppClient['docVersion']>>

export function OfficeHistory({
  appId,
  client,
  record,
  field,
  dirty,
  onCalculated,
  onSaved,
  preview,
}: {
  appId: number
  client: AppClient
  record: AppRecord
  field: Field
  dirty: boolean
  onCalculated: (values: string[][]) => void
  onSaved?: () => void
  preview: (value: unknown) => ReactNode
}) {
  const account = useAccount()
  const action = useAction()
  const pending = useRef<AbortController | null>(null)
  const [history, setHistory] = useState<HistoryRows | null>(null)
  const [version, setVersion] = useState<Version | null>(null)
  const [name, setName] = useState('')
  const [file, setFile] = useState<Blob | null>(null)
  const target = [appId, record.id, field.name] as const
  const sheet = field.doc?.kind === 'sheet'
  const saved = record.values[field.name] != null
  const canWrite = !!onSaved && !dirty && !action.busy

  useEffect(() => () => pending.current?.abort(), [account, client])

  // Record, field and revision are also the component key. Never save a download
  // or reload a form after its original view or account has gone away.
  function run<T>(work: (signal: AbortSignal) => Promise<T>, done: (result: T) => void) {
    void action.run(
      async () => {
        const controller = new AbortController()
        pending.current = controller
        const finish = account.lifetime.inSession(done)
        const result = await work(controller.signal)
        if (!controller.signal.aborted) finish(result)
      },
      { guard: account.lifetime.inSession, text: errorText }
    )
  }

  const showHistory = () => run(signal => client.docHistory(...target, signal), setHistory)
  return (
    <Stack gap="sm">
      {dirty && <Note>Save your edits before changing the saved document.</Note>}
      {sheet && saved && (
        <>
          <Note>
            XLSX uses the saved workbook and keeps formulas. Charts, comments, images, macros,
            formatting and validation may be lost.
          </Note>
          <Row gap="xs" wrap>
            {!dirty && (
              <Button
                icon={Calculator}
                disabled={action.busy}
                onClick={() =>
                  run(
                    signal => client.sheetValues(...target, signal),
                    result =>
                      onCalculated(checkedValues(record.values[field.name], record.version, result))
                  )
                }
              >
                Calculate on server
              </Button>
            )}
            <Button
              icon={Download}
              disabled={action.busy}
              onClick={() =>
                run(
                  signal => client.sheetExport(...target, signal),
                  blob => {
                    if (!sharing(account).saveBlob('workbook.xlsx', blob))
                      action.fail('Could not save the workbook on this device.')
                  }
                )
              }
            >
              Export saved XLSX
            </Button>
            {onSaved && !file && (
              <Button
                icon={Upload}
                disabled={!canWrite}
                onClick={() =>
                  run(
                    () => sharing(account).openBlob('.xlsx'),
                    blob => {
                      if (blob && blob.size > MAX_TEXT)
                        return action.fail('Choose a workbook up to 16 MiB.')
                      setFile(blob)
                    }
                  )
                }
              >
                Import XLSX
              </Button>
            )}
          </Row>
          {onSaved && file && (
            <Surface pad="sm" gap="sm">
              <Note>
                This sends the file to the server and immediately replaces the saved workbook. The
                stored cells and other fields must fit together in 1 MiB.
              </Note>
              <Row gap="xs" wrap>
                <Button
                  variant="danger"
                  disabled={!canWrite}
                  onClick={() =>
                    run(
                      signal => client.sheetImport(...target, record.version, file, signal),
                      onSaved
                    )
                  }
                >
                  Upload and replace workbook
                </Button>
                <Button disabled={action.busy} onClick={() => setFile(null)}>
                  Cancel
                </Button>
              </Row>
            </Surface>
          )}
        </>
      )}
      {saved && (
        <Button
          icon={History}
          place="self-start"
          disabled={action.busy}
          onClick={() => {
            if (history) {
              setHistory(null)
              setVersion(null)
            } else showHistory()
          }}
        >
          {history ? 'Close version history' : 'Version history'}
        </Button>
      )}
      {history && (
        <Surface pad="sm" gap="sm" border>
          {onSaved && (
            <Row gap="xs" wrap>
              <TextField
                label="Version name"
                maxLength={80}
                value={name}
                onChange={e => setName(e.currentTarget.value)}
              />
              <Button
                disabled={!canWrite || !name.trim()}
                onClick={() =>
                  run(
                    async signal => {
                      await client.docSave(...target, record.version, name.trim(), signal)
                      return client.docHistory(...target, signal)
                    },
                    rows => {
                      setName('')
                      setHistory(rows)
                    }
                  )
                }
              >
                Save named version
              </Button>
            </Row>
          )}
          {!history.length && <Note>No saved versions yet.</Note>}
          <Stack gap="xs" look="max-h-52 overflow-auto">
            {history.map(item => (
              <Row key={item.n} gap="xs" wrap text="sm">
                <strong className="wrap-anywhere">
                  <Masked text={item.name || 'Version ' + item.n} />
                </strong>
                {!!item.author && <Name of={handleName(item.author)} />}
                <span>{fullTime(item.created_at)}</span>
                <Button
                  disabled={action.busy}
                  onClick={() =>
                    run(
                      signal => client.docVersion(...target, item.n, signal),
                      result => {
                        if (result.n !== item.n)
                          return action.fail('Could not verify this version.')
                        setVersion(result)
                      }
                    )
                  }
                >
                  View version {item.n}
                </Button>
              </Row>
            ))}
          </Stack>
          {version && (
            <Stack gap="xs" key={version.n}>
              <strong>Version {version.n}</strong>
              {preview(version.value)}
              {onSaved && (
                <>
                  <Note>Restoring immediately replaces the saved document.</Note>
                  <Button
                    variant="danger"
                    disabled={!canWrite}
                    onClick={() =>
                      run(
                        signal => client.docRestore(...target, version.n, record.version, signal),
                        onSaved
                      )
                    }
                  >
                    Restore version {version.n}
                  </Button>
                </>
              )}
              <Button onClick={() => setVersion(null)}>Close preview</Button>
            </Stack>
          )}
        </Surface>
      )}
      {action.busy && <Note>Working…</Note>}
      <FieldError message={action.error} />
    </Stack>
  )
}
