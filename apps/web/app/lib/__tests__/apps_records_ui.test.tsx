import { expect, test } from 'bun:test'
import { renderToStaticMarkup as html } from 'react-dom/server'
import { AppRecords } from '../../components/apps/records'
import { RecordError, RecordField } from '../../components/apps/records_fields'
import { RecordInspector } from '../../components/apps/records_inspector'
import {
  RecordBoard,
  RecordCalendar,
  RecordChart,
  RecordTable,
} from '../../components/apps/records_views'
import type { AppClient, AppRecord, InstalledApp } from '../apps/installed'
import { fromApp } from '../apps/reasons'
import { tableLayout, viewHints } from '../apps/records'
import { appTemplates } from '../apps/templates'
import { Refused } from '../refusal'

const installed = (id: string): InstalledApp => ({
  id: 42,
  server: 'club',
  revision: 1,
  can_manage: false,
  state: 'on',
  definition: appTemplates.find(app => app.id === id)!,
})
const app = installed('board')
const client = {} as AppClient
const collection = app.definition.collections[0]
const hints = viewHints(app.definition, collection)
const record: AppRecord = {
  id: 'ca_1',
  collection: collection.name,
  version: 7,
  created_at: 0,
  updated_at: 1000,
  author: '',
  values: {
    title: 'Team <script>',
    status: 'Doing',
    due: 1000,
    details: '**Start** ![photo](https://example.invalid/x) [bad](javascript:alert)',
  },
}
const unexpected = (): never => {
  throw new Error('Rendering should have no side effects.')
}
const context = { app, client, onSaved: unexpected }
const inspector = {
  ...context,
  hints,
  collection,
  save: unexpected,
  close: unexpected,
  reload: unexpected,
  saving: false,
}
const visible = { collection, records: [record], hints, open: unexpected }

test('installed app browser exposes collection, search and layout actions only for an active app', () => {
  const markup = html(<AppRecords app={app} client={client} />)
  expect(markup).toContain('Unverified')
  expect(markup).toContain(app.definition.author.name)
  for (const text of [
    'Collection',
    'New record',
    'Search records',
    'Board',
    'Calendar',
    'Chart',
    'Form',
    'Table',
  ])
    expect(markup).toContain(text)
  expect(markup).toContain('role="search"')
  for (const state of ['paused', 'removed'] as const)
    expect(html(<AppRecords app={{ ...app, state }} client={client} />)).not.toContain('New record')
  const readOnly = { ...collection, create: 'false' }
  const definition = { ...app.definition, collections: [readOnly] }
  expect(html(<AppRecords app={{ ...app, definition }} client={client} />)).not.toContain(
    'New record'
  )
})

test('the collection templates bind board, form, calendar and poll views to their own fields', () => {
  expect(hints).toMatchObject({ view: 'board', board: 'status' })
  const classroom = installed('classroom').definition
  expect(viewHints(classroom, classroom.collections[1])).toMatchObject({
    view: 'calendar',
    start: 'due',
  })
  expect(viewHints(classroom, classroom.collections[2])).toMatchObject({
    view: 'form',
    submit: 'Submit',
  })
  const poll = installed('poll').definition
  expect(viewHints(poll, poll.collections[0])).toMatchObject({ view: 'chart', x: 'vote' })
})

test('the same record has keyboard actions, a calendar date and an accessible table for chart values', () => {
  const board = html(<RecordBoard {...visible} move={unexpected} />)
  expect(board).toContain('Move to column')
  expect(board).toContain('Doing')
  expect(board).toContain('Team &lt;script&gt;')
  const table = html(<RecordTable {...visible} />)
  expect(table).toContain('Open record ca_1')
  expect(table).toContain('scope="col"')
  expect(table).toContain('Anonymous')
  const agenda = html(<RecordCalendar {...visible} />)
  expect(agenda).toContain('Calendar agenda')
  expect(agenda).toContain('1970-01-01T00:00:01.000Z')
  const chart = html(<RecordChart {...visible} records={[record, { ...record, id: 'ca_2' }]} />)
  expect(chart).toContain('Chart data table')
  expect(chart).toContain('Doing')
  expect(chart).toContain('<td>2</td>')
})

