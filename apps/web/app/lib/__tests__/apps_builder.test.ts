import { expect, test } from 'bun:test'
import { readAppDefinition } from '../apps/builder'
import { editCollection, reviewUpdate, updateDraft } from '../apps/builder_edit'
import { testRule } from '../apps/builder_rules'
import { readTemplate, templateFile, templateShare } from '../apps/portable'
import { viewHints } from '../apps/records'
import { appTemplates } from '../apps/templates'
import { b64u, utf8 } from '../p2p/canonical'
import { digestHex } from '../sha256'
import { deflateSync } from 'node:zlib'
import { archive } from './helpers/plugin_package'

const board = appTemplates[0]
const cards = board.collections[0]

test('every example passes the editor and round-trips deterministic files and share strings', async () => {
  expect(appTemplates.map(a => a.name).sort()).toEqual([
    'Board',
    'Classroom',
    'Forms',
    'Forum',
    'Office',
    'Poll',
    'Sheet',
  ])
  for (const app of appTemplates) {
    expect(readAppDefinition(JSON.stringify(app))).toEqual(app)
    const file = await templateFile(app)
    expect(await file.arrayBuffer()).toEqual(await (await templateFile(app)).arrayBuffer())
    expect(await readTemplate(file)).toEqual(app)
    expect(await readTemplate(await templateShare(app))).toEqual(app)
  }
})

test('schema edits keep bound fields, page names and permission groups together', () => {
  const renamed = editCollection(
    board,
    0,
    {
      ...cards,
      name: 'tasks',
      label: 'Tasks',
      fields: cards.fields.map(f => (f.name === 'status' ? { ...f, name: 'stage' } : f)),
      update: [{ rule: 'author == me', fields: ['status'] }],
      see_fields: [{ rule: 'me.admin', fields: ['status', 'author'] }],
    },
    { from: 'status', to: 'stage' }
  )
  expect(renamed.pages[0]).toMatchObject({
    route: '/tasks',
    title: 'Tasks',
    view: { collection: 'tasks', column_field: 'stage' },
  })
  const tasks = renamed.collections[0]
  expect(tasks.update[0].fields).toEqual(['stage'])
  expect(tasks.see_fields?.[0].fields).toEqual(['stage', 'author'])
  expect(readAppDefinition(JSON.stringify(renamed))).toEqual(renamed)
  expect(cards.fields[1].name).toBe('status')
})

test('rule tester checks the entire expression with precedence and bounded nesting', () => {
  const member = { author: true, owner: false, admin: false, roles: ['helper'] }
  expect(testRule('me.admin || author == me && me.role("helper")', member)).toBe(true)
  expect(testRule('(me.owner || author != me) && !me.admin', member)).toBe(false)
  for (const s of [
    '',
    'true || anything()',
    'false &&',
    'me.role("helper") extra',
    '!'.repeat(40) + 'false',
  ])
    expect(testRule(s, member)).toBeUndefined()
})

test('reject unsafe JSON, invalid references, untrusted identities and executable content', () => {
  const source = JSON.stringify(board)
  for (const bad of [
    source.replace('"format":1', '"format":1,"format":1'),
    source.replace('"format":1', '"format":1,"__proto__":true'),
    source.replace('"column_field":"status"', '"column_field":"missing"'),
    source.replace('"name":"status"', '"name":"author"'),
    source.replace('"name":"status"', '"name":"title"'),
    source.replace('"c":"board"', '"c":"frame"'),
    source.replace('"c":"board"', '"c":"board","on":{"action":"write"}'),
    JSON.stringify({ ...board, author: { name: 'Examples', key: 'bogus' } }),
    JSON.stringify({ ...board, actions: [{ code: 'alert(1)' }] }),
    JSON.stringify({ ...board, name: 'Official app' }),
    JSON.stringify({
      ...board,
      collections: [{ ...cards, see_fields: [{ rule: 'false', fields: ['missing'] }] }],
    }),
  ])
    expect(() => readAppDefinition(bad)).toThrow()
})

