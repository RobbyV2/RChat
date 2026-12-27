import { decode, type Message } from '../api/gen'
import { toHex } from '../bytes'
import { bool, decoded, int, lit, obj, parseJson, str, type Infer } from '../schema'
import { idOk, partOf, scopeOf, textCopy, type Scope } from './copy_layout'
import { ZipWriter, blobReader, entryChunks, readZip, type Entry, type ReadAt } from './zip'

const KIND = 'rchat-offline-backup'
const VERSION = 1
const MAX_SCOPES = 1000
const MAX_ROWS = 250_000
const MAX_BYTES = 256 * 1024 * 1024

const MAX_MANIFEST_BYTES = 4 * 1024 * 1024

function validScope(scope: unknown): scope is Scope {
  return typeof scope === 'string' && /^[cd]:[1-9]\d*$/.test(scope) && idOk(Number(scope.slice(2)))
}

const scopeSchema = obj({
  scope: decoded(x => (validScope(x) ? x : null), 'a hosted conversation'),
  server: str({ min: 1 }).nullable(),
  label: str().optional(),
  sensitive: bool.optional(),
  count: int({ min: 0, max: MAX_ROWS }),
  sha256: str().refine(x => /^[0-9a-f]{64}$/.test(x), 'a checksum'),
}).refine(row => row.scope.startsWith('c:') === !!row.server, 'a matching server')

const manifestSchema = obj({
  v: lit(VERSION),
  kind: lit(KIND),
  origin: str({ min: 1 }),
  instance: str({ min: 1 }),
  username: str({ min: 1 }),
  exported_at: int({ min: 0 }),
  scopes: scopeSchema.array({ max: MAX_SCOPES }),
})

export type BackupScope = Infer<typeof scopeSchema>
export type BackupManifest = Infer<typeof manifestSchema>

export function checkBackupSize(scopes: number, rows: number) {
  if (scopes > MAX_SCOPES) throw new Error('Too many saved conversations')
  if (rows > MAX_ROWS) throw new Error('Backup contains too many messages')
}

export interface BackupSource {
  origin: string
  instance: string
  username: string
  exportedAt: number
  scopes: Array<BackupScope & { rows: Message[] }>
}

const encode = (value: unknown) => new TextEncoder().encode(JSON.stringify(value) + '\n')
const checksum = async (bytes: Uint8Array<ArrayBuffer>) =>
  toHex(new Uint8Array(await crypto.subtle.digest('SHA-256', bytes)))

// Keep the same text-only fields in both directions, including when a source
// still has attachment metadata, quoted text or an author's avatar.
function backupRow(row: Message, scope: Scope, ids: Set<number>) {
  if (!idOk(row.id) || ids.has(row.id) || scopeOf(row) !== scope)
    throw new Error('Invalid backup message destination or ID')
  partOf(row)
  const saved = textCopy(row)
  if (!saved) throw new Error('Backup contains unsupported private data')
  ids.add(row.id)
  return saved
}

export async function writeBackup(
  write: (chunk: Uint8Array) => Promise<void> | void,
  source: BackupSource
) {
  if (!source.origin || !source.instance || !source.username)
    throw new Error('Invalid backup owner')
  checkBackupSize(source.scopes.length, 0)
  if (!source.scopes.some(scope => scope.rows.length))
    throw new Error('There is no saved text to back up.')
  const zip = new ZipWriter(write, { now: source.exportedAt })
  const manifest: BackupManifest = {
    v: VERSION,
    kind: KIND,
    origin: source.origin,
    instance: source.instance,
    username: source.username,
    exported_at: Math.floor(source.exportedAt / 1000),
    scopes: [],
  }
  let rows = 0
  let bytes = 0
  const seen = new Set<Scope>()
  for (const scope of source.scopes) {
    if (
      !validScope(scope.scope) ||
      scope.scope.startsWith('c:') !== !!scope.server ||
      scope.server === ''
    )
      throw new Error('Invalid saved conversation')
    if (seen.has(scope.scope)) throw new Error('Duplicate saved conversation')
    seen.add(scope.scope)
    rows += scope.rows.length
    checkBackupSize(source.scopes.length, rows)
    const ids = new Set<number>()
    const data = new TextEncoder().encode(
      scope.rows.map(row => JSON.stringify(backupRow(row, scope.scope, ids)) + '\n').join('')
    )
    bytes += data.length
    if (bytes > MAX_BYTES) throw new Error('Backup is too large')
    const sha256 = await checksum(data)
    const safe = scope.scope.replace(':', '-')
    await zip.add(`scopes/${safe}.jsonl`, [data])
    manifest.scopes.push({
      scope: scope.scope,
      server: scope.server,
      ...(scope.label ? { label: scope.label } : {}),
      ...(scope.sensitive ? { sensitive: true } : {}),
      count: scope.rows.length,
      sha256,
    })
  }
  const index = encode(manifest)
  if (index.length > MAX_MANIFEST_BYTES) throw new Error('Backup manifest is too large')
  await zip.add('manifest.json', [index])
  return { bytes: await zip.finish(), rows, scopes: manifest.scopes.length }
}

