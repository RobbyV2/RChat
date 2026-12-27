import type { AppDefinition, Collection, Field } from './installed'
import {
  MAX_UPLOAD,
  defaultMapping,
  importRows,
  invalid,
  validRecordId,
  type ImportRow,
  type ImportSource,
} from './exchange_rows'
import { memberLabel, transformFields, type DestinationMember } from './exchange_members'

export const SKIP_COLLECTION = '-'

export interface FieldMap {
  source: string
  target: string
  columns: string[]
  fields: string[]
}

export interface FormerMember {
  row: number
  sourceId?: string
  collection: string
  field: string
  label: string
  status: 'Former member'
  keptAsText: boolean
}

export interface MigrationPlan {
  rows: ImportRow[]
  former: FormerMember[]
  matches: number
  linkedAddress?: string
  losses: string[]
  blocked: string[]
  audiences: { name: string; see: string; masks: Collection['see_fields'] }[]
}

export function mapCollection(
  source: ImportSource,
  name: string,
  columns: string[],
  target?: Collection
): FieldMap {
  const original = source.package?.source?.collections.find(c => c.name === name)
  const fields = target ? defaultMapping({ columns }, target) : columns.map(() => '?')
  if (original && target) {
    for (const [i, key] of columns.entries()) {
      const before = original.fields.find(f => f.name === key)
      const after = target.fields.find(f => f.name === fields[i])
      // A matching label alone cannot turn a member into ordinary public text.
      if (before?.type !== after?.type || before?.doc?.kind !== after?.doc?.kind) fields[i] = '?'
    }
  }
  return { source: name, target: target?.name ?? '', columns, fields }
}

export function fieldMaps(source: ImportSource, def: AppDefinition): FieldMap[] {
  const groups = new Map<string, Set<string>>()
  for (const row of source.rows) {
    const keys = groups.get(row.collection) ?? new Set(source.columns)
    for (const key of Object.keys(row.values)) keys.add(key)
    groups.set(row.collection, keys)
  }
  return Array.from(groups, ([name, keys]) =>
    mapCollection(
      source,
      name,
      [...keys],
      def.collections.find(c => c.name === name)
    )
  )
}

function compatibleType(before: Field, after: Field): boolean {
  if (
    before.type !== after.type ||
    before.doc?.kind !== after.doc?.kind ||
    !!before.multiple !== !!after.multiple
  )
    return false
  if (before.of) return !!after.of && compatibleType(before.of, after.of)
  return (before.fields ?? []).every(previous => {
    const next = after.fields?.find(f => f.name === previous.name)
    return !!next && compatibleType(previous, next)
  })
}

function limits(def: AppDefinition, c: Collection) {
  const smaller = (key: 'records' | 'record_kib' | 'text_mib') =>
    Math.min(c.limits?.[key] ?? Infinity, def.limits?.[key] ?? Infinity)
  return { records: smaller('records'), kib: smaller('record_kib'), text: smaller('text_mib') }
}

