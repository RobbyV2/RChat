import { writePluginPackage } from '@rchat/plugin/package_writer'
import { readStart } from '../api/read_start'
import { b64u, fromB64u } from '../p2p/canonical'
import { inflateBounded, readArchive, type ArchiveLimits } from '../packages/archive'
import { askHost } from '../packages/decision'
import { checkFiles, digestHex, type PackageSigner } from '../packages/signature'
import { canonicalData, readCanonical, readDocument } from '../packages/value'
import { arr, choice, exactObject, int, lit, obj, record, str } from '../schema'
import { conflict, invalidLine, Refused } from '../refusal'
import { validSha256 } from '../sha256'
import { DEFINITION_BYTES, readAppDefinition } from './builder'
import { reviewUpdate } from './builder_edit'
import type { AppDefinition } from './installed'
import { verifyAppSignature, type TemplateAdmission, type TemplateSelection } from './verified'

const prefix = 'rchat-app:1:'
const maxShare = 16 * 1024
const maxManifest = 16 * 1024
const archive: ArchiveLimits = {
  entries: 3,
  packed: 20 * 1024 * 1024,
  unpacked: DEFINITION_BYTES + maxManifest + 8192,
  maxFile(name) {
    if (name === 'app.json') return DEFINITION_BYTES
    if (name === 'manifest.json') return maxManifest
    if (name === 'SIGNATURE') return 8192
    return null
  },
}
const manifest = exactObject(
  obj({
    format: lit(1),
    kind: lit('template'),
    app: str(),
    version: str(),
    created: int({ min: 0 }),
    files: record(str().refine(validSha256, 'a file hash'), { max: 1 }),
    from: exactObject(
      obj({ engine: str({ min: 1, max: 64 }), place: choice('instance', 'p2p') })
    ).optional(),
    needs: arr(str(), { max: 0 }).optional(),
  })
)
const decoder = new TextDecoder('utf-8', { fatal: true, ignoreBOM: true })

function encode(definition: AppDefinition) {
  // Recheck the exact JSON being shared, even for exports from the installed-app menu.
  const app = readAppDefinition(JSON.stringify(definition))
  return new TextEncoder().encode(JSON.stringify(app))
}

export async function templateFile(definition: AppDefinition): Promise<Blob> {
  const body = encode(definition)
  // Drafts have no creation time or place of origin. Keep exports reproducible.
  const metadata = canonicalData({
    format: 1,
    kind: 'template',
    app: definition.id,
    version: definition.version,
    created: 0,
    files: { 'app.json': digestHex(body) },
    needs: [],
  })
  const bytes = writePluginPackage([
    { name: 'app.json', body },
    { name: 'manifest.json', body: metadata },
  ])
  return new Blob([bytes], { type: 'application/zip' })
}

export async function templateShare(definition: AppDefinition): Promise<string> {
  const stream = new Blob([encode(definition)])
    .stream()
    .pipeThrough(new CompressionStream('deflate'))
  const result = await readStart(stream, maxShare)
  if (result.cut) throw new Error('This template is too large for a share string. Export a file.')
  return prefix + b64u(result.bytes)
}

async function unpackShare(input: string) {
  try {
    if (!input.startsWith(prefix) || input.length > prefix.length + Math.ceil((maxShare * 4) / 3))
      throw new RangeError()
    const compressed = fromB64u(input.slice(prefix.length))
    if (!compressed.length || compressed.length > maxShare) throw new RangeError()
    return await inflateBounded(compressed, archive.unpacked, 'deflate')
  } catch {
    throw new Error('Paste a complete app share string of up to 16 KiB compressed.')
  }
}

const approvedSelections = new WeakMap<TemplateSelection, () => boolean>()

// A draft or a clone of package metadata cannot carry a verified badge.
export function approvedPublisher(selection: TemplateSelection) {
  return approvedSelections.get(selection)?.() ? selection.fingerprint : null
}

// Volatile downgrade protection only. A new package still requires its own
// approval, even for the same key. No persistent publisher or preview pins.
const acceptedKeys = new WeakMap<AbortSignal, Map<string, string>>()

const stale = () => new Refused(conflict('Reopen the template to review it again.'))

