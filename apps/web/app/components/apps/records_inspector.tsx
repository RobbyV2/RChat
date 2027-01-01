'use client'

import { useLayoutEffect, useRef, useState } from 'react'
import { refusalOf } from '../../lib/api_errors'
import type { AppRecord, AppWrite, Collection } from '../../lib/apps/installed'
import {
  canEdit,
  labelOf,
  masked,
  recordTitle,
  valueOf,
  visibleFields,
  type viewHints,
} from '../../lib/apps/records'
import { recordPatch, type Draft } from '../../lib/apps/records_form'
import { useMask } from '../../lib/store'
import { Button } from '../controls'
import { Covered } from '../covered'
import { Row, Stack, Surface } from '../layout'
import { FieldError, Masked } from '../ui'
import { appFocus, appSummary, FieldGrid } from './view_layout'
import { Coedit } from './coedit'
import { ShareRecord } from './sharing'
import { AppSharedWith } from './app_links'
import { AppActions } from './actions'
import { RecordTools } from './record_tools'
import {
  Author,
  creationFields,
  FieldValue,
  RecordError,
  RecordInputs,
  recordFieldPlace,
  useRecordDraft,
  type RecordContext,
} from './records_fields'

function RecordJson({ record }: { record: AppRecord }) {
  const [open, setOpen] = useState(false)
  return (
    <details onToggle={event => setOpen(event.currentTarget.open)}>
      <summary className={appSummary}>Record JSON</summary>
      {open && (
        <pre className="max-h-80 overflow-auto whitespace-pre-wrap text-xs wrap-anywhere">
          <Covered what="value">
            <Masked text={JSON.stringify(record, null, 2)} />
          </Covered>
        </pre>
      )}
    </details>
  )
}

function RecordDetails({
  context,
  collection,
  record,
}: {
  context: RecordContext
  collection: Collection
  record: AppRecord
}) {
  return (
    <>
      <p className="text-sm text-on-surface-variant wrap-anywhere">
        By <Author author={record.author} /> · Created{' '}
        {new Date(record.created_at).toLocaleString()}
        {' · '}Updated {new Date(record.updated_at).toLocaleString()} · Version {record.version}
        {' · '}
        <code>{record.id}</code>
      </p>
      <FieldGrid as="dl" align="start">
        {visibleFields(collection, [record]).map(field => (
          <Stack key={field.name} gap="2xs" place={recordFieldPlace(field)}>
            <dt className="text-xs text-on-surface-variant">
              <Masked text={labelOf(field)} />
            </dt>
            <dd className="min-w-0 wrap-anywhere">
              <FieldValue field={field} value={valueOf(record, field)} detail={context} />
              {context.onSaved && canEdit(collection, field) && field.type === 'doc' && (
                <Coedit
                  app={context.app}
                  appId={context.app.id}
                  record={record}
                  field={field}
                  onSaved={context.onSaved}
                />
              )}
            </dd>
          </Stack>
        ))}
      </FieldGrid>
      <AppActions
        app={context.app}
        record={record}
        client={context.client}
        refresh={context.onSaved}
      />
      <AppSharedWith key={record.version} app={context.app} record={record.id} />
      <ShareRecord app={context.app} record={record} />
      <RecordTools app={context.app} record={record} />
      <RecordJson record={record} />
    </>
  )
}

type Props = RecordContext & {
  collection: Collection
  hints: ReturnType<typeof viewHints>
  initial?: Draft
  refreshError?: unknown
  saving: boolean
  save: (change: AppWrite) => Promise<boolean>
  close: () => void
  reload: () => void
}

