import type { AppRecord } from './installed'
import { docKind } from './remote_protocol'

export function selectRemoteRecord(row: AppRecord) {
  const { id, collection, created_at } = row
  return { id, collection, created_at, fields: Object.keys(row.values), generation: 0 }
}

type Selection = ReturnType<typeof selectRemoteRecord>

export function currentRemoteRecord(records: AppRecord[], selected?: Selection) {
  if (!selected) return {}
  const row = records.find(
    r =>
      r.id === selected.id &&
      r.collection === selected.collection &&
      r.created_at === selected.created_at
  )
  if (!row) return {}
  // A missing field may be masked. Any previously visible value could be in the JSON draft.
  const lost = selected.fields.some(name => !Object.hasOwn(row.values, name))
  const fields = Object.keys(row.values)
  if (!lost && fields.length === selected.fields.length) return { row, selected }
  return {
    row,
    selected: { ...selected, fields, generation: selected.generation + Number(lost) },
  }
}

export type DocumentField = { name: string; kind: NonNullable<ReturnType<typeof docKind>> }

export function remoteDocuments(row: AppRecord, selected?: DocumentField) {
  const fields = Object.keys(row.values).flatMap<DocumentField>(name => {
    const kind = docKind(row.values[name])
    return kind ? [{ name, kind }] : []
  })
  const hidden =
    !!selected && !fields.some(f => f.name === selected.name && f.kind === selected.kind)
  return { fields, hidden }
}
