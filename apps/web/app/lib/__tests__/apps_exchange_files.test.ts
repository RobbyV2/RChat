import { expect, test } from 'bun:test'
import { writePluginPackage } from '@rchat/plugin/package_writer'
import { exportFile, readExchange } from '../apps/exchange_file'
import { csvSource, defaultMapping, importRows, jsonSource, MAX_FILE } from '../apps/exchange_rows'
import type { AppRecord, Collection } from '../apps/installed'
import { exportPage } from '../apps/records'
import { appTemplates } from '../apps/templates'
import { readArchive } from '../packages/archive'
import { digestHex } from '../sha256'
import { Refused } from '../refusal'

function invalidData(read: () => unknown) {
  try {
    read()
  } catch (error) {
    expect(error instanceof Refused).toBe(true)
    return
  }
  throw new Error('Expected an invalid data refusal.')
}

const collection: Collection = {
  name: 'items',
  see: 'true',
  create: 'true',
  delete: 'false',
  update: [],
  fields: [
    { name: 'label', label: 'Item', type: 'text' },
    { name: 'price', type: 'number' },
    { name: 'published', type: 'bool' },
    { name: 'at', type: 'time' },
    { name: 'tags', type: 'choice', multiple: true, choices: ['a', 'b'] },
    { name: 'notes', type: 'object', fields: [{ name: 'body', type: 'text' }] },
    { name: 'extra', type: 'text', default: 'do not restore' },
  ],
  see_fields: [{ fields: ['extra'], rule: 'false' }],
}
const app = { ...appTemplates[0], collections: [collection] }
const record: AppRecord = {
  id: 'it_123',
  collection: collection.name,
  author: 'alice',
  created_at: 1,
  updated_at: 2,
  version: 7,
  values: {
    label: '=SUM(1,2)\r\n"Test"',
    price: -12.5,
    published: false,
    at: 1700000000000,
    tags: ['b'],
    notes: { body: 'one, two' },
  },
}
const samples = [{ collection, records: [record] }]
const converted = { cid: record.id, collection: collection.name, values: record.values }
const bytes = (s: string) => new TextEncoder().encode(s)
const read = (file: File) => readExchange(file, app, collection)

test('existing record JSON and CSV exports map fields and omit authority and missing defaults', async () => {
  for (const format of ['csv', 'json'] as const) {
    const text = exportPage(collection, [record], format)
    if (format === 'csv') {
      expect(text).toContain("'=SUM")
      expect(text).not.toContain('extra')
    }
    const source = await read(new File([text], 'rows.' + format))
    const mapping = defaultMapping(source, collection)
    expect(importRows(source, mapping, app)).toEqual([converted])
  }
})

test('manual mapping is explicit and typed, and blanks stay omitted', () => {
  const source = csvSource(
    '\uFEFFItem,Money,Internal,published,at\n"Line 1\nLine 2",3.4,skip,true,\n',
    collection
  )
  const defaults = defaultMapping(source, collection)
  expect(defaults).toEqual(['label', '?', '?', 'published', 'at'])
  invalidData(() => importRows(source, defaults, app))
  expect(() => importRows(source, ['label', 'label', '', 'published', 'at'], app)).toThrow()
  const rows = importRows(source, ['label', 'price', '', 'published', 'at'], app)
  expect(rows[0].values).toEqual({ label: 'Line 1\nLine 2', price: 3.4, published: true })
  for (const source of [
    'price\n1e309',
    'price\n  ',
    'published\nno',
    'at\n2.2',
    'tags\n{}',
    'notes\n[]',
  ]) {
    const input = csvSource(source, collection)
    invalidData(() => importRows(input, defaultMapping(input, collection), app))
  }
})

test('strict file boundaries reject bad JSON, duplicated keys, malformed CSV, and oversized files before reading', async () => {
  for (const source of [
    '[{"a":1,"a":2}]',
    '[{"__proto__":0}]',
    '[{"values":{},"op":"delete"}]',
    '[{"collection":"other","values":{"label":"x"}}]',
    '[{},]',
    '[]',
    '[{"a":1}]{}',
    '[{"a":1e999}]',
  ])
    invalidData(() => jsonSource(source, collection))
  for (const text of [
    'label,label\na,b',
    'label\n"unclosed',
    'label,price\nshort',
    'label\n1,2',
    '__proto__\nx',
    'label\n"a"oops',
    'label\na\0b',
  ])
    invalidData(() => csvSource(text, collection))
  const huge = {
    size: MAX_FILE + 1,
    name: 'big.csv',
    arrayBuffer() {
      throw new Error('should not read')
    },
  } as unknown as File
  await expect(read(huge)).rejects.toThrow('20 MiB')
  await expect(read(new File([new Uint8Array([255, 255])], 'bad.csv'))).rejects.toThrow('UTF-8')
  expect(() => csvSource('label\n' + 'a\n'.repeat(501), collection)).toThrow('500')
  expect(() =>
    jsonSource(JSON.stringify(Array.from({ length: 501 }, () => ({ label: 'a' }))), collection)
  ).toThrow('500')
  expect(csvSource('label\n' + 'a\n'.repeat(500), collection).rows).toHaveLength(500)
})

