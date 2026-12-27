import { readDocument, safeKey } from '../packages/value'
import { Refused, invalidLine } from '../refusal'
import type { AppDefinition, Collection, Field } from './installed'

export const MAX_IMPORT_ROWS = 500
export const MAX_FILE = 20 * 1024 * 1024
export const MAX_UPLOAD = 2 * 1024 * 1024

export function invalid(message: string, field = 'file'): never {
  throw new Refused(invalidLine(field, message))
}

type Values = Record<string, unknown>
export interface SourceRow {
  collection: string
  id?: string
  values: Values
}
export interface ImportSource {
  rows: SourceRow[]
  // Plain files have a header. Packages can have a separate mapping per collection.
  package?: {
    kind: 'full' | 'data'
    source?: AppDefinition
    grants: boolean
    from?: { engine: string; place: 'instance' | 'p2p' }
  }
  columns: string[]
  csv: boolean
}
export interface ImportRow {
  collection: string
  cid: string
  values: Values
}

const object = (value: unknown): value is Values =>
  value !== null && typeof value === 'object' && !Array.isArray(value)
const metadata = ['id', 'author', 'created_at', 'updated_at', 'version']
const keys = new Set([...metadata, 'collection', 'values'])
export const validRecordId = (id: unknown): id is string =>
  typeof id === 'string' && safeKey(id) && /^[a-zA-Z0-9_-]{1,64}$/.test(id)

export function checkCount(count: number) {
  if (count > MAX_IMPORT_ROWS)
    invalid('Import at most 500 rows in one transaction. Split the file before importing.', 'rows')
  if (!count) invalid('Choose a file with at least one row.', 'rows')
}

export function sourceRow(c: Collection, row: unknown, packaged: boolean): SourceRow {
  if (!object(row)) invalid('Each record must be a JSON object.')
  if ('SIGNATURE' in row || (object(row.author) && 'key' in row.author))
    invalid('Signed files cannot be verified by the data importer.')
  const wrapped =
    packaged ||
    (Object.hasOwn(row, 'values') &&
      (Object.hasOwn(row, 'id') || !c.fields.some(f => f.name === 'values')))
  if (!wrapped) {
    if (Object.keys(row).length > 128) invalid('Use at most 128 data columns.')
    return { collection: c.name, values: row }
  }
  if (
    !object(row.values) ||
    Object.keys(row.values).length > 128 ||
    Object.keys(row).some(key => !keys.has(key)) ||
    (row.collection !== undefined && row.collection !== c.name)
  )
    invalid('Check the row collection and values. Only record data can be imported.')
  const id = row.id
  if (id !== undefined && !validRecordId(id)) invalid('A record ID is invalid.')
  // The old ID becomes a client ID for deduplication and reference remapping.
  return { collection: c.name, id, values: row.values }
}

// Parse one record at a time with the shared duplicate-key and nesting checks.
// The boundary scanner never decodes values and cannot accept trailing array data.
export function jsonSource(text: string, c: Collection): ImportSource {
  const input = text.trim()
  // Limit decoded structure as well as file bytes. Very small nested values
  // can otherwise expand to many more objects than a single transaction needs.
  let remaining = MAX_UPLOAD
  function append(raw: string) {
    const row = sourceRow(c, readDocument(raw, MAX_FILE), false)
    remaining -= JSON.stringify(row.values).length
    if (remaining < 0) invalid('Import up to 2 MiB of JSON field data at a time.', 'rows')
    rows.push(row)
  }
  const rows: SourceRow[] = []
  if (input.startsWith('{')) append(input)
  else {
    if (!input.startsWith('[') || !input.endsWith(']')) invalid('Choose a JSON array of records.')
    const end = input.length - 1
    let start = 1,
      depth = 0,
      quoted = false
    for (let i = 1; i <= end; i++) {
      const ch = input[i]
      if (i === end || (!quoted && ch === ',' && depth === 0)) {
        checkCount(rows.length + 1)
        append(input.slice(start, i))
        start = i + 1
      } else if (ch === '"') quoted = !quoted
      else if (quoted) {
        if (ch === '\\') i++
      } else if (ch === '[' || ch === '{') depth++
      else if (ch === ']' || ch === '}') depth--
      if (depth < 0 || depth > 80) invalid('Check the JSON record structure.')
    }
    if (start !== end + 1) invalid('Choose a complete JSON array.')
  }
  const columns = [...new Set(rows.flatMap(row => Object.keys(row.values)))]
  if (columns.length > 128) invalid('Use at most 128 data columns.')
  return { rows, columns, csv: false }
}

// Unlike a spreadsheet, a record table needs the exact width of every row,
// including trailing empty cells. Do not evaluate formulas or guess a delimiter.
function* csvLines(text: string) {
  let i = 0
  while (i < text.length) {
    const row: string[] = []
    for (;;) {
      if (row.length >= 128 + metadata.length) invalid('Use at most 128 data columns.')
      let value: string
      if (text[i] === '"') {
        const start = ++i
        for (;;) {
          const end = text.indexOf('"', i)
          if (end < 0) invalid('Close the quoted CSV value.')
          i = end + 1
          if (text[i] !== '"') {
            value = text.slice(start, end).replaceAll('""', '"')
            break
          }
          i++
        }
      } else {
        const start = i
        while (i < text.length && !',\r\n"'.includes(text[i])) i++
        value = text.slice(start, i)
      }
      row.push(value)
      if (i === text.length) break
      const separator = text[i++]
      if (separator === ',') continue
      if (separator !== '\r' && separator !== '\n') invalid('Check the CSV quotes and commas.')
      if (separator === '\r' && text[i] === '\n') i++
      break
    }
    yield row
  }
}

