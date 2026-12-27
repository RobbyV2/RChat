import { readDocument, safeKey } from '../packages/value'
import { packageVersion } from '../packages/version'
import {
  arr,
  bool,
  exactObject,
  int,
  issueText,
  lazy,
  lit,
  num,
  obj,
  str,
  union,
  type Schema,
} from '../schema'
import { testRule } from './builder_rules'
import type { AppDefinition, Collection, Field } from './installed'
import { validatePages, type ViewPage } from './ui/validate'

export const DEFINITION_BYTES = 2 * 1024 * 1024
export const fieldTypes = [
  'text',
  'markdown',
  'number',
  'bool',
  'time',
  'choice',
  'user',
  'role',
  'ref',
  'doc',
]
export const docKinds = ['text', 'rich', 'sheet', 'slides', 'scene']
export const layouts = ['table', 'board', 'calendar', 'form', 'chart']

const reserved = new Set([
  'id',
  'author',
  'created',
  'updated',
  'version',
  'me',
  'now',
  'record',
  'old',
  'it',
  'args',
  'route',
  'true',
  'false',
  'null',
  'in',
])
const key = str().refine(
  s => /^[a-z][a-z0-9_]{0,39}$/.test(s) && safeKey(s),
  'a lowercase name starting with a letter, up to 40 letters, digits or underscores'
)
const label = str({ min: 1, max: 160 }).refine(s => !!s.trim(), 'a visible label')
const displayName = str({ min: 1, max: 80 }).refine(
  name =>
    name.trim() === name &&
    [...name].length <= 40 &&
    !/[\p{Cc}\p{Cf}\p{Co}\p{Cn}\p{Default_Ignorable_Code_Point}\u2800]/u.test(name) &&
    !/(?:\b(rchat|system|official|staff|security|admin|administrator|moderator)\b|^(support|everyone|here)$)/i.test(
      name.normalize('NFKC')
    ),
  'a non-reserved, visible name of 1 to 40 characters'
)
const rule = str().refine(
  s => testRule(s) !== undefined,
  'a permission using true, false, author == me, me.admin, me.owner or me.role("name")'
)
const unique = (items: string[]) => new Set(items).size === items.length
const number = num({ min: Number.MIN_SAFE_INTEGER, max: Number.MAX_SAFE_INTEGER })
const field: Schema<Field> = exactObject(
  obj({
    name: key.refine(k => !reserved.has(k), 'a non-reserved field name'),
    label: label.optional(),
    type: str().refine(
      t => fieldTypes.includes(t) || t === 'list' || t === 'object',
      'a supported field type'
    ),
    required: bool.optional(),
    min: number.optional(),
    max: number.optional(),
    default: union(str(), number, bool).optional(),
    multiple: bool.optional(),
    choices: arr(str({ min: 1, max: 256 }), { max: 1024 })
      .refine(unique, 'distinct choices')
      .optional(),
    ref: union(key, arr(key, { max: 64 })).optional(),
    fields: arr(
      lazy(() => field),
      { max: 128 }
    ).optional(),
    of: lazy(() => field).optional(),
    doc: exactObject(
      obj({
        kind: str().refine(k => docKinds.includes(k), 'a supported document kind'),
        max_kib: int({ min: 1, max: 262144 }).optional(),
      })
    ).optional(),
  })
)
const fields = arr(field, { max: 128 })
const targets = arr(key, { max: 129 }).refine(
  names => !!names.length && unique(names),
  'one or more distinct fields'
)
const appLimits = exactObject(
  obj({
    record_kib: int({ min: 1, max: 1024 }).optional(),
    records: int({ min: 1, max: 100_000_000 }).optional(),
    text_mib: int({ min: 1, max: 1024 }).optional(),
  })
)
const events = arr(union(lit('create'), lit('update')), { max: 2 }).refine(
  items => items.length > 0 && unique(items),
  'one or two different events'
)
const keep = union(
  exactObject(obj({ keep: lit('all') })),
  exactObject(obj({ keep: lit('newest'), n: int({ min: 1, max: 100_000_000 }) })),
  exactObject(
    obj({
      keep: lit('for'),
      days: int({ min: 0, max: 36500 }).optional(),
      hours: int({ min: 0, max: 876000 }).optional(),
    })
  ).refine(k => !!k.days || !!k.hours, 'a positive age'),
  exactObject(
    obj({ keep: lit('until_done'), field: key, after_days: int({ min: 0, max: 36500 }).optional() })
  )
)
const emit = union(
  exactObject(obj({ on: events, action: key })),
  exactObject(obj({ on: events, link: key }))
)
const send = exactObject(obj({ collection: key, fields: targets }))
const accept = exactObject(obj({ collection: key, fields: targets, into: key }))
const contract = exactObject(
  obj({ name: key, sends: arr(send, { max: 64 }), accepts: arr(accept, { max: 64 }) })
)
const action = exactObject(
  obj({
    name: key,
    label: str({ min: 1, max: 80 }),
    scope: union(lit('app'), lit('record')),
    collection: key.optional(),
    args: arr(field, { max: 16 }),
    rule,
    authority: lit('invoker'),
    reads: lit('member').optional(),
    code: exactObject(
      obj({
        lang: lit('wasm'),
        src: str({ min: 1, max: 87382 }).refine(
          s => /^[A-Za-z0-9_-]+$/.test(s),
          'base64url WebAssembly'
        ),
        export: str({ min: 1, max: 64 }).optional(),
      })
    ),
    fuel: int({ min: 1, max: 1_000_000 }).optional(),
    confirm: bool.optional(),
    creates: arr(key, { max: 64 }).optional(),
    mutate: arr(union(lit('update'), lit('delete')), { max: 2 }).optional(),
    on: events.optional(),
  })
)
const pluginRequirement = exactObject(
  obj({
    id: str().refine(s => /^[a-z][a-z0-9-]{1,39}$/.test(s) && safeKey(s), 'a plugin ID'),
    reason: str({ min: 1, max: 512 }).refine(
      s => !!s.trim() && !/\p{Cc}/u.test(s),
      'a clear reason'
    ),
    version: str({ min: 1, max: 256 }).refine(
      s =>
        /^(0|[1-9]\d*)(?:\.(0|[1-9]\d*))?\.x$/.test(s.trim()) ||
        s
          .split(',')
          .every(part => !!packageVersion(part.trim().replace(/^(?:>=|<=|>|<|=|\^|~)\s*/, ''))),
      'a plugin version or range'
    ),
    optional: bool.optional(),
    repo: str({ max: 2048 }).optional(),
  })
)
const collection = exactObject(
  obj({
    name: key,
    label: label.optional(),
    title: key.optional(),
    fields,
    see: rule,
    create: rule,
    delete: rule,
    update: arr(
      exactObject(
        obj({
          fields: union(lit('*'), targets),
          rule,
          message: str({ max: 4096 }).optional(),
        })
      ),
      { max: 128 }
    ),
    see_fields: arr(exactObject(obj({ fields: targets, rule })), { max: 128 }).optional(),
    prune: keep.optional(),
    limits: appLimits.optional(),
    emits: arr(emit, { max: 128 }).optional(),
    thread: exactObject(
      obj({ reply: union(lit('true'), lit('me.admin'), lit('author == me'), lit('false')) })
    ).optional(),
    search: arr(key, { max: 128 }).refine(unique, 'distinct search fields').optional(),
    indexes: arr(
      exactObject(
        obj({
          name: key,
          keys: arr(str(), { max: 3 }).refine(
            k => k.length > 0 && unique(k.map(v => v.replace(/^-/, ''))),
            'one to three distinct index keys'
          ),
          unique: bool.optional(),
        })
      ),
      { max: 16 }
    ).optional(),
  })
)

