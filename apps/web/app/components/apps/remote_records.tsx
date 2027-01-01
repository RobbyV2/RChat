'use client'

import { useLayoutEffect, useMemo, useState } from 'react'
import { useStore as useSnapshot } from 'zustand'
import type { AppRecord, AppWrite } from '../../lib/apps/installed'
import { recordPager } from '../../lib/apps/records_page'
import { currentRemoteRecord, selectRemoteRecord } from '../../lib/apps/remote_drafts'
import { nameOf, remoteFields } from '../../lib/apps/remote_protocol'
import type { RemoteSession } from '../../lib/apps/remote'
import { handleName } from '../../lib/names'
import { Button, TextField } from '../controls'
import { Row, Stack, Surface } from '../layout'
import { Name } from '../name'
import { FieldError, Masked, Note } from '../ui'
import { RemoteAction, RemoteData, useRemoteAction } from './remote_actions'
import { RemoteDocument } from './remote_document'
import { RemoteFields } from './remote_fields'

export function RemoteRecords({
  remote,
  invalidated,
}: {
  remote: RemoteSession
  invalidated: number
}) {
  const [session, reset] = useState(remote)
  const [name, enter] = useState('')
  const [collection, select] = useState('')
  const [error, fail] = useState<string | null>(null)
  if (session !== remote) {
    reset(remote)
    enter('')
    select('')
    fail(null)
  }
  return (
    <Stack gap="sm">
      <Row
        as="form"
        gap="sm"
        align="end"
        wrap
        onSubmit={event => {
          event.preventDefault()
          try {
            select(nameOf(name))
            fail(null)
          } catch {
            fail('Enter the exact collection name from the owner.')
          }
        }}
      >
        <Stack gap="none" place="grow basis-48">
          <TextField
            label="Collection name"
            value={name}
            onChange={e => enter(e.currentTarget.value)}
            autoComplete="off"
          />
        </Stack>
        <Button type="submit" disabled={!name || name === collection}>
          Open collection
        </Button>
      </Row>
      <FieldError message={error} />
      {collection && (
        <Collection key={collection} remote={remote} name={collection} invalidated={invalidated} />
      )}
    </Stack>
  )
}

type Form = { op: 'create' } | { op: 'update' | 'delete'; row: Pick<AppRecord, 'id' | 'version'> }
type Save = (op: AppWrite) => Promise<boolean>

function Collection({
  remote,
  name,
  invalidated,
}: {
  remote: RemoteSession
  name: string
  invalidated: number
}) {
  const pager = useMemo(
    () =>
      recordPager(
        {
          query: remote.query,
          write: (id, writes, signal) => {
            if (id !== remote.id || writes.length !== 1)
              throw new Error('Check the selected remote app.')
            return remote.write(name, writes[0], signal)
          },
        },
        remote.id,
        name,
        remote.signal
      ),
    [remote, name]
  )
  const page = useSnapshot(pager.store)
  const [search, enter] = useState('')
  const [selection, select] = useState<ReturnType<typeof selectRemoteRecord>>()
  const [form, show] = useState<Form>()
  const { row, selected } = currentRemoteRecord(page.records, selection)
  if (selection !== selected) {
    select(selected)
    if (!row) show(undefined)
  }
  const busy = page.saving || page.loading
  const reload = () => void pager.reload()
  useLayoutEffect(() => pager.connect(), [pager])
  useLayoutEffect(() => {
    if (invalidated) void pager.reload()
  }, [pager, invalidated])
  return (
    <Surface pad="sm" gap="sm" border look="wrap-anywhere">
      <Row gap="xs" wrap>
        <strong className="min-w-0 grow basis-40">
          <Masked text={name} />
        </strong>
        <Button disabled={busy} place="ml-auto" onClick={reload}>
          Refresh records
        </Button>
        {!form && !row && (
          <Button disabled={busy} onClick={() => show({ op: 'create' })}>
            New record
          </Button>
        )}
      </Row>
      {page.error != null && (
        <p role="alert">Could not load this collection. Check its name and your access.</p>
      )}
      {page.notice && <p role="status">{page.notice}</p>}
      {form && (form.op === 'create' || row) ? (
        <Edit
          key={JSON.stringify([row?.id, row?.created_at, selected?.generation, form.op])}
          collection={name}
          form={form}
          current={row}
          save={op => pager.save(op)}
          close={() => show(undefined)}
        />
      ) : row ? (
        <Stack gap="sm" key={JSON.stringify([row.id, row.created_at])}>
          <Row gap="xs" wrap>
            <Button disabled={busy} onClick={() => select(undefined)}>
              Back to records
            </Button>
            <Button
              disabled={busy}
              onClick={() => show({ op: 'update', row: { id: row.id, version: row.version } })}
            >
              Edit record
            </Button>
            <Button
              variant="danger"
              disabled={busy}
              onClick={() => show({ op: 'delete', row: { id: row.id, version: row.version } })}
            >
              Delete record
            </Button>
          </Row>
          <RecordInfo row={row} />
          <RemoteData value={row.values} />
          <RemoteDocument row={row} remote={remote} reload={reload} />
          <RemoteAction
            key={JSON.stringify([selected?.generation, row.version, invalidated])}
            row={row}
            remote={remote}
            reload={reload}
          />
        </Stack>
      ) : (
        <>
          <Row
            as="form"
            gap="sm"
            align="end"
            wrap
            onSubmit={event => {
              event.preventDefault()
              void pager.search(search)
            }}
          >
            <Stack gap="none" place="grow basis-48">
              <TextField
                label="Search records"
                value={search}
                onChange={e => enter(e.currentTarget.value)}
              />
            </Stack>
            <Button type="submit" disabled={busy}>
              Search
            </Button>
          </Row>
          {page.loading && <p role="status">Loading records…</p>}
          {!busy && !page.error && !page.records.length && <Note>No visible records</Note>}
          {page.records.map(row => {
            const text = Object.values(row.values).find(v => typeof v === 'string' && v.length)
            return (
              <Row key={row.id} gap="xs" wrap>
                <Stack gap="2xs" place="grow basis-40">
                  {typeof text === 'string' && (
                    <p className="line-clamp-2">
                      <Masked text={text.slice(0, 120)} />
                    </p>
                  )}
                  <RecordInfo row={row} />
                </Stack>
                <Button disabled={busy} onClick={() => select(selectRemoteRecord(row))}>
                  View
                </Button>
              </Row>
            )
          })}
          <Row gap="xs" wrap>
            <Button disabled={busy || !page.previous.length} onClick={() => void pager.back()}>
              Previous page
            </Button>
            <Button disabled={busy || !page.next} onClick={() => void pager.next()}>
              Next page
            </Button>
          </Row>
        </>
      )}
    </Surface>
  )
}

