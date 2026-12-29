import { useState } from 'react'
import type { AppDefinition, AppRecord, Collection, Field } from '../../lib/apps/installed'
import { layouts } from '../../lib/apps/builder'
import { labelOf, viewHints } from '../../lib/apps/records'
import { recordPatch } from '../../lib/apps/records_form'
import { collectionPage, type Page } from '../../lib/apps/templates'
import { AppByline } from '../app_preview'
import { Button, Select, TextField } from '../controls'
import { Inset, Row, Stack, Surface } from '../layout'
import { Masked } from '../ui'
import { FieldGrid } from './view_layout'
import { creationFields, FieldValue, RecordInputs, useRecordDraft } from './records_fields'
import { RecordBoard, RecordCalendar, RecordChart, RecordTable } from './records_views'

export function LayoutEditor({
  page,
  collection,
  change,
}: {
  page?: Page
  collection: Collection
  change: (next: Page) => void
}) {
  if (!page)
    return (
      <Button onClick={() => change(collectionPage(collection))}>
        Add page for this collection
      </Button>
    )
  const view = page.view
  const mode = view.c
  const fieldKey = mode === 'board' ? 'column_field' : mode === 'calendar' ? 'start' : 'x'
  return (
    <Stack gap="sm">
      <FieldGrid>
        <TextField
          label="Page title"
          value={page.title}
          onChange={e => change({ ...page, title: e.target.value })}
        />
        <TextField
          label="Route"
          value={page.route}
          onChange={e => change({ ...page, route: e.target.value })}
        />
      </FieldGrid>
      <Select
        label="Layout"
        value={mode}
        onChange={e => {
          const next = collectionPage(collection, e.target.value)
          change({ ...page, view: next.view })
        }}
      >
        {layouts.map(c => (
          <option key={c} value={c}>
            {c}
          </option>
        ))}
      </Select>
      {mode === 'form' && (
        <TextField
          label="Submit button"
          value={String(view.submit ?? '')}
          onChange={e => change({ ...page, view: { ...view, submit: e.target.value } })}
        />
      )}
      {['board', 'calendar', 'chart'].includes(mode) && (
        <Select
          label={
            mode === 'board'
              ? 'Column field'
              : mode === 'calendar'
                ? 'Date field'
                : 'Category field'
          }
          value={String(view[fieldKey] ?? '')}
          onChange={e => change({ ...page, view: { ...view, [fieldKey]: e.target.value } })}
        >
          <option value="" disabled>
            Choose a field
          </option>
          {collection.fields
            .filter(f =>
              mode === 'board'
                ? f.type === 'choice' && !f.multiple
                : mode === 'calendar'
                  ? f.type === 'time'
                  : ['choice', 'bool', 'number', 'text', 'time', 'role'].includes(f.type)
            )
            .map((f, i) => (
              <option key={i} value={f.name}>
                {labelOf(f)}
              </option>
            ))}
        </Select>
      )}
    </Stack>
  )
}

const exampleTime = Date.UTC(2026, 0, 12, 16)

function sample(field: Field, index: number) {
  if (field.default !== undefined) return field.default
  if (field.type === 'choice') {
    const choices = field.choices ?? []
    const choice = choices[index % choices.length]
    return field.multiple ? [choice] : choice
  }
  if (field.type === 'bool') return index === 0
  if (field.type === 'time') return exampleTime + index * 86400000
  if (field.type === 'number')
    return Math.max(field.min ?? -Infinity, Math.min(index + 1, field.max ?? Infinity))
  if (field.type === 'doc') return field.doc?.kind
  if (field.type === 'user') return 'sample'
  return labelOf(field) + ' ' + (index + 1)
}

function exampleRows(c: Collection): AppRecord[] {
  return [0, 1, 2].map(i => ({
    id: 'sample_' + i,
    collection: c.name,
    author: 'sample',
    created_at: exampleTime,
    updated_at: exampleTime,
    version: 1,
    values: Object.fromEntries(c.fields.map(f => [f.name, sample(f, i)])),
  }))
}

// The preview gets synthetic rows only. Sorting, opening a row and moving a card
// operate on this component's copy. Unmounting drops all input and sample edits.
function SamplePage({
  app,
  collection: c,
  page,
}: {
  app: AppDefinition
  collection: Collection
  page: Page
}) {
  const hints = viewHints({ ...app, pages: [page] }, c)
  const [records, setRecords] = useState(() => exampleRows(c))
  const [selected, open] = useState<AppRecord>()
  const [submitted, setSubmitted] = useState(false)
  const form = useRecordDraft()
  const props = { records, collection: c, hints, open }
  if (selected)
    return (
      <Stack gap="sm">
        <strong>Sample record</strong>
        <Stack as="dl" gap="sm">
          {c.fields.map(field => (
            <Stack key={field.name} gap="2xs">
              <dt>
                <Masked text={labelOf(field)} />
              </dt>
              <dd>
                <FieldValue field={field} value={selected.values[field.name]} />
              </dd>
            </Stack>
          ))}
        </Stack>
        <Button onClick={() => open(undefined)}>Back to preview</Button>
      </Stack>
    )
  if (page.view.c === 'form') {
    const fields = creationFields(c.fields, hints.fields)
    return (
      <Stack
        gap="sm"
        as="form"
        place="min-w-0"
        autoComplete="off"
        noValidate
        onSubmit={event => {
          event.preventDefault()
          const { errors } = recordPatch(fields, form.draft)
          form.setErrors(errors)
          setSubmitted(!Object.keys(errors).length)
        }}
      >
        <strong>Sample form</strong>
        <RecordInputs
          fields={fields}
          context={{ app: { definition: app } }}
          form={form}
          onChange={() => setSubmitted(false)}
        />
        <Button variant="tonal" type="submit">
          <Masked text={hints.submit ?? 'Create record'} />
        </Button>
        {submitted && <p role="status">Preview only. No answers were saved.</p>}
      </Stack>
    )
  }
  if (hints.view === 'board')
    return (
      <RecordBoard
        {...props}
        move={(record, field, column) =>
          setRecords(rows =>
            rows.map(row =>
              row === record ? { ...row, values: { ...row.values, [field.name]: column } } : row
            )
          )
        }
      />
    )
  if (hints.view === 'chart') return <RecordChart {...props} />
  if (hints.view === 'calendar') return <RecordCalendar {...props} />
  return <RecordTable {...props} />
}

export function BuilderPreview({
  app,
  page,
  collection,
}: {
  app: AppDefinition
  page: Page
  collection: Collection
}) {
  return (
    <Surface
      as="section"
      aria-label="Local app preview"
      pad="md"
      gap="sm"
      border
      tone="low"
      place="min-w-0"
      look="wrap-anywhere"
    >
      <Row gap="sm" wrap justify="between">
        <h4 className="font-medium">
          <Masked text={app.name} />
        </h4>
        <span className="text-sm">Local preview</span>
      </Row>
      <AppByline author={app.author.name} />
      <p className="text-sm text-on-surface-variant">
        Sample data only. Nothing you enter here is sent or saved.
      </p>
      <div className="min-w-0 overflow-x-auto contain-paint">
        <Inset pad="xs" gap="sm">
          <strong>
            <Masked text={page.title} />
          </strong>
          <SamplePage
            key={JSON.stringify([page, collection])}
            app={app}
            page={page}
            collection={collection}
          />
        </Inset>
      </div>
    </Surface>
  )
}
