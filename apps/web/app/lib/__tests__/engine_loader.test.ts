import { expect, test } from 'bun:test'
import { editorAsset } from '../api/public'
import { flush, ManualTime } from '../clock'
import {
  ENGINE_LIMITS,
  instanceEditors,
  releaseEditors,
  sealedEditors,
  selectEditor,
} from '../engines/catalog'
import { loadEditor, type EditorLoader } from '../engines/loader'
import { b64u, concat, utf8 } from '../p2p/canonical'
import { publicOf, sign } from '../p2p/keys'
import { canonicalData } from '../packages/value'
import { digestHex } from '../sha256'

const device = {
  frame: true,
  policyServed: true,
  wasm: true,
  workers: true,
  offscreen_canvas: true,
}
const root = 'https://site.example/chat/api'
const version = '1.0.0'
const shape = 'office.book@1'
const id = 'office'
const script = utf8('inert')
const file = { type: 'text/javascript', sha256: digestHex(script), bytes: script.length }
const pack = (extra = {}) =>
  canonicalData({
    format: 1,
    id,
    version,
    entry: 'start.js',
    workers: [],
    polyfills: [],
    files: { 'start.js': file },
    ...extra,
  })
const index = pack()
const hash = digestHex(index)
const row = {
  name: 'Office',
  id,
  version,
  on: true,
  needs: device,
  known_issues: [],
  provides: [
    { role: 'format', label: 'Books', kind: 'office.book', shape },
    { role: 'editor', label: 'Text', kind: 'text', shape: 'text@1' },
    { role: 'later' },
  ],
  package: { hash, files: 1, bytes: file.bytes },
}

function environment(bytes = index) {
  const clock = new ManualTime()
  const field = new AbortController()
  const cache = new Map<string, Blob>()
  const listing = { ...row, package: { ...row.package, hash: digestHex(bytes) } }
  const paths: string[] = []
  const site = { apiRoot: root, editors: () => [listing], refresh: async () => {} }
  const loader: EditorLoader = {
    clock,
    device,
    place: { kind: 'hosted', site },
    ended: new AbortController().signal,
    cache: {
      async get(key) {
        return cache.get(key) ?? null
      },
      async put(key, file) {
        cache.set(key, file)
      },
    },
    async request(request) {
      paths.push(request.url)
      return new Response((request.url.endsWith('package.json') ? bytes : script).slice())
    },
  }
  return { cache, paths, loader, clock, field, listing, site }
}

test('known kinds belong to the engine, keep exact shapes and respect core choices', () => {
  const on = instanceEditors([row])
  const off = instanceEditors([{ ...row, on: false }])
  expect(selectEditor(shape, on, device).state).toBe('package')
  expect(selectEditor(shape, off, device).state).toBe('file')
  expect(selectEditor('office.book@2', on, device).state).toBe('file')
  expect(selectEditor('text@1', off, device).state).toBe('core')
  expect(selectEditor('text@1', on, device, { member: 'core', field: id }).state).toBe('core')
  expect(selectEditor(shape, on, { ...device, frame: undefined }).state).toBe('file')
  expect(selectEditor('text@1', on, { ...device, policyServed: false }).state).toBe('core')
  expect(instanceEditors([row, row])).toHaveLength(0)
  expect(instanceEditors([{ ...row, id: 'another' }])).toHaveLength(0)
  expect(
    instanceEditors([{ ...row, provides: [{ ...row.provides[1], shape: 'text@2' }] }])
  ).toHaveLength(0)
})

test('public package requests cannot carry credentials, a referrer, a redirect or a source URL', async () => {
  const signal = new AbortController().signal
  for (const path of ['.', 'a/../b', 'a?x', '%2f', '//else', 'b\\a', 'x/#', '__proto__'])
    expect(() => editorAsset(root, id, hash, path, signal)).toThrow()
  const request = editorAsset(root, id, hash, 'font/a.woff', signal)
  await request.send(async (url, init) => {
    expect(url).toBe(`${root}/v1/apps/engines/${id}/${hash}/font/a.woff`)
    expect(init).toMatchObject({
      credentials: 'omit',
      method: 'GET',
      redirect: 'error',
      referrerPolicy: 'no-referrer',
    })
    expect(Object.keys(init?.headers ?? {})).toHaveLength(0)
    return new Response()
  })
})

