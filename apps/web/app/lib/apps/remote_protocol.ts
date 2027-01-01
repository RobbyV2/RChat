import { decode } from '../api/gen'
import { readDocument, safeKey } from '../packages/value'
import {
  anything,
  arr,
  bool,
  exactObject,
  int,
  lit,
  obj,
  str,
  type Infer,
  type Schema,
} from '../schema'
import type { AppQuery, AppRecord, AppWrite } from './installed'
import { documentValue, type LiveValue } from './structured'

const positive = int({ min: 1 })
const named = str({ min: 1, max: 160 }).refine(
  s => !!s.trim() && !/[\p{Cc}\p{Cf}]/u.test(s),
  'visible name'
)
const opening = exactObject(
  obj({ id: positive, name: named, revision: positive, roles: arr(named, { max: 128 }) })
)
const signalList = exactObject(obj({ signals: arr(decode.AppSignal, { max: 256 }) }))
const receipt = exactObject(
  obj({ revision: positive, writes: int({ min: 0 }), result: anything, confirmed: bool })
)
const acknowledgement = exactObject(obj({ ok: lit(true) }))
export type Opened = Infer<typeof opening>
export type Receipt = Infer<typeof receipt>
export type Input = Record<string, unknown>
export type Method =
  'open' | 'page' | 'write' | 'run' | 'signal' | 'doc_state' | 'doc_edit' | 'subscribe'

export class InvalidReply extends Error {
  constructor() {
    super('The other instance returned an unexpected app response.')
  }
}

function decodeAs<T>(schema: Schema<T>, value: unknown): T {
  const result = schema.parse(value)
  if (!result.ok) throw new InvalidReply()
  return result.value
}

export function openReply(value: unknown, id: number) {
  const app = decodeAs(opening, value)
  if (app.id !== id) throw new InvalidReply()
  return app
}

export function nameOf(raw: string) {
  if (!/^[a-z][a-z0-9_]{0,39}$/.test(raw) || !safeKey(raw))
    throw new Error('Use the exact name supplied by the app owner.')
  return raw
}

export function remoteFields(source: string) {
  const parsed = readDocument(source.trim() || '{}', 1024 * 1024)
  if (!parsed) throw new Error('Enter a JSON object with unique field names.')
  for (const key of Object.keys(parsed)) nameOf(key)
  return parsed
}

export function copyRemoteField(value: unknown) {
  if (typeof value === 'number') return { type: 'number', text: String(value) }
  if (typeof value === 'boolean') return { type: String(value), text: '' }
  return { type: 'text', text: typeof value === 'string' ? value : '' }
}

export function remoteFieldValue(type: string, text: string) {
  switch (type) {
    case 'text':
      return text
    case 'number': {
      const n = Number(text)
      if (!text.trim() || !Number.isFinite(n) || Math.abs(n) > Number.MAX_SAFE_INTEGER)
        throw new Error('Enter a valid number.')
      return n
    }
    case 'clear':
      return null
    case 'true':
    case 'false':
      return type === 'true'
    default:
      throw new Error('Choose a value type.')
  }
}

function record(value: AppRecord, collection: string) {
  if (
    value.collection !== collection ||
    !value.id ||
    value.id.length > 192 ||
    value.version < 1 ||
    Object.keys(value.values).some(k => !safeKey(k))
  )
    throw new InvalidReply()
}

export function pageReply(value: unknown, query: AppQuery) {
  const page = decodeAs(decode.AppRecordPage, value)
  if (
    page.records.length > (query.limit ?? 50) ||
    new Set(page.records.map(r => r.id)).size !== page.records.length ||
    (page.more && (!page.cursor || page.cursor === query.cursor))
  )
    throw new InvalidReply()
  for (const row of page.records) record(row, query.collection)
  return page
}

export function writeReply(value: unknown, collection: string, write: AppWrite) {
  const result = decodeAs(decode.AppWritten, value)
  if (result.records.length > 1) throw new InvalidReply()
  for (const row of result.records) {
    record(row, collection)
    if (write.op === 'delete' || (write.op === 'update' && row.id !== write.id))
      throw new InvalidReply()
  }
  return result
}

export function actionReply(value: unknown, revision: number, confirmed: boolean) {
  const result = decodeAs(receipt, value)
  if (result.revision !== revision || result.confirmed !== confirmed) throw new InvalidReply()
  return result
}
export const signalsReply = (value: unknown) => decodeAs(signalList, value).signals
export const signalReply = (value: unknown) => decodeAs(acknowledgement, value)

export function documentReply(value: unknown) {
  const doc = decodeAs(decode.AppDocState, value)
  if (doc.version < 1) throw new InvalidReply()
  return doc
}

export function docKind(value: unknown) {
  if (typeof value === 'string') return 'text'
  for (const kind of ['sheet', 'slides', 'scene'] as const)
    if (documentValue(kind, value) !== null) return kind
  return null
}

export function documentBody(
  rec: string,
  field: string,
  kind: string,
  version: number,
  value: LiveValue,
  base?: string
) {
  const checked = documentValue(kind, value)
  if (!rec || checked === null || !Number.isSafeInteger(version) || version < 1)
    throw new Error('Reopen the current document before saving.')
  return { rec, field: nameOf(field), version, value: checked, ...(base && { base }) }
}
