import { writePluginPackage } from '@rchat/plugin/package_writer'
import { readArchive } from '../packages/archive'
import { checkFiles } from '../packages/signature'
import { canonicalData, readDocument } from '../packages/value'
import { arr, choice, exactObject, int, lit, obj, record, str } from '../schema'
import { digestHex, validSha256 } from '../sha256'
import type { AppDefinition, AppRecord, Collection } from './installed'
import { DEFINITION_BYTES, readAppDefinition } from './builder'
import { exportValues } from './exchange_members'
import { exportPage, visibleFields } from './records'
import {
  MAX_FILE,
  MAX_UPLOAD,
  checkCount,
  csvSource,
  invalid,
  jsonSource,
  sourceRow,
  type ImportSource,
  type SourceRow,
} from './exchange_rows'

export type ExchangeFormat = 'json' | 'csv' | 'rchat-app' | 'full'
export type DataSet = { collection: Collection; records: AppRecord[] }

const manifestLimit = 16 * 1024
const metadata = exactObject(
  obj({
    format: lit(1),
    kind: choice('data', 'full'),
    app: str(),
    version: str(),
    created: int({ min: 0 }),
    files: record(str().refine(validSha256, 'a file hash'), { max: 66 }),
    from: exactObject(
      obj({ engine: str({ min: 1, max: 64 }), place: choice('instance', 'p2p') })
    ).optional(),
    members: arr(str({ min: 1, max: 512 }), { max: 1024 }).optional(),
    needs: arr(str(), { max: 0 }).optional(),
  })
)

const path = (c: Collection) => 'data/' + c.name + '.jsonl'
const utf8 = new TextEncoder()
const decode = (data: Uint8Array) => {
  try {
    return new TextDecoder('utf-8', { fatal: true }).decode(data)
  } catch {
    return invalid('Choose a UTF-8 data file.')
  }
}

export const fileLimit = () =>
  invalid('This export exceeds 20 MiB. Choose a smaller collection or export individual pages.')

function dataFile(def: AppDefinition, sets: DataSet[], created: number, full: boolean) {
  let size = 0
  const entries = sets.map(({ collection, records }) => {
    const lines = records.map(
      ({ id, values }) =>
        JSON.stringify({
          id,
          collection: collection.name,
          values,
        }) + '\n'
    )
    const body = utf8.encode(lines.join(''))
    size += body.length
    if (size > MAX_FILE) fileLimit()
    return { name: path(collection), body }
  })
  if (full) {
    // Include the checked definition as migration context only. History, private
    // grants and records outside the caller's projection are not available here.
    const checked = readAppDefinition(JSON.stringify(def))
    entries.push({ name: 'app.json', body: utf8.encode(JSON.stringify(checked)) })
  }
  entries.sort((a, b) => (a.name < b.name ? -1 : a.name === b.name ? 0 : 1))
  const files = Object.fromEntries(entries.map(e => [e.name, digestHex(e.body)]))
  const manifest = canonicalData({
    format: 1,
    kind: full ? 'full' : 'data',
    app: def.id,
    version: def.version,
    created,
    files,
    from: { engine: 'rchat', place: 'instance' },
    needs: [],
  })
  const bytes = writePluginPackage([...entries, { name: 'manifest.json', body: manifest }])
  return new Blob([bytes], { type: 'application/zip' })
}

// Determine visible CSV columns across all pages once. A masked field may
// be present on only one page. Chunking also bounds the cost of sparse rows.
function csvFile({ collection, records }: DataSet) {
  const fields = visibleFields(collection, records)
  const schema = { ...collection, fields, see_fields: undefined }
  const parts = [exportPage(schema, [], 'csv')]
  let size = utf8.encode(parts[0]).length
  for (let i = 0; i < records.length; i += 100) {
    const page = exportPage(schema, records.slice(i, i + 100), 'csv')
    const rows = page.slice(parts[0].length)
    size += utf8.encode(rows).length
    if (size > MAX_FILE) fileLimit()
    parts.push(rows)
  }
  return new Blob(parts, { type: 'text/csv;charset=utf-8' })
}