// An installed record page can only select fields and display preferences.
// No event handlers, network resources or arbitrary component props cross this boundary.
const view = exactObject(
  obj({
    c: str().refine(c => c === 'plugin' || layouts.includes(c), 'a supported workspace view'),
    collection: key.optional(),
    surface: str()
      .refine(s => /^[a-z][a-z0-9_.-]{0,63}$/.test(s) && safeKey(s), 'a plugin service name')
      .optional(),
    label: label.optional(),
    fields: targets.optional(),
    submit: label.optional(),
    column_field: key.optional(),
    item: exactObject(obj({ c: lit('text'), text: str({ max: 4096 }) })).optional(),
    columns: arr(
      exactObject(
        obj({
          field: key,
          label: label.optional(),
          phone: union(lit('title'), lit('subtitle'), lit('meta'), lit('hide')).optional(),
        })
      ),
      { max: 128 }
    ).optional(),
    start: key.optional(),
    end: key.optional(),
    title: key.optional(),
    x: key.optional(),
    y: arr(key, { max: 128 }).optional(),
    kind: union(
      lit('bar'),
      lit('line'),
      lit('area'),
      lit('scatter'),
      lit('pie'),
      lit('heatmap')
    ).optional(),
  })
)
const definition = exactObject(
  obj({
    format: lit(1),
    id: str().refine(
      s => /^[a-z][a-z0-9-]{1,39}$/.test(s) && safeKey(s),
      'a lowercase app ID of 2 to 40 letters, digits or hyphens'
    ),
    version: str({ max: 64 }).refine(
      s => !s.includes('+') && packageVersion(s)?.pre.length === 0,
      'a version like 1.0.0'
    ),
    name: displayName,
    description: str({ max: 4096 }).optional(),
    author: exactObject(obj({ name: displayName })),
    collections: arr(collection, { max: 64 }),
    pages: arr(exactObject(obj({ route: str(), title: label, view })), { max: 64 }),
    actions: arr(action, { max: 16 }).optional(),
    requires: exactObject(obj({ plugin: pluginRequirement.optional() })).optional(),
    limits: appLimits.optional(),
    links: arr(contract, { max: 32 }).optional(),
    privileges: arr(exactObject(obj({ name: key, label: label.optional() })), {
      max: 32,
    }).optional(),
    roles: arr(
      exactObject(
        obj({
          name: str().refine(
            v => /^[a-zA-Z][a-zA-Z0-9_]{0,39}$/.test(v) && safeKey(v),
            'a role name'
          ),
          label,
          bind: union(lit('owner'), lit('admins'), lit('everyone'), lit('none')).optional(),
        })
      ),
      { max: 32 }
    ).optional(),
    signals: arr(exactObject(obj({ name: key, fields, send: rule, receive: rule })), {
      max: 64,
    }).optional(),
  })
)

