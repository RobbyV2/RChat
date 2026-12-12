import { ready } from '../crypto/load'
import { classical, keyOk, verify } from '../crypto/sig'
import { concat, utf8 } from '../p2p/canonical'
import { canonicalData, readCanonical } from '../packages/value'
import { packageVersion } from '../packages/version'
import { anything, arr, base64, bool, int, obj, str, type Infer } from '../schema'
import { validSha256 } from '../sha256'
import { engineId } from './address'

export const ENGINE_LIMITS = {
  files: 400,
  total: 128 * 1024 * 1024,
  file: 48 * 1024 * 1024,
  index: 256 * 1024,
} as const

export const CORE_SHAPES = ['text@1', 'rich@1', 'sheet@1', 'slides@1'] as const
const isCore = (shape: string) => CORE_SHAPES.some(core => core === shape)
const unique = (values: readonly string[]) => new Set(values).size === values.length
const plain = (max: number) =>
  str({ min: 1, max }).refine(
    value => /^[\x20-\x7e]+$/.test(value) && value.trim() === value,
    'a plain label'
  )
const role = obj({ role: str({ min: 1, max: 32 }) })
const known = obj({
  kind: str({ min: 1, max: 41 }),
  shape: str({ min: 3, max: 45 }),
  label: plain(40),
  files: arr(
    str().refine(v => /^[a-z0-9]{1,8}$/.test(v), 'a file extension'),
    { max: 64 }
  ).optional(),
  text_roots: arr(
    str().refine(
      v => /^[A-Za-z0-9:_-]{1,40}(?:\/[A-Za-z0-9:_-]{1,40}){0,3}$/.test(v),
      'a text root'
    ),
    { max: 64 }
  ).optional(),
})

export const editorId = str().refine(engineId, 'an editor ID')
export const packageHash = str().refine(validSha256, 'a package hash')
export const editorVersion = str({ max: 96 }).refine(
  value => !value.includes('+') && !!packageVersion(value),
  'an editor version'
)
const needs = obj({ wasm: bool, workers: bool, offscreen_canvas: bool })
const row = obj({
  id: editorId,
  version: editorVersion,
  name: plain(40),
  on: bool,
  needs,
  provides: arr(anything, { max: 8 }),
  known_issues: arr(plain(120), { max: 3 }),
  package: obj({
    hash: packageHash,
    bytes: int({ min: 1, max: ENGINE_LIMITS.total }),
    files: int({ min: 1, max: ENGINE_LIMITS.files }),
  }),
})
const build = obj({
  id: editorId,
  version: editorVersion,
  hash: packageHash,
  shapes: arr(str({ min: 3, max: 45 }), { max: 8 }),
})
const signed = obj({
  release: editorVersion,
  builds: arr(build, { max: 128 }),
  sig: base64({ max: 64 }),
})

type Build = Infer<typeof build>
export type EngineNeeds = Infer<typeof needs>
export interface EngineDevice extends EngineNeeds {
  // Undefined means the device hasn't qualified for the frame policy.
  frame?: boolean
  policyServed?: boolean
}

export interface ListedEngine {
  readonly id: string
  readonly version: string
  readonly on: boolean
  readonly hash: string
  readonly files?: number
  readonly bytes?: number
  readonly needs: Readonly<EngineNeeds>
  readonly shapes: readonly string[]
}

function belongs(id: string, shape: string) {
  return (
    isCore(shape) ||
    (shape.startsWith(id + '.') &&
      /^[a-z][a-z0-9]{0,15}@[1-9][0-9]{0,2}$/.test(shape.slice(id.length + 1)))
  )
}

function shapesOf(id: string, entries: readonly unknown[]) {
  const shapes: string[] = []
  const kinds = new Set<string>()
  for (const entry of entries) {
    const parsed = role.parse(entry)
    if (!parsed.ok) return null
    const type = parsed.value.role
    if (type !== 'editor' && type !== 'format' && type !== 'viewer') continue
    const found = known.parse(entry)
    if (!found.ok) return null
    const { kind, shape, text_roots } = found.value
    if (
      kinds.has(kind) ||
      !belongs(id, shape) ||
      shape.split('@')[0] !== kind ||
      (type === 'editor') !== isCore(shape) ||
      (type === 'editor' && text_roots?.length) ||
      (type === 'viewer' && kind !== id + '.view')
    )
      return null
    kinds.add(kind)
    // A viewer is not an editor, even for a file with the same suffix.
    if (type !== 'viewer') shapes.push(shape)
  }
  return Object.freeze(shapes)
}