test('long field labels stay inside the focusable table and wrap in the chart data', () => {
  const label = 'Category'.repeat(16)
  const fields = collection.fields.map(f => (f.name === 'status' ? { ...f, label } : f))
  const props = { ...visible, collection: { ...collection, fields } }
  const table = html(<RecordTable {...props} hints={{}} />)
  const region = table.match(/<div[^>]*aria-label="Record table"[^>]*>/)?.[0]
  expect(region).toContain('tabindex="0"')
  expect(region).toContain('overflow-x-auto')
  expect(region).toContain('focus-visible:outline-2')
  expect(table).toContain('min-w-24 max-w-72')
  expect(table).toContain(label)
  const chart = html(<RecordChart {...props} hints={{ x: 'status' }} />)
  expect(chart).toContain(label)
  expect(chart).toMatch(/<summary[^>]*focus-visible:outline-2[^>]*>Chart data table/)
  expect(chart).toMatch(/<table[^>]*table-fixed[^>]*wrap-anywhere/)
})

test('phone columns stay hidden even if none of the configured columns remain', () => {
  const columns = [{ field: 'title', label: 'Custom title', hide: true }]
  const phone = tableLayout(collection, collection.fields, columns, true)
  expect(phone.columns).toEqual([])
  expect(phone.title(record)).toBe(record.id)
  const desktop = tableLayout(collection, collection.fields, columns, false)
  expect(desktop.columns.map(f => f.label)).toEqual(['Custom title'])
  expect(desktop.title(record)).toBe(record.values.title)
  const mixed = [...columns, { field: 'status', hide: false }]
  expect(tableLayout(collection, collection.fields, mixed, true).columns.map(f => f.name)).toEqual([
    'status',
  ])
  const unknown = [{ field: 'missing', hide: true }]
  expect(tableLayout(collection, collection.fields, unknown, true).columns).toBe(collection.fields)
})

test('out-of-range dates leave a record readable and its agenda entry unscheduled', () => {
  const props = {
    ...visible,
    collection: {
      ...collection,
      fields: [...collection.fields, { name: 'until', type: 'time' }],
    },
    hints: { ...hints, start: 'due', end: 'until' },
    records: [{ ...record, values: { ...record.values, due: 9e15, until: -9e15 } }],
  }
  const agenda = html(<RecordCalendar {...props} />)
  expect(agenda).toContain('Unscheduled')
  expect(agenda).toContain('Open record ca_1')
  expect(agenda).not.toContain('<time')
  const table = html(<RecordTable {...props} />)
  expect(table).toContain('Open record ca_1')
  expect(table).not.toMatch(/Invalid Date|<time/)
})

test('read-only details retain the focus target and wrap values without edit actions', () => {
  const collection = { ...inspector.collection, update: [], delete: 'false' }
  const markup = html(<RecordInspector {...inspector} collection={collection} record={record} />)
  expect(markup).toMatch(/<h4[^>]*tabindex="-1"[^>]*focus-visible:outline-2/)
  expect(markup).toMatch(/<dl[^>]*grid-cols-1[^>]*@sm:grid-cols-2/)
  expect(markup).toContain('Back to records')
  expect(markup).toContain('Team &lt;script&gt;')
  expect(markup).not.toMatch(/Edit record|Delete record/)
  expect(
    html(<RecordBoard {...visible} collection={collection} move={unexpected} />)
  ).not.toContain('Move to column')
})

test('calendar titles have room alongside Open even when a time range needs its own line', () => {
  const agenda = html(
    <RecordCalendar
      {...visible}
      collection={{
        ...collection,
        fields: [...collection.fields, { name: 'until', type: 'time' }],
      }}
      records={[{ ...record, values: { ...record.values, until: 90000000 } }]}
      hints={{ ...hints, start: 'due', end: 'until' }}
    />
  )
  expect(agenda).toContain('grow basis-32')
  expect(agenda).toMatch(/<div[^>]*flex-wrap[^>]*tabular-nums[^>]*><time/)
  expect(agenda.match(/<time\b/g)).toHaveLength(2)
  expect(agenda).toContain('Open record ca_1')
})