function validateFields(
  path: string,
  fields: Field[],
  app: AppDefinition,
  signal = false,
  depth = 0
) {
  if (depth > 16) throw new Error(path + ' nests fields too deeply.')
  if (!unique(fields.map(f => f.name))) throw new Error(path + ' needs unique field names.')
  for (const f of fields) {
    const at = path + '.' + f.name
    if (signal && ['user', 'ref', 'doc'].includes(f.type))
      throw new Error(at + ' cannot be sent in a signal.')
    if ((f.type === 'object') !== !!f.fields || (f.type === 'list') !== !!f.of)
      throw new Error(at + ' needs fields for objects or an item schema for lists.')
    if (f.fields) validateFields(at, f.fields, app, signal, depth + 1)
    if (f.of) validateFields(at, [f.of], app, signal, depth + 1)
    const refs = typeof f.ref === 'string' ? [f.ref] : f.ref
    if (
      (f.type === 'ref') !== !!refs ||
      (refs && (!refs.length || refs.some(ref => !app.collections.some(c => c.name === ref))))
    )
      throw new Error(at + ' needs a reference to an existing collection.')
    if (f.type === 'role' && !app.roles?.length)
      throw new Error(at + ' needs an app role. Add one under Rules.')
    if (f.type === 'choice' ? !f.choices?.length : f.choices || f.multiple !== undefined)
      throw new Error(at + ' needs choices only for a choice field.')
    if ((f.type === 'doc') !== !!f.doc)
      throw new Error(at + ' needs a document kind only for documents.')
    if ((f.min ?? -Infinity) > (f.max ?? Infinity))
      throw new Error(at + ' has a minimum above its maximum.')
    for (const n of [f.min, f.max]) {
      if (n === undefined || f.type === 'number') continue
      const cap =
        f.type === 'choice' && f.multiple
          ? 1024
          : ['text', 'markdown', 'list'].includes(f.type)
            ? 1048576
            : -1
      if (
        !Number.isSafeInteger(n) ||
        (f.type === 'time' ? Math.abs(n) > 8640000000000000 : n < 0 || n > cap)
      )
        throw new Error(at + ' has a limit outside the range of its field type.')
    }
    const d = f.default
    if (d === undefined) continue
    if (depth) throw new Error(at + ' cannot have a nested default.')
    if (f.type === 'bool' && typeof d === 'boolean') continue
    if (f.type === 'role' && app.roles?.some(r => r.name === d)) continue
    if (f.type === 'choice' && !f.multiple && typeof d === 'string' && f.choices?.includes(d))
      continue
    const within = (n: number) => n >= (f.min ?? -Infinity) && n <= (f.max ?? Infinity)
    if (
      typeof d === 'number' &&
      within(d) &&
      (f.type === 'number' ||
        (f.type === 'time' && Number.isSafeInteger(d) && Math.abs(d) <= 8640000000000000))
    )
      continue
    if (
      ['text', 'markdown'].includes(f.type) &&
      typeof d === 'string' &&
      (!f.required || d) &&
      within([...d].length)
    )
      continue
    throw new Error(at + ' needs a default that fits this field.')
  }
}