test('file integrity and template-only restrictions apply to both import paths', async () => {
  const data = utf8(JSON.stringify(board))
  const metadata = {
    format: 1,
    kind: 'template',
    app: board.id,
    version: board.version,
    created: 1,
    files: { 'app.json': digestHex(data) },
  }
  function zip(properties = {}, extra: [string, Uint8Array][] = [], body = data) {
    return archive(
      [
        ['app.json', body],
        ['manifest.json', utf8(JSON.stringify({ ...metadata, ...properties }))],
        ...extra,
      ],
      true
    )
  }
  expect(await readTemplate(new Blob([zip().slice()]))).toEqual(board)
  for (const bytes of [
    zip({ app: 'different' }),
    zip({ version: '2.0.0' }),
    zip({ kind: 'full' }),
    zip({ needs: ['app_frame'] }),
    zip({}, [], utf8(JSON.stringify({ ...board, name: 'Altered' }))),
    zip({}, [['SIGNATURE', utf8('untrusted')]]),
    zip({}, [['worker.js', utf8('code')]]),
    zip({}, [['APP.json', data]]),
  ]) {
    await expect(readTemplate(new Blob([bytes.slice()]))).rejects.toThrow()
    await expect(readTemplate('rchat-app:1:' + b64u(deflateSync(bytes)))).rejects.toThrow()
  }
  await expect(readTemplate('rchat-app:1:' + 'a'.repeat(24000))).rejects.toThrow()
  await expect(
    readTemplate('rchat-app:1:' + b64u(deflateSync(new Uint8Array(2_200_000))))
  ).rejects.toThrow()
})

test('updates protect stored data and call out rule changes', () => {
  const next = updateDraft(board)
  expect(reviewUpdate(board, next)).toEqual([])
  expect(() => reviewUpdate(board, board)).toThrow()
  expect(() => reviewUpdate(board, { ...next, collections: [] })).toThrow()
  expect(() =>
    reviewUpdate(
      board,
      editCollection(next, 0, {
        ...cards,
        fields: cards.fields.slice(1),
      })
    )
  ).toThrow()
  expect(reviewUpdate(board, editCollection(next, 0, { ...cards, delete: 'true' }))[0]).toContain(
    'author == me'
  )
})

test('roles, search fields and masks must agree with the schema', () => {
  const app = {
    ...board,
    roles: [{ name: 'Teacher', label: 'Teacher' }],
    collections: [
      {
        ...cards,
        search: ['title'],
        see_fields: [{ fields: ['details'], rule: 'me.role("Teacher")' }],
      },
    ],
  }
  expect(readAppDefinition(JSON.stringify(app))).toEqual(app)
  expect(() => readAppDefinition(JSON.stringify({ ...app, roles: [] }))).toThrow('Teacher')
  expect(() =>
    readAppDefinition(
      JSON.stringify({
        ...app,
        collections: [{ ...app.collections[0], search: ['details'] }],
      })
    )
  ).toThrow('unmasked')
  expect(() => reviewUpdate(app, updateDraft({ ...app, collections: [cards] }))).toThrow(
    'visibility'
  )
  expect(() => reviewUpdate(app, updateDraft({ ...app, roles: [] }))).toThrow('Teacher')
  expect(() =>
    reviewUpdate(app, updateDraft({ ...app, roles: [{ ...app.roles[0], bind: 'everyone' }] }))
  ).toThrow('role bindings')
  expect(() => reviewUpdate(board, updateDraft(app))).toThrow('visibility')
  expect(reviewUpdate(app, updateDraft(structuredClone(app)))).toEqual([])
  expect(testRule('!author == me')).toBeUndefined()
  expect(testRule('!(author == me)')).toBe(true)
})

