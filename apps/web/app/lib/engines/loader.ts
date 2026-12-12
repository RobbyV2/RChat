import { editorAsset, type PublicRequest } from '../api/public'
import { readStart } from '../api/read_start'
import type { Time } from '../clock'
import { readCanonical } from '../packages/value'
import type { BlobStore } from '../platform/blobs'
import { arr, choice, exactObject, int, lit, obj, record, str } from '../schema'
import { digestHex, hashBlob } from '../sha256'
import { enginePath } from './address'
import {
  editorId,
  editorVersion,
  ENGINE_LIMITS,
  instanceEditors,
  packageHash,
  sealedEditors,
  selectEditor,
  type EditorPreference,
  type EngineDevice,
  type ListedEngine,
  type ReleaseEditors,
  type Selection,
} from './catalog'

const javascript = 'text/javascript'
const file = obj({
  type: choice(
    javascript,
    'application/wasm',
    'text/css',
    'font/woff2',
    'font/woff',
    'font/ttf',
    'font/otf',
    'image/png',
    'image/svg+xml',
    'application/json'
  ),
  bytes: int({ min: 0 }),
  sha256: packageHash,
})
const script = str().refine(enginePath, 'a package path')
const indexSchema = obj({
  format: lit(1),
  id: editorId,
  version: editorVersion,
  entry: script,
  workers: arr(script, { max: ENGINE_LIMITS.files }),
  polyfills: arr(lit('secure-context'), { max: 1 }),
  // Unknown enum values can be skipped in an ordinary server record. A
  // signed file list must keep every path, including non-entry assets.
  files: exactObject(record(file, { max: ENGINE_LIMITS.files })),
})

const delays = [1000, 2000, 4000, 8000]
const missing = Symbol('not on this copy')
const mismatch = Symbol('wrong bytes')
const oversize = Symbol('too large')
const unavailable = Symbol('no source')
const refused = (why: string) => ({
  state: 'file' as const,
  line: 'Not available on this device.',
  why,
})

function parseIndex(bytes: Uint8Array, editor: ListedEngine) {
  // Hash the complete original canonical bytes, including embedded engine.json
  // and fields this release does not interpret.
  const index = readCanonical(bytes, indexSchema, ENGINE_LIMITS.index)
  if (!index || index.id !== editor.id || index.version !== editor.version) throw mismatch
  const scripts = [index.entry, ...index.workers]
  if (
    new Set(scripts).size !== scripts.length ||
    scripts.some(path => index.files[path]?.type !== javascript)
  )
    throw mismatch
  const files = Object.entries(index.files)
  let size = 0
  for (const [name, entry] of files) {
    if (name === 'package.json' || !enginePath(name)) throw mismatch
    size += entry.bytes
    if (entry.bytes > ENGINE_LIMITS.file || size > ENGINE_LIMITS.total) throw oversize
  }
  if (
    !size ||
    (editor.files !== undefined && files.length !== editor.files) ||
    (editor.bytes !== undefined && size !== editor.bytes)
  )
    throw mismatch
  return index
}

// No member, account, document or field identifiers are inputs to a request.
export interface EditorSite {
  readonly apiRoot: string
  editors(): unknown
  refresh(signal: AbortSignal): Promise<void>
}

type Place =
  | { kind: 'hosted'; site: EditorSite }
  | {
      kind: 'p2p'
      release: ReleaseEditors | null
      upstream: readonly ListedEngine[]
      sites: readonly EditorSite[]
    }

export interface EditorLoader {
  readonly place: Place
  readonly device: EngineDevice
  readonly clock: Time
  readonly ended: AbortSignal
  readonly cache?: Pick<BlobStore, 'get' | 'put'>
  readonly request?: (request: PublicRequest) => Promise<Response>
}

export interface EditorFiles {
  readonly state: 'loaded'
  readonly entry: string
  readonly workers: readonly string[]
  readonly polyfills: readonly string[]
  readonly files: Readonly<Record<string, Blob>>
  readonly hash: string
  readonly id: string
  readonly shape: string
  readonly ended: AbortSignal
  current(): boolean
}

type Outcome = Exclude<Selection, { state: 'package' }> | EditorFiles | { state: 'closed' }

const sameBuild = (a: ListedEngine, b: ListedEngine) =>
  a.id === b.id && a.version === b.version && a.hash === b.hash

function source(place: Place, editor: ListedEngine) {
  if (place.kind === 'hosted') return place.site
  return place.sites.find(site =>
    instanceEditors(site.editors()).some(listed => listed.on && sameBuild(listed, editor))
  )
}