export function searchableFields(c: Collection) {
  return c.fields.filter(
    f =>
      (['text', 'markdown'].includes(f.type) ||
        (f.type === 'doc' && ['text', 'rich'].includes(f.doc?.kind ?? ''))) &&
      !c.see_fields?.some(group => group.fields === '*' || group.fields.includes(f.name))
  )
}

function validateCollection(c: Collection, app: AppDefinition) {
  if (!c.fields.length) throw new Error(c.name + ' needs at least one field.')
  validateFields(c.name, c.fields, app)
  const searchable = new Set(searchableFields(c).map(f => f.name))
  if (c.search?.some(k => !searchable.has(k)))
    throw new Error(c.name + ' can only search unmasked text fields.')
  const names = new Set(c.fields.map(f => f.name))
  if (c.title && !names.has(c.title)) throw new Error(c.name + ' needs a valid title field.')
  for (const { fields } of c.update)
    if (fields !== '*' && fields.some(k => !names.has(k)))
      throw new Error(c.name + ' has an update rule for a missing field.')
  for (const { fields } of c.see_fields ?? [])
    if (fields === '*' || fields.some(k => k !== 'author' && !names.has(k)))
      throw new Error(c.name + ' has a visibility rule for a missing field.')
  if (!unique((c.indexes ?? []).map(i => i.name)))
    throw new Error(c.name + ' needs unique index names.')
  for (const index of c.indexes ?? []) {
    for (const raw of index.keys) {
      const key = raw.replace(/^-/, '')
      if (['id', 'author', 'created', 'updated', 'version'].includes(key)) continue
      const f = c.fields.find(f => f.name === key)
      if (
        !f ||
        f.multiple ||
        ['doc', 'markdown', 'list', 'object'].includes(f.type) ||
        (index.unique && f.type === 'text' && (f.max ?? Infinity) > 64)
      )
        throw new Error(
          c.name +
            '.' +
            index.name +
            ' needs an indexable field. Unique text keys need a limit of 64 or less.'
        )
    }
  }
}

function hasNullCharacter(value: unknown): boolean {
  if (typeof value === 'string') return value.includes('\0')
  if (!value || typeof value !== 'object') return false
  return Object.values(value).some(hasNullCharacter)
}

