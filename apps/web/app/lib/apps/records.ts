import type { AppRecord, AppDefinition, Collection, Field } from './installed'

export type RecordView = 'table' | 'board' | 'calendar' | 'chart' | 'form'

export const labelOf = (item: { name: string; label?: string }) => item.label || item.name
export const valueOf = (row: AppRecord, field: Field) =>
  Object.hasOwn(row.values, field.name) ? row.values[field.name] : undefined
export const canEdit = (collection: Collection, field: Field) =>
  collection.update.some(
    group => group.rule !== 'false' && (group.fields === '*' || group.fields.includes(field.name))
  )
export const masked = (collection: Collection, name: string) =>
  collection.see_fields?.some(group => group.fields === '*' || group.fields.includes(name)) ?? false

// Absence may be a mask. Defaults are only for new records and never reconstructed on reads.
export const visibleFields = (collection: Collection, rows: AppRecord[]) =>
  collection.fields.filter(
    field => !masked(collection, field.name) || rows.some(row => valueOf(row, field) != null)
  )

export function recordDate(value: unknown) {
  if (typeof value !== 'number') return
  const date = new Date(value)
  if (Number.isFinite(date.getTime())) return date
}

export function displayValue(field: Field, value: unknown): string {
  if (value == null || value === '') return '—'
  if (field.type === 'time') return recordDate(value)?.toLocaleString() ?? '—'
  if (field.type === 'doc') return field.doc?.kind || 'Document'
  if (typeof value === 'boolean') return value ? 'Yes' : 'No'
  if (field.type === 'choice' && Array.isArray(value)) return value.join(', ') || '—'
  if (typeof value === 'object') return JSON.stringify(value)
  return String(value)
}

const titleField = (collection: Collection, name?: string) =>
  collection.fields.find(f => f.name === (name || collection.title)) ??
  collection.fields.find(f => f.type === 'text')

function titleText(row: AppRecord, field?: Field) {
  const value = field && valueOf(row, field)
  return field && value != null && value !== '' ? displayValue(field, value) : row.id
}

export function recordTitle(collection: Collection, row: AppRecord, name?: string) {
  return titleText(row, titleField(collection, name))
}

export function compareValues(a: unknown, b: unknown) {
  if (a == null || b == null) return Number(a == null) - Number(b == null)
  if (typeof a === 'number' && typeof b === 'number') return a - b
  return String(a).localeCompare(String(b), undefined, { numeric: true })
}

const object = (v: unknown): v is Record<string, unknown> =>
  v !== null && typeof v === 'object' && !Array.isArray(v)

interface Hints {
  view?: RecordView
  board?: string
  start?: string
  end?: string
  title?: string
  x?: string
  y?: string
  columns?: { field: string; label?: string; hide: boolean }[]
  fields?: string[]
  submit?: string
}

export function tableLayout(
  collection: Collection,
  fields: Field[],
  configured: Hints['columns'],
  phone: boolean
) {
  const field = titleField(collection)
  const title = (row: AppRecord) => titleText(row, field)
  if (!configured?.length) return { columns: fields, title }
  const byName = new Map(fields.map(f => [f.name, f]))
  const columns: Field[] = []
  let matched = false
  let hideTitle = false
  for (const column of configured) {
    const current = byName.get(column.field)
    if (!current) continue
    matched = true
    if (phone && column.hide) {
      if (current.name === field?.name) hideTitle = true
      continue
    }
    columns.push(column.label ? { ...current, label: column.label } : current)
  }
  return {
    columns: matched ? columns : fields,
    title: hideTitle ? (row: AppRecord) => row.id : title,
  }
}

