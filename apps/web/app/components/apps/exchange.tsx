'use client'

import { useLayoutEffect, useMemo, useRef, useState } from 'react'
import { exchangeClient, type CheckedImport } from '../../lib/apps/exchange'
import { readExchange, type ExchangeFormat } from '../../lib/apps/exchange_file'
import { invalid, type ImportRow, type ImportSource } from '../../lib/apps/exchange_rows'
import type { InstalledApp } from '../../lib/apps/installed'
import { destinationMember } from '../../lib/apps/exchange_members'
import {
  fieldMaps,
  migrationPlan,
  type FieldMap,
  type FormerMember,
  type MigrationPlan,
} from '../../lib/apps/exchange_migration'
import { FieldMappings, FormerMembers, TransferReview } from './exchange_mapping'
import { labelOf } from '../../lib/apps/records'
import { recordViewer } from '../../lib/apps/record_tools'
import { useAccount, useStore } from '../../lib/client/react'
import { sharing } from '../../lib/platform'
import { Refused, unavailable } from '../../lib/refusal'
import { useMask } from '../../lib/store'
import { Button, CheckRow, Select } from '../controls'
import { Covered } from '../covered'
import { Grid, Row, Stack, Surface } from '../layout'
import { useAction } from '../loaded'
import { useConfirmation } from '../sso/use_confirmation'
import { Masked } from '../ui'
import { RecordError } from './records_fields'

type Props = { app: InstalledApp }

export function AppExchange({ app }: Props) {
  const account = useAccount()
  const viewer = useStore(s => recordViewer(s, app, account.time.now()))
  const [open, setOpen] = useState(false)
  if (!viewer || !app.definition.collections.length) return null
  const key = [account.renderKey, viewer, app.server, app.dm, app.id, app.revision, app.can_manage]
  return (
    <Stack gap="sm">
      <Button size="md" place="self-start" aria-expanded={open} onClick={() => setOpen(!open)}>
        {open ? 'Close data exchange' : 'Export or import data'}
      </Button>
      {open && <ExchangePanel key={JSON.stringify(key)} app={app} />}
    </Stack>
  )
}

function ValuePreview({ values }: { values: ImportRow['values'] }) {
  const [part, setPart] = useState(0)
  const compact = JSON.stringify(values)
  const data = compact.length > 2048 ? compact : JSON.stringify(values, null, 2)
  const length = 2048
  const parts = Math.max(1, Math.ceil(data.length / length))
  const current = Math.min(part, parts - 1)
  // Avoid slicing a surrogate pair in half when paginating a long document.
  const boundary = (n: number) => {
    const at = n * length
    const code = data.charCodeAt(at)
    return code >= 0xdc00 && code <= 0xdfff ? at - 1 : at
  }
  return (
    <>
      <Covered as="code" what="value" look="whitespace-pre-wrap wrap-anywhere">
        <Masked text={data.slice(boundary(current), boundary(current + 1))} />
      </Covered>
      {parts > 1 && (
        <Row gap="xs" wrap>
          <Button disabled={current === 0} onClick={() => setPart(current - 1)}>
            Previous part
          </Button>
          <span role="status">
            Part {current + 1} of {parts}
          </span>
          <Button disabled={current + 1 === parts} onClick={() => setPart(current + 1)}>
            Next part
          </Button>
        </Row>
      )}
    </>
  )
}

export function ImportSample({ rows }: { rows: ImportRow[] }) {
  const [index, setIndex] = useState(0)
  const counts = new Map<string, number>()
  for (const row of rows) counts.set(row.collection, (counts.get(row.collection) ?? 0) + 1)
  const i = Math.min(index, rows.length - 1)
  const row = rows[i]
  return (
    <Surface pad="sm" gap="sm" tone="base" radius="lg" border look="wrap-anywhere">
      <strong>New records by collection</strong>
      <p>{Array.from(counts, ([name, count]) => name + ' (' + count + ')').join(', ')}</p>
      <Row gap="sm" wrap justify="between">
        <Button disabled={i === 0} onClick={() => setIndex(i - 1)}>
          Previous row
        </Button>
        <span role="status">
          Row {i + 1} of {rows.length} · {row.collection}
        </span>
        <Button disabled={i === rows.length - 1} onClick={() => setIndex(i + 1)}>
          Next row
        </Button>
      </Row>
      <ValuePreview key={row.cid} values={row.values} />
    </Surface>
  )
}