async function readEntry(read: ReadAt, entry: Entry) {
  const bytes = new Uint8Array(entry.size)
  let at = 0
  for await (const chunk of entryChunks(read, entry)) {
    bytes.set(chunk, at)
    at += chunk.length
  }
  return bytes
}

function parseRows(bytes: Uint8Array, spec: BackupScope) {
  const text = new TextDecoder('utf-8', { fatal: true }).decode(bytes)
  const rows: Message[] = []
  const ids = new Set<number>()
  for (const line of text.split('\n')) {
    if (!line) continue
    if (rows.length >= spec.count) throw new Error('Backup message count is incorrect')
    const parsed = parseJson(line, decode.Message)
    if (!parsed.ok) throw new Error('Invalid backup message')
    if (parsed.value.media) throw new Error('Backup contains unsupported private data')
    rows.push(backupRow(parsed.value, spec.scope, ids))
  }
  if (rows.length !== spec.count) throw new Error('Backup message count is incorrect')
  return rows
}

export async function readBackup(file: Blob): Promise<BackupSource> {
  if (file.size > MAX_BYTES * 2) throw new Error('Backup is too large')
  const read = blobReader(file)
  const entries = await readZip(read, file.size)
  const byName = new Map(entries.map(entry => [entry.name, entry]))
  const manifestEntry = byName.get('manifest.json')
  if (!manifestEntry) throw new Error('Backup manifest is missing')
  if (manifestEntry.size > MAX_MANIFEST_BYTES) throw new Error('Backup manifest is too large')
  const manifestBytes = await readEntry(read, manifestEntry)
  const parsed = parseJson(
    new TextDecoder('utf-8', { fatal: true }).decode(manifestBytes),
    manifestSchema
  )
  if (!parsed.ok) throw new Error('Backup manifest is invalid')
  const manifest = parsed.value
  if (new Set(manifest.scopes.map(s => s.scope)).size !== manifest.scopes.length)
    throw new Error('Duplicate backup conversation')
  if (entries.length !== manifest.scopes.length + 1)
    throw new Error('Backup files do not match the manifest')
  checkBackupSize(
    manifest.scopes.length,
    manifest.scopes.reduce((sum, spec) => sum + spec.count, 0)
  )
  if (entries.reduce((sum, e) => sum + e.size, 0) - manifestEntry.size > MAX_BYTES)
    throw new Error('Backup is too large')
  const scopes: BackupSource['scopes'] = []
  for (const spec of manifest.scopes) {
    const name = `scopes/${spec.scope.replace(':', '-')}.jsonl`
    const entry = byName.get(name)
    if (!entry) throw new Error(`Backup data is missing for ${spec.scope}`)
    const bytes = await readEntry(read, entry)
    if ((await checksum(bytes)) !== spec.sha256)
      throw new Error(`Backup checksum failed for ${spec.scope}`)
    scopes.push({ ...spec, rows: parseRows(bytes, spec) })
  }
  return {
    origin: manifest.origin,
    instance: manifest.instance,
    username: manifest.username,
    exportedAt: manifest.exported_at * 1000,
    scopes,
  }
}