// An app can supply display preferences for the inspector. Match declared bindings
// only. No rule, template expression, URL or action in a page is evaluated here.
export function viewHints(def: AppDefinition, collection: Collection) {
  const hints: Hints = {}
  const queries = new Set<string>([collection.name])
  if ('queries' in def && Array.isArray(def.queries)) {
    for (const q of def.queries)
      if (object(q) && q.collection === collection.name && typeof q.name === 'string')
        queries.add(q.name)
  }
  const visit = (node: unknown, depth = 0) => {
    if (!object(node) || depth > 32) return
    if (
      node.collection === collection.name ||
      (object(node.bind) && typeof node.bind.query === 'string' && queries.has(node.bind.query))
    ) {
      switch (node.c) {
        case 'table':
          hints.view ??= 'table'
          if (Array.isArray(node.columns))
            hints.columns ??= node.columns.flatMap(col =>
              object(col) && typeof col.field === 'string'
                ? [
                    {
                      field: col.field,
                      label: typeof col.label === 'string' ? col.label : undefined,
                      hide: col.phone === 'hide',
                    },
                  ]
                : []
            )
          break
        case 'form':
          hints.view ??= 'form'
          if (Array.isArray(node.fields))
            hints.fields ??= node.fields.filter((f): f is string => typeof f === 'string')
          if (typeof node.submit === 'string') hints.submit ??= node.submit
          break
        case 'board':
          hints.view ??= 'board'
          if (typeof node.column_field === 'string') hints.board ??= node.column_field
          break
        case 'calendar':
          hints.view ??= 'calendar'
          if (typeof node.start === 'string') hints.start ??= node.start
          if (typeof node.end === 'string') hints.end ??= node.end
          if (typeof node.title === 'string') hints.title ??= node.title
          break
        case 'chart':
          hints.view ??= 'chart'
          if (typeof node.x === 'string') hints.x ??= node.x
          if (Array.isArray(node.y) && typeof node.y[0] === 'string') hints.y ??= node.y[0]
          break
      }
    }
    if (Array.isArray(node.children)) for (const child of node.children) visit(child, depth + 1)
    if (Array.isArray(node.tabs))
      for (const tab of node.tabs) if (object(tab)) visit(tab.view, depth + 1)
    if (node.c === 'split') {
      visit(node.a, depth + 1)
      visit(node.b, depth + 1)
    }
  }
  for (const page of def.pages ?? []) if (object(page)) visit(page.view)
  return hints
}

export function recordGroups(rows: AppRecord[], field: Field) {
  const groups = new Map<string, AppRecord[]>()
  for (const row of rows) {
    const value = valueOf(row, field)
    const key = value == null ? '' : String(value)
    const group = groups.get(key) ?? []
    group.push(row)
    groups.set(key, group)
  }
  return groups
}

export interface PageFilter {
  field: string
  condition: 'contains' | 'empty' | 'filled'
  text: string
}

export function filterPage(collection: Collection, rows: AppRecord[], filter: PageFilter) {
  const field = collection.fields.find(f => f.name === filter.field)
  if (!field || masked(collection, field.name) || field.type === 'doc') return rows
  const text = filter.text.trim().toLocaleLowerCase()
  return rows.filter(row => {
    const value = valueOf(row, field)
    const empty = value == null || value === '' || (Array.isArray(value) && !value.length)
    if (filter.condition === 'empty') return empty
    if (filter.condition === 'filled') return !empty
    return !text || (!empty && displayValue(field, value).toLocaleLowerCase().includes(text))
  })
}

export function chartValues(rows: AppRecord[], group: Field, measure?: Field) {
  const totals = new Map<string, number>()
  for (const row of rows) {
    const count = measure ? valueOf(row, measure) : 1
    if (typeof count !== 'number') continue
    const name = displayValue(group, valueOf(row, group))
    totals.set(name, (totals.get(name) ?? 0) + count)
  }
  return Array.from(totals, ([name, total]) => ({ name, total }))
}

function csvCell(value: unknown) {
  const text =
    value == null ? '' : typeof value === 'object' ? JSON.stringify(value) : String(value)
  // Spreadsheet programs can treat even a quoted CSV cell as a formula.
  const protect =
    typeof value === 'string' && /^(?:[\t\r\n]|[\s\p{Cc}\p{Cf}]*[=+@＝＋＠－-])/u.test(text)
  return '"' + (protect ? "'" : '') + text.replaceAll('"', '""') + '"'
}

export function exportPage(collection: Collection, rows: AppRecord[], format: 'csv' | 'json') {
  const records = rows.map(row => ({ ...row, author: row.author || 'Anonymous' }))
  if (format === 'json') return JSON.stringify(records, null, 2)
  const fields = visibleFields(collection, rows)
  const header = ['id', 'author', 'created_at', 'updated_at', 'version', ...fields.map(f => f.name)]
  return (
    [
      header,
      ...records.map(row => [
        row.id,
        row.author,
        row.created_at,
        row.updated_at,
        row.version,
        ...fields.map(field => valueOf(row, field)),
      ]),
    ]
      .map(values => values.map(csvCell).join(','))
      .join('\r\n') + '\r\n'
  )
}