test('data packages are deterministic, hashed, data-only and round-trip visible rows', async () => {
  const { file, name } = exportFile(app, samples, 'rchat-app', 123)
  expect(name).toBe(app.id + '-items-data.rchat-app')
  expect(await file.arrayBuffer()).toEqual(
    await exportFile(app, samples, 'rchat-app', 123).file.arrayBuffer()
  )
  const files = await readArchive(new Uint8Array(await file.arrayBuffer()), {
    entries: 2,
    packed: MAX_FILE,
    unpacked: MAX_FILE,
    maxFile: () => MAX_FILE,
  })
  expect([...files.keys()]).toEqual(['data/items.jsonl', 'manifest.json'])
  const data = files.get('data/items.jsonl')!
  expect(new TextDecoder().decode(data)).not.toContain('alice')
  expect(new TextDecoder().decode(files.get('manifest.json'))).toContain(digestHex(data))
  const source = await read(new File([file], name))
  expect(importRows(source, [], app)).toEqual([converted])
})

test('data package verifies every hash and target before accepting data', async () => {
  const body = bytes(JSON.stringify(record))
  const manifest = {
    format: 1,
    kind: 'data',
    app: app.id,
    version: app.version,
    created: 1,
    files: { 'data/items.jsonl': digestHex(body) },
  }
  const zip = (changes = {}, extra: string[] = [], data: Uint8Array = body) =>
    new File(
      [
        writePluginPackage([
          { name: 'manifest.json', body: bytes(JSON.stringify({ ...manifest, ...changes })) },
          { name: 'data/items.jsonl', body: data },
          ...extra.map(name => ({ name, body: bytes('unexpected') })),
        ]),
      ],
      'bad.rchat-app'
    )
  for (const file of [
    zip({ version: '2.0.0' }),
    zip({ app: 'other' }),
    zip({ kind: 'full' }),
    zip({ kind: 'template' }),
    zip({ needs: ['privileged'] }),
    zip({ files: {} }),
    zip({}, [], bytes('{}')),
    zip({}, ['SIGNATURE']),
    zip({}, ['app.json']),
    zip({}, ['data/other.jsonl']),
    zip({}, ['../items.jsonl']),
    zip({}, ['grants.jsonl']),
  ])
    expect(
      await read(file).then(
        () => false,
        (error: unknown) => error instanceof Refused
      )
    ).toBe(true)
})

test('multi-collection packages preserve source IDs for server-side reference remapping', async () => {
  const classroom = appTemplates.find(a => a.id === 'classroom')!
  const [courses, assignments] = classroom.collections
  const classes = {
    collection: courses,
    records: [{ ...record, id: 'co_1', collection: 'courses', values: { title: 'Class' } }],
  }
  const work = {
    collection: assignments,
    records: [
      {
        ...record,
        id: 'as_1',
        collection: 'assignments',
        values: { title: 'Quiz', course: 'co_1' },
      },
    ],
  }
  const { file, name } = exportFile(classroom, [work, classes], 'rchat-app', 123)
  const source = await readExchange(new File([file], name), classroom, courses)
  const rows = importRows(source, [], classroom)
  expect(rows.find(r => r.collection === 'courses')?.cid).toBe('co_1')
  expect(rows.find(r => r.collection === 'assignments')?.values.course).toBe('co_1')
  expect(() =>
    importRows({ ...source, rows: [...source.rows, source.rows[0]] }, [], classroom)
  ).toThrow('repeated')
})

test('the CSV writer uses one header and a stable visible field set across page boundaries', async () => {
  const records = Array.from({ length: 101 }, (_, i) => ({
    ...record,
    id: 'it_' + i,
    values: { label: 'row ' + i, ...(i === 100 && { extra: 'visible here' }) },
  }))
  const output = exportFile(app, [{ collection, records }], 'csv', 1)
  const source = await read(new File([output.file], output.name))
  expect(source.rows.length).toBe(101)
  expect(source.columns).toContain('extra')
  expect(source.rows[0].values).toEqual({ label: 'row 0' })
  expect(source.rows[100].values).toEqual({ label: 'row 100', extra: 'visible here' })
})

test('JSON cannot supply a signed envelope, a forged operation, or a prototype-shaped source ID', () => {
  for (const value of [
    { values: {}, author: { key: 'fake' } },
    { values: {}, SIGNATURE: 'fake' },
    { values: {}, op: 'delete' },
    { values: {}, id: '__proto__' },
  ])
    invalidData(() => jsonSource(JSON.stringify(value), collection))
})

test('JSON array scanner preserves escaped commas and quotes, rejecting malformed tails', () => {
  const data = [{ label: 'a,"[]"}', notes: { body: 'a }, { b' } }, { label: '\\' }]
  const source = jsonSource(JSON.stringify(data), collection)
  expect(source.rows.map(r => r.values)).toEqual(data)
  for (const bad of ['[{},{}]true', '[{} {}]', '[{"label":"abc\\]', '[{},,{}]'])
    invalidData(() => jsonSource(bad, collection))
})