// A package describes possible sources only. It never replaces the installed
// schema, starts code, grants access, or supplies a verified destination user.
export function migrationPlan(
  source: ImportSource,
  maps: FieldMap[],
  def: AppDefinition,
  destination: DestinationMember | null,
  linkSelf: boolean,
  revision = 1
): MigrationPlan {
  const losses = new Set<string>()
  const blocked = new Set<string>()
  const former: FormerMember[] = []
  const archive = source.package
  const original = archive?.source
  const audiences: MigrationPlan['audiences'] = []
  if (original) {
    losses.add(
      'Only current, visible records are copied. The original app stays active. Authorship, saved versions, replies, marks and access grants do not transfer.'
    )
    if (original.version !== def.version)
      losses.add(
        'The source uses version ' +
          original.version +
          '. The destination keeps version ' +
          def.version +
          '.'
      )
    if (original.actions?.length || original.links?.length || original.signals?.length)
      losses.add('Source actions, links and live signals are not installed.')
    if (original.roles?.length || original.privileges?.length)
      losses.add('Source roles and privileges do not carry over.')
    if (original.requires?.plugin)
      losses.add('The source plugin is not installed by this transfer.')
  }
  if (archive?.grants) losses.add('The package includes grants. They are ignored.')
  if (archive?.from?.place === 'p2p')
    losses.add('Peer identities and encrypted access cannot move into this hosted app.')
  if (def.requires?.plugin)
    losses.add('The destination keeps its own plugin requirements. Check plugin access separately.')
  const bySource = new Map<
    string,
    { target: Collection; fields: Map<string, string>; original?: Collection }
  >()
  const skippedCollections = new Set<string>()
  for (const map of maps) {
    if (map.target === SKIP_COLLECTION && source.package) {
      const count = source.rows.filter(row => row.collection === map.source).length
      skippedCollections.add(map.source)
      losses.add(
        'Skipping ' + map.source + ' leaves out ' + count + (count === 1 ? ' record.' : ' records.')
      )
      continue
    }
    const c = def.collections.find(c => c.name === map.target)
    if (!c) invalid('Select a destination collection for each group.', 'collection')
    if (bySource.has(map.source) || [...bySource.values()].some(m => m.target === c))
      invalid('Choose a different destination for each collection.', 'collection')
    const assigned = map.fields.filter(Boolean)
    if (
      map.fields.length !== map.columns.length ||
      map.fields.includes('?') ||
      new Set(assigned).size !== assigned.length ||
      (map.columns.length && !assigned.length) ||
      assigned.some(k => !c.fields.some(f => f.name === k))
    )
      invalid(
        'Match each column to a distinct field or explicitly skip it. Keep at least one.',
        'columns'
      )
    const before = (original ?? (archive ? def : undefined))?.collections.find(
      b => b.name === map.source
    )
    bySource.set(map.source, {
      target: c,
      fields: new Map(map.columns.map((key, i) => [key, map.fields[i]])),
      original: before,
    })
    const skipped = map.columns.length - assigned.length
    if (skipped) losses.add(c.name + ' skips ' + skipped + ' source columns.')
    if (
      before &&
      (before.see !== c.see || JSON.stringify(before.see_fields) !== JSON.stringify(c.see_fields))
    )
      losses.add(
        'Read rules or hidden fields differ for ' +
          c.name +
          '. More people may see the copied values.'
      )
    if (c.prune && c.prune.keep !== 'all')
      losses.add(c.name + ' is subject to automatic removal under destination retention rules.')
    if (
      c.emits?.some(e => e.on.includes('create')) ||
      def.actions?.some(a => a.collection === c.name && a.on?.includes('create'))
    )
      losses.add(
        'Creating records in ' + c.name + ' can trigger destination actions or linked apps.'
      )
    if (c.create === 'false') blocked.add('This app does not allow new ' + c.name + ' records.')
    audiences.push({ name: c.name, see: c.see, masks: c.see_fields })
  }

  const included = source.rows.filter(row => !skippedCollections.has(row.collection))
  if (!included.length) invalid('Keep at least one collection with records.', 'collection')
  const renamed = included.map((row, index) => {
    const group = bySource.get(row.collection)
    if (!group) invalid('Check all collection mappings.', 'collection')
    const values: Record<string, unknown> = {}
    for (const [name, raw] of Object.entries(row.values)) {
      const key = group.fields.get(name)
      if (key === undefined) invalid('A field is missing from the mapping.', 'columns')
      if (!key || raw == null) continue
      const field = group.target.fields.find(f => f.name === key)!
      const before = group.original?.fields.find(f => f.name === name)
      if (
        name !== key &&
        group.original?.see_fields?.some(m => m.fields === '*' || m.fields.includes(name))
      )
        losses.add(
          'Field visibility rules do not follow renamed values in ' +
            group.target.name +
            '. Check who can see the new fields.'
        )
      if (before?.type === 'user' && field.type === 'text') {
        const label = memberLabel(raw)
        former.push({
          row: index + 1,
          sourceId: row.id,
          collection: group.target.name,
          field: key,
          label,
          status: 'Former member',
          keptAsText: true,
        })
        values[key] = 'Former member — ' + label
        continue
      }
      if (before && !compatibleType(before, field))
        invalid(
          'The field types differ for ' +
            group.target.name +
            '.' +
            key +
            '. Choose a compatible field or skip this column.',
          'columns'
        )
      values[key] = raw
    }
    return { ...row, collection: group.target.name, values }
  })
  const rows = importRows({ ...source, columns: [], rows: renamed }, [], def)
  const targetIds = new Map(rows.map(row => [row.cid, row.collection]))
  let matches = 0
  const encoder = new TextEncoder()
  for (const [i, row] of rows.entries()) {
    const c = def.collections.find(c => c.name === row.collection)!
    const limit = limits(def, c)
    row.values = transformFields(c.fields, row.values, (field, value, path) => {
      if (field.type === 'user') {
        const label = memberLabel(value)
        if (destination && label === destination.address && archive?.from?.place !== 'p2p') {
          matches++
          if (linkSelf) return destination.username
        }
        former.push({
          row: i + 1,
          sourceId: included[i].id,
          collection: c.name,
          field: path,
          label,
          status: 'Former member',
          keptAsText: false,
        })
        if (field.required)
          blocked.add(
            c.name +
              '.' +
              field.name +
              ' requires a verified member. Change its mapping or resolve the member before importing.'
          )
        return undefined
      }
      if (field.type === 'role') {
        losses.add('Role values from the source are omitted. Destination roles and defaults apply.')
        if (field.required && field.default === undefined)
          blocked.add(c.name + '.' + field.name + ' requires a destination role.')
        return undefined
      }
      if (field.type === 'choice') {
        const choices = field.multiple && Array.isArray(value) ? value : [value]
        if (choices.some(v => typeof v !== 'string' || !field.choices?.includes(v)))
          blocked.add(
            c.name + '.' + field.name + ' includes a choice unavailable in the destination.'
          )
      }
      if (
        field.type === 'doc' &&
        field.doc?.max_kib !== undefined &&
        encoder.encode(JSON.stringify(value)).length > field.doc.max_kib * 1024
      )
        blocked.add(c.name + '.' + field.name + ' exceeds the destination document limit.')
      if (field.type === 'ref') {
        const target = validRecordId(value) ? targetIds.get(value) : undefined
        const allowed = Array.isArray(field.ref) ? field.ref : [field.ref]
        if (!target && !original && !skippedCollections.size && validRecordId(value)) {
          losses.add(
            c.name +
              '.' +
              field.name +
              ' refers to existing destination records. The server will check your access to those IDs.'
          )
        } else if (!target || !allowed.includes(target))
          blocked.add(
            c.name +
              '.' +
              field.name +
              ' refers outside this batch or to the wrong collection. Include the referenced records or skip that field.'
          )
      }
      return value
    })
    for (const field of c.fields) {
      if (Object.hasOwn(row.values, field.name)) continue
      if (field.default !== undefined)
        losses.add('Missing values in ' + c.name + ' can receive destination defaults.')
      else if (
        field.required &&
        (!Object.hasOwn(renamed[i].values, field.name) ||
          (field.type !== 'user' && field.type !== 'role'))
      )
        blocked.add(
          'A required destination field has no value for some rows of ' +
            c.name +
            '.' +
            field.name +
            '.'
        )
    }
    if (Number.isFinite(limit.kib)) {
      const ordinary = Object.fromEntries(
        Object.entries(row.values).filter(
          ([k]) => !c.fields.some(f => f.name === k && f.type === 'doc')
        )
      )
      if (encoder.encode(JSON.stringify(ordinary)).length > limit.kib * 1024)
        blocked.add(
          'A ' + c.name + ' record exceeds the destination limit of ' + limit.kib + ' KiB.'
        )
    }
  }
  for (const { target: c } of bySource.values()) {
    const limit = limits(def, c)
    const count = rows.filter(r => r.collection === c.name).length
    if (count > limit.records)
      blocked.add(
        'The batch alone exceeds the ' + c.name + ' record limit (' + limit.records + ').'
      )
    if (c.prune?.keep === 'newest' && c.prune.n !== undefined && count > c.prune.n)
      losses.add(
        c.name +
          ' keeps only the newest ' +
          c.prune.n +
          ' records. Some imported records can be removed during pruning.'
      )
    if (Number.isFinite(limit.text))
      losses.add(
        c.name +
          ' has a destination text limit of ' +
          limit.text +
          ' MiB. The server will check remaining space.'
      )
  }
  if (encoder.encode(JSON.stringify({ revision, rows, dry_run: false })).length > MAX_UPLOAD)
    blocked.add('The mapped request exceeds 2 MiB. Split the file before importing.')
  if (former.some(m => !m.keptAsText)) {
    losses.add(
      'Unlinked members are omitted from account fields. Save the local former-member report to keep their original labels.'
    )
    if (archive)
      losses.add(
        'To keep a member label in the destination, map its member column to an unused text field.'
      )
  }
  if (former.some(m => m.keptAsText))
    losses.add('Former member labels mapped to text will be visible to readers of that text field.')
  if (matches && linkSelf)
    losses.add('The selected member references will point to your signed-in account.')
  return {
    rows,
    former,
    matches,
    linkedAddress: matches && linkSelf ? destination?.address : undefined,
    losses: [...losses],
    blocked: [...blocked],
    audiences,
  }
}
