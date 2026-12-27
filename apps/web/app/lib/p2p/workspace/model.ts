import { isRecord } from '../../bytes'
import { choice, exactObject, int, lit, obj, str, union } from '../../schema'
import { isEventId } from '../content'
import { isShortId } from '../state'

// These names and format number select fixed, public definitions on every peer.
// Never accept arbitrary definitions, read rules or extra fields on this path.
export type Template = 'board' | 'poll'
export const stages = ['To do', 'Doing', 'Done'] as const
export const votes = ['Yes', 'No', 'Abstain'] as const
export const MAX_OPS = 1024
export const MAX_RECORDS = 200
export const MAX_BYTES = 8192
export type Installation = { id: string; template: Template; ch: string }
export type Values = Record<string, string | number | null>
export interface WorkspaceRow {
  id: string
  author: string
  created: number
  updated: number
  version: number
  head: string
  revision: string
  values: Values
}

export type Change =
  | { op: 'install'; template: Template; ch: string }
  | { op: 'remove'; app: string }
  | { op: 'create'; app: string; values: Values }
  | { op: 'edit'; app: string; id: string; revision: string; values: Values }
  | { op: 'delete'; app: string; id: string; revision: string }

const key = str().refine(isShortId, 'a room key')
const item = exactObject(obj({ id: key, template: choice('board', 'poll'), ch: key }))

// null means a newer or malformed part. It must not become an empty workspace
// which a manager could then accidentally overwrite.
export function installations(settings: Record<string, unknown> | null): Installation[] | null {
  if (!settings || settings.parts === undefined) return []
  const parts = settings.parts
  if (!isRecord(parts)) return null
  const app = parts.app
  if (app === undefined) return []
  if (
    !isRecord(app) ||
    app.format !== 1 ||
    Object.keys(app).length !== 2 ||
    !Array.isArray(app.apps) ||
    app.apps.length > 2
  )
    return null
  const entries: Installation[] = []
  for (const value of app.apps) {
    const read = item.parse(value)
    if (!read.ok || entries.some(a => a.id === read.value.id || a.template === read.value.template))
      return null
    entries.push(read.value)
  }
  return entries
}

// Ordinary room commands rewrite the known settings. Preserve this bounded part
// without blindly re-signing unrelated extensions from other clients.
export function preserveApps(
  settings: Record<string, unknown> | null,
  next: Record<string, unknown>
) {
  const apps = installations(settings)
  return apps?.length ? { ...next, parts: { app: { format: 1, apps } } } : next
}

const text = (max: number) =>
  str().refine(
    s =>
      !!s.trim() &&
      s === s.normalize('NFC') &&
      s.isWellFormed() &&
      [...s].length <= max &&
      !s.includes('\0'),
    'nonempty text within the field limit'
  )
const title = text(160)
const stage = choice(...stages)
const details = union(text(4000), lit(null)).optional()
const due = union(int({ min: -8640000000000000, max: 8640000000000000 }), lit(null)).optional()
const board = exactObject(obj({ title, status: stage, details, due }))
const boardEdit = exactObject(
  obj({ title: title.optional(), status: stage.optional(), details, due })
)
const vote = choice(...votes)
const poll = exactObject(obj({ proposal: text(64), vote }))
// A vote stays bound to one proposal, even across concurrent updates.
const pollEdit = exactObject(obj({ vote }))

const ref = str().refine(isEventId, 'an event id')
const route = { ch: key, a: key }
const link = { v: int({ min: 2, max: MAX_OPS }), rec: ref, prev: ref }
const changeFor = (template: Template) =>
  union(
    exactObject(
      obj({ ...route, k: lit('w'), v: lit(1), values: template === 'board' ? board : poll })
    ),
    exactObject(
      obj({ ...route, ...link, k: lit('w'), values: template === 'board' ? boardEdit : pollEdit })
    ),
    exactObject(obj({ ...route, ...link, k: lit('d') }))
  )
const schemas = { board: changeFor('board'), poll: changeFor('poll') }
export function parseOp(app: Installation, raw: unknown) {
  const result = schemas[app.template].parse(raw)
  if (!result.ok) return null
  const op = result.value
  if (op.a !== app.id || op.ch !== app.ch || (op.k === 'w' && !Object.keys(op.values).length))
    return null
  return op
}

export interface WorkspaceEvent {
  id: string
  author: string
  ts: number
  body: unknown
}

type Stamp = Pick<WorkspaceEvent, 'id' | 'ts'>
const later = (a: Stamp, b: Stamp) => a.ts > b.ts || (a.ts === b.ts && a.id > b.id)

// Input is the admitted, visible subset of one room's signed app events. Process
// parents first, independently of delivery order. The original signer owns every
// descendant. Missing, cross-record, cross-author and skipped parents never count.
export function project(app: Installation, events: WorkspaceEvent[]) {
  const writes = events
    .flatMap(event => {
      const op = parseOp(app, event.body)
      return op ? [{ ...event, op }] : []
    })
    .sort((a, b) => a.op.v - b.op.v || a.ts - b.ts || (a.id < b.id ? -1 : 1))
  const rows = new Map<string, WorkspaceRow>()
  const stamps = new Map<string, Map<string, Stamp>>()
  const known = new Map<string, { root: string; v: number; ts: number }>()
  const deleted = new Set<string>()
  for (const event of writes) {
    const { op, author, ts, id } = event
    if (known.has(id)) continue
    const root = 'rec' in op ? op.rec : id
    if ('prev' in op) {
      const parent = known.get(op.prev)
      if (
        !parent ||
        parent.root !== root ||
        parent.v + 1 !== op.v ||
        ts < parent.ts ||
        rows.get(root)?.author !== author
      )
        continue
    } else {
      rows.set(root, {
        id,
        author,
        created: ts,
        updated: ts,
        version: 1,
        head: id,
        revision: '',
        values: {},
      })
      stamps.set(root, new Map())
    }
    if (op.k === 'd') {
      deleted.add(root)
      continue
    }
    known.set(id, { root, v: op.v, ts })
    const row = rows.get(root)!
    const fields = stamps.get(root)!
    if (op.v > row.version || later(event, { id: row.head, ts: known.get(row.head)!.ts })) {
      row.head = id
      row.version = op.v
    }
    row.updated = Math.max(row.updated, ts)
    for (const [name, value] of Object.entries(op.values)) {
      const then = fields.get(name)
      if (then && !later(event, then)) continue
      fields.set(name, event)
      if (value == null) delete row.values[name]
      else row.values[name] = value
    }
  }
  const accepted: WorkspaceRow[] = []
  const unique = new Set<string>()
  // A signed delete dominates outstanding edits. Concurrent votes for the same
  // proposal and member keep the lower creating op id.
  for (const id of [...rows.keys()].sort()) {
    if (deleted.has(id)) continue
    const row = rows.get(id)!
    if (app.template === 'poll') {
      const key = JSON.stringify([row.author, row.values.proposal])
      if (unique.has(key)) continue
      unique.add(key)
    }
    const fields = stamps.get(id)!
    row.revision = JSON.stringify([
      row.head,
      ...[...fields.keys()].sort().map(k => fields.get(k)!.id),
    ])
    accepted.push(row)
  }
  return accepted.sort((a, b) => b.created - a.created || (a.id < b.id ? -1 : 1))
}