test('an index is bounded and checked before any file request', async () => {
  const cases = [
    { id: 'other' },
    { workers: ['absent'] },
    { workers: ['start.js'] },
    { polyfills: ['fetch'] },
    { files: { 'start.js': { ...file, type: 'image/png' } } },
    { files: { 'start.js': file, 'unknown.bin': { ...file, type: 'application/unknown' } } },
    { files: { 'start.js': file, 'unlisted.js': file } },
    { files: { 'start.js': { ...file, bytes: file.bytes + 1 } } },
    { files: { 'start.js': file, '../../a': file } },
    { files: { 'start.js': { ...file, bytes: ENGINE_LIMITS.file + 1 } } },
    { files: { 'start.js': file, 'package.json': file } },
  ]
  for (const data of cases) {
    const { loader, field, paths } = environment(pack(data))
    expect((await loadEditor(loader, shape, field.signal)).state).toBe('file')
    expect(paths).toHaveLength(1)
  }
})

test('cache entries are rehashed and the live account alone decides what they may open', async () => {
  const { loader, field, paths, listing, cache } = environment()
  const first = await loadEditor(loader, shape, field.signal)
  if (first.state !== 'loaded') throw Error()
  expect(paths).toHaveLength(2)
  expect(first.files['start.js'].type.split(';')[0]).toBe('text/javascript')
  expect((await loadEditor(loader, shape, field.signal)).state).toBe('loaded')
  expect(paths).toHaveLength(2)
  cache.set('editor/' + file.sha256, new Blob(['wrong']))
  const next = await loadEditor(loader, shape, field.signal)
  if (next.state !== 'loaded') throw Error()
  expect(paths).toHaveLength(3)
  expect(await next.files['start.js'].text()).toBe('inert')
  listing.on = false
  expect(first.current()).toBe(false)
  expect((await loadEditor(loader, shape, field.signal)).state).toBe('file')
  expect(paths).toHaveLength(3)
  field.abort()
  expect((await loadEditor(loader, shape, field.signal)).state).toBe('closed')
})

test('only a 404 retries, rereading the listing before each backoff', async () => {
  const { loader, clock, site, field } = environment()
  const times: number[] = []
  site.refresh = async () => {
    times.push(clock.elapsed())
  }
  const job = loadEditor(
    {
      ...loader,
      request: async () => new Response(null, { status: 404 }),
    },
    shape,
    field.signal
  )
  for (const delay of [1000, 2000, 4000, 8000]) {
    await flush()
    clock.advance(delay)
  }
  expect((await job).state).toBe('file')
  expect(times).toEqual([0, 1000, 3000, 7000, 15_000])
  const wrong = await loadEditor(
    {
      ...loader,
      request: async () => new Response('wrong'),
    },
    shape,
    field.signal
  )
  expect(wrong.state).toBe('file')
  expect(times).toHaveLength(5)
})

test('a sealed field uses only a release-signed exact hash and shape, including on a cache hit', async () => {
  const { loader, field, paths } = environment()
  await loadEditor(loader, shape, field.signal)
  const upstream = instanceEditors([row])
  const seed = new Uint8Array(32).fill(9)
  const key = publicOf(seed)
  const release = '0.9.5'
  const builds = [{ id, hash, version, shapes: [shape] }]
  const bytes = concat(utf8('rchat-engine-builds-v1\n'), canonicalData({ release, builds }))
  const raw = canonicalData({ release, builds, sig: b64u(sign(seed, bytes)) })
  const list = await releaseEditors(raw, release, key)
  if (!list) throw Error()
  expect(await releaseEditors(raw, '0.9.6', key)).toBeNull()
  expect(await releaseEditors(raw, release, new Uint8Array(32))).toBeNull()
  expect(sealedEditors({ builds }, upstream)).toHaveLength(0)
  expect(sealedEditors(list, [{ ...upstream[0], hash: 'b'.repeat(64) }])).toHaveLength(0)
  expect(sealedEditors(list, upstream)[0].shapes).toEqual([shape])
  const place = { kind: 'p2p' as const, release: list, upstream, sites: [] }
  expect((await loadEditor({ ...loader, place }, shape, field.signal)).state).toBe('loaded')
  expect(
    (await loadEditor({ ...loader, place: { ...place, release: null } }, shape, field.signal)).state
  ).toBe('file')
  expect(paths).toHaveLength(2)
})