function RecordInfo({ row }: { row: AppRecord }) {
  return (
    <Note>
      Record <Masked text={row.id} /> · Version {row.version}
      {row.author && (
        <>
          {' '}
          · <Name of={handleName(row.author)} />
        </>
      )}
    </Note>
  )
}

function Edit({
  form,
  current,
  collection,
  save,
  close,
}: {
  form: Form
  current?: AppRecord
  collection: string
  save: Save
  close: () => void
}) {
  const [source, set] = useState('{}')
  const [review, confirm] = useState<AppWrite>()
  const { busy, send, error, fail } = useRemoteAction()
  const stale = form.op !== 'create' && current?.version !== form.row.version
  const remove = form.op === 'delete'
  function check() {
    fail(null)
    if (form.op === 'delete')
      return confirm({ op: 'delete', id: form.row.id, version: form.row.version })
    try {
      const values = remoteFields(source)
      if (!Object.keys(values).length) return fail('Enter the fields you want to send.')
      confirm(
        form.op === 'create'
          ? { op: 'create', collection, values }
          : { op: 'update', id: form.row.id, version: form.row.version, values }
      )
    } catch {
      fail('Check the JSON object and its field names.')
    }
  }
  return (
    <Stack gap="sm">
      {current && (
        <>
          <RecordInfo row={current} />
          <RemoteData value={current.values} />
        </>
      )}
      {stale && <p role="alert">This record changed. Cancel and reopen it before saving.</p>}
      {review ? (
        <>
          <strong>
            {remove
              ? 'Delete this remote record?'
              : 'Review what will be sent to the other instance'}
          </strong>
          <RemoteData value={review} />
          <Row gap="sm" wrap>
            <Button
              disabled={busy}
              onClick={() => {
                confirm(undefined)
                fail(null)
              }}
            >
              Back
            </Button>
            <Button
              variant={remove ? 'filled-danger' : 'filled'}
              disabled={stale}
              busy={busy}
              onClick={() =>
                send(
                  () => save(review),
                  ok => {
                    if (ok) close()
                    else fail('Refresh the collection to check this record.')
                  }
                )
              }
            >
              {remove ? 'Confirm deletion' : 'Save remote record'}
            </Button>
          </Row>
        </>
      ) : (
        <>
          {!remove && (
            <>
              <RemoteFields
                existing={current?.values}
                label={form.op === 'create' ? 'New fields' : 'Changed fields only'}
                source={source}
                change={next => {
                  set(next)
                  fail(null)
                }}
              />
              <Note>
                Use the field names supplied by the app owner. Omitted fields stay unchanged. A null
                value clears an optional field.
              </Note>
            </>
          )}
          <Row gap="xs" wrap>
            <Button onClick={close}>Cancel</Button>
            <Button variant={remove ? 'danger' : 'tonal'} disabled={stale} onClick={check}>
              {remove ? 'Review deletion' : 'Review changes'}
            </Button>
          </Row>
        </>
      )}
      <FieldError message={error} />
    </Stack>
  )
}