export function RecordInspector(props: Props) {
  const { app, collection, record, hints, saving, close, reload, save } = props
  const [mode, setMode] = useState<'read' | 'edit' | 'review' | 'delete'>(
    props.initial ? 'review' : record ? 'read' : 'edit'
  )
  const [version, setVersion] = useState(record?.version)
  const form = useRecordDraft(props.initial)
  const { draft, setErrors } = form
  const [error, setError] = useState<unknown>()
  const heading = useRef<HTMLHeadingElement>(null)
  const mask = useMask()
  const changed = mode !== 'read' && version !== record?.version
  const dirty = Object.keys(draft).length > 0
  if (changed && mode === 'edit' && !dirty) setVersion(record?.version)
  const context = { ...props, onSaved: dirty || saving || changed ? undefined : props.onSaved }
  const fields = record
    ? visibleFields(collection, [record]).filter(field => canEdit(collection, field))
    : creationFields(collection.fields, hints.fields)
  const title = record && recordTitle(collection, record)
  const conflict = changed || (error && refusalOf(error).kind === 'conflict')

  useLayoutEffect(() => {
    heading.current?.focus()
  }, [mode])

  function begin(next: 'edit' | 'delete' | 'read') {
    setVersion(record?.version)
    setMode(next)
    form.reset()
    setError(undefined)
  }

  async function commit(change: AppWrite) {
    setError(undefined)
    try {
      if (await save(change)) close()
    } catch (error) {
      const why = refusalOf(error)
      const field = fields.find(f => why.fields.includes(f.name))
      if (field && why.kind === 'invalid' && change.op !== 'delete') {
        setErrors({ [field.name]: why.message })
        setMode('edit')
      } else setError(error)
    }
  }

  const submit = () => {
    if (saving || changed) return
    const { values, errors } = recordPatch(fields, draft, record)
    setErrors(errors)
    if (Object.keys(errors).length) return
    if (!record) return void commit({ op: 'create', collection: collection.name, values })
    if (!Object.keys(values).length) {
      setError(new Error('Change a field before reviewing.'))
      return
    }
    setMode('review')
  }

  const review = mode === 'review' && record ? recordPatch(fields, draft, record).values : undefined
  return (
    <Surface
      pad="md"
      gap="md"
      border
      tone="base"
      look="wrap-anywhere"
      as="section"
      aria-label="Record inspector"
      onKeyDown={event => {
        if (event.key !== 'Escape' || event.nativeEvent.isComposing || event.defaultPrevented)
          return
        event.preventDefault()
        event.stopPropagation()
        if (saving) return
        if (mode === 'review' && !props.initial) setMode('edit')
        else if (record && mode !== 'read' && !props.initial) begin('read')
        else close()
      }}
    >
      <h4 ref={heading} tabIndex={-1} className={`font-medium ${appFocus}`}>
        {mode === 'delete'
          ? 'Delete record?'
          : mode === 'review'
            ? 'Review changes'
            : mode === 'edit'
              ? record
                ? 'Edit record'
                : 'New record'
              : 'Record'}
        {' · '}
        <Masked text={title || labelOf(collection)} />
      </h4>
      <RecordError app={app} error={props.refreshError} />
      {mode === 'read' && record && (
        <>
          <Row gap="sm" wrap>
            <Button size="md" onClick={close}>
              Back to records
            </Button>
            {!!fields.length && (
              <Button size="md" variant="tonal" onClick={() => begin('edit')}>
                Edit record
              </Button>
            )}
            {collection.delete !== 'false' && (
              <Button size="md" variant="danger" onClick={() => begin('delete')}>
                Delete record
              </Button>
            )}
          </Row>
          <RecordDetails record={record} context={context} collection={collection} />
        </>
      )}
      {mode === 'edit' && (
        <Stack
          as="form"
          gap="md"
          autoComplete="off"
          noValidate
          onSubmit={event => {
            event.preventDefault()
            submit()
          }}
        >
          {!record && (
            <p className="text-sm text-on-surface-variant">
              {masked(collection, 'author')
                ? 'This app can hide your name from some readers. RChat keeps it for reports.'
                : 'People who can read this record can see your username.'}
            </p>
          )}
          <Stack as="fieldset" gap="md" disabled={saving} place="min-w-0">
            <RecordInputs
              fields={fields}
              context={context}
              form={form}
              onChange={() => setError(undefined)}
            />
          </Stack>
          <Row gap="sm" wrap>
            <Button type="submit" size="md" variant="filled" busy={saving} disabled={changed}>
              {record ? 'Review changes' : mask(hints.submit || 'Create record')}
            </Button>
            <Button size="md" disabled={saving} onClick={() => (record ? begin('read') : close())}>
              Cancel
            </Button>
          </Row>
        </Stack>
      )}
      {record && (mode === 'delete' || review) && (
        <>
          <p className="text-sm text-on-surface-variant">
            Record {record.id} · Version {version}
          </p>
          {review ? (
            <Stack as="dl" gap="sm">
              {fields
                .filter(f => Object.hasOwn(review, f.name))
                .map(field => (
                  <Stack gap="xs" key={field.name}>
                    <dt className="font-medium">
                      <Masked text={labelOf(field)} />
                    </dt>
                    <dd>
                      {field.type === 'doc' ? (
                        'Document changed'
                      ) : review[field.name] == null && field.default !== undefined ? (
                        <>
                          Reset to default · <FieldValue field={field} value={field.default} />
                        </>
                      ) : review[field.name] == null ? (
                        'Clear this field'
                      ) : (
                        <FieldValue field={field} value={review[field.name]} />
                      )}
                    </dd>
                  </Stack>
                ))}
            </Stack>
          ) : (
            <p>This removes the record for everyone who can see it.</p>
          )}
          <Row gap="sm" wrap>
            <Button
              size="md"
              variant={review ? 'filled' : 'filled-danger'}
              busy={saving}
              disabled={changed || (!!review && !Object.keys(review).length)}
              onClick={() =>
                void commit(
                  review
                    ? { op: 'update', id: record.id, version: record.version, values: review }
                    : { op: 'delete', id: record.id, version: record.version }
                )
              }
            >
              {review ? 'Confirm changes' : 'Confirm delete'}
            </Button>
            <Button
              size="md"
              disabled={saving}
              onClick={() => {
                if (props.initial) close()
                else if (review) {
                  setError(undefined)
                  setMode('edit')
                } else begin('read')
              }}
            >
              {review && !props.initial ? 'Back to editing' : 'Cancel'}
            </Button>
          </Row>
        </>
      )}
      <FieldError
        message={
          changed
            ? 'This record changed while you were editing it. Reload to see the latest version.'
            : null
        }
      />
      <RecordError app={app} error={error} />
      {!!conflict && (
        <Button size="md" onClick={reload}>
          Discard draft and reload
        </Button>
      )}
    </Surface>
  )
}