async function download(
  loader: EditorLoader,
  editor: ListedEngine,
  path: string,
  size: number,
  signal: AbortSignal
) {
  const site = source(loader.place, editor)
  if (!site) throw unavailable
  const request = editorAsset(site.apiRoot, editor.id, editor.hash, path, signal)
  const response = await (loader.request ? loader.request(request) : request.send())
  if (!response.body || response.status !== 200 || response.redirected) {
    await response.body?.cancel().catch(() => {})
    if (response.status === 404) throw missing
    throw unavailable
  }
  const result = await readStart(response.body, size)
  if (result.cut) throw oversize
  return result.bytes
}

async function cached(
  loader: EditorLoader,
  editor: ListedEngine,
  name: string,
  hash: string,
  size: number,
  signal: AbortSignal,
  current: () => boolean
): Promise<Blob> {
  const id = 'editor/' + hash
  const index = name === 'package.json'
  const fits = (n: number) => (index ? n <= size : n === size)
  if (!current()) throw unavailable
  if (loader.cache) {
    try {
      const hit = await loader.cache.get(id)
      if (hit && fits(hit.size) && (await hashBlob(hit)) === hash) return hit
    } catch {
      // The cache is optional, and no hit skips the hash check.
    }
  }
  if (!current()) throw unavailable
  const bytes = await download(loader, editor, name, size, signal)
  if (!fits(bytes.length) || digestHex(bytes) !== hash) throw mismatch
  const blob = new Blob([bytes.slice()])
  if (loader.cache && current()) {
    try {
      await loader.cache.put(id, blob, current)
    } catch {
      // A full cache does not prevent opening the file.
    }
  }
  return blob
}

function retry(clock: Time, ms: number, signal: AbortSignal) {
  return new Promise<void>(resolve => {
    if (signal.aborted) return resolve()
    const wake = () => {
      cancel()
      signal.removeEventListener('abort', wake)
      resolve()
    }
    const cancel = clock.after(ms, wake)
    signal.addEventListener('abort', wake, { once: true })
  })
}

// One call belongs to one live field. The field owns the signal, including
// account switches and access changes. A new listing can never inherit old bytes.
export async function loadEditor(
  loader: EditorLoader,
  shape: string,
  field: AbortSignal,
  preference: EditorPreference = {}
): Promise<Outcome> {
  const { place, device } = loader
  const signal = AbortSignal.any([field, loader.ended])
  const select = () =>
    selectEditor(
      shape,
      place.kind === 'hosted'
        ? instanceEditors(place.site.editors())
        : sealedEditors(place.release, place.upstream),
      device,
      preference,
      place.kind === 'p2p'
    )
  const failed = (): Outcome => {
    if (signal.aborted) return { state: 'closed' }
    if (!shape.includes('.')) return { state: 'core' }
    return { state: 'file', line: "It didn't load from this site. Try again." }
  }
  let changes = 0
  let tries = 0
  while (!signal.aborted && changes <= 3) {
    const choice = select()
    if (choice.state !== 'package') return choice
    const editor = choice.editor
    const current = () => {
      if (signal.aborted) return false
      const now = select()
      return now.state === 'package' && sameBuild(now.editor, editor)
    }
    try {
      const raw = await cached(
        loader,
        editor,
        'package.json',
        editor.hash,
        ENGINE_LIMITS.index,
        signal,
        current
      )
      const index = parseIndex(new Uint8Array(await raw.arrayBuffer()), editor)
      const files: Record<string, Blob> = Object.create(null)
      for (const [path, { bytes, sha256, type }] of Object.entries(index.files)) {
        const blob = await cached(loader, editor, path, sha256, bytes, signal, current)
        files[path] = blob.slice(0, blob.size, type)
      }
      if (!current()) {
        changes++
        continue
      }
      return Object.freeze({
        state: 'loaded',
        shape,
        hash: editor.hash,
        id: editor.id,
        entry: index.entry,
        workers: Object.freeze(index.workers),
        polyfills: Object.freeze(index.polyfills),
        files: Object.freeze(files),
        ended: signal,
        current,
      })
    } catch (error) {
      if (signal.aborted) return { state: 'closed' }
      if (error === missing) {
        try {
          await source(place, editor)?.refresh(signal)
        } catch {
          return failed()
        }
      }
      if (!current()) {
        changes++
        continue
      }
      if (error === missing && tries < delays.length) {
        await retry(loader.clock, delays[tries++], signal)
        continue
      }
      if (!shape.includes('.')) return { state: 'core' }
      if (error === oversize) return refused('Its files are larger than this device takes.')
      if (error === mismatch) return refused("Its files didn't match what the site listed.")
      if (error === unavailable && place.kind === 'p2p')
        return refused('Open these documents once in an account whose site has this engine.')
      return failed()
    }
  }
  return failed()
}
