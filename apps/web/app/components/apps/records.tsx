'use client'

import { useLayoutEffect, useMemo, useRef, useState } from 'react'
import { Download, Plus, RefreshCw, Search, X } from 'lucide-react'
import { useStore as useSnapshot } from 'zustand'
import { searchableFields } from '../../lib/apps/builder'
import type {
  AppClient,
  AppRecord,
  Collection,
  Field,
  InstalledApp,
} from '../../lib/apps/installed'
import {
  exportPage,
  filterPage,
  labelOf,
  masked,
  viewHints,
  type PageFilter,
  type RecordView,
} from '../../lib/apps/records'
import { recordPager } from '../../lib/apps/records_page'
import { useAccount, useStore } from '../../lib/client/react'
import { sharing } from '../../lib/platform'
import { useMask } from '../../lib/store'
import { AppByline } from '../app_preview'
import { Button, Select, TextField } from '../controls'
import { Grid, Inset, Row, Stack } from '../layout'
import { FieldError, Masked } from '../ui'
import { appFocus, appSummary, FieldGrid } from './view_layout'
import { RecordError } from './records_fields'
import { RecordInspector } from './records_inspector'
import { RecordBoard, RecordCalendar, RecordChart, RecordTable } from './records_views'

type Props = { app: InstalledApp; client: AppClient }

export function AppRecords({ app, client }: Props) {
  const account = useAccount()
  const username = useStore(s => s.me?.username)
  const session = account.lifetime.sessionMark()
  // A site-local numeric app ID alone cannot identify a data or draft owner.
  const [scope, setScope] = useState({ client, session, generation: 0 })
  if (scope.client !== client || scope.session !== session)
    setScope({ client, session, generation: scope.generation + 1 })
  if (app.state !== 'on') return <p>This app is {app.state}.</p>
  if (!app.definition.collections.length) return <p>This app has no collections.</p>
  return (
    <Stack gap="sm" place="min-w-0">
      <AppByline author={app.definition.author.name} />
      <div className="min-w-0" style={{ contain: 'paint' }}>
        <Collections
          key={JSON.stringify([
            account.renderKey,
            username,
            scope.generation,
            app.server,
            app.id,
            app.revision,
            app.can_manage,
          ])}
          app={app}
          client={client}
          session={session}
        />
      </div>
    </Stack>
  )
}

type Scoped = Props & { session: AbortSignal }

function Collections({ app, client, session }: Scoped) {
  const { collections, pages } = app.definition
  const [selected, select] = useState(pages[0]?.view.collection)
  const collection = collections.find(c => c.name === selected) ?? collections[0]
  return (
    <Browser
      key={collection.name}
      app={app}
      client={client}
      collection={collection}
      select={select}
      session={session}
    />
  )
}

type Panel = { id?: string; initial?: Record<string, unknown> }

const noFilter: PageFilter = { field: '', condition: 'contains', text: '' }