export function readAppDefinition(source: string): AppDefinition {
  if (
    source.length > DEFINITION_BYTES ||
    new TextEncoder().encode(source).length > DEFINITION_BYTES
  )
    throw new Error('Choose a definition up to 2 MiB.')
  const document = readDocument(source, DEFINITION_BYTES)
  if (!document || hasNullCharacter(document))
    throw new Error('Enter a JSON object with unique keys and valid values.')
  if (document.author && typeof document.author === 'object' && 'key' in document.author)
    throw new Error('Import the complete signed package from Templates.')
  const result = definition.parse(document)
  if (!result.ok)
    throw new Error(result.unknown ? 'Unsupported app feature.' : issueText(result.issue))
  const app = result.value
  if (!app.collections.length || !app.pages.length)
    throw new Error('Add at least one collection and one page.')
  if (!unique(app.collections.map(c => c.name)) || !unique(app.pages.map(p => p.route)))
    throw new Error('Choose unique collection names and page routes.')
  if (!unique((app.roles ?? []).map(r => r.name)) || !unique((app.signals ?? []).map(s => s.name)))
    throw new Error('Choose unique role and signal names.')
  if (!unique((app.privileges ?? []).map(p => p.name)))
    throw new Error('Choose unique record privilege names.')
  if (!unique((app.actions ?? []).map(a => a.name)) || !unique((app.links ?? []).map(a => a.name)))
    throw new Error('Choose unique action and link names.')
  const checkRoles = (rule: string) => {
    for (const [, name] of rule.matchAll(/me\.link\(\s*"([^"]+)"/g))
      if (!app.links?.some(p => p.name === name))
        throw new Error('Declare the link ' + name + ' before using it.')
    for (const [, name] of rule.matchAll(/me\.can\(\s*"([^"]+)"/g))
      if (!app.privileges?.some(p => p.name === name))
        throw new Error('Declare the record privilege ' + name + ' under Rules.')
    for (const [, name] of rule.matchAll(/me\.role\(\s*"([^"]+)"/g))
      if (!app.roles?.some(r => r.name === name))
        throw new Error('Declare the role ' + name + ' under Rules.')
  }
  for (const c of app.collections) {
    validateCollection(c, app)
    const policy = c.prune
    if (
      policy?.keep === 'until_done' &&
      (c.see !== 'true' ||
        !c.fields.some(f => f.name === policy.field && f.type === 'bool') ||
        c.see_fields?.some(m => m.fields.includes(policy.field)))
    )
      throw new Error('Use an unmasked yes-or-no field visible to everyone for retention.')
    for (const e of c.emits ?? []) {
      if ('link' in e && !app.links?.some(l => l.name === e.link))
        throw new Error('Unknown link on ' + c.name + '.')
      if ('action' in e && !app.actions?.some(a => a.name === e.action))
        throw new Error('Unknown action on ' + c.name + '.')
    }
    if (c.create.includes('me.can('))
      throw new Error('Creation rules cannot check an existing record privilege.')
    for (const rule of [
      c.see,
      c.create,
      c.delete,
      ...c.update.map(g => g.rule),
      ...(c.see_fields ?? []).map(g => g.rule),
    ])
      checkRoles(rule)
  }
  for (const s of app.signals ?? []) {
    validateFields(s.name, s.fields, app, true)
    for (const rule of [s.send, s.receive]) {
      if (rule.includes('me.can('))
        throw new Error('Signals cannot check an existing record privilege.')
      if (/\bauthor\s*[!=]=/.test(rule)) throw new Error('Signals have no record author.')
      checkRoles(rule)
    }
  }
  for (const a of app.actions ?? []) {
    checkRoles(a.rule)
    validateFields(a.name, a.args, app, true)
    if (a.scope === 'record' && !a.collection)
      throw new Error('Select the record collection for ' + a.name + '.')
    for (const name of [...(a.creates ?? []), ...(a.collection ? [a.collection] : [])])
      if (!app.collections.some(c => c.name === name))
        throw new Error('Unknown collection in ' + a.name + '.')
    if (a.rule.includes('me.can(') || /\bauthor\s*[!=]=/.test(a.rule))
      throw new Error('Action rules check only the member and arguments.')
  }
  const problems = validatePages(app.pages.filter(page => page.view.c !== 'plugin') as ViewPage[], {
    queries: [],
    actions: [],
    capabilities: [],
    plugin: false,
    rule: () => 'Unsupported condition',
  })
  if (problems.length) throw new Error(problems[0].where + ' — ' + problems[0].what)
  for (const { view: v, route } of app.pages) {
    if (v.c === 'plugin') {
      if (
        !app.requires?.plugin ||
        !v.surface ||
        Object.keys(v).some(k => !['c', 'surface', 'label'].includes(k))
      )
        throw new Error('A plugin page needs a declared plugin and service.')
      continue
    }
    if (v.surface) throw new Error('Only plugin pages can specify services.')
    const c = app.collections.find(c => c.name === v.collection)
    if (!c) throw new Error(route + ' needs an existing collection.')
    const refs = [
      v.column_field,
      v.start,
      v.end,
      v.title,
      v.x,
      ...(v.y ?? []),
      ...(v.fields ?? []),
      ...(v.columns ?? []).map(col => col.field),
    ]
    if (refs.some(k => k && !c.fields.some(f => f.name === k)))
      throw new Error(route + ' refers to a missing field.')
    if (
      v.c === 'board' &&
      !c.fields.some(f => f.type === 'choice' && !f.multiple && f.name === v.column_field)
    )
      throw new Error(route + ' needs a single-choice column field.')
    if (v.c === 'calendar' && !c.fields.some(f => f.type === 'time' && f.name === v.start))
      throw new Error(route + ' needs a time field.')
    if (
      v.c === 'chart' &&
      (!c.fields.some(
        f => f.name === v.x && ['choice', 'number', 'text', 'time', 'bool', 'role'].includes(f.type)
      ) ||
        v.y?.some(name => !c.fields.some(f => f.name === name && f.type === 'number')))
    )
      throw new Error(route + ' needs a chart category and numeric measures.')
  }
  return app
}