export function csvSource(text: string, c: Collection): ImportSource {
  if (text.includes('\0')) invalid('Choose a UTF-8 CSV file.')
  const lines = csvLines(text.replace(/^\uFEFF/, ''))
  const header = lines.next().value
  if (!header) invalid('Include field names on the first line.')
  const exported = metadata.every((key, i) => header[i] === key)
  const offset = exported ? metadata.length : 0
  const columns = header.slice(offset)
  if (
    !columns.length ||
    columns.length > 128 ||
    new Set(columns).size !== columns.length ||
    columns.some(k => !safeKey(k) || !k.trim() || k.length > 256)
  )
    invalid('Use unique, nonempty CSV column names.')
  const rows: SourceRow[] = []
  for (const line of lines) {
    checkCount(rows.length + 1)
    if (line.length !== header.length)
      invalid('Row ' + (rows.length + 1) + ' does not match the number of CSV columns.')
    const id = exported ? line[0] : undefined
    if (id !== undefined && !validRecordId(id)) invalid('A record ID is invalid.')
    const values: Values = {}
    for (const [i, key] of columns.entries()) {
      const v = line[i + offset]
      if (!v) continue
      // Reverse only the guard inserted by the existing record CSV writer.
      values[key] =
        exported && /^'(?:[\t\r\n]|[\s\p{Cc}\p{Cf}]*[=+@＝＋＠－-])/u.test(v) ? v.slice(1) : v
    }
    rows.push({ collection: c.name, id, values })
  }
  checkCount(rows.length)
  return { rows, columns, csv: true }
}

export function defaultMapping(source: Pick<ImportSource, 'columns'>, c: Collection): string[] {
  return source.columns.map(key => {
    if (c.fields.some(f => f.name === key)) return key
    const matches = c.fields.filter(f => f.label === key)
    return matches.length === 1 ? matches[0].name : '?'
  })
}

function csvValue(field: Field, raw: string, row: number) {
  const fail = () => invalid('Check row ' + row + ', field ' + field.name + '.', field.name)
  if (field.type === 'bool') {
    if (raw === 'true' || raw === 'false') return raw === 'true'
    return fail()
  }
  if (field.type === 'number' || field.type === 'time') {
    const value = Number(raw)
    if (
      !/^[+-]?(?:\d+(?:\.\d*)?|\.\d+)(?:[eE][+-]?\d+)?$/.test(raw) ||
      !Number.isFinite(value) ||
      Math.abs(value) > Number.MAX_SAFE_INTEGER ||
      (field.type === 'time' && !Number.isInteger(value))
    )
      return fail()
    return value
  }
  if (
    field.type === 'list' ||
    field.type === 'object' ||
    field.multiple ||
    (field.type === 'doc' && !['text', 'rich'].includes(field.doc?.kind ?? ''))
  ) {
    const parsed = readDocument('{"cell":' + raw + '}', MAX_FILE)
    if (
      !parsed ||
      Object.keys(parsed).length !== 1 ||
      (field.type === 'list' || field.multiple ? !Array.isArray(parsed.cell) : !object(parsed.cell))
    )
      return fail()
    return parsed.cell
  }
  return raw
}

export function importRows(
  source: ImportSource,
  mapping: string[],
  app: AppDefinition
): ImportRow[] {
  checkCount(source.rows.length)
  const assigned = mapping.filter(Boolean)
  if (
    mapping.length !== source.columns.length ||
    mapping.includes('?') ||
    new Set(assigned).size !== assigned.length ||
    (source.columns.length && !assigned.length)
  )
    invalid(
      'Match each column to a distinct field or explicitly skip it. Keep at least one.',
      'columns'
    )
  const names = new Map(source.columns.map((name, i) => [name, mapping[i]]))
  const batch = crypto.randomUUID()
  const ids = new Set<string>()
  let remaining = MAX_UPLOAD
  return source.rows.map((row, i): ImportRow => {
    if (row.id) {
      if (ids.has(row.id)) invalid('The file contains a repeated record ID.')
      ids.add(row.id)
    }
    const collection = app.collections.find(c => c.name === row.collection)
    if (!collection) invalid('Choose an existing collection.', 'collection')
    const values: Values = {}
    for (const [name, raw] of Object.entries(row.values)) {
      const key = names.get(name) ?? name
      if (!key || raw == null) continue
      const field = collection.fields.find(f => f.name === key)
      if (!field) invalid('Row ' + (i + 1) + ' contains an undeclared field.', 'values')
      values[key] = source.csv ? csvValue(field, String(raw), i + 1) : raw
    }
    remaining -= JSON.stringify(values).length
    if (remaining < 0) invalid('Import up to 2 MiB of mapped fields at a time.', 'rows')
    // Only the server resolves declared references and orders dependent creates.
    // The source ID is a client ID scoped to this actor, never a record to update.
    return { collection: collection.name, values, cid: row.id ?? batch + '_' + i }
  })
}