export function instanceEditors(value: unknown): readonly ListedEngine[] {
  if (!Array.isArray(value) || value.length > 128) return []
  const result: ListedEngine[] = []
  for (const raw of value) {
    const parsed = row.parse(raw)
    if (!parsed.ok || !parsed.value.provides.length) return []
    const { id, version, on, needs, package: pkg } = parsed.value
    const shapes = shapesOf(id, parsed.value.provides)
    if (!shapes || result.some(item => item.id === id)) return []
    result.push(Object.freeze({ id, version, on, ...pkg, needs: Object.freeze(needs), shapes }))
  }
  return Object.freeze(result)
}

// No release key or no signature means no editor may see a sealed document.
const releaseLists = new WeakSet<object>()
export interface ReleaseEditors {
  readonly builds: readonly Readonly<Omit<Build, 'shapes'> & { shapes: readonly string[] }>[]
}

export async function releaseEditors(
  bytes: Uint8Array,
  release: string,
  releaseKey: Uint8Array
): Promise<ReleaseEditors | null> {
  const list = readCanonical(bytes, signed, 128 * 1024)
  if (!list || list.release !== release || list.sig.length !== 64 || releaseKey.length !== 32)
    return null
  const { builds, sig } = list
  if (
    !unique(builds.map(b => b.id)) ||
    builds.some(
      b => !b.shapes.length || !unique(b.shapes) || b.shapes.some(shape => !belongs(b.id, shape))
    )
  )
    return null
  const key = classical(releaseKey)
  try {
    await ready()
    const payload = concat(utf8('rchat-engine-builds-v1\n'), canonicalData({ release, builds }))
    if (!keyOk(key) || !verify(key, payload, classical(sig)).ok) return null
  } catch {
    return null
  }
  const approved = Object.freeze({
    builds: Object.freeze(
      builds.map(b => Object.freeze({ ...b, shapes: Object.freeze(b.shapes) }))
    ),
  })
  releaseLists.add(approved)
  return approved
}

// The bundled upstream catalog supplies device needs and roles. An operator on a
// different account may supply matching bytes, never those decisions.
export function sealedEditors(
  release: ReleaseEditors | null,
  upstream: readonly ListedEngine[]
): readonly ListedEngine[] {
  if (!release || !releaseLists.has(release)) return []
  const result: ListedEngine[] = []
  for (const build of release.builds) {
    const editor = upstream.find(
      e => e.id === build.id && e.version === build.version && e.hash === build.hash
    )
    if (!editor) continue
    const shapes = Object.freeze(build.shapes.filter(s => editor.shapes.includes(s)))
    result.push(
      Object.freeze({
        ...build,
        shapes,
        bytes: editor.bytes,
        files: editor.files,
        needs: Object.freeze({ ...editor.needs }),
        on: true,
      })
    )
  }
  return Object.freeze(result)
}

export type Selection =
  | { state: 'core' }
  | { state: 'package'; editor: ListedEngine }
  | { state: 'file'; line: string; why?: string }

export interface EditorPreference {
  member?: string
  field?: string
}

export function selectEditor(
  shape: string,
  list: readonly ListedEngine[],
  device: EngineDevice,
  prefs: EditorPreference = {},
  sealed = false
): Selection {
  const core = isCore(shape)
  const matches = list.filter(e => e.shapes.includes(shape))
  const enabled = matches.filter(e => e.on)
  const blocked = (why: string): Selection =>
    core ? { state: 'core' } : { state: 'file', line: 'Not available on this device.', why }
  if (!enabled.length) {
    if (core) return { state: 'core' }
    if (sealed) return blocked('No build of this engine is listed for P2P in this release.')
    return {
      state: 'file',
      line: matches.length
        ? 'These documents are off on this site.'
        : 'Not available on this site.',
    }
  }
  if (!device.policyServed)
    return core
      ? { state: 'core' }
      : {
          state: 'file',
          line: 'Not available on this site.',
          why: "This site doesn't serve the editor's frame page with its policy.",
        }
  if (!device.frame) return blocked("Engines haven't passed their check on this device yet.")
  const missing = ({ needs }: ListedEngine) => {
    if (needs.wasm && !device.wasm) return 'WebAssembly'
    if (needs.workers && !device.workers) return 'workers'
    if (needs.offscreen_canvas && !device.offscreen_canvas) return 'offscreen canvas'
    return null
  }
  const choices = enabled.filter(e => !missing(e))
  if (!choices.length) return blocked(`This device can't run it (it needs ${missing(enabled[0])}).`)
  for (const id of [prefs.member, prefs.field]) {
    if (core && id === 'core') return { state: 'core' }
    const editor = choices.find(e => e.id === id)
    if (editor) return { state: 'package', editor }
  }
  return { state: 'package', editor: choices[0] }
}