test('record detail defers JSON until expanded and offers no app markup or remote embeds', () => {
  const inspected = { ...record, toJSON: unexpected }
  const detail = html(<RecordInspector {...inspector} record={inspected} />)
  expect(detail).toContain('Edit record')
  expect(detail).toContain('Delete record')
  expect(detail).not.toContain('Confirm delete')
  expect(detail).toContain('Record JSON')
  expect(detail).toContain('Anonymous')
  expect(detail).toContain('<strong>Start</strong>')
  expect(detail).not.toMatch(/<img|<script|src=|href=/)
  const move = html(<RecordInspector {...inspector} record={record} initial={{ status: 'Done' }} />)
  expect(move).toContain('Confirm changes')
  expect(move).toContain('Done')
  expect(move).toContain('Version 7')
})

test('entry forms label required fields and connect field errors to the right input', () => {
  const form = html(<RecordInspector {...inspector} />)
  expect(form).toContain('Create record')
  expect(form).toContain('(required)')
  expect(form).toContain('type="datetime-local"')
  expect(form).toContain('People who can read this record can see your username.')
  const error = html(
    <RecordField
      context={context}
      field={collection.fields[0]}
      input=""
      error="Check the title."
      onChange={unexpected}
    />
  )
  const description = error.match(/aria-describedby="([^"]+)"/)?.[1]
  expect(!!description).toBe(true)
  expect(error).toContain('id="' + description + '" role="alert"')
  expect(error).toContain('aria-invalid="true"')
})

test('app refusals attribute the words to the installed app and escape authored markup', () => {
  const text = html(
    <RecordError app={app} error={new Refused(fromApp('Different app', '<b>No</b>'))} />
  )
  expect(text).toContain('From Board')
  expect(text).toContain('&lt;b&gt;No&lt;/b&gt;')
  expect(text).not.toContain('Different app')
})

test('an Office document opens read-only with its record history and no server-side writes', () => {
  const office = installed('office')
  const collection = office.definition.collections[1]
  const saved = {
    ...record,
    collection: collection.name,
    values: { title: 'Book', content: { tabs: [] } },
  }
  const markup = html(
    <RecordInspector
      {...inspector}
      app={office}
      hints={{}}
      collection={collection}
      record={saved}
    />
  )
  expect(markup).toContain('Version history')
  expect(markup).toContain('Export saved XLSX')
  expect(markup).not.toContain('Import XLSX')
})

test('search follows declared text and rich document fields, including exclusions and masks', () => {
  const browser = (collection: typeof visible.collection) =>
    html(
      <AppRecords
        app={{ ...app, definition: { ...app.definition, collections: [collection] } }}
        client={client}
      />
    )
  for (const kind of ['text', 'rich']) {
    const docs = { ...collection, fields: [{ name: 'body', type: 'doc', doc: { kind } }] }
    expect(browser(docs)).toContain('Search records')
    expect(browser({ ...docs, search: ['body'] })).toContain('Search records')
    expect(browser({ ...docs, search: [] })).not.toContain('Search records')
    expect(
      browser({ ...docs, see_fields: [{ fields: ['body'], rule: 'me.admin' }] })
    ).not.toContain('Search records')
  }
  expect(
    browser({ ...collection, fields: [{ name: 'body', type: 'doc', doc: { kind: 'sheet' } }] })
  ).not.toContain('Search records')
})

test('review shows the value the server will restore when a defaulted field is cleared', () => {
  const collection = {
    ...inspector.collection,
    fields: [{ name: 'enabled', type: 'bool', default: false }],
  }
  const markup = html(
    <RecordInspector
      {...inspector}
      collection={collection}
      record={{ ...record, values: { enabled: true } }}
      initial={{ enabled: '' }}
    />
  )
  expect(markup.replace(/<[^>]*>/g, '')).toContain('Reset to default · No')
  expect(markup).not.toContain('Clear this field')
})