export function ExchangePanel({ app }: Props) {
  const account = useAccount()
  const session = account.lifetime.sessionMark()
  const current = useConfirmation()
  const mask = useMask()
  const { busy, run } = useAction()
  const [error, setError] = useState<unknown>()
  const [notice, setNotice] = useState('')
  const [format, setFormat] = useState<ExchangeFormat>('rchat-app')
  const [all, setAll] = useState(true)
  const [name, setName] = useState(app.definition.collections[0].name)
  const collection =
    app.definition.collections.find(c => c.name === name) ?? app.definition.collections[0]
  const [source, setSource] = useState<ImportSource>()
  const [mapping, setMapping] = useState<FieldMap[]>([])
  const viewer = useStore(s => recordViewer(s, app, account.time.now()))
  const origin = account.conn.origin
  const member = useMemo(() => destinationMember(viewer, origin), [viewer, origin])
  const [linkSelf, setLink] = useState(false)
  const [acknowledged, acknowledge] = useState(false)
  const [report, setReport] = useState<FormerMember[]>([])
  const [review, setReview] = useState<CheckedImport>()
  const stop = useRef<AbortController | null>(null)
  const visible = () => current() && !document.hidden
  const reset = () => {
    stop.current?.abort()
    setSource(undefined)
    setReview(undefined)
    setMapping([])
    setLink(false)
    acknowledge(false)
    setReport([])
    setError(undefined)
    setNotice('')
  }
  useLayoutEffect(() => {
    const clear = () => reset()
    const hide = () => {
      if (document.hidden) clear()
    }
    document.addEventListener('visibilitychange', hide)
    session.addEventListener('abort', clear)
    return () => {
      document.removeEventListener('visibilitychange', hide)
      session.removeEventListener('abort', clear)
      stop.current?.abort()
    }
  }, [session])

  const mapped = useMemo<{ plan?: MigrationPlan; error?: unknown }>(() => {
    if (!source) return {}
    try {
      return {
        plan: migrationPlan(source, mapping, app.definition, member, linkSelf, app.revision),
      }
    } catch (error) {
      return { error }
    }
  }, [source, mapping, app.definition, member, linkSelf, app.revision])
  const plan = mapped.plan
  const canCheck = plan && !plan.blocked.length && (!plan.losses.length || acknowledged)
  const saveReport = (entries: FormerMember[]) => {
    if (!visible()) return
    const text = JSON.stringify(entries, null, 2)
    if (
      !sharing(account, visible).saveFile(
        app.definition.id + '-former-members.json',
        text,
        'application/json'
      )
    )
      setError(new Refused(unavailable('export', 'Could not save the former-member report.')))
  }

  const work = (
    task: (signal: AbortSignal, active: () => boolean) => Promise<void>,
    apply = false
  ) =>
    void run(async () => {
      if (!visible()) return
      if (!apply) {
        stop.current?.abort()
        stop.current = new AbortController()
      }
      const signal = stop.current?.signal
      if (!signal || signal.aborted) return
      const active = () => visible() && !signal.aborted
      setError(undefined)
      setNotice('')
      try {
        await task(signal, active)
      } catch (e) {
        if (active()) setError(e)
      }
    })

  const download = () =>
    work(async (signal, active) => {
      const client = exchangeClient(account, app, signal, active)
      const file = await client.download(
        format,
        format === 'full' || (format === 'rchat-app' && all) ? undefined : collection.name
      )
      if (!active()) return
      if (!sharing(account, active).saveBlob(file.name, file.file))
        throw new Refused(unavailable('export', 'Could not save this data file on your device.'))
      setNotice(
        'Exported ' + file.count + (file.count === 1 ? ' visible record.' : ' visible records.')
      )
    })
  const load = (file: File) => {
    reset()
    work(async (_, active) => {
      const source = await readExchange(file, app.definition, collection)
      if (!active()) return
      setSource(source)
      setMapping(fieldMaps(source, app.definition))
    })
  }
  const check = () =>
    work(async (signal, active) => {
      if (!plan || !canCheck) return
      const client = exchangeClient(account, app, signal, active)
      const checked = await client.preview(plan.rows, plan.linkedAddress)
      if (active()) setReview(checked)
    })
  const apply = () =>
    work(async (_, active) => {
      if (!review || !plan) return
      setReview(undefined)
      const count = await review.apply()
      if (active()) {
        reset()
        setReport(plan.former)
        setNotice(
          'Imported ' +
            count +
            (count === 1 ? ' new record.' : ' new records.') +
            ' Refresh the record list to see your changes.'
        )
      }
    }, true)

  return (
    <Surface
      as="section"
      aria-label="App data exchange"
      pad="md"
      gap="md"
      radius="lg"
      tone="low"
      border
      place="min-w-0"
    >
      <Stack as="fieldset" gap="md" disabled={busy || !!review} place="min-w-0">
        <legend className="font-medium">Export visible records</legend>
        <Grid cols={{ base: 1, md: 2 }} gap="sm">
          <Select
            label="Data collection"
            value={collection.name}
            onChange={e => {
              reset()
              setName(e.target.value)
            }}
          >
            {app.definition.collections.map(c => (
              <option key={c.name} value={c.name}>
                {mask(labelOf(c))}
              </option>
            ))}
          </Select>
          <Select
            label="Export format"
            value={format}
            onChange={e => setFormat(e.target.value as ExchangeFormat)}
          >
            <option value="rchat-app">Data package (.rchat-app)</option>
            {app.can_manage && (
              <option value="full">Definition and visible data (.rchat-app)</option>
            )}
            <option value="json">JSON</option>
            <option value="csv">CSV</option>
          </Select>
        </Grid>
        {format === 'full' && (
          <p className="text-sm">
            Copies the definition and all visible current records, including inline documents.
            Private grants, history, files, replies and hidden values stay behind. The source
            remains active. At import, the definition guides field mapping only. No app is
            installed. For imports over 500 records or 2 MiB, use smaller page exports.
          </p>
        )}
        {format === 'rchat-app' && (
          <CheckRow
            label="Include all collections in this package"
            checked={all}
            onChange={setAll}
          />
        )}
        <p className="text-sm text-on-surface-variant">
          Exports cover every page you can read, up to 20 MiB. Hidden values and authorship are
          excluded. Anyone with the downloaded file can read the exported data.
        </p>
        <Button size="md" variant="tonal" place="self-start" onClick={download}>
          Export all visible pages
        </Button>
      </Stack>
      <Stack
        as="fieldset"
        disabled={busy || !!review}
        gap="sm"
        place="min-w-0"
        onDragOver={e => e.preventDefault()}
        onDrop={e => {
          e.preventDefault()
          e.stopPropagation()
          if (busy || review) return
          const files = e.dataTransfer.files
          if (files.length === 1) load(files[0])
          else if (files.length) {
            reset()
            work(async () => invalid('Choose one data file at a time.'))
          }
        }}
      >
        <legend className="font-medium">Import new records</legend>
        <p className="text-sm text-on-surface-variant">
          JSON and CSV use the selected collection. Review each collection in unsigned packages.
          Transfer to another version of this app requires the source definition. Files can be up to
          20 MiB. Each transaction accepts up to 500 rows and 2 MiB of mapped data. CSV times use
          Unix milliseconds. Empty CSV cells are omitted.
        </p>
        <Stack as="label" gap="xs">
          Choose or drop a JSON, CSV or .rchat-app data file
          <input
            type="file"
            accept=".json,.csv,.rchat-app"
            className="max-w-full"
            onChange={e => {
              const file = e.target.files?.[0]
              e.target.value = ''
              if (file) load(file)
            }}
          />
        </Stack>
        {source && (
          <FieldMappings
            source={source}
            maps={mapping}
            definition={app.definition}
            change={next => {
              setError(undefined)
              acknowledge(false)
              setLink(false)
              setMapping(next)
            }}
          />
        )}
      </Stack>
      {plan && (
        <>
          <TransferReview
            plan={plan}
            address={member?.address}
            linkSelf={linkSelf}
            setLink={value => {
              setLink(value)
              acknowledge(false)
              setError(undefined)
            }}
            acknowledged={acknowledged}
            acknowledge={acknowledge}
            disabled={busy || !!review}
          />
          <ImportSample rows={plan.rows} />
        </>
      )}
      {plan?.former.length || report.length ? (
        <FormerMembers
          entries={plan?.former ?? report}
          save={() => saveReport(plan?.former ?? report)}
        />
      ) : null}
      <RecordError app={app} error={error ?? mapped.error} />
      {notice && <p role="status">{notice}</p>}
      {source && (
        <Stack gap="sm">
          <p>
            Importing creates new records under your account. Existing records keep their data. An
            ID imported previously can cause the entire transaction to fail.
          </p>
          {review ? (
            <p role="status">
              The server checked {review.count} {review.count === 1 ? 'row' : 'rows'} and rolled
              back the preview. Nothing has been saved.
            </p>
          ) : (
            <p>
              Checking sends all mapped rows to this server for a read-only preview under your
              normal permissions.
            </p>
          )}
          <Row gap="sm" wrap>
            <Button size="md" disabled={busy} onClick={reset}>
              Discard import
            </Button>
            {review ? (
              <Button size="md" variant="filled" disabled={busy} onClick={apply}>
                Import {review.count} {review.count === 1 ? 'record' : 'records'}
              </Button>
            ) : (
              <Button size="md" variant="tonal" disabled={busy || !canCheck} onClick={check}>
                Check with server
              </Button>
            )}
          </Row>
        </Stack>
      )}
      {busy && <p role="status">Processing app data…</p>}
    </Surface>
  )
}
