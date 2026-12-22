import type { Message } from '../types'
import type { Scope } from './copy_layout'
import { anything, parseJson } from '../schema'
import { ZipWriter, blobReader, entryChunks, readZip } from './zip'

const KIND = 'rchat-offline-backup'
const VERSION = 1
const MAX_SCOPES = 1000
const MAX_ROWS = 250_000
const MAX_BYTES = 256 * 1024 * 1024

export interface BackupScope {
  scope: Scope
  server: string | null
  label?: string
  sensitive?: boolean
  count: number
  sha256: string
}

export interface BackupManifest {
  v: 1
  kind: typeof KIND
  origin: string
  instance: string
  username: string
  exported_at: number
  scopes: BackupScope[]
}

export interface BackupSource {
  origin: string
  instance: string
  username: string
  exportedAt: number
  scopes: Array<BackupScope & { rows: Message[] }>
}

const encode = (value: unknown) => new TextEncoder().encode(JSON.stringify(value) + '\n')
const hex = (bytes: ArrayBuffer) =>
  [...new Uint8Array(bytes)].map(x => x.toString(16).padStart(2, '0')).join('')

async function digest(rows: Message[]) {
  const bytes = new TextEncoder().encode(rows.map(row => JSON.stringify(row) + '\n').join(''))
  return { bytes, sha256: hex(await crypto.subtle.digest('SHA-256', bytes)) }
}

function validScope(scope: string): scope is Scope {
  return /^[cd]:[1-9]\d*$/.test(scope)
}

function validManifest(value: unknown): value is BackupManifest {
  if (!value || typeof value !== 'object') return false
  const m = value as Partial<BackupManifest>
  return (
    m.v === VERSION &&
    m.kind === KIND &&
    typeof m.origin === 'string' &&
    typeof m.instance === 'string' &&
    typeof m.username === 'string' &&
    Number.isSafeInteger(m.exported_at) &&
    Array.isArray(m.scopes) &&
    m.scopes.length <= MAX_SCOPES &&
    m.scopes.every(
      row =>
        !!row &&
        typeof row === 'object' &&
        validScope(row.scope) &&
        (row.server === null || typeof row.server === 'string') &&
        (row.label === undefined || typeof row.label === 'string') &&
        (row.sensitive === undefined || typeof row.sensitive === 'boolean') &&
        Number.isSafeInteger(row.count) &&
        row.count >= 0 &&
        typeof row.sha256 === 'string' &&
        /^[0-9a-f]{64}$/.test(row.sha256)
    )
  )
}

export async function writeBackup(
  write: (chunk: Uint8Array) => Promise<void> | void,
  source: BackupSource
) {
  if (!source.origin || !source.instance || !source.username)
    throw new Error('Invalid backup owner')
  if (source.scopes.length > MAX_SCOPES) throw new Error('Too many saved conversations')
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
  for (const scope of source.scopes) {
    if (!validScope(scope.scope) || scope.scope.startsWith('c:') !== !!scope.server)
      throw new Error('Invalid saved conversation')
    rows += scope.rows.length
    if (rows > MAX_ROWS) throw new Error('Backup contains too many messages')
    const result = await digest(scope.rows)
    bytes += result.bytes.length
    if (bytes > MAX_BYTES) throw new Error('Backup is too large')
    const safe = scope.scope.replace(':', '-')
    await zip.add(`scopes/${safe}.jsonl`, [result.bytes])
    manifest.scopes.push({
      scope: scope.scope,
      server: scope.server,
      ...(scope.label ? { label: scope.label } : {}),
      ...(scope.sensitive ? { sensitive: true } : {}),
      count: scope.rows.length,
      sha256: result.sha256,
    })
  }
  await zip.add('manifest.json', [encode(manifest)])
  return { bytes: await zip.finish(), rows, scopes: manifest.scopes.length }
}

function parseRows(bytes: Uint8Array) {
  const text = new TextDecoder('utf-8', { fatal: true }).decode(bytes)
  const rows: Message[] = []
  for (const line of text.split('\n')) {
    if (!line) continue
    const parsed = parseJson(line, anything)
    if (!parsed.ok) throw new Error('Invalid backup message')
    const value: unknown = parsed.value
    if (!value || typeof value !== 'object') throw new Error('Invalid backup message')
    rows.push(value as Message)
  }
  return rows
}

export async function readBackup(file: Blob): Promise<BackupSource> {
  if (file.size > MAX_BYTES * 2) throw new Error('Backup is too large')
  const read = blobReader(file)
  const entries = await readZip(read, file.size)
  const manifestEntry = entries.find(entry => entry.name === 'manifest.json')
  if (!manifestEntry) throw new Error('Backup manifest is missing')
  const manifestChunks: Uint8Array[] = []
  let manifestSize = 0
  for await (const chunk of entryChunks(read, manifestEntry)) {
    manifestChunks.push(chunk)
    manifestSize += chunk.length
  }
  const manifestBytes = new Uint8Array(manifestSize)
  let manifestAt = 0
  for (const chunk of manifestChunks) {
    manifestBytes.set(chunk, manifestAt)
    manifestAt += chunk.length
  }
  let manifest: unknown
  try {
    const parsed = parseJson(
      new TextDecoder('utf-8', { fatal: true }).decode(manifestBytes),
      anything
    )
    if (!parsed.ok) throw new Error('invalid manifest shape')
    manifest = parsed.value
  } catch {
    throw new Error('Backup manifest is invalid')
  }
  if (!validManifest(manifest)) throw new Error('Backup manifest is invalid')
  const byName = new Map(entries.map(entry => [entry.name, entry]))
  const scopes: BackupSource['scopes'] = []
  let total = 0
  for (const spec of manifest.scopes) {
    const name = `scopes/${spec.scope.replace(':', '-')}.jsonl`
    const entry = byName.get(name)
    if (!entry) throw new Error(`Backup data is missing for ${spec.scope}`)
    const chunks: Uint8Array[] = []
    let size = 0
    for await (const chunk of entryChunks(read, entry)) {
      size += chunk.length
      if (size > MAX_BYTES) throw new Error('Backup is too large')
      chunks.push(chunk)
    }
    const bytes = new Uint8Array(size)
    let at = 0
    for (const chunk of chunks) {
      bytes.set(chunk, at)
      at += chunk.length
    }
    const sum = hex(await crypto.subtle.digest('SHA-256', bytes))
    if (sum !== spec.sha256) throw new Error(`Backup checksum failed for ${spec.scope}`)
    const rows = parseRows(bytes)
    if (rows.length !== spec.count) throw new Error(`Backup count failed for ${spec.scope}`)
    total += rows.length
    if (total > MAX_ROWS) throw new Error('Backup contains too many messages')
    scopes.push({ ...spec, rows })
  }
  return {
    origin: manifest.origin,
    instance: manifest.instance,
    username: manifest.username,
    exportedAt: manifest.exported_at * 1000,
    scopes,
  }
}