export function exportFile(
  def: AppDefinition,
  sets: DataSet[],
  format: ExchangeFormat,
  created: number,
  origin = ''
) {
  if (!sets.length || (format !== 'rchat-app' && format !== 'full' && sets.length !== 1))
    invalid('Choose one collection for JSON or CSV.', 'collection')
  if (
    format === 'full' &&
    (sets.length !== def.collections.length ||
      !def.collections.every(c => sets.some(s => s.collection.name === c.name)))
  )
    invalid('A definition transfer must include all visible collections.', 'collection')
  // Bound the expanded addresses too. Use the checked definition, not the
  // caller's column labels or extra record properties, for every format.
  let remaining = MAX_FILE
  sets = sets.map(set => {
    const collection = def.collections.find(c => c.name === set.collection.name)
    if (!collection) invalid('Unknown source collection.', 'collection')
    const records = set.records.map(row => {
      if (row.collection !== collection.name)
        invalid('Record from another collection.', 'collection')
      const values = exportValues(collection.fields, row.values, origin)
      remaining -= utf8.encode(JSON.stringify(values)).length
      if (remaining < 0) fileLimit()
      return {
        id: row.id,
        collection: collection.name,
        author: '',
        created_at: 0,
        updated_at: 0,
        version: 1,
        values,
      }
    })
    return { collection, records }
  })
  const file =
    format === 'rchat-app' || format === 'full'
      ? dataFile(def, sets, created, format === 'full')
      : format === 'csv'
        ? csvFile(sets[0])
        : new Blob([JSON.stringify(sets[0].records)], { type: 'application/json' })
  if (file.size > MAX_FILE) fileLimit()
  const name =
    format === 'full'
      ? def.id + '-workspace'
      : [def.id, sets.length === 1 ? sets[0].collection.name : 'all', 'data'].join('-')
  return {
    file,
    name: name + '.' + (format === 'full' ? 'rchat-app' : format),
    count: sets.reduce((total, s) => total + s.records.length, 0),
  }
}

async function packageSource(bytes: Uint8Array, def: AppDefinition): Promise<ImportSource> {
  const files = await readArchive(bytes, {
    packed: MAX_FILE,
    unpacked: MAX_FILE,
    entries: 68,
    maxFile(name) {
      if (name === 'manifest.json') return manifestLimit
      if (name === 'SIGNATURE') return 8192
      if (name === 'app.json') return DEFINITION_BYTES
      if (name === 'grants.jsonl') return MAX_FILE
      return /^data\/[a-z][a-z0-9_]{0,39}\.jsonl$/.test(name) ? MAX_FILE : null
    },
  })
  if (files.has('SIGNATURE')) invalid('Signed packages cannot be verified by the data importer.')
  const raw = files.get('manifest.json')
  if (!raw) invalid('The data package needs a manifest.')
  const manifest = metadata.parse(readDocument(decode(raw), manifestLimit))
  if (!manifest.ok || manifest.value.app !== def.id) invalid('Choose a data package for this app.')
  const { kind, version, from } = manifest.value
  if (!checkFiles(files, manifest.value.files, ['manifest.json']))
    invalid('The data does not match the file list or hashes in the manifest.')
  const body = files.get('app.json')
  const grants = files.has('grants.jsonl')
  let source: AppDefinition | undefined
  if (kind === 'full') {
    if (!body) invalid('A workspace transfer needs its original definition.')
    try {
      source = readAppDefinition(decode(body))
    } catch {
      invalid('This source app uses a definition or feature this client cannot check.')
    }
    if (source.id !== def.id || source.version !== version)
      invalid('The source definition does not match the package.')
  } else if (body || grants || manifest.value.members || version !== def.version) {
    invalid(
      'Use a data-only package for this exact version, or transfer the definition and visible data.'
    )
  }
  const targets = new Map((source ?? def).collections.map(c => [path(c), c]))
  for (const name of files.keys()) {
    if (name.startsWith('data/') && !targets.has(name))
      invalid('A collection in this file was not declared by the source app.')
  }
  const rows: SourceRow[] = []
  let remaining = MAX_UPLOAD
  for (const [name, c] of targets) {
    const body = files.get(name)
    if (!body) continue
    const text = decode(body)
    let start = 0
    while (start < text.length) {
      checkCount(rows.length + 1)
      const end = text.indexOf('\n', start)
      const line = text.slice(start, end < 0 ? text.length : end)
      const row = sourceRow(c, readDocument(line, MAX_FILE), true)
      if (Object.keys(row.values).some(key => !c.fields.some(f => f.name === key)))
        invalid('The package contains an undeclared field in ' + c.name + '.')
      remaining -= JSON.stringify(row.values).length
      if (remaining < 0) invalid('Import up to 2 MiB of record data at a time.', 'rows')
      rows.push(row)
      if (end < 0) break
      start = end + 1
    }
  }
  checkCount(rows.length)
  return { rows, columns: [], csv: false, package: { kind, source, from, grants } }
}

export async function readExchange(
  file: File,
  def: AppDefinition,
  collection: Collection
): Promise<ImportSource> {
  if (!file.size || file.size > MAX_FILE) invalid('Choose a nonempty data file up to 20 MiB.')
  const extension = file.name.split('.').at(-1)?.toLowerCase()
  if (!['json', 'csv', 'rchat-app'].includes(extension ?? ''))
    invalid('Choose a JSON, CSV or .rchat-app data file.')
  const bytes = new Uint8Array(await file.arrayBuffer())
  if (bytes.length !== file.size || bytes.length > MAX_FILE)
    invalid('The file changed while reading it.')
  if (extension === 'rchat-app') return packageSource(bytes, def)
  const text = decode(bytes)
  return extension === 'csv' ? csvSource(text, collection) : jsonSource(text, collection)
}