test('references and unique indexes survive renames and reject missing or incompatible targets', () => {
  const classroom = appTemplates.find(a => a.id === 'classroom')!
  const edited = editCollection(classroom, 1, { ...classroom.collections[1], name: 'homework' })
  expect(edited.collections[2].fields[0].ref).toBe('homework')
  expect(readAppDefinition(JSON.stringify(edited))).toEqual(edited)
  expect(() =>
    readAppDefinition(
      JSON.stringify({
        ...edited,
        collections: edited.collections.slice(1),
      })
    )
  ).toThrow('existing collection')
  const updated = updateDraft(classroom)
  const changed = editCollection(updated, 2, { ...updated.collections[2], indexes: [] })
  expect(() => reviewUpdate(classroom, changed)).toThrow('uniqueness')
  const poll = appTemplates.find(a => a.id === 'poll')!
  expect(poll.collections[0].indexes?.[0]).toMatchObject({
    keys: ['author', 'proposal'],
    unique: true,
  })
})

test('an empty selection cannot silently turn into permission for every field', () => {
  const edited = editCollection(board, 0, { ...cards, update: [{ fields: [], rule: 'true' }] })
  expect(edited.collections[0].update).toEqual([{ fields: [], rule: 'true' }])
  expect(() => readAppDefinition(JSON.stringify(edited))).toThrow()
})

test('server supported list and object schemas are preserved in JSON and portable drafts', async () => {
  const app = {
    ...board,
    collections: [
      {
        ...cards,
        fields: [
          ...cards.fields,
          {
            name: 'notes',
            type: 'list',
            max: 5,
            of: { name: 'note', type: 'object', fields: [{ name: 'comment', type: 'text' }] },
          },
        ],
      },
    ],
  }
  expect(await readTemplate(await templateFile(app))).toEqual(app)
  const bad = JSON.stringify(app).replace(
    '"comment","type":"text"',
    '"comment","type":"text","default":"no"'
  )
  expect(() => readAppDefinition(bad)).toThrow('nested')
  const removed = readAppDefinition(
    JSON.stringify(app).replace('"comment","type":"text"', '"other","type":"text"')
  )
  expect(() => reviewUpdate(app, updateDraft(removed))).toThrow('notes.note.comment')
})

test('the installed records UI recognizes each template page and Office document type', () => {
  for (const app of appTemplates) {
    for (const c of app.collections) {
      const page = app.pages.find(p => p.view.collection === c.name)!
      const hints = viewHints(app, c)
      expect(page.view.c).toBe(hints.view!)
      if (hints.view === 'board') expect(hints.board).toBe('status')
      if (hints.view === 'calendar') expect(hints.start).toBe('due')
      if (hints.view === 'form') expect(hints.submit).toBe('Submit')
      if (hints.view === 'chart') expect(hints.x).toBe('vote')
    }
  }
  const office = appTemplates.find(app => app.id === 'office')!
  const kinds = office.collections.map(c => {
    const field = c.fields.find(f => f.name === 'content')!
    expect(field.type).toBe('doc')
    return field.doc?.kind
  })
  expect(kinds).toEqual(['rich', 'sheet', 'slides'])
})

test('sharing checks only declared privileges on an existing record and labels thread access', () => {
  const see = 'author == me || me.can("view", record.id)'
  const definition = {
    ...board,
    privileges: [{ name: 'view', label: 'Invited reader' }],
    collections: [{ ...cards, see, thread: { reply: 'me.admin' } }],
  }
  const member = { author: false, owner: false, admin: false, roles: [] }
  expect(testRule(see, member)).toBe(false)
  expect(testRule(see, { ...member, privileges: ['view'] })).toBe(true)
  expect(testRule('me.can("view", id)', { ...member, privileges: ['view'] })).toBe(true)
  expect(testRule('me.can("view", other)')).toBeUndefined()
  expect(testRule(Array(9).fill('me.can("view")').join(' || '))).toBeUndefined()
  expect(readAppDefinition(JSON.stringify(definition))).toEqual(definition)
  expect(() => readAppDefinition(JSON.stringify({ ...definition, privileges: [] }))).toThrow(
    'Declare the record privilege'
  )
  expect(() =>
    readAppDefinition(JSON.stringify({ ...definition, collections: [{ ...cards, create: see }] }))
  ).toThrow('Creation rules')
  expect(() =>
    readAppDefinition(
      JSON.stringify({ ...definition, collections: [{ ...cards, thread: { reply: 'me.owner' } }] })
    )
  ).toThrow()
})