async function admitTemplate(
  definition: AppDefinition,
  signer: PackageSigner | null,
  manifestHash: string | null,
  host?: TemplateAdmission
): Promise<TemplateSelection | null> {
  const {
    id,
    name,
    version,
    author: { name: author },
  } = definition
  const place = host?.place
  const session = host?.session
  const scope = JSON.stringify([place, id])
  const signal = host && AbortSignal.any([host.signal, host.session])
  const current = () =>
    !signal?.aborted &&
    (!host || (host.session === session && host.place === place && host.current()))
  const expected = host?.pinned?.(id) ?? null
  const consistent = () => {
    if (!host) return true
    const previous = acceptedKeys.get(host.session)?.get(scope)
    return (
      (expected === null || expected === signer?.key) &&
      (host.pinned?.(id) ?? null) === expected &&
      (previous === undefined || previous === signer?.fingerprint) &&
      (!signer || !host.blocked?.(signer.key))
    )
  }
  const check = () => {
    if (!current()) throw stale()
    if (!consistent())
      throw new Refused(
        conflict('The publisher key is blocked, missing or different from the approved key.')
      )
  }
  check()
  if (signer) {
    if (!host || !signal || !manifestHash || !place)
      throw new Refused(
        invalidLine('signature', 'Review the publisher key in the app builder first.')
      )
    const { fingerprint } = signer
    const approved = await askHost(
      question => host.present(question),
      { app: id, name, author, version, fingerprint, manifestHash },
      signal,
      new Set([fingerprint, manifestHash])
    )
    if (!approved || !current()) return null
    check()
    let keys = acceptedKeys.get(host.session)
    if (!keys) {
      keys = new Map()
      acceptedKeys.set(host.session, keys)
    }
    keys.set(scope, fingerprint)
  }
  let used = false
  const selected: TemplateSelection = Object.freeze({
    id,
    name,
    version,
    author,
    fingerprint: signer?.fingerprint ?? null,
    collections: definition.collections.length,
    pages: definition.pages.length,
    draft() {
      if (used) throw stale()
      check()
      used = true
      approvedSelections.delete(selected)
      return structuredClone(definition)
    },
  })
  if (signer) approvedSelections.set(selected, () => current() && consistent())
  return selected
}

// Existing unsigned archives may use indented JSON. Signed archives always
// have one canonical manifest and one exact, byte-for-byte app.json hash.
function readManifest(bytes: Uint8Array, signed: boolean) {
  if (signed) return readCanonical(bytes, manifest, maxManifest)
  const parsed = manifest.parse(readDocument(decoder.decode(bytes), maxManifest))
  return parsed.ok ? parsed.value : null
}

async function inspectPackage(bytes: Uint8Array) {
  const files = await readArchive(bytes, archive)
  const body = files.get('app.json')
  const metadata = files.get('manifest.json')
  const signature = files.get('SIGNATURE')
  if (!body || !metadata) throw new Error('Choose a template with app.json and manifest.json.')

  const info = readManifest(metadata, signature !== undefined)
  if (!info || !checkFiles(files, info.files, ['manifest.json', 'SIGNATURE']))
    throw new Error('The app template does not match its manifest or needs unsupported features.')

  let text = decoder.decode(body)
  let signer: PackageSigner | null = null
  if (signature !== undefined) {
    const document = readDocument(text, DEFINITION_BYTES)
    const author = document?.author
    if (
      !document ||
      !author ||
      typeof author !== 'object' ||
      Array.isArray(author) ||
      !('key' in author) ||
      typeof author.key !== 'string'
    )
      throw new Refused(
        invalidLine('signature', 'The author key and signature must appear together.')
      )
    signer = await verifyAppSignature(author.key, metadata, signature)
    // Only the signed file can vouch for its key. Validate the remaining
    // draft with the same closed schema as every unsigned import and edit.
    const { key, ...unsigned } = author
    text = JSON.stringify({ ...document, author: unsigned })
  }
  const definition = readAppDefinition(text)
  if (definition.id !== info.app || definition.version !== info.version)
    throw new Error('The app ID or version differs from its manifest.')
  return { definition, signer, manifestHash: signer ? digestHex(metadata) : null }
}

async function inspect(input: Blob | string) {
  if (typeof input === 'string') {
    const bytes = await unpackShare(input)
    if (bytes[0] === 0x50 && bytes[1] === 0x4b) return inspectPackage(bytes)
    return {
      definition: readAppDefinition(decoder.decode(bytes)),
      signer: null,
      manifestHash: null,
    }
  }
  if (input.size > archive.packed) throw new Error('Choose an app template up to 20 MiB.')
  return inspectPackage(new Uint8Array(await input.arrayBuffer()))
}

// The same review and downgrade guard cover selected files, dropped files,
// deflated packages and bare unsigned share strings.
export async function reviewTemplate(
  input: Blob | string,
  host?: TemplateAdmission,
  initial?: AppDefinition
) {
  if (host && (host.signal.aborted || host.session.aborted || !host.current())) throw stale()
  const session = host?.session
  const place = host?.place
  const signal = host?.signal
  const { definition, signer, manifestHash } = await inspect(input)
  if (host && (session !== host.session || place !== host.place || signal !== host.signal))
    throw stale()
  if (initial) reviewUpdate(initial, definition)
  return admitTemplate(definition, signer, manifestHash, host)
}

export async function readTemplate(
  input: Blob | string,
  host?: TemplateAdmission
): Promise<AppDefinition> {
  const selected = await reviewTemplate(input, host)
  if (!selected) throw stale()
  return selected.draft()
}
