import { ask, ops, sendTo } from '../asks'
import type { AccountSession } from '../client/session'
import { Refused, conflict, unavailable } from '../refusal'
import { readAppDefinition } from './builder'
import { exportFile, fileLimit, type DataSet, type ExchangeFormat } from './exchange_file'
import {
  checkCount,
  invalid,
  MAX_FILE,
  MAX_UPLOAD,
  validRecordId,
  type ImportRow,
} from './exchange_rows'
import type { InstalledApp } from './installed'
import { recordViewer } from './record_tools'
import { destinationMember, transformFields } from './exchange_members'

export interface CheckedImport {
  count: number
  apply: () => Promise<number>
}

const changed = () =>
  new Refused(conflict('The app or its access changed. Reopen the app and try again.'))

function checkedDefinition(value: unknown) {
  try {
    return JSON.stringify(readAppDefinition(JSON.stringify(value)))
  } catch {
    throw changed()
  }
}

// Bound to one mounted panel, account session and installation revision. Check
// after every await as well: a transport can still answer after cancellation.
export function exchangeClient(
  account: AccountSession,
  app: InstalledApp,
  stop: AbortSignal,
  visible: () => boolean
) {
  const session = account.lifetime.sessionMark()
  const signal = AbortSignal.any([stop, session])
  const currentViewer = () => recordViewer(account.store.getState(), app, account.time.now())
  const viewer = currentViewer()
  const { id, revision, definition, server, dm, can_manage } = app
  const origin = account.conn.origin
  const path = { app: id }
  let generation = 0
  const guard = () => {
    if (
      signal.aborted ||
      account.lifetime.sessionMark() !== session ||
      !viewer ||
      currentViewer() !== viewer ||
      account.mode !== 'shown' ||
      !visible()
    )
      throw new Refused(unavailable('session', 'The app is no longer open in this session.'))
    if (
      app.state !== 'on' ||
      app.id !== id ||
      app.server !== server ||
      app.dm !== dm ||
      app.can_manage !== can_manage ||
      account.conn.origin !== origin ||
      app.revision !== revision
    )
      throw changed()
  }

  async function download(format: ExchangeFormat, collection?: string) {
    guard()
    if (format === 'full' && (!can_manage || collection !== undefined))
      invalid(
        'Only a manager can transfer the definition and all visible collections.',
        'collection'
      )
    const selected = definition.collections.filter(
      c => collection === undefined || c.name === collection
    )
    if (!selected.length || (selected.length !== 1 && format !== 'rchat-app' && format !== 'full'))
      invalid('Choose one collection for JSON or CSV.', 'collection')
    const expected = checkedDefinition(definition)
    const encoder = new TextEncoder()
    const sets: DataSet[] = []
    const seen = new Set<string>()
    let size = 0
    for (const c of selected) {
      const data: DataSet = { collection: c, records: [] }
      const cursors = new Set<string>()
      let cursor: string | undefined
      for (;;) {
        guard()
        const page = await sendTo(
          account,
          ask.call(ops.app_export, {
            path,
            query: { collection: c.name, limit: 100, ...(cursor && { cursor }) },
            signal,
          })
        )
        guard()
        if (page.revision !== revision || checkedDefinition(page.definition) !== expected)
          throw changed()
        if (page.records.length > 100)
          invalid('The server returned an oversized data page.', 'records')
        for (const record of page.records) {
          if (
            record.collection !== c.name ||
            !validRecordId(record.id) ||
            seen.has(record.id) ||
            Object.keys(record.values).some(k => !c.fields.some(f => f.name === k))
          )
            throw changed()
          seen.add(record.id)
          // No locally cached fields, default reconstruction or authorship metadata.
          const row = {
            id: record.id,
            collection: c.name,
            author: '',
            version: 1,
            created_at: 0,
            updated_at: 0,
            values: record.values,
          }
          size += encoder.encode(JSON.stringify(row)).length
          if (size > MAX_FILE) fileLimit()
          data.records.push(row)
        }
        if (!page.more) break
        const next: unknown = page.cursor
        if (
          typeof next !== 'string' ||
          !next ||
          next.length > 4096 ||
          cursors.has(next) ||
          cursors.size >= 10000
        )
          invalid('The export did not advance. Reopen the app to try again.', 'cursor')
        cursors.add(next)
        cursor = next
      }
      sets.push(data)
    }
    guard()
    return exportFile(definition, sets, format, account.time.now(), origin)
  }

  async function preview(input: ImportRow[], linkedAddress?: string): Promise<CheckedImport> {
    guard()
    const request = ++generation
    checkCount(input.length)
    const member = destinationMember(viewer, origin)
    if (linkedAddress !== undefined && member?.address !== linkedAddress) throw changed()
    // Snapshot the exact names, values and CIDs before contacting the instance.
    // A later file or column change cannot substitute rows into this approval.
    const rows = structuredClone(
      input.map(({ collection, cid, values }) => ({ collection, cid, values }))
    )
    for (const row of rows) {
      const c = definition.collections.find(c => c.name === row.collection)
      if (!c) invalid('Check the destination collection.', 'collection')
      transformFields(c.fields, row.values, (field, value) => {
        if (
          field.type === 'user' &&
          (!member || member.address !== linkedAddress || value !== member.username)
        )
          invalid('Only an explicitly matched destination account can be used.', field.name)
        if (field.type === 'role') invalid('Do not transfer role assignments.', field.name)
        return value
      })
    }
    const check = () => {
      guard()
      if (request !== generation) throw changed()
    }
    const send = async (dry_run: boolean) => {
      check()
      const body = { revision, rows: structuredClone(rows), dry_run }
      if (new TextEncoder().encode(JSON.stringify(body)).length > MAX_UPLOAD)
        invalid('Import up to 2 MiB of mapped data in a single transaction.', 'rows')
      const result = await sendTo(
        account,
        ask.call(ops.app_import, { path, body, signal, timeoutMs: 30000 })
      )
      check()
      if (
        result.dry_run !== dry_run ||
        result.imported !== rows.length ||
        (dry_run && Object.keys(result.ids).length !== 0)
      )
        throw new Refused(
          conflict('Unexpected import result. Refresh records before trying again.')
        )
      return result.imported
    }
    const count = await send(true)
    let applied = false
    return {
      count,
      async apply() {
        if (applied) throw new Refused(conflict('Check the file again before importing.'))
        applied = true
        return send(false)
      },
    }
  }
  return { download, preview }
}