function Browser({
  app,
  client,
  collection,
  select,
  session,
}: Scoped & {
  collection: Collection
  select: (name: string) => void
}) {
  const account = useAccount()
  const mask = useMask()
  const hints = useMemo(() => viewHints(app.definition, collection), [app.definition, collection])
  const pager = useMemo(
    () => recordPager(client, app.id, collection.name, session),
    [client, app.id, collection.name, session]
  )
  const page = useSnapshot(pager.store)
  const [search, setSearch] = useState('')
  const [filter, setFilter] = useState(noFilter)
  const [downloadError, setDownloadError] = useState<string | null>(null)
  const [view, setView] = useState<RecordView>(
    hints.view === 'form' ? 'table' : (hints.view ?? 'table')
  )
  const [panel, setPanel] = useState<Panel | null>(
    hints.view === 'form' && collection.create !== 'false' ? {} : null
  )
  const heading = useRef<HTMLHeadingElement>(null)
  const record = panel?.id ? page.records.find(row => row.id === panel.id) : undefined
  const active = !!panel && (!panel.id || !!record)
  const busy = page.saving || page.loading
  const canCreate = collection.create !== 'false'
  const searchable = searchableFields(collection).some(
    f => !collection.search || collection.search.includes(f.name)
  )

  useLayoutEffect(() => {
    const disconnect = pager.connect()
    const refresh = () => {
      if (!document.hidden && account.mode === 'shown') void pager.refresh()
    }
    const stop = account.time.every(20000, refresh)
    document.addEventListener('visibilitychange', refresh)
    window.addEventListener('online', refresh)
    window.addEventListener('focus', refresh)
    return () => {
      stop()
      document.removeEventListener('visibilitychange', refresh)
      window.removeEventListener('online', refresh)
      window.removeEventListener('focus', refresh)
      disconnect()
    }
  }, [account, pager])

  // A refresh can remove a row or mask a field without changing its version.
  // Do not retain a draft or the old record across that boundary.
  useLayoutEffect(() => {
    if (panel?.id && !record && !page.loading) setPanel(null)
  }, [panel, record, page.loading])

  const wasOpen = useRef(false)
  useLayoutEffect(() => {
    if (wasOpen.current && !active) heading.current?.focus()
    wasOpen.current = active
  }, [active])

  if (session.aborted) return null
  const close = () => setPanel(null)
  const filters = collection.fields.filter(f => f.type !== 'doc' && !masked(collection, f.name))
  const records = filterPage(collection, page.records, filter)
  const visible = { collection, hints, records, open: (row: AppRecord) => setPanel({ id: row.id }) }
  const move = (row: AppRecord, field: Field, column: string) =>
    setPanel({ id: row.id, initial: { [field.name]: column } })

  function download(format: 'csv' | 'json') {
    if (session.aborted || account.mode !== 'shown' || page !== pager.store.getState()) return
    setDownloadError(null)
    const name = `${app.definition.id}-${collection.name}-page-${page.previous.length + 1}.${format}`
    const mime = format === 'json' ? 'application/json' : 'text/csv;charset=utf-8'
    try {
      if (sharing(account).saveFile(name, exportPage(collection, records, format), mime)) return
    } catch {
      // Some shells report a failure by throwing, others return false.
    }
    setDownloadError('Could not save this page on your device.')
  }

  if (active && panel)
    return (
      <RecordInspector
        key={JSON.stringify([
          record?.id,
          record &&
            Object.keys(record.values)
              .filter(k => masked(collection, k))
              .sort(),
        ])}
        app={app}
        client={client}
        collection={collection}
        hints={hints}
        record={record}
        initial={panel.initial}
        refreshError={page.error}
        saving={page.saving}
        save={async change => {
          const saved = await pager.save(change)
          if (saved && change.op === 'create') {
            setSearch('')
            setFilter(noFilter)
          }
          return saved
        }}
        close={close}
        reload={() => {
          close()
          void pager.reload()
        }}
        onSaved={() => void pager.reload()}
      />
    )

  return (
    <Inset as="section" pad="xs" gap="sm" aria-label="App records" look="@container wrap-anywhere">
      <Row gap="sm" wrap justify="between">
        <h3
          ref={heading}
          tabIndex={-1}
          className={`min-w-0 grow basis-40 text-lg font-medium ${appFocus}`}
        >
          <Masked text={labelOf(collection)} />
        </h3>
        {canCreate && (
          <Button size="md" variant="filled" icon={Plus} onClick={() => setPanel({})}>
            New record
          </Button>
        )}
      </Row>
      <Grid cols={1} gap="sm" align="end" look="@xs:grid-cols-2 @lg:grid-cols-3">
        <Select
          label="Collection"
          fill
          value={collection.name}
          onChange={e => select(e.target.value)}
        >
          {app.definition.collections.map(item => (
            <option key={item.name} value={item.name}>
              {mask(labelOf(item))}
            </option>
          ))}
        </Select>
        <Select
          label="View"
          fill
          value={view}
          onChange={e => {
            const next = e.target.value as RecordView
            if (next === 'form') setPanel({})
            else setView(next)
          }}
        >
          <option value="table">Table</option>
          {collection.fields.some(f => f.type === 'choice' && !f.multiple) && (
            <option value="board">Board</option>
          )}
          {collection.fields.some(f => f.type === 'time') && (
            <option value="calendar">Calendar</option>
          )}
          <option value="chart">Chart</option>
          {canCreate && <option value="form">Form</option>}
        </Select>
        <Button
          size="md"
          icon={RefreshCw}
          place="justify-self-start"
          busy={page.loading ? 'keep-focus' : false}
          onClick={() => void pager.refresh()}
        >
          Refresh
        </Button>
      </Grid>
      {searchable && (
        <Row
          as="form"
          gap="sm"
          wrap
          role="search"
          onSubmit={event => {
            event.preventDefault()
            void pager.search(search)
          }}
        >
          <TextField
            label="Search records"
            labelShown={false}
            type="search"
            placeholder="Search records"
            value={search}
            onChange={event => setSearch(event.target.value)}
            basis={48}
            fill={false}
            maxLength={256}
          />
          <Row gap="xs" wrap>
            <Button type="submit" icon={Search} size="md" variant="tonal">
              Search
            </Button>
            {(page.q || search) && (
              <Button
                icon={X}
                size="md"
                onClick={() => {
                  setSearch('')
                  void pager.search('')
                }}
              >
                Clear
              </Button>
            )}
          </Row>
        </Row>
      )}
      {!!filters.length && (!!page.records.length || !!filter.field) && (
        <details>
          <summary className={appSummary}>Filter this page{filter.field && ' · Active'}</summary>
          <FieldGrid>
            <Select
              label="Field"
              value={filter.field}
              onChange={e => setFilter({ ...noFilter, field: e.target.value })}
            >
              <option value="">All fields</option>
              {filters.map(f => (
                <option key={f.name} value={f.name}>
                  {mask(labelOf(f))}
                </option>
              ))}
            </Select>
            {filter.field && (
              <>
                <Select
                  label="Condition"
                  value={filter.condition}
                  onChange={e =>
                    setFilter({ ...filter, condition: e.target.value as PageFilter['condition'] })
                  }
                >
                  <option value="contains">Contains</option>
                  <option value="empty">Is empty</option>
                  <option value="filled">Is filled in</option>
                </Select>
                {filter.condition === 'contains' && (
                  <TextField
                    label="Value"
                    value={filter.text}
                    onChange={e => setFilter({ ...filter, text: e.target.value })}
                  />
                )}
                <Button size="md" place="justify-self-start" onClick={() => setFilter(noFilter)}>
                  Clear filter
                </Button>
              </>
            )}
          </FieldGrid>
        </details>
      )}
      <RecordError error={page.error} app={app} />
      {!!page.notice && <p role="status">{page.notice}</p>}
      <p role="status" className="text-sm text-on-surface-variant">
        {page.loading && !page.records.length ? (
          'Loading records…'
        ) : (
          <>
            Page {page.previous.length + 1} · {filter.field && `${records.length} of `}
            {page.records.length} {page.records.length === 1 ? 'record' : 'records'}
            {page.q && (
              <>
                {' '}
                matching “<Masked text={page.q} />”
              </>
            )}
          </>
        )}
      </p>
      {records.length > 0 ? (
        view === 'board' ? (
          <RecordBoard {...visible} move={move} />
        ) : view === 'calendar' ? (
          <RecordCalendar {...visible} />
        ) : view === 'chart' ? (
          <RecordChart {...visible} />
        ) : (
          <RecordTable {...visible} />
        )
      ) : (
        !busy &&
        !page.error && (
          <p>
            {page.records.length
              ? 'No records match the page filter.'
              : page.next
                ? 'No records on this page. Continue to the next page.'
                : page.q
                  ? 'No matching records on this page.'
                  : 'No records to show.'}
          </p>
        )
      )}
      {(page.previous.length > 0 || page.next) && (
        <Row gap="sm" wrap>
          <Button
            size="md"
            disabled={!page.previous.length || busy}
            onClick={() => void pager.back()}
          >
            Previous page
          </Button>
          <Button size="md" disabled={!page.next || busy} onClick={() => void pager.next()}>
            Next page
          </Button>
        </Row>
      )}
      {!!records.length && !page.error && (
        <Row gap="xs" wrap>
          <Button size="md" icon={Download} disabled={busy} onClick={() => download('csv')}>
            Export page as CSV
          </Button>
          <Button size="md" icon={Download} disabled={busy} onClick={() => download('json')}>
            Export page as JSON
          </Button>
        </Row>
      )}
      <FieldError message={downloadError} />
    </Inset>
  )
}
