import { compareVersion, packageVersion } from '../packages/version'
import type { AppDefinition, Collection, Field } from './installed'
import { collectionPage } from './templates'

// Rebind generated pages and field-level permissions as a new schema is edited.
// Removing a field also removes empty grants. Never turn an empty list into "*".
export function editCollection(
  app: AppDefinition,
  index: number,
  next: Collection,
  renamed?: { from: string; to: string }
): AppDefinition {
  const old = app.collections[index]
  const name = (s: string) => (renamed && s === renamed.from ? renamed.to : s)
  const removed = old.fields.length > next.fields.length
  const targets = (groups: Collection['update']) =>
    groups.flatMap(g => {
      if (g.fields === '*') return [g]
      const fields = g.fields
        .map(name)
        .filter(k => !removed || k === 'author' || next.fields.some(f => f.name === k))
      return removed && !fields.length ? [] : [{ ...g, fields }]
    })
  const collection = {
    ...next,
    update: targets(next.update),
    ...(next.see_fields && { see_fields: targets(next.see_fields) }),
    ...(next.title && { title: name(next.title) }),
    ...(next.search && {
      search: next.search.map(name).filter(k => !removed || next.fields.some(f => f.name === k)),
    }),
    ...(next.indexes && {
      indexes: next.indexes.map(i => ({
        ...i,
        keys: i.keys.map(k => (k.startsWith('-') ? '-' + name(k.slice(1)) : name(k))),
      })),
    }),
  }
  const pages = app.pages.map(p => {
    if (p.view.collection !== old.name) return p
    const generated = collectionPage(collection, p.view.c)
    const previous = collectionPage(old, p.view.c)
    const view: typeof p.view = { ...p.view, collection: next.name }
    if (view.label === previous.view.label) view.label = generated.view.label
    for (const key of ['column_field', 'start', 'title', 'x', 'item']) {
      if (JSON.stringify(view[key]) === JSON.stringify(previous.view[key]) && key in generated.view)
        view[key] = generated.view[key]
      else if (typeof view[key] === 'string') view[key] = name(view[key])
    }
    if (Array.isArray(view.fields)) view.fields = view.fields.map(name)
    if (Array.isArray(view.y)) view.y = view.y.map(name)
    if (Array.isArray(view.columns))
      view.columns = view.columns.map(col => ({ ...col, field: name(col.field) }))
    return {
      route: p.route === previous.route ? generated.route : p.route,
      title: p.title === previous.title ? generated.title : p.title,
      view,
    }
  })
  const collections: Collection[] = app.collections.map((c, i) => (i === index ? collection : c))
  if (next.name !== old.name) {
    const retarget = (ref: string) => (ref === old.name ? next.name : ref)
    for (const [i, c] of collections.entries()) {
      const fields = c.fields.map(f => {
        if (f.ref === undefined) return f
        return { ...f, ref: Array.isArray(f.ref) ? f.ref.map(retarget) : retarget(f.ref) }
      })
      collections[i] = { ...c, fields }
    }
  }
  return { ...app, pages, collections }
}

export function updateDraft(app: AppDefinition): AppDefinition {
  const version = packageVersion(app.version)
  return version
    ? { ...app, version: [version.major, version.minor, version.patch + 1].join('.') }
    : app
}

function reviewFields(path: string, previous: Field[], next: Field[]) {
  for (const field of previous) {
    const f = next.find(f => f.name === field.name)
    if (
      !f ||
      f.type !== field.type ||
      f.doc?.kind !== field.doc?.kind ||
      JSON.stringify(f.ref) !== JSON.stringify(field.ref) ||
      (f.doc?.max_kib ?? Infinity) < (field.doc?.max_kib ?? Infinity) ||
      !!f.multiple !== !!field.multiple ||
      f.default !== field.default ||
      (f.max ?? Infinity) < (field.max ?? Infinity) ||
      (f.min ?? -Infinity) > (field.min ?? -Infinity) ||
      field.choices?.some(choice => !f.choices?.includes(choice))
    )
      throw new Error(
        'Keep the schema for ' + path + '.' + field.name + '. Add a new field instead.'
      )
    if (field.fields) reviewFields(path + '.' + field.name, field.fields, f.fields ?? [])
    if (field.of) reviewFields(path + '.' + field.name, [field.of], f.of ? [f.of] : [])
  }
  for (const field of next) {
    const existing = previous.find(f => f.name === field.name)
    if (field.required && !existing?.required && field.default === undefined)
      throw new Error('Set a default for the required field ' + path + '.' + field.name + '.')
  }
}

export function reviewUpdate(before: AppDefinition, after: AppDefinition): string[] {
  if (before.id !== after.id) throw new Error('Keep the original app ID for updates.')
  const old = packageVersion(before.version)
  const next = packageVersion(after.version)
  if (!old || !next || compareVersion(next, old) <= 0)
    throw new Error('Choose a version newer than ' + before.version + '.')
  const changes: string[] = []
  let bindingsChanged = false
  for (const role of before.roles ?? []) {
    const nextRole = after.roles?.find(r => r.name === role.name)
    if (!nextRole) throw new Error('Keep the existing role ' + role.name + '.')
    if (role.bind !== nextRole.bind) bindingsChanged = true
  }
  for (const p of before.privileges ?? [])
    if (!after.privileges?.some(item => item.name === p.name))
      throw new Error('Keep the existing record privilege ' + p.name + '.')
  for (const previous of before.collections) {
    const c = after.collections.find(item => item.name === previous.name)
    if (!c) throw new Error('Keep the existing collection ' + previous.name + '.')
    // A rollback would expose newly masked fields under the old rules. The
    // server also preserves role bindings when these rules are in use.
    const masks = previous.see_fields ?? []
    if (JSON.stringify(masks) !== JSON.stringify(c.see_fields ?? []))
      throw new Error('Keep the existing visibility rules for ' + c.name + '.')
    if (bindingsChanged && masks.length)
      throw new Error('Keep existing role bindings while ' + c.name + ' has visibility rules.')
    for (const index of previous.indexes ?? []) {
      const match = c.indexes?.find(i => i.name === index.name)
      if (
        !match ||
        !!index.unique !== !!match.unique ||
        JSON.stringify(index.keys) !== JSON.stringify(match.keys)
      )
        throw new Error(
          'Keep the existing keys and uniqueness for ' + c.name + '.' + index.name + '.'
        )
    }
    reviewFields(c.name, previous.fields, c.fields)
    if (JSON.stringify(previous.prune) !== JSON.stringify(c.prune))
      throw new Error('Change retention in Storage after reviewing which records it would delete.')
    for (const key of [
      'see',
      'create',
      'delete',
      'update',
      'thread',
      'emits',
      'limits',
      'search',
      'indexes',
    ] as const) {
      if (JSON.stringify(previous[key] ?? []) !== JSON.stringify(c[key] ?? []))
        changes.push(
          c.name +
            '.' +
            key +
            ' — ' +
            JSON.stringify(previous[key] ?? []) +
            ' → ' +
            JSON.stringify(c[key] ?? [])
        )
    }
  }
  for (const key of ['roles', 'signals', 'privileges', 'links', 'requires', 'limits'] as const)
    if (JSON.stringify(before[key] ?? []) !== JSON.stringify(after[key] ?? []))
      changes.push(
        key + ' — ' + JSON.stringify(before[key] ?? []) + ' → ' + JSON.stringify(after[key] ?? [])
      )
  if (JSON.stringify(before.actions) !== JSON.stringify(after.actions))
    changes.push('Actions changed. Check the permissions and automatic actions before saving.')
  return changes
}
